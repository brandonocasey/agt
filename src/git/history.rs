use std::collections::{HashMap, HashSet};
use std::process::Output;

use super::{CommitInfo, Facts, LogEntry, Repo, range, text};
use crate::core::error::{Result, fail};

// Fixed diff options so patch-ids and anchors do not depend on user diff config.
pub(super) const DIFF_FLAGS: [&str; 5] = [
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

impl Repo {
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
        let listing = self.checked(
            &[
                "log",
                "--no-walk=unsorted",
                "--stdin",
                "--format=%H%x00%an%x00%s",
            ],
            Some(input),
            &[],
        )?;
        // One commit in another encoding must not hide the others.
        for line in String::from_utf8_lossy(&listing).lines() {
            let mut parts = line.splitn(3, '\0');
            if let (Some(sha), Some(author), Some(subject)) =
                (parts.next(), parts.next(), parts.next())
            {
                found.insert(sha.to_owned(), (author.to_owned(), subject.to_owned()));
            }
        }
        Ok(found)
    }

    /// The subject of each of `commits` that names a commit, keyed by the name given.
    pub fn subjects_by_commit<'a>(&self, commits: &[&'a str]) -> Result<HashMap<&'a str, String>> {
        let ids = self.commit_ids(commits)?;
        let shas: Vec<&str> = ids.values().map(String::as_str).collect();
        let authored = self.authored(&shas)?;
        Ok(ids
            .iter()
            .filter_map(|(name, id)| Some((*name, authored.get(id)?.1.clone())))
            .collect())
    }

    /// For each of `merges`, the commits of `tips` that reach it, from one git process. `base`
    /// MUST reach none of `merges`: the walk leaves out every commit it reaches.
    pub fn tips_reaching<'a>(
        &self,
        merges: &[&'a str],
        tips: &HashSet<&str>,
        base: Option<&str>,
    ) -> Result<HashMap<&'a str, HashSet<String>>> {
        // Without a revision `rev-list` prints its usage and fails.
        if tips.is_empty() {
            return Ok(HashMap::new());
        }
        let mut input: String = tips.iter().map(|tip| format!("{tip}\n")).collect();
        if let Some(base) = base {
            input.push_str(&format!("^{base}\n"));
        }
        let args = ["rev-list", "--parents", "--stdin"];
        let listing = text(self.checked(&args, Some(input.into_bytes()), &[])?)?;
        let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
        for line in listing.lines() {
            let mut commits = line.split(' ');
            let commit = commits.next().unwrap_or_default();
            for parent in commits {
                children.entry(parent).or_default().push(commit);
            }
        }
        let reaching = |merge: &'a str| {
            let mut found = HashSet::from([merge]);
            let mut pending = vec![merge];
            while let Some(commit) = pending.pop() {
                for child in children.get(commit).into_iter().flatten().copied() {
                    if found.insert(child) {
                        pending.push(child);
                    }
                }
            }
            found
                .into_iter()
                .filter(|commit| tips.contains(commit))
                .map(str::to_owned)
                .collect()
        };
        Ok(merges
            .iter()
            .map(|merge| (*merge, reaching(merge)))
            .collect())
    }

    /// The facts of each non-merge commit in `from..to`, oldest first. With `authors`, only
    /// those by these author emails.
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

    /// Short id and subject of up to `limit` commits of `range`, newest first.
    pub fn subjects(&self, range: &str, limit: usize) -> Result<Vec<String>> {
        let limit = format!("--max-count={limit}");
        let log = self.checked(
            &[
                "log",
                "--format=%h %s",
                "--abbrev=12",
                "--encoding=UTF-8",
                &limit,
                "--end-of-options",
                range,
            ],
            None,
            &[],
        )?;
        Ok(String::from_utf8_lossy(&log)
            .lines()
            .map(str::to_owned)
            .collect())
    }

    /// Patch-id of the whole change from `from` (empty tree when `None`) to a commit or tree.
    pub fn range_patch_id(&self, from: Option<&str>, to: &str) -> Result<Option<String>> {
        let from = match from {
            Some(from) => from.to_owned(),
            None => self.empty_tree()?,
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
}
