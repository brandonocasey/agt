//! Whether a branch's work landed in the default branch, and the evidence for it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::{Value, json};

use super::info;
use crate::core::clock;
use crate::core::cwd;
use crate::core::error::Result;
use crate::forge::landed::Source;
use crate::git::{Facts, Repo, Worktree, nul_fields};
use crate::store::model::ReviewState;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The tip is an ancestor of the default branch.
    Merged,
    /// A merged PR/MR holds the tip.
    SquashMerged,
    /// Each branch commit has a default-branch commit with the same author, subject and files.
    /// Ids may differ.
    Matched,
    Open,
    Closed,
    Diverged,
    Unknown,
    Unmerged,
}

impl Verdict {
    /// How strongly the verdict keeps a branch: lower keeps it more.
    fn rank(self) -> u8 {
        match self {
            Self::Merged | Self::SquashMerged | Self::Matched => 0,
            Self::Open => 1,
            Self::Unknown => 2,
            Self::Diverged => 3,
            Self::Closed => 4,
            Self::Unmerged => 5,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Merged => "merged",
            Self::SquashMerged => "squash-merged",
            Self::Matched => "matched",
            Self::Open => "open",
            Self::Closed => "closed",
            Self::Diverged => "diverged",
            Self::Unknown => "unknown",
            Self::Unmerged => "unmerged",
        }
    }

    /// Whether the work is safe to delete.
    pub fn landed(self) -> bool {
        matches!(self, Self::Merged | Self::SquashMerged | Self::Matched)
    }
}

pub struct Finding {
    pub verdict: Verdict,
    pub evidence: String,
    /// Fields that join the row of a kept branch: the closed PR/MR's `head`, `title` and
    /// `closed_at`, else null.
    pub details: Value,
}

fn finding(verdict: Verdict, evidence: impl Into<String>) -> Finding {
    Finding {
        verdict,
        evidence: evidence.into(),
        details: Value::Null,
    }
}

/// A worktree or branch with the verdict local ancestry gives it.
pub struct Local<'a> {
    pub branch: Option<String>,
    /// The linked worktree; `None` for a branch that has none.
    pub worktree: Option<&'a Worktree>,
    pub finding: Finding,
}

/// A repository's worktrees and default branch, and what must never be touched.
pub struct Scene {
    pub entries: Vec<Worktree>,
    /// The default branch's name and ref.
    pub name: String,
    pub reference: String,
    /// The worktrees holding the current directory or the one agt was started in.
    held: Vec<PathBuf>,
    /// The local branches and their tips as [`Scene::read_listed`] found them.
    heads: Vec<(String, String)>,
    /// Whether each branch tip in `heads` is in the default branch, once
    /// [`Scene::local_findings`] has asked git for all of them at once.
    ancestry: OnceLock<HashMap<String, bool>>,
}

impl Scene {
    /// `None` when the repository has no default branch.
    pub fn read(repo: &Repo) -> Result<Option<Self>> {
        Self::read_listed(repo, repo.worktrees()?)
    }

    /// [`Scene::read`] with the worktree list the caller already has.
    pub fn read_listed(repo: &Repo, entries: Vec<Worktree>) -> Result<Option<Self>> {
        let snapshot = repo.ref_snapshot()?;
        let Some((name, reference)) = repo.default_branch_ref_in(&snapshot)? else {
            return Ok(None);
        };
        let paths: Vec<PathBuf> = entries
            .iter()
            .filter_map(|entry| info::real(&entry.path).ok())
            .collect();
        let held = cwd::held()
            .iter()
            .filter_map(|dir| {
                paths
                    .iter()
                    .filter(|path| dir.starts_with(path))
                    .max_by_key(|path| path.components().count())
            })
            .cloned()
            .collect();
        Ok(Some(Self {
            entries,
            name,
            reference,
            held,
            heads: snapshot
                .branches()
                .map(|(name, tip)| (name.to_owned(), tip.to_owned()))
                .collect(),
            ancestry: OnceLock::new(),
        }))
    }

    pub fn main(&self) -> &Worktree {
        &self.entries[0]
    }

    /// Whether the worktree at `path` holds the current directory or the one agt started in.
    pub fn holds_cwd(&self, path: &Path) -> bool {
        info::real(path).is_ok_and(|real| self.held.contains(&real))
    }

