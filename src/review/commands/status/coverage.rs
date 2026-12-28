//! Which commits and heads earlier passes of the repository's targets reviewed.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::core::error::Result;
use crate::git::{CommitInfo, LogEntry, Repo};
use crate::review::commands::walked_patch_ids;
use crate::store::model::{CommitPatch, Pass, PassKind, Run, Target};

/// Where a commit's mark came from: a pass of a run, or (no pass) a run's repair.
#[derive(Clone, Copy)]
pub(super) struct Origin<'a> {
    pub(super) target: &'a str,
    pub(super) run: &'a str,
    pub(super) pass: Option<&'a Pass>,
}

/// What reviewed commits are keyed by, each with the passes (or repairs) that recorded it.
#[derive(Default)]
pub(super) struct Reviewed<'a> {
    patch_ids: HashMap<String, Vec<Origin<'a>>>,
    trees: HashMap<String, Vec<Origin<'a>>>,
    shas: HashMap<String, Vec<Origin<'a>>>,
    cover_patch_ids: HashMap<String, Vec<Origin<'a>>>,
    cover_shas: HashMap<String, Vec<Origin<'a>>>,
}

impl<'a> Reviewed<'a> {
    /// Records what an ended `pass` reviewed; its tree only for the target's own whole-branch
    /// passes, since a tree match alone may sit on another base, and a partial pass's tree says
    /// nothing about a squash or reorder of the commits around its delta.
    pub(super) fn add_pass(&mut self, origin: Origin<'a>, with_tree: bool) {
        let Some(pass) = origin.pass else {
            return;
        };
        for id in walked_patch_ids(pass) {
            self.patch_ids.entry(id.clone()).or_default().push(origin);
        }
        if with_tree {
            self.trees
                .entry(pass.tree.clone())
                .or_default()
                .push(origin);
        }
        if !pass.dirty {
            self.shas.entry(pass.head.clone()).or_default().push(origin);
        }
        for commit in &pass.commits {
            self.shas
                .entry(commit.sha.clone())
                .or_default()
                .push(origin);
        }
        for commit in &pass.covered {
            self.cover_shas
                .entry(commit.sha.clone())
                .or_default()
                .push(origin);
            if let Some(id) = &commit.patch_id {
                self.cover_patch_ids
                    .entry(id.clone())
                    .or_default()
                    .push(origin);
            }
        }
    }

    pub(super) fn add_repair(&mut self, origin: Origin<'a>, commit: &CommitPatch) {
        self.shas
            .entry(commit.sha.clone())
            .or_default()
            .push(origin);
        if let Some(id) = &commit.patch_id {
            self.patch_ids.entry(id.clone()).or_default().push(origin);
        }
    }

    /// The origins that mark `commit`, one per pass or run, by the strongest key.
    fn marks(&self, commit: &CommitInfo, via: Option<&'static str>) -> Vec<Mark<'a>> {
        let cover_patch_ids = commit
            .patch_id
            .as_ref()
            .and_then(|id| self.cover_patch_ids.get(id));
        let keys = [
            ("sha", self.shas.get(&commit.sha)),
            (
                "patch-id",
                commit
                    .patch_id
                    .as_ref()
                    .and_then(|id| self.patch_ids.get(id)),
            ),
            ("cover", self.cover_shas.get(&commit.sha)),
            ("cover", cover_patch_ids),
            ("tree", self.trees.get(&commit.tree)),
        ];
        let mut marks: Vec<Mark<'a>> = Vec::new();
        for (key, origins) in keys {
            for origin in origins.into_iter().flatten() {
                let seen = marks.iter().any(|mark| {
                    mark.origin.run == origin.run
                        && mark.origin.pass.map(|pass| &pass.id) == origin.pass.map(|pass| &pass.id)
                });
                if !seen {
                    marks.push(Mark {
                        via: via.unwrap_or(key),
                        origin: *origin,
                    });
                }
            }
        }
        marks
    }
}

/// One reason a commit counts as reviewed.
pub(super) struct Mark<'a> {
    pub(super) via: &'static str,
    pub(super) origin: Origin<'a>,
}

/// A commit's marks and the kind they are: reviewed by a pass (`"pass"`) or only fixed after
/// its run's last pass (`"repair"`).
pub(super) fn commit_marks<'a>(
    commit: &CommitInfo,
    reviewed: &Reviewed<'a>,
    repaired: &Reviewed<'a>,
) -> (Option<&'static str>, Vec<Mark<'a>>) {
    let passes = reviewed.marks(commit, None);
    if !passes.is_empty() {
        return (Some("pass"), passes);
    }
    let repairs = repaired.marks(commit, Some("repair"));
    if repairs.is_empty() {
        (None, repairs)
    } else {
        (Some("repair"), repairs)
    }
}

impl Mark<'_> {
    pub(super) fn json(&self) -> Value {
        json!({
            "target": self.origin.target,
            "run": self.origin.run,
            "pass": self.origin.pass.map(|pass| &pass.id),
            "kind": self.origin.pass.map(|pass| pass.kind),
            "pass_commits": self.origin.pass.map(|pass| pass.commits.len()),
            "via": self.via,
        })
    }
}

/// A pass covering a head, with its target and run.
#[derive(Clone)]
pub(super) struct Covered<'a> {
    pub(super) target: &'a str,
    pub(super) run: &'a str,
    pub(super) pass: &'a Pass,
    pub(super) matched: Vec<&'static str>,
}

