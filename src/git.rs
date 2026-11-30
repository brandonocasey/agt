use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Mutex, OnceLock, PoisonError};

pub mod base;
pub mod fast_forward;
pub(crate) mod worktrees;

use crate::core::error::{Error, Result, ctx, fail};
use crate::core::process;

/// Git's English messages for `rev-parse --show-toplevel` outside a repository or in a bare one.
const NO_WORK_TREE: [&str; 2] = [
    "not a git repository",
    "this operation must be run in a work tree",
];

// Fixed diff options so patch-ids and anchors do not depend on user diff config.
const DIFF_FLAGS: [&str; 5] = [
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

pub struct CommitInfo {
    pub sha: String,
    pub tree: String,
    pub subject: String,
    pub patch_id: Option<String>,
}

/// What a commit says and touches, apart from its id: its author's email, its subject and the
/// sorted paths it changes. A rebase or a squash merge gives a commit a new id but keeps these.
#[derive(Clone, PartialEq, Eq)]
pub struct Facts {
    pub author: String,
    pub subject: String,
    pub files: Vec<String>,
}

pub struct LogEntry {
    pub sha: String,
    pub tree: String,
    pub parents: Vec<String>,
    pub subject: String,
}

/// One entry of `git status --porcelain`: the index and work tree columns, and the path.
pub struct StatusEntry {
    pub staged: u8,
    pub unstaged: u8,
    pub path: String,
}

impl StatusEntry {
    pub fn untracked(&self) -> bool {
        self.staged == b'?'
    }
}

/// The mode git records for a submodule's commit in a tree or the index.
pub const GITLINK: &str = "160000";

/// A submodule recorded in the index: the commit it is at, and its path.
pub struct Gitlink {
    pub commit: String,
    pub path: String,
}

/// One entry of `git worktree list`.
pub struct Worktree {
    pub path: PathBuf,
    pub head: String,
    pub branch: Option<String>,
    pub locked: bool,
    pub bare: bool,
    pub prunable: bool,
}

impl Worktree {
    /// Whether its branch has no commit yet, so `head` is all zeros.
    pub fn unborn(&self) -> bool {
        self.head.chars().all(|c| c == '0')
    }
}

pub struct Repo {
    root: PathBuf,
    main_checkout: OnceLock<PathBuf>,
    // Nothing in one agt process moves the common dir, so it is read from git once per `Repo`;
    // a failed read is not kept.
    common_dir: OnceLock<String>,
    // Answers about refs, HEAD and config, kept when [`Repo::remembering_refs`] asked for it.
    refs: Option<Mutex<HashMap<String, Option<String>>>>,
    env: Vec<(OsString, OsString)>,
    _scratch: Option<tempfile::TempDir>,
}

impl Repo {
    /// The repository whose work tree is `root`, which MUST be a directory git accepts; it need
    /// not be the current directory.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            main_checkout: OnceLock::new(),
            common_dir: OnceLock::new(),
            refs: None,
            env: Vec::new(),
            _scratch: None,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The absolute git directory of this work tree (a linked worktree's own, not the common one).
    pub fn git_dir(&self) -> Result<PathBuf> {
        self.git(&["rev-parse", "--absolute-git-dir"])
            .map(PathBuf::from)
    }

    /// The root of the work tree that contains this directory.
    pub fn toplevel(&self) -> Result<PathBuf> {
        self.git(&["rev-parse", "--show-toplevel"])
            .map(PathBuf::from)
    }

    /// What `git status` lists, without renames. `untracked` also lists untracked files; `extra`
    /// adds `status` options.
    pub fn status(&self, untracked: bool, extra: &[&str]) -> Result<Vec<StatusEntry>> {
        let mut args = vec![
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            if untracked {
                "--untracked-files=all"
            } else {
                "--untracked-files=no"
            },
        ];
        args.extend(extra);
        let listing = self.checked(&args, None, &[])?;
        Ok(nul_fields(&listing)
            .filter(|entry| entry.len() > 3)
            .map(|entry| StatusEntry {
                staged: entry[0],
                unstaged: entry[1],
                path: String::from_utf8_lossy(&entry[3..]).into_owned(),
            })
            .collect())
    }

    /// How many changes the work tree has: the paths `git status` lists, a rename counting
    /// once, and the edits it hides.
    pub fn uncommitted_count(&self) -> Result<usize> {
        self.count_changes(&[])
    }

    /// Like `uncommitted_count`, but ignores the user's `status.showUntrackedFiles` and
    /// `diff.ignoreSubmodules` settings: untracked files and submodule changes always count.
    pub fn strict_uncommitted_count(&self) -> Result<usize> {
        self.count_changes(&["--untracked-files=normal", "--ignore-submodules=none"])
    }

    fn count_changes(&self, options: &[&str]) -> Result<usize> {
        let mut args = vec!["status", "--porcelain=v1", "-z"];
        args.extend(options);
        let listed = self.checked(&args, None, &[])?;
        let mut entries = nul_fields(&listed);
        let mut paths: HashSet<_> = self.hidden_edits()?.into_iter().collect();
        while let Some(entry) = entries.next() {
            if entry.len() <= 3 {
                continue;
            }
            paths.insert(String::from_utf8_lossy(&entry[3..]).into_owned());
            if matches!(entry[0], b'R' | b'C') || matches!(entry[1], b'R' | b'C') {
                entries.next();
            }
        }
        Ok(paths.len())
    }

    /// The submodules the index records, limited to `pathspec` when it is not empty.
    pub fn gitlinks(&self, pathspec: &[&str]) -> Result<Vec<Gitlink>> {
        let mut args = vec!["ls-files", "--stage", "-z"];
        if !pathspec.is_empty() {
            args.push("--");
            args.extend(pathspec);
        }
        let listing = self.checked(&args, None, &[])?;
        Ok(nul_fields(&listing)
            .filter_map(|entry| {
                let entry = String::from_utf8_lossy(entry);
                let (meta, path) = entry.split_once('\t')?;
                let mut fields = meta.split(' ');
                (fields.next() == Some(GITLINK)).then(|| Gitlink {
                    commit: fields.next().unwrap_or_default().to_owned(),
                    path: path.to_owned(),
                })
            })
            .collect())
    }

    pub fn discover() -> Result<Self> {
        let top = Self::at(".")
            .find_toplevel()?
            .ok_or_else(|| Error("not inside a git work tree".into()))?;
        Ok(Self::at(top))
    }

    /// The work tree root that contains this directory, or `None` outside any work tree.
    /// Other failures return an error with git's own text.
    pub fn find_toplevel(&self) -> Result<Option<PathBuf>> {
        // Git exits 128 for both messages, so the text decides; LC_ALL=C keeps it English.
        let output = self.exec(
            &["rev-parse", "--show-toplevel"],
            None,
            &[("LC_ALL", Path::new("C"))],
        )?;
        if output.status.success() {
            return Ok(Some(PathBuf::from(text(output.stdout)?)));
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.trim();
        if NO_WORK_TREE.iter().any(|message| stderr.contains(message)) {
            return Ok(None);
        }
        fail(format!("git rev-parse --show-toplevel failed: {stderr}"))
    }

    /// Makes this `Repo` remember answers about refs, HEAD and config; failed reads are not kept.
    /// While it lives, callers MUST NOT move a ref, HEAD or config through any handle.
    #[must_use]
    pub fn remembering_refs(mut self) -> Self {
        self.refs = Some(Mutex::new(HashMap::new()));
        self
    }

    /// Sends object writes to a throwaway directory while existing objects stay readable, so a
    /// read-only command never modifies the repository.
    pub fn read_only(mut self) -> Result<Self> {
        let objects = self.git(&[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "objects",
        ])?;
        let scratch = tempfile::tempdir().map_err(ctx("create temporary object directory"))?;
        self.env.push((
            "GIT_OBJECT_DIRECTORY".into(),
            scratch.path().as_os_str().into(),
        ));
        self.env
            .push(("GIT_ALTERNATE_OBJECT_DIRECTORIES".into(), objects.into()));
        self.env.push(("GIT_OPTIONAL_LOCKS".into(), "0".into()));
        self._scratch = Some(scratch);
        Ok(self)
    }

    /// `git args` in the work tree, with the options every call shares.
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new("git");
        command
            .current_dir(&self.root)
            // `git status` and friends would otherwise refresh and rewrite the index of a
            // worktree that is only being read.
            // A user's `log.showSignature` would put signature text ahead of every parsed field.
            .args([
                "--no-optional-locks",
                "-c",
                "core.quotepath=false",
                "-c",
                "log.showSignature=false",
            ])
            .args(args)
            .envs(self.env.iter().map(|(key, value)| (key, value)));
        if matches!(args, ["ls-remote" | "fetch" | "submodule", ..]) {
            no_credential_prompts(&mut command);
        }
        command
    }

    fn exec(&self, args: &[&str], input: Option<Vec<u8>>, env: &[(&str, &Path)]) -> Result<Output> {
        self.exec_paths(args, &[], input, env)
    }

    fn exec_paths(
        &self,
        args: &[&str],
        paths: &[PathBuf],
        input: Option<Vec<u8>>,
        env: &[(&str, &Path)],
    ) -> Result<Output> {
        let mut command = self.command(args);
        command.args(paths).envs(env.iter().copied());
        let captured = process::output(&mut command, input.as_deref(), None)
            .map_err(ctx(format!("run git {}", args.join(" "))))?;
        captured
            .input
            .map_err(ctx(format!("write to git {}", args.join(" "))))?;
        Ok(captured.output)
    }

    pub fn checked(
        &self,
        args: &[&str],
        input: Option<Vec<u8>>,
        env: &[(&str, &Path)],
    ) -> Result<Vec<u8>> {
        self.checked_paths(args, &[], input, env)
    }

    pub fn checked_paths(
        &self,
        args: &[&str],
        paths: &[PathBuf],
        input: Option<Vec<u8>>,
        env: &[(&str, &Path)],
    ) -> Result<Vec<u8>> {
        let output = self.exec_paths(args, paths, input, env)?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return fail(format!("git {} failed: {}", args.join(" "), stderr.trim()));
        }
        Ok(output.stdout)
    }

    /// Runs `git args` and returns its output, giving up after `seconds`. For commands that
    /// talk to a remote, which must not hang or ask anything: no credential prompt of any kind
    /// (git, ssh, askpass helpers, credential managers), ssh in batch mode with a connect
    /// timeout, and git in its own process group so that a timeout or a signal to agt kills ssh with it.
    pub fn git_within(&self, args: &[&str], seconds: u64) -> Result<Vec<u8>> {
        let ssh = self.batch_ssh_command(args);
        let mut command = self.command(args);
        no_credential_prompts(&mut command);
        command.env("GIT_SSH_COMMAND", ssh);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
        let captured = process::output(&mut command, None, Some(deadline)).map_err(|error| {
            if error.kind() == ErrorKind::TimedOut {
                Error(format!(
                    "git {} took longer than {seconds}s",
                    args.join(" ")
                ))
            } else {
                Error(format!("run git {}: {error}", args.join(" ")))
            }
        })?;
        if !captured.output.status.success() {
            return fail(format!("git {} failed", args.join(" ")));
        }
        Ok(captured.output.stdout)
    }

    /// The ssh command a remote check uses: the user's own (`GIT_SSH_COMMAND`, `core.sshCommand`,
    /// `GIT_SSH`, in git's order of precedence) with batch mode and a connect timeout added, or
    /// plain ssh with them. `GIT_SSH` is a program path git runs without a shell, so it is quoted.
    /// `core.sshCommand` is read with the `--git-dir` and `--work-tree` of `args`, as the command
    /// itself resolves the repository: a stray `core.worktree` would otherwise fail the read.
    fn batch_ssh_command(&self, args: &[&str]) -> String {
        let mut config: Vec<&str> = Vec::new();
        let mut rest = args.iter();
        while let Some(&flag) = rest.next() {
            match (flag, rest.clone().next()) {
                ("--git-dir" | "--work-tree", Some(&value)) => {
                    config.extend([flag, value]);
                    rest.next();
                }
                _ => break,
            }
        }
        config.extend(["config", "core.sshCommand"]);
        let nonempty = |value: Option<String>| value.filter(|command| !command.is_empty());
        let own = nonempty(std::env::var("GIT_SSH_COMMAND").ok())
            .or_else(|| nonempty(self.git_opt(&config).ok().flatten()))
            .or_else(|| {
                nonempty(std::env::var("GIT_SSH").ok())
                    .map(|program| format!("'{}'", program.replace('\'', "'\\''")))
            });
        format!(
            "{} -o BatchMode=yes -o ConnectTimeout=5",
            own.as_deref().unwrap_or("ssh")
        )
    }

    pub fn git(&self, args: &[&str]) -> Result<String> {
        text(self.checked(args, None, &[])?)
    }

    pub fn git_opt(&self, args: &[&str]) -> Result<Option<String>> {
        Ok(self.ask(args)?.0)
    }

    /// Like [`Self::git_opt`], with whether the answer is settled. Only exit 0, or exit 1 for a
    /// missing value, settles it.
    fn ask(&self, args: &[&str]) -> Result<(Option<String>, bool)> {
        let output = self.exec(args, None, &[])?;
        if !output.status.success() {
            return Ok((None, output.status.code() == Some(1)));
        }
        let value = Some(text(output.stdout)?).filter(|value| !value.is_empty());
        Ok((value, true))
    }

    /// [`Self::git_opt`] for a fact about refs, kept if this `Repo` remembers them.
    fn ref_fact(&self, args: &[&str]) -> Result<Option<String>> {
        self.remembered_ref_fact(args, || self.ask(args))
    }

    /// Returns the first kept answer, or else `read`'s. An answer is kept when this `Repo`
    /// remembers refs and it is settled.
    fn remembered_ref_fact(
        &self,
        args: &[&str],
        read: impl FnOnce() -> Result<(Option<String>, bool)>,
    ) -> Result<Option<String>> {
        let Some(refs) = &self.refs else {
            return Ok(read()?.0);
        };
        let key = args.join("\0");
        let known = refs.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(value) = known.get(&key) {
            return Ok(value.clone());
        }
        drop(known);
        let (value, settled) = read()?;
        if settled {
            refs.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key, value.clone());
        }
        Ok(value)
    }

    /// The exit code of `git <args>` (`None` when a signal ended it) and its stderr, for the
    /// commands whose codes mean more than failure.
    pub fn probe(&self, args: &[&str]) -> Result<(Option<i32>, String)> {
        let output = self.exec(args, None, &[])?;
        Ok((
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ))
    }

    /// Whether `remote` has `reference` (a full ref name). The error is git's own text when it
    /// could not ask.
    pub fn remote_has(&self, remote: &str, reference: &str) -> Result<bool> {
        // `ls-remote --exit-code` exits 2 when the ref is absent and otherwise non-zero only on
        // failure, whatever the language of git's messages.
        match self.probe(&[
            "ls-remote",
            "--exit-code",
            "--end-of-options",
            remote,
            reference,
        ])? {
            (Some(0), _) => Ok(true),
            (Some(2), _) => Ok(false),
            (_, error) => Err(Error(error)),
        }
    }

    /// Fetches `refspec` from `remote` and returns the commit it points at. An empty refmap
    /// keeps the fetch from moving remote-tracking branches; FETCH_HEAD is read at once so a
    /// later fetch cannot change it.
    pub fn fetch_commit(&self, remote: &str, refspec: &str) -> Result<String> {
        self.git(&[
            "fetch",
            "--no-tags",
            "--quiet",
            "--refmap=",
            remote,
            refspec,
        ])?;
        self.git(&["rev-parse", "FETCH_HEAD"])
    }

    pub fn succeeds(&self, args: &[&str]) -> Result<bool> {
        Ok(self.exec(args, None, &[])?.status.success())
    }

    pub fn head(&self) -> Result<String> {
        self.ref_fact(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])?
            .ok_or_else(|| Error("repository has no commits".into()))
    }

    /// The object `spec` names, `None` when it does not exist.
    fn verify(&self, spec: &str) -> Result<Option<String>> {
        self.git_opt(&verify_args(spec))
    }

    pub fn commit(&self, rev: &str) -> Result<String> {
        self.verify(&format!("{rev}^{{commit}}"))?
            .ok_or_else(|| Error(format!("unknown commit: {rev}")))
    }

    /// The first line of the message of `commit`.
    pub fn subject(&self, commit: &str) -> Result<String> {
        let spec = format!("{commit}^{{commit}}");
        self.git(&["log", "-1", "--format=%s", "--end-of-options", &spec, "--"])
            .map(|text| text.trim_end().to_owned())
    }

    pub fn parent(&self, commit: &str) -> Result<Option<String>> {
        self.verify(&format!("{commit}^1"))
    }

    pub fn tree_of(&self, commit: &str) -> Result<String> {
        let spec = format!("{commit}^{{tree}}");
        self.git(&["rev-parse", "--verify", "--end-of-options", &spec])
    }

    pub fn current_branch(&self) -> Result<Option<String>> {
        // Not `--short`: it prints `heads/<name>` when a tag or remote ref has the same name.
        Ok(self
            .ref_fact(&["symbolic-ref", "--quiet", "HEAD"])?
            .map(|full| local_branch_name(&full).to_owned()))
    }

    /// `<unix time> <sha>` of the oldest reflog entry of a local branch, which stays the same
    /// across rebases but changes when the branch is deleted and created again. Reflogs of
    /// branches live in the common dir, so linked worktrees agree. `None` without a reflog.
    pub fn branch_birth(&self, branch: &str) -> Result<Option<String>> {
        let reference = format!("refs/heads/{branch}");
        let Some(log) = self.ref_fact(&[
            "reflog",
            "show",
            "--date=unix",
            "--format=%H %gd",
            &reference,
            "--",
        ])?
        else {
            return Ok(None);
        };
        let Some((sha, selector)) = log.lines().last().and_then(|line| line.split_once(' ')) else {
            return Ok(None);
        };
        let time = selector
            .rsplit_once("@{")
            .and_then(|(_, rest)| rest.strip_suffix('}'))
            .filter(|time| !time.is_empty() && time.bytes().all(|b| b.is_ascii_digit()));
        Ok(time.map(|time| format!("{time} {sha}")))
    }

    /// The commit `reference` (a full ref name) leads to, or `None` when it does not exist.
    pub fn ref_commit(&self, reference: &str) -> Result<Option<String>> {
        self.ref_fact(&verify_args(&format!("{reference}^{{commit}}")))
    }

    /// The commit local branch `name` is at, or `None` when there is no such branch.
    pub fn branch_tip(&self, name: &str) -> Result<Option<String>> {
        self.ref_commit(&format!("refs/heads/{name}"))
    }

    /// Returns the full ref of the default branch: `--default-branch`, then `origin/HEAD`, then
    /// [`Self::default_branch_ref`].
    pub fn default_branch(&self, explicit: Option<&str>) -> Result<String> {
        self.find_default_branch(explicit)?.map_or_else(
            || fail("cannot find the default branch; pass --default-branch <ref>"),
            Ok,
        )
    }

    /// [`Self::default_branch`], with `None` for a repository where none is found, so a caller
    /// can say how to name one itself.
    pub fn find_default_branch(&self, explicit: Option<&str>) -> Result<Option<String>> {
        if let Some(name) = explicit {
            let local = format!("refs/heads/{name}");
            if self.ref_commit(&local)?.is_some() {
                return Ok(Some(local));
            }
            self.commit(name)?;
            return Ok(Some(name.to_owned()));
        }
        if let Some(remote) =
            self.ref_fact(&["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"])?
        {
            return Ok(Some(remote));
        }
        Ok(self.default_branch_ref()?.map(|(_, reference)| reference))
    }

    /// The names the default branch may have, best first: the branch `origin/HEAD` names,
    /// `main`, `master`, then `init.defaultBranch`.
    pub fn default_branch_names(&self) -> Result<Vec<String>> {
        let mut names = Vec::new();
        if let Some(remote) = self.ref_fact(&[
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ])? {
            names.push(remote.strip_prefix("origin/").unwrap_or(&remote).to_owned());
        }
        names.extend(["main".to_owned(), "master".to_owned()]);
        names.extend(self.ref_fact(&["config", "init.defaultBranch"])?);
        let mut seen = std::collections::HashSet::new();
        names.retain(|name| seen.insert(name.clone()));
        Ok(names)
    }

    /// The default branch's name and ref: the first of [`Self::default_branch_names`] that
    /// exists, as a local branch when it does and as `origin/<name>` otherwise.
    pub fn default_branch_ref(&self) -> Result<Option<(String, String)>> {
        for name in self.default_branch_names()? {
            for reference in [
                format!("refs/heads/{name}"),
                format!("refs/remotes/origin/{name}"),
            ] {
                if self.ref_commit(&reference)?.is_some() {
                    return Ok(Some((name, reference)));
                }
            }
        }
        Ok(None)
    }

    /// The first of [`Self::default_branch_names`] that exists as a local branch, from local refs
    /// only.
    pub fn local_default_branch(&self) -> Result<Option<String>> {
        for name in self.default_branch_names()? {
            if self.branch_tip(&name)?.is_some() {
                return Ok(Some(name));
            }
        }
        Ok(None)
    }

    pub fn merge_base(&self, a: &str, b: &str) -> Result<Option<String>> {
        self.ref_fact(&["merge-base", "--end-of-options", a, b])
    }

    pub fn root_commit(&self, head: &str) -> Result<String> {
        let args = ["rev-list", "--max-parents=0", "--end-of-options", head];
        let roots = self
            .remembered_ref_fact(&args, || self.git(&args).map(|roots| (Some(roots), true)))?
            .unwrap_or_default();
        let mut roots: Vec<&str> = roots.lines().collect();
        roots.sort_unstable();
        roots
            .first()
            .map(|root| (*root).to_owned())
            .ok_or_else(|| Error(format!("no root commit for {head}")))
    }

    /// Missing objects count as "not an ancestor", since stored commits may have been collected.
    pub fn is_ancestor(&self, ancestor: &str, commit: &str) -> Result<bool> {
        self.succeeds(&[
            "merge-base",
            "--is-ancestor",
            "--end-of-options",
            ancestor,
            commit,
        ])
    }

    /// Commits in `to` that `from` lacks (`git rev-list --count from..to`).
    pub fn distance(&self, from: &str, to: &str) -> Result<u64> {
        let range = range(Some(from), to);
        let count = self.git(&["rev-list", "--count", "--end-of-options", &range])?;
        count
            .parse()
            .map_err(|_| Error(format!("git rev-list --count printed {count}")))
    }

    pub fn object_exists(&self, spec: &str) -> Result<bool> {
        self.succeeds(&["cat-file", "-e", "--end-of-options", spec])
    }

    /// The commit of each of `revs`, keyed by rev, from one git process. A rev that names no
    /// commit, is empty or holds a newline is absent.
    pub fn commit_ids<'a>(&self, revs: &[&'a str]) -> Result<HashMap<&'a str, String>> {
        let asked: Vec<&'a str> = revs
            .iter()
            .copied()
            .filter(|rev| !rev.is_empty() && !rev.contains('\n'))
            .collect();
        if asked.is_empty() {
            return Ok(HashMap::new());
        }
        let input: String = asked
            .iter()
            .map(|rev| format!("{rev}^{{commit}}\n"))
            .collect();
        let checked = text(self.checked(
            &["cat-file", "--batch-check=%(objectname) %(objecttype)"],
            Some(input.into_bytes()),
            &[],
        )?)?;
        let lines: Vec<&str> = checked.lines().collect();
        if lines.len() != asked.len() {
            return fail(format!(
                "git cat-file --batch-check printed {} lines for {} revisions",
                lines.len(),
                asked.len()
            ));
        }
        Ok(asked
            .into_iter()
            .zip(lines)
            .filter_map(|(rev, line)| Some((rev, line.strip_suffix(" commit")?.to_owned())))
            .collect())
    }

    /// The `candidates` that [`Self::is_ancestor`] says are ancestors of `head`, in two git
    /// processes. A name that is no commit is not an ancestor.
    pub fn ancestors_of<'a>(&self, head: &str, candidates: &[&'a str]) -> Result<HashSet<&'a str>> {
        let mut revs = candidates.to_vec();
        revs.push(head);
        let ids = self.commit_ids(&revs)?;
        let Some(head_id) = ids.get(head) else {
            return Ok(HashSet::new());
        };
        // Lists what a candidate reaches that the head does not. A candidate in that list is
        // not an ancestor of the head.
        let mut seen = HashSet::new();
        let mut input = String::new();
        for id in candidates.iter().filter_map(|candidate| ids.get(candidate)) {
            if seen.insert(id) {
                input.push_str(&format!("{id}\n"));
            }
        }
        if seen.is_empty() {
            return Ok(HashSet::new());
        }
        input.push_str(&format!("^{head_id}\n"));
        let outside =
            text(self.checked(&["rev-list", "--stdin"], Some(input.into_bytes()), &[])?)?;
        let outside: HashSet<&str> = outside.lines().collect();
        Ok(candidates
            .iter()
            .copied()
            .filter(|candidate| {
                ids.get(candidate)
                    .is_some_and(|id| !outside.contains(id.as_str()))
            })
            .collect())
    }

    /// The `revs`, in order, that are not an ancestor of another of them. Revs naming one commit
    /// keep the first; revs naming no commit are dropped.
    pub fn independent<'a>(&self, revs: &[&'a str]) -> Result<Vec<&'a str>> {
        let ids = self.commit_ids(revs)?;
        let mut first: Vec<(&'a str, &str)> = Vec::new();
        for rev in revs {
            if let Some(id) = ids.get(rev)
                && first.iter().all(|(_, seen)| *seen != id.as_str())
            {
                first.push((rev, id));
            }
        }
        if first.is_empty() {
            return Ok(Vec::new());
        }
        let mut args = vec!["merge-base", "--independent", "--end-of-options"];
        args.extend(first.iter().map(|(_, id)| *id));
        let tips = text(self.checked(&args, None, &[])?)?;
        let tips: HashSet<&str> = tips.lines().collect();
        Ok(first
            .into_iter()
            .filter(|(_, id)| tips.contains(id))
            .map(|(rev, _)| rev)
            .collect())
    }

    pub fn user_name(&self) -> Result<Option<String>> {
        self.git_opt(&["config", "user.name"])
    }

    /// A copy of the index in a scratch directory, to run index-changing commands against.
    fn scratch_index(&self) -> Result<(tempfile::TempDir, PathBuf)> {
        let index = self.git(&["rev-parse", "--path-format=absolute", "--git-path", "index"])?;
        let scratch = tempfile::tempdir().map_err(ctx("create temporary index directory"))?;
        let temp_index = scratch.path().join("index");
        // Keep the index's mtime on the copy: git trusts cached stat data only for entries
        // older than the index file, so a newer copy would hide files changed in the same
        // second as the last `git add` (racy git). macOS copies keep it; Linux copies do not.
        // Read the time before copying: if git replaces the index meanwhile, an older time
        // only makes git recheck more files.
        let modified = fs::metadata(&index).and_then(|meta| meta.modified());
        match fs::copy(&index, &temp_index) {
            Ok(_) => {
                let modified = modified.map_err(ctx(format!("read git index time {index}")))?;
                fs::File::options()
                    .write(true)
                    .open(&temp_index)
                    .and_then(|file| file.set_modified(modified))
                    .map_err(ctx("set temporary index time"))?;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return fail(format!("copy git index {index}: {error}")),
        }
        Ok((scratch, temp_index))
    }

    /// Tree id of the work tree as `git add -A` would stage it, built in a copy of the index so
    /// the real index is untouched and tracked ignored files stay in the tree.
    pub fn worktree_tree(&self) -> Result<String> {
        let (_scratch, temp_index) = self.scratch_index()?;
        let env = [("GIT_INDEX_FILE", temp_index.as_path())];
        self.checked(&["add", "-A"], None, &env)?;
        text(self.checked(&["write-tree"], None, &env)?)
    }

    /// Like [`Self::worktree_tree`], but a tracked file marked skip-worktree or assume-unchanged
    /// that exists on disk is taken as it is, not as the index has it. A file that is gone (a
    /// sparse checkout) keeps its entry, or the tree would record it as deleted.
    pub fn worktree_tree_with_hidden_edits(&self) -> Result<String> {
        let (_scratch, temp_index) = self.scratch_index()?;
        self.unhide(&temp_index)?;
        let env = [("GIT_INDEX_FILE", temp_index.as_path())];
        // `--sparse` (git 2.35) makes add take files outside the sparse-checkout patterns too.
        // `-u`: tracked files only. A backup never keeps untracked files.
        let sparse = self.exec(&["add", "--sparse", "-u"], None, &env)?;
        if !sparse.status.success() {
            let stderr = String::from_utf8_lossy(&sparse.stderr);
            if !(stderr.contains("unknown option") || stderr.contains("usage:")) {
                return fail(format!("git add --sparse -u failed: {}", stderr.trim()));
            }
            // An older git cannot add paths outside the patterns: take what it can, then
            // refuse if the tree is not the working tree, rather than lose an edit.
            self.checked(&["add", "-u"], None, &env)?;
            let tree = text(self.checked(&["write-tree"], None, &env)?)?;
            let lost = self.checked(&["diff-files", "--name-only", "-z"], None, &env)?;
            if let Some(name) = nul_fields(&lost).next() {
                return fail(format!(
                    "{} is outside the sparse-checkout patterns and this git ({}) cannot back it up; widen the patterns with `git sparse-checkout add` or upgrade to git 2.35",
                    String::from_utf8_lossy(name),
                    self.git(&["--version"])?
                ));
            }
            return Ok(tree);
        }
        text(self.checked(&["write-tree"], None, &env)?)
    }

    /// The tracked files marked skip-worktree or assume-unchanged that exist on disk and differ
    /// from the index: edits `git status` does not show.
    pub fn hidden_edits(&self) -> Result<Vec<String>> {
        let (_scratch, temp_index) = self.scratch_index()?;
        let flagged = self.unhide(&temp_index)?;
        if flagged.is_empty() {
            return Ok(Vec::new());
        }
        let env = [("GIT_INDEX_FILE", temp_index.as_path())];
        let changed = self.checked(&["diff", "--name-only", "-z", "--no-renames"], None, &env)?;
        Ok(nul_fields(&changed)
            .map(|name| String::from_utf8_lossy(name).into_owned())
            .filter(|name| flagged.contains(name))
            .collect())
    }

    /// Clears skip-worktree and assume-unchanged in the scratch index for each flagged file that
    /// exists on disk; returns those paths.
    fn unhide(&self, temp_index: &Path) -> Result<Vec<String>> {
        let env = [("GIT_INDEX_FILE", temp_index)];
        let listing = self.checked(&["ls-files", "-v", "-z"], None, &env)?;
        let mut flagged = Vec::new();
        let mut input = Vec::new();
        for entry in nul_fields(&listing).filter(|e| e.len() > 2) {
            let (tag, path) = (entry[0], &entry[2..]);
            if tag != b'S' && !tag.is_ascii_lowercase() {
                continue;
            }
            let name = String::from_utf8_lossy(path).into_owned();
            if fs::symlink_metadata(self.root.join(OsStr::from_bytes(path))).is_ok() {
                input.extend_from_slice(path);
                input.push(0);
                flagged.push(name);
            }
        }
        if !input.is_empty() {
            // One flag per run: with both, git clears only one of them.
            for flag in ["--no-skip-worktree", "--no-assume-unchanged"] {
                self.checked(
                    &["update-index", flag, "-z", "--stdin"],
                    Some(input.clone()),
                    &env,
                )?;
            }
        }
        Ok(flagged)
    }

    /// Non-merge commits in `from..to` (or all of `to` when `from` is `None`), oldest first.
    pub fn commits(&self, from: Option<&str>, to: &str) -> Result<Vec<CommitInfo>> {
        self.commits_with(from, to, false)
    }

    /// Like [`Repo::commits`], following only the first parent of each merge, so commits a merge
    /// brought in are left out.
    pub fn commits_first_parent(&self, from: Option<&str>, to: &str) -> Result<Vec<CommitInfo>> {
        self.commits_with(from, to, true)
    }

    fn commits_with(
        &self,
        from: Option<&str>,
        to: &str,
        first_parent: bool,
    ) -> Result<Vec<CommitInfo>> {
        let range = range(from, to);
        let mut args = vec![
            "-c",
            "log.showRoot=true",
            "log",
            "--reverse",
            "--no-merges",
            "-p",
            "--no-renames",
            "--format=commit %H",
        ];
        if first_parent {
            args.push("--first-parent");
        }
        args.extend(DIFF_FLAGS);
        args.extend(["--end-of-options", &range, "--"]);
        let patch = self.checked(&args, None, &[])?;
        let ids: HashMap<String, String> = self
            .patch_ids(patch)?
            .into_iter()
            .map(|(patch_id, sha)| (sha, patch_id))
            .collect();
        Ok(self
            .log_with(from, to, first_parent)?
            .into_iter()
            .filter(|entry| entry.parents.len() <= 1)
            .map(|entry| CommitInfo {
                patch_id: ids.get(&entry.sha).cloned(),
                sha: entry.sha,
                tree: entry.tree,
                subject: entry.subject,
            })
            .collect())
    }

    pub fn commit_patch_id(&self, commit: &str) -> Result<Option<String>> {
        let mut args = vec!["diff-tree", "-p", "--root", "--no-renames"];
        args.extend(DIFF_FLAGS);
        args.extend(["--end-of-options", commit, "--"]);
        self.first_patch_id(&args)
    }

    /// Every commit in `from..to`, merges included, oldest first.
    pub fn log(&self, from: Option<&str>, to: &str) -> Result<Vec<LogEntry>> {
        self.log_with(from, to, false)
    }

    /// The author name and subject of each commit of `shas` that exists; others are skipped.
    pub fn authored(&self, shas: &[&str]) -> Result<HashMap<String, (String, String)>> {
        let mut found = HashMap::new();
        if shas.is_empty() {
            return Ok(found);
        }
        let input = format!("{}\n", shas.join("\n")).into_bytes();
        let checked = text(self.checked(
            &["cat-file", "--batch-check=%(objectname) %(objecttype)"],
            Some(input),
            &[],
        )?)?;
        let present: Vec<&str> = checked
            .lines()
            .filter_map(|line| line.strip_suffix(" commit"))
            .collect();
        if present.is_empty() {
            return Ok(found);
        }
        let input = format!("{}\n", present.join("\n")).into_bytes();
        let listing = text(self.checked(
            &[
                "log",
                "--no-walk=unsorted",
                "--stdin",
                "--format=%H%x00%an%x00%s",
            ],
            Some(input),
            &[],
        )?)?;
        for line in listing.lines() {
            let mut parts = line.splitn(3, '\0');
            if let (Some(sha), Some(author), Some(subject)) =
                (parts.next(), parts.next(), parts.next())
            {
                found.insert(sha.to_owned(), (author.to_owned(), subject.to_owned()));
            }
        }
        Ok(found)
    }

    /// The facts of every non-merge commit in `from..to`, oldest first; with `authors`, only
    /// those whose author email is one of them.
    pub fn facts(&self, from: Option<&str>, to: &str, authors: &[&str]) -> Result<Vec<Facts>> {
        let range = range(from, to);
        let filters: Vec<String> = authors
            .iter()
            .map(|email| format!("--author=<{email}>"))
            .collect();
        let mut args = vec![
            "log",
            "--reverse",
            "--no-merges",
            "--no-renames",
            "--no-mailmap",
            "--name-only",
            "--format=%x01%ae%x00%s",
        ];
        if !filters.is_empty() {
            args.push("--fixed-strings");
            args.extend(filters.iter().map(String::as_str));
        }
        args.extend(["--end-of-options", &range, "--"]);
        let listing = self.git(&args)?;
        let mut found: Vec<Facts> = Vec::new();
        for line in listing.lines().filter(|line| !line.is_empty()) {
            if let Some(head) = line.strip_prefix('\u{1}') {
                let (author, subject) = head.split_once('\0').unwrap_or((head, ""));
                found.push(Facts {
                    author: author.to_owned(),
                    subject: subject.to_owned(),
                    files: Vec::new(),
                });
            } else if let Some(last) = found.last_mut() {
                last.files.push(line.to_owned());
            }
        }
        for facts in &mut found {
            facts.files.sort();
        }
        Ok(found)
    }

    /// The merge commits in `from..to`.
    pub fn merges(&self, from: Option<&str>, to: &str) -> Result<HashSet<String>> {
        let range = range(from, to);
        let listing = self.git(&["rev-list", "--merges", "--end-of-options", &range, "--"])?;
        Ok(listing.lines().map(str::to_owned).collect())
    }

    fn log_with(&self, from: Option<&str>, to: &str, first_parent: bool) -> Result<Vec<LogEntry>> {
        let range = range(from, to);
        let mut args = vec!["log", "--reverse", "--format=%H%x00%T%x00%P%x00%s"];
        if first_parent {
            args.push("--first-parent");
        }
        args.extend(["--end-of-options", &range, "--"]);
        let listing = self.git(&args)?;
        listing
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| {
                let mut parts = line.splitn(4, '\0');
                let (Some(sha), Some(tree), Some(parents), Some(subject)) =
                    (parts.next(), parts.next(), parts.next(), parts.next())
                else {
                    return fail(format!("unexpected git log line: {line}"));
                };
                Ok(LogEntry {
                    sha: sha.to_owned(),
                    tree: tree.to_owned(),
                    parents: parents.split_whitespace().map(str::to_owned).collect(),
                    subject: subject.to_owned(),
                })
            })
            .collect()
    }

    /// `git merge-tree --write-tree <extra> ours theirs`. It writes objects, so it only runs on
    /// a read-only repository.
    fn merge_tree_run(&self, ours: &str, theirs: &str, extra: &[&str]) -> Result<Output> {
        if self._scratch.is_none() {
            return fail("merge-tree needs a read-only repository");
        }
        let mut args = vec!["merge-tree", "--write-tree"];
        args.extend(extra);
        args.extend(["--end-of-options", ours, theirs]);
        self.exec(&args, None, &[])
    }

    /// The tree of git's automatic merge of `ours` and `theirs`, conflict markers included;
    /// `None` when git cannot tell (`merge-tree --write-tree` needs git 2.38).
    pub fn merge_tree(&self, ours: &str, theirs: &str) -> Result<Option<String>> {
        let output = self.merge_tree_run(ours, theirs, &[])?;
        // Exit 1 means conflicts; the first line is still the merged tree.
        if !matches!(output.status.code(), Some(0 | 1)) {
            return Ok(None);
        }
        let printed = text(output.stdout)?;
        Ok(printed.lines().next().map(str::to_owned))
    }

    /// The paths git cannot merge when it merges `theirs` into `ours`; empty for a clean merge.
    pub fn merge_conflicts(&self, ours: &str, theirs: &str) -> Result<Vec<String>> {
        let output = self.merge_tree_run(ours, theirs, &["--name-only", "--no-messages"])?;
        match output.status.code() {
            Some(0) => Ok(Vec::new()),
            // Exit 1 means conflicts: the merged tree, then one line per conflicted path.
            Some(1) => {
                let mut paths: Vec<String> = text(output.stdout)?
                    .lines()
                    .skip(1)
                    .filter(|line| !line.is_empty())
                    .map(str::to_owned)
                    .collect();
                paths.dedup();
                Ok(paths)
            }
            _ => fail(format!(
                "git merge-tree failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )),
        }
    }

    /// Patch-id of the whole change from `from` (empty tree when `None`) to a commit or tree.
    pub fn range_patch_id(&self, from: Option<&str>, to: &str) -> Result<Option<String>> {
        let from = match from {
            Some(from) => from.to_owned(),
            None => text(self.checked(
                &["hash-object", "-t", "tree", "--stdin"],
                Some(Vec::new()),
                &[],
            )?)?,
        };
        let mut args = vec!["diff", "--no-renames"];
        args.extend(DIFF_FLAGS);
        args.extend(["--end-of-options", &from, to, "--"]);
        self.first_patch_id(&args)
    }

    fn first_patch_id(&self, args: &[&str]) -> Result<Option<String>> {
        let patch = self.checked(args, None, &[])?;
        Ok(self.patch_ids(patch)?.into_iter().next().map(|(id, _)| id))
    }

    fn patch_ids(&self, patch: Vec<u8>) -> Result<Vec<(String, String)>> {
        if patch.is_empty() {
            return Ok(Vec::new());
        }
        let output = text(self.checked(&["patch-id", "--stable"], Some(patch), &[])?)?;
        Ok(output
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(id, sha)| (id.to_owned(), sha.to_owned()))
            .collect())
    }

    /// `git diff -U3 -M`, the context forges show around review comments.
    pub fn diff_context(&self, from: &str, to: &str) -> Result<String> {
        self.diff("-U3", from, to)
    }

    pub fn diff_u0(&self, from: &str, to: &str) -> Result<String> {
        self.diff("-U0", from, to)
    }

    fn diff(&self, context: &str, from: &str, to: &str) -> Result<String> {
        let mut args = vec!["diff", context, "-M"];
        args.extend(DIFF_FLAGS);
        args.extend(["--end-of-options", from, to, "--"]);
        let diff = self.checked(&args, None, &[])?;
        Ok(String::from_utf8_lossy(&diff).into_owned())
    }

    /// Whether the repository has a remote called `name`, whatever its URL.
    pub fn has_remote(&self, name: &str) -> Result<bool> {
        Ok(self
            .git_opt(&["remote"])?
            .is_some_and(|names| names.lines().any(|line| line == name)))
    }

    /// The URL of `origin` as git expands it, `None` without an origin.
    pub fn origin_url(&self) -> Result<Option<String>> {
        self.git_opt(&["remote", "get-url", "origin"])
    }

    /// The lowercase host and `owner/repo` path of `origin`; `None` without an origin or when no
    /// URL of it names a repository. The URL git expands (`insteadOf`) is tried first, then the
    /// one written in the config, so a rewritten URL that no longer parses still resolves.
    pub fn origin_location(&self) -> Result<Option<(String, String)>> {
        if let Some(location) = self.origin_url()?.and_then(|url| split_remote(&url)) {
            return Ok(Some(location));
        }
        let written = self.git_opt(&["config", "--get", "remote.origin.url"])?;
        Ok(written.and_then(|url| split_remote(&url)))
    }

    /// The host and `owner/repo` path of every remote whose URL names a repository, as
    /// [`Repo::origin_location`] reads `origin`: `origin` first, then `upstream`, then the rest
    /// by name.
    pub fn remote_locations(&self) -> Result<Vec<RemoteLocation>> {
        let mut names: Vec<String> = self
            .git_opt(&["remote"])?
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        names.sort_by_key(|name| {
            let rank = match name.as_str() {
                "origin" => 0,
                "upstream" => 1,
                _ => 2,
            };
            (rank, name.clone())
        });
        let mut found = Vec::new();
        for name in names {
            let expanded = self.git_opt(&["remote", "get-url", &name])?;
            let location = match expanded.and_then(|url| split_remote(&url)) {
                Some(location) => Some(location),
                None => self
                    .git_opt(&["config", "--get", &format!("remote.{name}.url")])?
                    .and_then(|url| split_remote(&url)),
            };
            if let Some((host, repo)) = location {
                found.push(RemoteLocation { name, host, repo });
            }
        }
        Ok(found)
    }

    /// The absolute git common dir, which names a `local/` repository.
    pub fn common_dir(&self) -> Result<String> {
        if let Some(dir) = self.common_dir.get() {
            return Ok(dir.clone());
        }
        let dir = self.git(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
        Ok(self.common_dir.get_or_init(|| dir).clone())
    }

    fn is_bare(&self) -> Result<bool> {
        Ok(self.git(&["rev-parse", "--is-bare-repository"])? == "true")
    }

    /// Every worktree of the repository; the first is the main checkout.
    pub fn worktrees(&self) -> Result<Vec<Worktree>> {
        Ok(parse_worktrees(&self.checked(
            &["worktree", "list", "--porcelain", "-z"],
            None,
            &[],
        )?))
    }

    pub fn main_checkout_root(&self) -> Result<PathBuf> {
        if let Some(root) = self.main_checkout.get() {
            return Ok(root.clone());
        }
        if self.is_bare()? {
            return fail("repository-local state requires a non-bare main checkout");
        }
        let first = self
            .worktrees()?
            .into_iter()
            .next()
            .ok_or_else(|| Error("git did not report its main checkout".into()))?;
        let root = fs::canonicalize(first.path).map_err(ctx("main checkout is unavailable"))?;
        let main = Self::at(&root);
        if main.is_bare()?
            || fs::canonicalize(main.common_dir()?).map_err(ctx("resolve main git directory"))?
                != fs::canonicalize(self.common_dir()?).map_err(ctx("resolve git directory"))?
        {
            return fail("main checkout does not belong to this repository");
        }
        let _ = self.main_checkout.set(root.clone());
        Ok(root)
    }

    pub fn repo_key(&self) -> Result<String> {
        if let Some(url) = self.origin_url()?
            && let Some(key) = remote_key(&url)
        {
            return Ok(key);
        }
        let common = self.common_dir()?;
        let path = Path::new(&common);
        let named = if path.file_name().is_some_and(|name| name == ".git") {
            path.parent()
        } else {
            Some(path)
        };
        let name = named
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().trim_end_matches(".git").to_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "repo".to_owned());
        let hash = self.hash_text(&common)?;
        let short = crate::core::text::prefix(&hash, 12);
        Ok(format!("local/{name}-{short}"))
    }

    /// A stable id for `value`: git hash-object stays the same across Rust versions, unlike std
    /// hashers. It writes no object.
    pub fn hash_text(&self, value: &str) -> Result<String> {
        text(self.checked(
            &["hash-object", "--stdin"],
            Some(value.as_bytes().to_vec()),
            &[],
        )?)
    }
}

