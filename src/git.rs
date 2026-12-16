use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{Mutex, OnceLock};

pub mod base;
mod exec;
pub mod fast_forward;
mod history;
mod refs;
mod remotes;
mod scratch;
#[cfg(test)]
mod tests;
pub(crate) mod worktrees;

pub use refs::{branch_name, local_branch_name};
use remotes::remote_key;
pub use remotes::{RemoteLocation, symref_default_branch};

use crate::core::cwd;
use crate::core::error::{Error, Result, ctx, fail};

/// Git's English messages for `rev-parse --show-toplevel` outside a repository or in a bare one.
const NO_WORK_TREE: [&str; 2] = [
    "not a git repository",
    "this operation must be run in a work tree",
];

/// What `git rev-parse` tells about where a repository keeps its files, read in one call.
struct Paths {
    common_dir: String,
    bare: bool,
    objects: String,
    index: String,
}

/// The `rev-parse` arguments that print a [`Paths`], one line each.
const PATH_ARGS: [&str; 7] = [
    "--path-format=absolute",
    "--git-common-dir",
    "--is-bare-repository",
    "--git-path",
    "objects",
    "--git-path",
    "index",
];

impl Paths {
    fn parse(lines: &[&str]) -> Result<Self> {
        let [common_dir, bare, objects, index] = lines else {
            return fail(format!("git rev-parse printed {}", lines.join("\n")));
        };
        Ok(Self {
            common_dir: (*common_dir).to_owned(),
            bare: *bare == "true",
            objects: (*objects).to_owned(),
            index: (*index).to_owned(),
        })
    }
}

pub struct CommitInfo {
    pub sha: String,
    pub tree: String,
    pub subject: String,
    pub patch_id: Option<String>,
}