/// A run holding ended passes of one review, with those passes.
pub(super) struct EndedRun<'a> {
    pub(super) target: &'a Target,
    pub(super) run: &'a Run,
    pub(super) passes: Vec<&'a Pass>,
}

/// Runs of `targets` with an ended pass of `review`, where every count of it starts.
pub(super) fn ended_runs<'a>(targets: &[&'a Target], review: &str) -> Vec<EndedRun<'a>> {
    targets
        .iter()
        .flat_map(|target| target.runs.iter().map(move |run| (*target, run)))
        .filter_map(|(target, run)| {
            let passes: Vec<&Pass> = run
                .passes
                .iter()
                .filter(|pass| pass.ended_at.is_some() && pass.is_review(review))
                .collect();
            (!passes.is_empty()).then_some(EndedRun {
                target,
                run,
                passes,
            })
        })
        .collect()
}

/// Passes of `runs` whose reviewed state matches `tree`, the range patch-id, or the head's
/// patch-id.
pub(super) fn coverage<'a>(
    runs: &[EndedRun<'a>],
    tree: &str,
    range_patch_id: Option<&str>,
    head_patch_id: Option<&str>,
) -> Vec<Covered<'a>> {
    let mut covered = Vec::new();
    for ended in runs {
        // A partial pass reviewed only its delta, so it covers commits, never the whole head.
        for pass in ended.passes.iter().copied().filter(|pass| !pass.partial) {
            let mut matched = Vec::new();
            if pass.tree == tree {
                matched.push("tree");
            }
            if range_patch_id.is_some() && pass.range_patch_id.as_deref() == range_patch_id {
                matched.push("range-patch-id");
            }
            // Only a one-commit head may match by its own patch-id; other heads pass no id.
            // Such a match covers the pass's whole range only.
            // A matching last commit says nothing about rewritten earlier ones.
            if let Some(id) = head_patch_id
                && pass.range_patch_id.as_deref() == Some(id)
            {
                matched.push("head-patch-id");
            }
            if !matched.is_empty() {
                covered.push(Covered {
                    target: &ended.target.key,
                    run: &ended.run.id,
                    pass,
                    matched,
                });
            }
        }
    }
    covered
}

/// A merge is reviewed once an ended pass in `runs` covers it. `base` is where the history
/// holding `merges` starts.
pub(super) fn merge_origins<'a, 'h>(
    repo: &Repo,
    merges: &[&'h LogEntry],
    base: Option<&str>,
    runs: &[EndedRun<'a>],
) -> Result<HashMap<&'h str, Vec<Origin<'a>>>> {
    let mut found: HashMap<&'h str, Vec<Origin<'a>>> = HashMap::new();
    if merges.is_empty() {
        return Ok(found);
    }
    let mut revs: Vec<&str> = Vec::new();
    for pass in runs.iter().flat_map(|ended| &ended.passes) {
        revs.push(&pass.head);
        revs.extend(pass.base.as_deref());
    }
    let known = repo.commit_ids(&revs)?;
    let ends: HashSet<&str> = known.values().map(String::as_str).collect();
    let shas: Vec<&'h str> = merges.iter().map(|merge| merge.sha.as_str()).collect();
    for (sha, tips) in repo.tips_reaching(&shas, &ends, base)? {
        for ended in runs {
            let holds = |pass: &&Pass| in_range(pass, &known, &tips);
            for pass in ended.passes.iter().copied().filter(holds) {
                found.entry(sha).or_default().push(Origin {
                    target: &ended.target.key,
                    run: &ended.run.id,
                    pass: Some(pass),
                });
            }
        }
    }
    Ok(found)
}

/// Whether the `base..head` range of `pass` holds a merge, given the `tips` that reach it.
/// A pass with an end that is not `known` holds none.
fn in_range(pass: &Pass, known: &HashMap<&str, String>, tips: &HashSet<String>) -> bool {
    let reaches = |rev: &str| known.get(rev).map(|id| tips.contains(id));
    let base_reaches = pass.base.as_deref().map_or(Some(false), reaches);
    // Ancestors of a reviewed head, tree matches and repairs do not count.
    reaches(&pass.head) == Some(true) && base_reaches == Some(false)
}

/// The changed merges no pass holds: they bring in code nobody reviewed.
pub(super) fn unreviewed_merges<'h>(
    merges: &[&'h LogEntry],
    origins: &HashMap<&str, Vec<Origin>>,
) -> HashSet<&'h str> {
    merges
        .iter()
        .map(|merge| merge.sha.as_str())
        .filter(|sha| !origins.contains_key(sha))
        .collect()
}

pub(super) fn coverage_json(covered: &[Covered]) -> Value {
    covered
        .iter()
        .map(|covered| {
            json!({
                "target": covered.target,
                "run": covered.run,
                "pass": covered.pass.id,
                "kind": covered.pass.kind,
                "major_found": covered.pass.major_found,
                "match": covered.matched,
            })
        })
        .collect()
}

/// Full reviews plus clean fix checks; parallel reviewers in one pass count once.
pub(super) fn count(covered: &[Covered]) -> usize {
    covered
        .iter()
        .filter(|covered| {
            let pass = covered.pass;
            pass.kind == PassKind::Full || (pass.kind == PassKind::FixCheck && !pass.major_found)
        })
        .count()
}