    /// The default branch, `main`, `master` and `develop` by name, the main checkout's branch
    /// and the branch of the worktree that holds the current directory.
    pub fn protected(&self, branch: &str) -> bool {
        branch == self.name
            || ["main", "master", "develop"].contains(&branch)
            || self.main().branch.as_deref() == Some(branch)
            || self
                .entries
                .iter()
                .any(|entry| entry.branch.as_deref() == Some(branch) && self.holds_cwd(&entry.path))
    }

    /// Local branches and their tips, without the protected ones.
    pub fn branches(&self, repo: &Repo) -> Result<Vec<(String, String)>> {
        let listing = repo.git(&[
            "for-each-ref",
            "--format=%(refname)%09%(objectname)",
            "refs/heads",
        ])?;
        Ok(listing
            .lines()
            .filter_map(|line| {
                let (name, tip) = line.split_once('\t')?;
                Some((name.strip_prefix("refs/heads/")?.to_owned(), tip.to_owned()))
            })
            .filter(|(name, _)| !self.protected(name))
            .collect())
    }

    /// The linked worktree that has `branch` checked out.
    pub fn worktree_of(&self, branch: &str) -> Option<&Worktree> {
        self.entries
            .iter()
            .skip(1)
            .find(|entry| entry.branch.as_deref() == Some(branch))
    }

    /// Whether a commit is in the default branch.
    pub fn contains(&self, repo: &Repo, commit: &str) -> Result<bool> {
        if let Some(known) = self.ancestry.get().and_then(|known| known.get(commit)) {
            return Ok(*known);
        }
        repo.is_ancestor(commit, &self.reference)
    }

    /// Whether merging `tip` into the default branch changes nothing and each non-merge commit
    /// of `tip` has its own match there. A match has the same author, subject and files. A merge
    /// commit on the branch may hold edits no match repeats, so it rules this out. Returns the
    /// evidence.
    pub fn matched(&self, repo: &Repo, tip: &str) -> Result<Option<String>> {
        let base = repo.merge_base(tip, &self.reference)?;
        if !repo.merges(base.as_deref(), tip)?.is_empty() {
            return Ok(None);
        }
        let local = repo.facts(base.as_deref(), tip, &[])?;
        if local.is_empty() {
            return Ok(None);
        }
        let reader = Repo::at(repo.root()).read_only()?;
        let merged = reader.merge_tree(&self.reference, tip)?;
        let unchanged = merged.as_deref() == Some(reader.tree_of(&self.reference)?.as_str());
        // A conflict can still leave the default branch's own tree as the result.
        if !unchanged || !reader.merge_conflicts(&self.reference, tip)?.is_empty() {
            return Ok(None);
        }
        let authors: Vec<&str> = local.iter().map(|facts| facts.author.as_str()).collect();
        let mut pool: Vec<Option<Facts>> = repo
            .facts(base.as_deref(), &self.reference, &authors)?
            .into_iter()
            .map(Some)
            .collect();
        for facts in &local {
            let Some(slot) = pool.iter_mut().find(|slot| slot.as_ref() == Some(facts)) else {
                return Ok(None);
            };
            *slot = None;
        }
        let count = local.len();
        let each = if count == 1 {
            "its commit has".to_owned()
        } else {
            format!("each of its {count} commits has")
        };
        Ok(Some(format!(
            "{each} the same author, subject and files on {}, and merging it into {} changes nothing",
            self.name, self.name
        )))
    }

    /// The `Matched` verdict that replaces `found`, the verdict of [`Scene::judge`], when
    /// [`Scene::matched`] holds. An open PR/MR or a failed lookup keeps the branch; the lookup
    /// may hide an open PR.
    pub fn with_matches(&self, repo: &Repo, tip: &str, found: &Finding) -> Result<Option<Finding>> {
        if found.verdict.landed() || matches!(found.verdict, Verdict::Open | Verdict::Unknown) {
            return Ok(None);
        }
        Ok(self
            .matched(repo, tip)?
            .map(|evidence| finding(Verdict::Matched, evidence)))
    }