/// A commit's author email, subject and sorted changed paths, not its id. A rebase or a squash
/// merge gives a commit a new id but keeps these.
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
#[derive(Clone)]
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
    // Nothing in one agt process moves these paths. Each `Repo` reads them from git once, on
    // first use. A failed read is not kept.
    paths: OnceLock<Paths>,
    // The worktree list as [`Repo::worktrees_once`] first read it, or the message of its failure.
    listing: OnceLock<std::result::Result<Vec<Worktree>, String>>,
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
            paths: OnceLock::new(),
            listing: OnceLock::new(),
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
        let top = Self::located(Self::at(".").show_toplevel_and_paths()?)?.ok_or_else(|| {
            // The first held directory is the one searched: where `-C` moved to, else the start.
            let dir = cwd::held()
                .into_iter()
                .next()
                .unwrap_or_else(|| PathBuf::from("."));
            Error(format!(
                "{} is not inside a git work tree; run agt in a repository or pass -C <repository>",
                dir.display()
            ))
        })?;
        Ok(top)
    }

    /// Like [`Repo::discover`], but `None` outside any work tree or when git cannot run.
    /// A repository git rejects, such as an unparsable config, returns git's own error.
    pub fn try_discover() -> Result<Option<Self>> {
        let Ok(output) = Self::at(".").show_toplevel_and_paths() else {
            return Ok(None);
        };
        Self::located(output)
    }

    /// The work tree root that contains this directory, or `None` outside any work tree.
    /// Other failures return an error with git's own text.
    pub fn find_toplevel(&self) -> Result<Option<PathBuf>> {
        Self::toplevel_from(self.show_toplevel()?)
    }

    fn show_toplevel(&self) -> Result<Output> {
        // Git exits 128 for both messages, so the text decides; LC_ALL=C keeps it English.
        self.exec(
            &["rev-parse", "--show-toplevel"],
            None,
            &[("LC_ALL", Path::new("C"))],
        )
    }

    /// Like [`Repo::show_toplevel`], and prints the [`PATH_ARGS`] lines after the work tree root.
    fn show_toplevel_and_paths(&self) -> Result<Output> {
        let mut args = vec!["rev-parse", "--show-toplevel"];
        args.extend(PATH_ARGS);
        self.exec(&args, None, &[("LC_ALL", Path::new("C"))])
    }

    /// The repository of a `show_toplevel_and_paths` answer, already knowing its paths; `None`
    /// outside a work tree.
    fn located(output: Output) -> Result<Option<Self>> {
        if !output.status.success() {
            return Self::toplevel_from(output).map(|_| None);
        }
        let printed = text(output.stdout)?;
        let lines: Vec<&str> = printed.lines().collect();
        let Some((top, rest)) = lines.split_first() else {
            return fail("git rev-parse printed nothing");
        };
        let repo = Self::at(*top);
        let _ = repo.paths.set(Paths::parse(rest)?);
        Ok(Some(repo))
    }

    fn toplevel_from(output: Output) -> Result<Option<PathBuf>> {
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
        let objects = self.paths()?.objects.clone();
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

    pub fn user_name(&self) -> Result<Option<String>> {
        self.git_opt(&["config", "user.name"])
    }

    /// The absolute git common dir, which names a `local/` repository.
    pub fn common_dir(&self) -> Result<String> {
        Ok(self.paths()?.common_dir.clone())
    }

    fn is_bare(&self) -> Result<bool> {
        Ok(self.paths()?.bare)
    }

    fn paths(&self) -> Result<&Paths> {
        if let Some(paths) = self.paths.get() {
            return Ok(paths);
        }
        let mut args = vec!["rev-parse"];
        args.extend(PATH_ARGS);
        let printed = self.git(&args)?;
        let lines: Vec<&str> = printed.lines().collect();
        let paths = Paths::parse(&lines)?;
        Ok(self.paths.get_or_init(|| paths))
    }

    /// Every worktree of the repository; the first is the main checkout.
    pub fn worktrees(&self) -> Result<Vec<Worktree>> {
        Ok(parse_worktrees(&self.checked(
            &["worktree", "list", "--porcelain", "-z"],
            None,
            &[],
        )?))
    }

    /// [`Self::worktrees`] as this `Repo` first read it, failure included, so one process reads
    /// the list once. Callers MUST NOT use it where an earlier `git worktree add`, `remove` or
    /// `move` by this process could have changed the list.
    pub fn worktrees_once(&self) -> Result<Vec<Worktree>> {
        self.listing
            .get_or_init(|| self.worktrees().map_err(|error| error.0))
            .clone()
            .map_err(Error)
    }

    pub fn main_checkout_root(&self) -> Result<PathBuf> {
        if let Some(root) = self.main_checkout.get() {
            return Ok(root.clone());
        }
        if self.is_bare()? {
            return fail("repository-local state requires a non-bare main checkout");
        }
        let first = self
            .worktrees_once()?
            .into_iter()
            .next()
            .ok_or_else(|| Error("git did not report its main checkout".into()))?;
        let root = fs::canonicalize(first.path).map_err(ctx("main checkout is unavailable"))?;
        // Bare is judged at the main root. From a linked worktree, `rev-parse --is-bare-repository`
        // says `false` even when the main root is bare. The main entry of the worktree list tells
        // instead. From the main checkout, `self.is_bare()` above already did.
        let is_main =
            self.env.is_empty() && fs::canonicalize(&self.root).is_ok_and(|own| own == root);
        if !is_main && (first.bare || !self.owns_main_checkout(&root)?) {
            return fail("main checkout does not belong to this repository");
        }
        let _ = self.main_checkout.set(root.clone());
        Ok(root)
    }

    /// Whether the main checkout at `root` has this one's common dir. A `.git` directory answers
    /// that without asking git; otherwise git is asked from `root`.
    fn owns_main_checkout(&self, root: &Path) -> Result<bool> {
        let git_dir = root.join(".git");
        let main_common = if git_dir.is_dir() {
            git_dir
        } else {
            PathBuf::from(Self::at(root).common_dir()?)
        };
        Ok(
            fs::canonicalize(main_common).map_err(ctx("resolve main git directory"))?
                == fs::canonicalize(self.common_dir()?).map_err(ctx("resolve git directory"))?,
        )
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

/// The revision range `from..to`, or all of `to` when `from` is `None`.
fn range(from: Option<&str>, to: &str) -> String {
    match from {
        Some(from) => format!("{from}..{to}"),
        None => to.to_owned(),
    }
}

pub fn text(bytes: Vec<u8>) -> Result<String> {
    let text = String::from_utf8(bytes).map_err(ctx("git printed invalid UTF-8"))?;
    Ok(text.trim_end_matches('\n').to_owned())
}