/// Files in a git directory that mark an unfinished rebase, merge, cherry-pick, revert or
/// bisect.
const UNFINISHED: [&str; 8] = [
    "rebase-merge",
    "rebase-apply",
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "BISECT_LOG",
    "sequencer",
    "BISECT_START",
];

/// The markers of unfinished operations that `git_dir` holds, in the order of [`UNFINISHED`].
pub fn unfinished_markers(git_dir: &Path) -> Vec<&'static str> {
    UNFINISHED
        .into_iter()
        .filter(|marker| git_dir.join(marker).exists())
        .collect()
}

fn no_credential_prompts(command: &mut Command) {
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "false")
        .env("SSH_ASKPASS", "false")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("GCM_INTERACTIVE", "never");
}

/// The non-empty fields of NUL-separated git output.
pub fn nul_fields(listing: &[u8]) -> impl Iterator<Item = &[u8]> {
    listing
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty())
}

/// Git's stderr as one line, without `error:` and `fatal:` marks and without hints.
/// Progress text that a carriage return overwrites on a terminal is left out too.
pub fn error_line(stderr: &str) -> String {
    let lines: Vec<&str> = stderr
        .lines()
        .map(|line| {
            let line = line
                .rsplit_once('\r')
                .map_or(line, |(_, shown)| shown)
                .trim();
            ["error: ", "fatal: "]
                .iter()
                .find_map(|prefix| line.strip_prefix(prefix))
                .unwrap_or(line)
        })
        // Git's hints name git commands, such as `git merge --no-ff`, that a caller here forbids.
        .filter(|line| !line.is_empty() && !line.starts_with("hint:"))
        .collect();
    lines.join(" ")
}