    /// The verdict for a detached HEAD at `head`, from local ancestry alone.
    pub fn detached(&self, repo: &Repo, head: &str) -> Result<Finding> {
        if self.contains(repo, head)? {
            return Ok(finding(
                Verdict::Merged,
                format!("detached HEAD is an ancestor of {}", self.name),
            ));
        }
        Ok(finding(
            Verdict::Unmerged,
            format!("detached HEAD is not an ancestor of {}", self.name),
        ))
    }

    /// What local ancestry alone says about every linked worktree and every branch without
    /// one, with no forge evidence: the worktrees in listing order, then the branches. A
    /// protected branch is left out, and so is a branch checked out in a worktree (its
    /// worktree is the subject).
    pub fn local_findings<'a>(&'a self, repo: &Repo) -> Result<Vec<Local<'a>>> {
        let mut found = Vec::new();
        let branches: Vec<_> = self
            .heads
            .iter()
            .filter(|(name, _)| !self.protected(name) && self.worktree_of(name).is_none())
            .collect();
        if self.entries.len() > 1 || !branches.is_empty() {
            self.learn_ancestry(repo)?;
        }
        for entry in self.entries.iter().skip(1) {
            let finding = match &entry.branch {
                None => self.detached(repo, &entry.head)?,
                Some(branch) if self.protected(branch) => continue,
                Some(branch) => self.judge(repo, &[], branch, &entry.head)?,
            };
            found.push(Local {
                branch: entry.branch.clone(),
                worktree: Some(entry),
                finding,
            });
        }
        for (branch, tip) in branches {
            let finding = self.judge(repo, &[], branch, tip)?;
            found.push(Local {
                branch: Some(branch.clone()),
                worktree: None,
                finding,
            });
        }
        Ok(found)
    }

    /// Asks git once which local branch tips are in the default branch, so [`Scene::contains`]
    /// answers for those commits without a call each. Any other commit is still asked about.
    fn learn_ancestry(&self, repo: &Repo) -> Result<()> {
        let merged = repo.merged_tips(&self.reference)?;
        let known = self
            .heads
            .iter()
            .map(|(_, tip)| (tip.clone(), merged.contains(tip)))
            .collect();
        let _ = self.ancestry.set(known);
        Ok(())
    }

    /// The verdict for `branch` at `tip`: local ancestry first, then the PRs/MRs for the branch
    /// on each of `sources`. A merged PR/MR on any source lands the branch; otherwise the
    /// strongest evidence wins (open, then unknown, diverged, closed, unmerged).
    pub fn judge(
        &self,
        repo: &Repo,
        sources: &[Source],
        branch: &str,
        tip: &str,
    ) -> Result<Finding> {
        if self.contains(repo, tip)? {
            return Ok(finding(
                Verdict::Merged,
                format!("tip is an ancestor of {}", self.name),
            ));
        }
        let mut best: Option<Finding> = None;
        for source in sources {
            let found = self.judge_source(repo, source, branch, tip)?;
            if found.verdict.landed() {
                return Ok(found);
            }
            if best
                .as_ref()
                .is_none_or(|kept| found.verdict.rank() < kept.verdict.rank())
            {
                best = Some(found);
            }
        }
        Ok(best.unwrap_or_else(|| {
            finding(
                Verdict::Unmerged,
                format!(
                    "not an ancestor of {}; no forge evidence checked",
                    self.name
                ),
            )
        }))
    }

    /// The verdict from the PRs/MRs of `branch` on one source, for a tip that is not an ancestor.
    fn judge_source(
        &self,
        repo: &Repo,
        origin: &Source,
        branch: &str,
        tip: &str,
    ) -> Result<Finding> {
        let pulls = match origin.pulls(branch) {
            Ok(pulls) => pulls,
            Err(error) => return Ok(finding(Verdict::Unknown, format!("forge lookup: {error}"))),
        };
        let counted: Vec<_> = pulls.iter().filter(|pull| origin.counts(pull)).collect();
        if let Some(open) = counted
            .iter()
            .find(|pull| pull.state == Some(ReviewState::Open))
        {
            return Ok(finding(
                Verdict::Open,
                format!("open PR #{} {}", open.number, open.url),
            ));
        }
        let mut merged: Vec<_> = pulls
            .iter()
            .filter(|pull| pull.state == Some(ReviewState::Merged))
            .collect();
        merged.sort_by_key(|pull| std::cmp::Reverse(pull.number));
        let (mut unknown, mut diverged, mut foreign) = (None, None, None);
        for pull in merged {
            if pull.base != self.name || pull.head_branch != branch || pull.head_sha.is_empty() {
                continue;
            }
            if !pull.same_repo {
                foreign.get_or_insert(pull.number);
                continue;
            }
            if let Err(why) = self.fetch_head(repo, origin, pull.number, &pull.head_sha) {
                unknown.get_or_insert(format!("PR #{}: {why}", pull.number));
                continue;
            }
            if tip == pull.head_sha || repo.is_ancestor(tip, &pull.head_sha)? {
                return Ok(finding(
                    Verdict::SquashMerged,
                    format!(
                        "merged PR #{} into {}, head {}: {}",
                        pull.number, self.name, pull.head_sha, pull.url
                    ),
                ));
            }
            diverged.get_or_insert(pull.number);
        }
        if let Some(why) = unknown {
            return Ok(finding(Verdict::Unknown, why));
        }
        if let Some(number) = diverged {
            return Ok(finding(
                Verdict::Diverged,
                format!("diverged from merged PR #{number}"),
            ));
        }
        if let Some(unknown) = pulls.iter().find(|pull| pull.state.is_none()) {
            return Ok(finding(
                Verdict::Unknown,
                format!("PR #{} is in a state agt does not know", unknown.number),
            ));
        }
        if let Some(closed) = counted
            .iter()
            .find(|pull| pull.state == Some(ReviewState::Closed))
        {
            let mut found = finding(
                Verdict::Closed,
                format!(
                    "PR #{} was closed without merging: {}",
                    closed.number, closed.url
                ),
            );
            found.details = json!({
                "head": closed.head_sha,
                "title": closed.title,
                "closed_at": closed.closed_at,
            });
            return Ok(found);
        }
        let note = match foreign {
            Some(number) => format!("only the cross-repository PR #{number} merged"),
            None => "no merged PR".to_owned(),
        };
        Ok(finding(
            Verdict::Unmerged,
            format!("not an ancestor of {}; {note}", self.name),
        ))
    }

    /// Makes sure the head commit of a merged PR/MR is in the repository, fetching its ref from
    /// origin when it is not.
    fn fetch_head(
        &self,
        repo: &Repo,
        origin: &Source,
        number: u64,
        sha: &str,
    ) -> std::result::Result<(), String> {
        let spec = format!("{sha}^{{commit}}");
        if repo.object_exists(&spec).map_err(|e| e.to_string())? {
            return Ok(());
        }
        let Some(remote) = &origin.remote else {
            return Err(format!(
                "{}/{} has no git remote to fetch the head of PR #{number} from",
                origin.host, origin.repo
            ));
        };
        let reference = origin.head_ref(number);
        let fetched = repo
            .fetch_commit(remote, &reference)
            .map_err(|error| error.to_string())?;
        if fetched == sha {
            Ok(())
        } else {
            Err(format!("{reference} is at {fetched}, not the head {sha}"))
        }
    }
}

