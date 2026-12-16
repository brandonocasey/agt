use std::collections::{HashMap, HashSet};

use super::{Repo, range, text};
use crate::core::error::{Error, Result, fail};

fn verify_args(spec: &str) -> [&str; 5] {
    ["rev-parse", "--verify", "--quiet", "--end-of-options", spec]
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

impl Repo {
    pub fn succeeds(&self, args: &[&str]) -> Result<bool> {
        Ok(self.exec(args, None, &[])?.status.success())
    }

    pub fn head(&self) -> Result<String> {
        self.remember_head()?;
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
        self.remember_head()?;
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

    /// Every local branch and `origin` ref, with one git call.
    pub fn ref_snapshot(&self) -> Result<RefSnapshot> {
        let listing = self.git(&[
            "for-each-ref",
            "--format=%(refname)%09%(objectname)%09%(objecttype)%09%(symref)",
            "refs/heads",
            "refs/remotes/origin",
        ])?;
        let refs = listing
            .lines()
            .filter_map(|line| {
                let mut fields = line.split('\t');
                Some(SnapshotRef {
                    name: fields.next()?.to_owned(),
                    tip: fields.next()?.to_owned(),
                    commit: fields.next()? == "commit",
                    symref: fields.next().unwrap_or_default().to_owned(),
                })
            })
            .collect();
        Ok(RefSnapshot { refs })
    }

    /// [`Self::default_branch_ref`], answered from `snapshot` where it can be: `origin/HEAD`
    /// and the branches are in it, and `init.defaultBranch` is read only when `main` and
    /// `master` are missing. A ref the snapshot cannot vouch for as a commit, or a configured
    /// name git might read as more than a branch name, goes to the per-ref reads.
    pub fn default_branch_ref_in(
        &self,
        snapshot: &RefSnapshot,
    ) -> Result<Option<(String, String)>> {
        let from_origin = snapshot
            .find("refs/remotes/origin/HEAD")
            .and_then(|head| head.symref.strip_prefix("refs/remotes/origin/"))
            .filter(|name| !name.is_empty());
        let mut names: Vec<String> = from_origin.map(str::to_owned).into_iter().collect();
        names.extend(["main".to_owned(), "master".to_owned()]);
        for configured in [false, true] {
            for name in &names {
                for reference in [
                    format!("refs/heads/{name}"),
                    format!("refs/remotes/origin/{name}"),
                ] {
                    match snapshot.find(&reference) {
                        Some(found) if found.commit => {
                            return Ok(Some((name.clone(), reference)));
                        }
                        Some(_) => return self.default_branch_ref(),
                        None => {}
                    }
                }
            }
            if configured {
                break;
            }
            match self.ref_fact(&["config", "init.defaultBranch"])? {
                Some(name)
                    if name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "._/-".contains(c)) =>
                {
                    names = vec![name];
                }
                Some(_) => return self.default_branch_ref(),
                None => break,
            }
        }
        Ok(None)
    }

    /// The tips of the local branches `reference` contains, as commit ids.
    pub fn merged_tips(&self, reference: &str) -> Result<HashSet<String>> {
        let merged = format!("--merged={reference}");
        let listing = self.git(&[
            "for-each-ref",
            "--format=%(objectname)",
            &merged,
            "refs/heads",
        ])?;
        Ok(listing.lines().map(str::to_owned).collect())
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
}

/// One ref of a [`RefSnapshot`].
struct SnapshotRef {
    name: String,
    tip: String,
    /// Whether the ref points at a commit, not a tag or another object.
    commit: bool,
    /// The ref it is a symbolic ref to; empty otherwise.
    symref: String,
}

/// The local branches and `origin` refs as [`Repo::ref_snapshot`] read them.
pub struct RefSnapshot {
    refs: Vec<SnapshotRef>,
}

impl RefSnapshot {
    fn find(&self, name: &str) -> Option<&SnapshotRef> {
        self.refs.iter().find(|found| found.name == name)
    }

    /// The local branches as (name, tip).
    pub fn branches(&self) -> impl Iterator<Item = (&str, &str)> {
        self.refs.iter().filter_map(|found| {
            let name = found.name.strip_prefix("refs/heads/")?;
            Some((name, found.tip.as_str()))
        })
    }
}