fn verify_args(spec: &str) -> [&str; 5] {
    ["rev-parse", "--verify", "--quiet", "--end-of-options", spec]
}

/// The revision range `from..to`, or all of `to` when `from` is `None`.
fn range(from: Option<&str>, to: &str) -> String {
    match from {
        Some(from) => format!("{from}..{to}"),
        None => to.to_owned(),
    }
}

/// The short name of a full branch ref: a local branch or one of `origin`.
pub fn branch_name(reference: &str) -> &str {
    reference
        .strip_prefix("refs/remotes/origin/")
        .or_else(|| reference.strip_prefix("refs/heads/"))
        .unwrap_or(reference)
}

/// The name of a local branch ref; anything else is returned as it is.
pub fn local_branch_name(reference: &str) -> &str {
    reference.strip_prefix("refs/heads/").unwrap_or(reference)
}

/// Reads the output of `git worktree list --porcelain -z`.
pub fn parse_worktrees(listing: &[u8]) -> Vec<Worktree> {
    use std::os::unix::ffi::OsStrExt;
    let mut found: Vec<Worktree> = Vec::new();
    for field in listing.split(|byte| *byte == 0) {
        if let Some(path) = field.strip_prefix(b"worktree ") {
            found.push(Worktree {
                path: PathBuf::from(std::ffi::OsStr::from_bytes(path)),
                head: String::new(),
                branch: None,
                locked: false,
                bare: false,
                prunable: false,
            });
            continue;
        }
        let Some(entry) = found.last_mut() else {
            continue;
        };
        let line = String::from_utf8_lossy(field);
        if let Some(head) = line.strip_prefix("HEAD ") {
            entry.head = head.to_owned();
        } else if let Some(branch) = line.strip_prefix("branch ") {
            entry.branch = Some(local_branch_name(branch).into());
        } else if line == "locked" || line.starts_with("locked ") {
            entry.locked = true;
        } else if line == "prunable" || line.starts_with("prunable ") {
            entry.prunable = true;
        } else if line == "bare" {
            entry.bare = true;
        }
    }
    found
}