/// How long a worktree must sit untouched before cleanup removes it.
const QUIET_SECS: i64 = 3 * clock::SECS_PER_DAY;

/// Whether anything in the worktree changed in the last 3 days before `now`: its HEAD commit,
/// its git dir's HEAD, index or HEAD log, or a tracked or untracked non-ignored file.
pub fn recent(path: &Path, now: i64) -> Result<bool> {
    let repo = Repo::at(path);
    let since = |secs: i64| now - secs < QUIET_SECS;
    let committed = repo.git(&["log", "-1", "--format=%ct", "HEAD"])?;
    if committed.parse().is_ok_and(since) {
        return Ok(true);
    }
    let touched = |file: &Path| {
        std::fs::symlink_metadata(file)
            .ok()
            .and_then(|meta| clock::mtime_secs(&meta))
            .is_some_and(since)
    };
    let git_dir = repo.git_dir()?;
    if ["HEAD", "index", "logs/HEAD"]
        .iter()
        .any(|name| touched(&git_dir.join(name)))
    {
        return Ok(true);
    }
    let listing = repo.checked(
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
        None,
        &[],
    )?;
    Ok(
        nul_fields(&listing)
            .any(|name| touched(&path.join(String::from_utf8_lossy(name).as_ref()))),
    )
}