pub fn text(bytes: Vec<u8>) -> Result<String> {
    let text = String::from_utf8(bytes).map_err(ctx("git printed invalid UTF-8"))?;
    Ok(text.trim_end_matches('\n').to_owned())
}

/// A git remote whose URL names a repository on a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteLocation {
    pub name: String,
    /// Lowercase.
    pub host: String,
    /// `owner/repo`, or a GitLab project path.
    pub repo: String,
}

/// Splits a remote URL into its lowercase host and its `owner/repo` path (GitLab subgroups kept).
pub fn split_remote(url: &str) -> Option<(String, String)> {
    let (authority, path) = match url.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?,
        None => {
            let (authority, path) = url.split_once(':')?;
            if authority.contains('/') {
                return None;
            }
            (authority, path)
        }
    };
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = host.split(':').next().unwrap_or_default();
    if host.is_empty() {
        return None;
    }
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    if segments.len() < 2 {
        return None;
    }
    Some((host.to_ascii_lowercase(), segments.join("/")))
}

fn remote_key(url: &str) -> Option<String> {
    split_remote(url).map(|(host, path)| format!("{host}/{path}"))
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use super::{Repo, branch_name, parse_worktrees, remote_key};
    use crate::core::testing::Sandbox;

    /// The repository of `sandbox`, whose git calls see only the sandbox's home and global
    /// config, not the developer's.
    fn sandboxed(sandbox: &Sandbox) -> Repo {
        sandboxed_at(sandbox, &sandbox.repo())
    }

    /// Like [`sandboxed`], for the repository at `repo_root`.
    fn sandboxed_at(sandbox: &Sandbox, repo_root: &Path) -> Repo {
        let root = sandbox.path();
        let mut repo = Repo::at(repo_root);
        for (key, value) in [
            ("HOME", root.join("home")),
            ("XDG_CONFIG_HOME", root.join("config")),
            ("GIT_CONFIG_GLOBAL", root.join("gitconfig")),
        ] {
            repo.env.push((key.into(), value.into_os_string()));
        }
        repo.env.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
        repo
    }

    #[test]
    fn origin_location_falls_back_to_the_written_url_when_the_expanded_one_names_no_host() {
        let sandbox = Sandbox::new();
        let root = sandbox.repo();
        let repo = sandboxed(&sandbox);
        sandbox.git(&root, &["init", "-q"]);
        assert_eq!(repo.origin_location().unwrap(), None);
        sandbox.git(
            &root,
            &[
                "remote",
                "add",
                "origin",
                "https://GitHub.com/owner/repo.git",
            ],
        );
        let expected = Some(("github.com".to_owned(), "owner/repo".to_owned()));
        assert_eq!(repo.origin_location().unwrap(), expected);
        sandbox.git(
            &root,
            &[
                "config",
                "url./srv/mirror/.insteadOf",
                "https://GitHub.com/",
            ],
        );
        assert_eq!(
            repo.origin_url().unwrap().as_deref(),
            Some("/srv/mirror/owner/repo.git")
        );
        assert_eq!(repo.origin_location().unwrap(), expected);
    }

    #[test]
    fn remote_locations_list_every_remote_that_names_a_repository() {
        let sandbox = Sandbox::new();
        let root = sandbox.repo();
        let repo = sandboxed(&sandbox);
        sandbox.git(&root, &["init", "-q"]);
        assert!(repo.remote_locations().unwrap().is_empty());
        for (name, url) in [
            ("zeta", "git@gitlab.com:team/zeta.git"),
            ("upstream", "https://github.com/up/stream.git"),
            ("local", "/srv/mirror"),
            ("origin", "https://GitHub.com/me/fork.git"),
        ] {
            sandbox.git(&root, &["remote", "add", name, url]);
        }
        let found: Vec<(String, String, String)> = repo
            .remote_locations()
            .unwrap()
            .into_iter()
            .map(|remote| (remote.name, remote.host, remote.repo))
            .collect();
        let expect = |name: &str, host: &str, repo: &str| {
            (name.to_owned(), host.to_owned(), repo.to_owned())
        };
        assert_eq!(
            found,
            [
                expect("origin", "github.com", "me/fork"),
                expect("upstream", "github.com", "up/stream"),
                expect("zeta", "gitlab.com", "team/zeta"),
            ]
        );
    }

    #[test]
    fn current_branch_is_not_confused_by_a_tag_of_the_same_name() {
        let sandbox = Sandbox::new();
        let root = sandbox.repo();
        let repo = sandboxed(&sandbox);
        sandbox.git(&root, &["init", "-q", "-b", "topic"]);
        sandbox.git(&root, &["commit", "-q", "--allow-empty", "-m", "first"]);
        assert_eq!(repo.current_branch().unwrap().as_deref(), Some("topic"));
        sandbox.git(&root, &["tag", "topic"]);
        assert_eq!(repo.current_branch().unwrap().as_deref(), Some("topic"));
        sandbox.git(&root, &["checkout", "-q", "--detach"]);
        assert_eq!(repo.current_branch().unwrap(), None);
    }

    #[test]
    fn a_remembering_repo_does_not_keep_a_read_that_failed() {
        let sandbox = Sandbox::new();
        let root = sandbox.repo();
        let repo = sandboxed(&sandbox).remembering_refs();
        // Outside a repository git exits 128, which says nothing about the branch.
        assert_eq!(repo.current_branch().unwrap(), None);
        assert!(repo.head().is_err());
        sandbox.git(&root, &["init", "-q", "-b", "topic"]);
        sandbox.git(&root, &["commit", "-q", "--allow-empty", "-m", "first"]);
        assert_eq!(repo.current_branch().unwrap().as_deref(), Some("topic"));
        assert!(repo.head().is_ok());
    }

    #[test]
    fn the_default_branch_honours_init_default_branch_everywhere() {
        let sandbox = Sandbox::new();
        let root = sandbox.repo();
        let repo = sandboxed(&sandbox);
        sandbox.git(&root, &["init", "-q", "-b", "trunk"]);
        sandbox.git(&root, &["commit", "-q", "--allow-empty", "-m", "first"]);
        assert_eq!(repo.default_branch_ref().unwrap(), None);
        assert_eq!(repo.find_default_branch(None).unwrap(), None);
        sandbox.git(&root, &["config", "init.defaultBranch", "trunk"]);
        assert_eq!(
            repo.default_branch_ref().unwrap(),
            Some(("trunk".to_owned(), "refs/heads/trunk".to_owned()))
        );
        assert_eq!(
            repo.find_default_branch(None).unwrap().as_deref(),
            Some("refs/heads/trunk")
        );
        assert_eq!(
            repo.default_branch_names().unwrap(),
            ["main", "master", "trunk"]
        );
    }

    #[test]
    fn the_repository_layout_is_read_from_git_once_per_repo() {
        let sandbox = Sandbox::with_repo();
        let root = sandbox.repo();
        let repo = sandboxed(&sandbox);
        let common_dir = repo.common_dir().unwrap();
        assert_eq!(
            fs::canonicalize(&common_dir).unwrap(),
            fs::canonicalize(root.join(".git")).unwrap()
        );
        // With the repository gone, only the kept first answer can return.
        fs::rename(root.join(".git"), root.join("moved")).unwrap();
        assert_eq!(repo.common_dir().unwrap(), common_dir);
        assert!(sandboxed(&sandbox).common_dir().is_err());
    }

    #[test]
    fn each_repo_keeps_the_layout_of_its_own_root() {
        let sandbox = Sandbox::with_repo();
        let other = sandbox.path().join("other");
        fs::create_dir(&other).unwrap();
        sandbox.git(&other, &["init", "-q", "--bare"]);
        let first = sandboxed(&sandbox);
        let second = sandboxed_at(&sandbox, &other);
        for _ in 0..2 {
            let refusal = second.main_checkout_root().unwrap_err();
            assert!(refusal.to_string().contains("non-bare"), "{refusal}");
            assert_eq!(
                fs::canonicalize(first.common_dir().unwrap()).unwrap(),
                fs::canonicalize(sandbox.repo().join(".git")).unwrap()
            );
            assert_eq!(
                fs::canonicalize(second.common_dir().unwrap()).unwrap(),
                fs::canonicalize(&other).unwrap()
            );
        }
    }

    #[test]
    fn a_failed_layout_read_is_not_kept() {
        let sandbox = Sandbox::new();
        let root = sandbox.repo();
        let repo = sandboxed(&sandbox);
        assert!(repo.common_dir().is_err());
        sandbox.git(&root, &["init", "-q"]);
        assert_eq!(
            fs::canonicalize(repo.common_dir().unwrap()).unwrap(),
            fs::canonicalize(root.join(".git")).unwrap()
        );
    }

    /// A repo with `main` (c0-c2), `side` off c0 (d1, d2) and tag `v1` on c1. Also returns revs
    /// to ask about, including a blob and an absent object.
    fn history(sandbox: &Sandbox) -> (Repo, Vec<String>) {
        let root = sandbox.repo();
        let repo = sandboxed(sandbox);
        sandbox.git(&root, &["init", "-q", "-b", "main"]);
        let empty = |message: &str| {
            sandbox.git(&root, &["commit", "-q", "--allow-empty", "-m", message]);
            repo.git(&["rev-parse", "HEAD"]).unwrap()
        };
        let c0 = empty("c0");
        sandbox.git(&root, &["switch", "-q", "-c", "side"]);
        let d1 = empty("d1");
        let d2 = empty("d2");
        sandbox.git(&root, &["switch", "-q", "main"]);
        let c1 = empty("c1");
        sandbox.git(&root, &["tag", "-a", "-m", "release", "v1"]);
        let c2 = empty("c2");
        fs::write(root.join("blob.txt"), "blob\n").unwrap();
        let blob = repo.git(&["hash-object", "-w", "blob.txt"]).unwrap();
        let absent = "deadbeef".repeat(5);
        let revs = [
            c0,
            d1,
            d2,
            c1.clone(),
            c1,
            c2,
            "v1".into(),
            "main~1".into(),
            "HEAD".into(),
            blob,
            absent,
            String::new(),
        ];
        (repo, revs.into())
    }

    #[test]
    fn commit_ids_agree_with_object_exists_for_each_rev() {
        let sandbox = Sandbox::new();
        let (repo, revs) = history(&sandbox);
        let asked: Vec<&str> = revs.iter().map(String::as_str).collect();
        let ids = repo.commit_ids(&asked).unwrap();
        for rev in &asked {
            let exists =
                !rev.is_empty() && repo.object_exists(&format!("{rev}^{{commit}}")).unwrap();
            assert_eq!(ids.contains_key(rev), exists, "{rev:?}");
            if exists {
                assert_eq!(ids[rev], repo.commit(rev).unwrap(), "{rev}");
            }
        }
        assert!(
            ids.len() >= 8,
            "the commits, the tag and the relative names resolve"
        );
        assert!(repo.commit_ids(&[]).unwrap().is_empty());
    }

    #[test]
    fn ancestors_of_agrees_with_is_ancestor_for_each_head_and_candidate() {
        let sandbox = Sandbox::new();
        let (repo, revs) = history(&sandbox);
        let asked: Vec<&str> = revs.iter().map(String::as_str).collect();
        let absent = "deadbeef".repeat(5);
        for head in ["main", "side", revs[0].as_str(), "v1", absent.as_str()] {
            let batch = repo.ancestors_of(head, &asked).unwrap();
            for candidate in &asked {
                assert_eq!(
                    batch.contains(candidate),
                    repo.is_ancestor(candidate, head).unwrap(),
                    "{candidate:?} below {head}"
                );
            }
        }
        assert!(repo.ancestors_of("main", &[]).unwrap().is_empty());
    }

    #[test]
    fn independent_keeps_what_no_other_rev_descends_from() {
        let sandbox = Sandbox::new();
        let (repo, revs) = history(&sandbox);
        let asked: Vec<&str> = revs.iter().map(String::as_str).collect();
        let ids = repo.commit_ids(&asked).unwrap();
        let mut seen = Vec::new();
        let mut expected = Vec::new();
        for rev in &asked {
            let Some(id) = ids.get(rev) else { continue };
            if seen.contains(&id) {
                continue;
            }
            seen.push(id);
            let covered = asked.iter().any(|other| {
                ids.get(other).is_some_and(|other_id| other_id != id)
                    && repo.is_ancestor(rev, other).unwrap()
            });
            if !covered {
                expected.push(*rev);
            }
        }
        assert_eq!(repo.independent(&asked).unwrap(), expected);
        assert_eq!(expected.len(), 2, "the tips of main and side: {expected:?}");
        assert!(
            repo.independent(&["", &"deadbeef".repeat(5)])
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn parses_remote_urls() {
        let cases = [
            (
                "git@github.com:owner/repo.git",
                Some("github.com/owner/repo"),
            ),
            (
                "https://GitHub.com/owner/repo",
                Some("github.com/owner/repo"),
            ),
            (
                "ssh://git@gitlab.example.com:2222/group/sub/repo.git",
                Some("gitlab.example.com/group/sub/repo"),
            ),
            ("https://user:token@host.io/o/r.git/", Some("host.io/o/r")),
            ("/srv/git/repo.git", None),
            ("file:///srv/git/repo.git", None),
        ];
        for (url, expected) in cases {
            assert_eq!(remote_key(url).as_deref(), expected, "{url}");
        }
    }

    #[test]
    fn parses_worktree_listings_with_awkward_paths() {
        let listing = b"worktree /srv/main\0HEAD aaa\0branch refs/heads/main\0\0\
worktree /srv/new\nline\0HEAD bbb\0detached\0locked why\0prunable gone\0\0\
worktree /srv/bare.git\0bare\0\0";
        let found = parse_worktrees(listing);
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].branch.as_deref(), Some("main"));
        assert_eq!(found[0].head, "aaa");
        assert_eq!(found[1].path, std::path::Path::new("/srv/new\nline"));
        assert!(found[1].locked && found[1].prunable && found[1].branch.is_none());
        assert!(found[2].bare && !found[2].locked);
    }

    #[test]
    fn branch_name_strips_local_and_origin_prefixes() {
        assert_eq!(branch_name("refs/remotes/origin/main"), "main");
        assert_eq!(branch_name("refs/heads/a/b"), "a/b");
        assert_eq!(branch_name("v1"), "v1");
    }
}
