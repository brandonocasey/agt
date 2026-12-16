mod coverage;

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::core::error::Result;
use crate::git::{CommitInfo, LogEntry, Repo};
use crate::store::model::{CommitPatch, ImportedRecord, PassKind, Target, TargetKind};

use self::coverage::{
    Covered, Mark, Origin, Reviewed, commit_marks, count, coverage, coverage_json, merge_origins,
    unreviewed_merges,
};
use super::view::{Locator, ThreadViews, run_views, thread_views};
use super::{Ctx, Scope};

/// Passes covering `head` itself; a changed merge the caller found unreviewed voids them all.
fn head_coverage<'a>(
    repo: &Repo,
    targets: &Targets<'a>,
    base: Option<&str>,
    head: &str,
    head_tree: &str,
    commits: &[CommitInfo],
) -> Result<Vec<Covered<'a>>> {
    let head_patch_id = match commits {
        [only] if only.sha == head => only.patch_id.clone(),
        _ => None,
    };
    let range_patch_id = repo.range_patch_id(base, head)?;
    Ok(targets.covered_at(
        head_tree,
        range_patch_id.as_deref(),
        head_patch_id.as_deref(),
    ))
}

/// The reviews of run `run` covering `head`, counted the way `status` counts
/// `reviews_at_head`.
pub(super) fn run_reviews_at(ctx: &Ctx, target: &Target, run: &str, head: &str) -> Result<usize> {
    if !ctx.repo.object_exists(&format!("{head}^{{commit}}"))? {
        return Ok(0);
    }
    let base = match (target.kind, &target.branch) {
        (TargetKind::Branch, Some(branch)) => Some(
            ctx.branch_base(branch, head, target.default_branch.as_deref())?
                .0,
        ),
        _ => target.base.clone(),
    };
    let history = ctx.repo.log(base.as_deref(), head)?;
    let merges = changed_merges(&ctx.repo, &history)?;
    let stored = ctx.store.targets(&ctx.dir)?;
    let all: Vec<&Target> = stored.iter().collect();
    let origins = merge_origins(&ctx.repo, &merges, &all)?;
    if !unreviewed_merges(&merges, &origins).is_empty() {
        return Ok(0);
    }
    let commits = ctx.repo.commits(base.as_deref(), head)?;
    let tree = ctx.repo.tree_of(head)?;
    // Only the run's own target counts for its record.
    let targets = Targets {
        target: Some(target),
        others: &[],
    };
    let covered: Vec<_> =
        head_coverage(&ctx.repo, &targets, base.as_deref(), head, &tree, &commits)?
            .into_iter()
            .filter(|covered| covered.run == run)
            .collect();
    Ok(count(&covered))
}

/// The stored targets of the repository other than `target`.
pub(super) fn other_targets(ctx: &Ctx, target: Option<&Target>) -> Result<Vec<Target>> {
    Ok(ctx
        .store
        .targets(&ctx.dir)?
        .into_iter()
        .filter(|other| Some(&other.key) != target.map(|target| &target.key))
        .collect())
}

/// The target and the other targets of the repository, whose passes can cover a head.
struct Targets<'a> {
    target: Option<&'a Target>,
    others: &'a [Target],
}

impl<'a> Targets<'a> {
    /// Another target's pass (a `--range` review of the branch's end point) covers the head
    /// when it reviewed the same diff; a tree match alone may sit on another base.
    /// A run stored in two files (a rename to the PR/MR key cut short) counts once.
    fn covered_at(
        &self,
        tree: &str,
        range: Option<&str>,
        head_id: Option<&str>,
    ) -> Vec<Covered<'a>> {
        let mut covered = coverage(self.target.as_slice(), tree, range, head_id);
        let others: Vec<&Target> = self.others.iter().collect();
        for mut other in coverage(&others, tree, range, head_id) {
            other.matched.retain(|matched| *matched != "tree");
            let seen = covered
                .iter()
                .any(|known| known.run == other.run && known.pass.id == other.pass.id);
            if !other.matched.is_empty() && !seen {
                covered.push(other);
            }
        }
        covered
    }

    /// The commits ended passes reviewed, and the repaired ones (fixes after a run's last
    /// pass), which count as reviewed but never add to reviews_at_head, also when another
    /// target's run repaired them (a range review's fix). Run `except` is left out: a fix
    /// check is not told that its own run reviewed the commits.
    fn reviewed(&self, except: Option<&str>) -> (Reviewed<'a>, Reviewed<'a>) {
        let mut reviewed = Reviewed::default();
        let mut repaired = Reviewed::default();
        // Commits a review of another target of this repository recorded (a `--range` review of
        // the branch's end point, an earlier branch target) are reviewed here too, by patch-id
        // and sha only.
        let own = self.target.into_iter().map(|target| (target, true));
        let others = self.others.iter().map(|other| (other, false));
        for (target, own) in own.chain(others) {
            for run in &target.runs {
                let pass_origin = |pass| Origin {
                    target: &target.key,
                    run: &run.id,
                    pass: Some(pass),
                };
                let ended = run.passes.iter().filter(|pass| pass.ended_at.is_some());
                if except != Some(run.id.as_str()) {
                    for pass in ended {
                        reviewed.add_pass(pass_origin(pass), own && !pass.partial);
                    }
                }
                let origin = Origin {
                    target: &target.key,
                    run: &run.id,
                    pass: None,
                };
                for commit in &run.repair {
                    repaired.add_repair(origin, commit);
                }
            }
        }
        (reviewed, repaired)
    }
}

/// Each commit and changed merge since the base with whether a pass or a repair reviewed it
/// and what by, in history order.
fn commit_views(
    commits: &[CommitInfo],
    merges: &[&LogEntry],
    merge_origins: &HashMap<&str, Vec<Origin>>,
    history: &[LogEntry],
    sets: (&Reviewed, &Reviewed),
) -> Vec<Value> {
    let (reviewed, repaired) = sets;
    let mut views: Vec<Value> = commits
        .iter()
        .map(|commit| {
            let (matched, marks) = commit_marks(commit, reviewed, repaired);
            json!({
                "sha": commit.sha,
                "subject": commit.subject,
                "patch_id": commit.patch_id,
                "reviewed": matched.is_some(),
                "match": matched,
                "by": marks.iter().map(Mark::json).collect::<Vec<_>>(),
            })
        })
        .collect();
    // A changed merge is reviewed once an ended pass's range holds it.
    views.extend(merges.iter().map(|merge| {
        let origins = merge_origins.get(merge.sha.as_str());
        let by: Vec<Value> = origins
            .into_iter()
            .flatten()
            .map(|origin| {
                Mark {
                    via: "contained",
                    origin: *origin,
                }
                .json()
            })
            .collect();
        json!({
            "sha": merge.sha,
            "subject": merge.subject,
            "patch_id": null,
            "reviewed": origins.is_some(),
            "match": origins.map(|_| "merge"),
            "by": by,
            "merge": true,
        })
    }));
    let order: HashMap<&str, usize> = history
        .iter()
        .enumerate()
        .map(|(index, entry)| (entry.sha.as_str(), index))
        .collect();
    views.sort_by_key(|view| view["sha"].as_str().and_then(|sha| order.get(sha)).copied());
    views
}

/// The requested range of a pass about to start, for [`already_reviewed`].
pub(super) struct Requested<'a> {
    pub(super) scope: &'a Scope,
    /// The run the pass joins; its earlier passes are not reported for a fix check or reveal.
    pub(super) run: Option<&'a str>,
    pub(super) kind: PassKind,
    /// Where the merge-base-scoped range starts (the pass's own base when partial).
    pub(super) range_base: Option<&'a str>,
    /// Where the requested commits start: the pass's own base.
    pub(super) base: Option<&'a str>,
    pub(super) commits: &'a [CommitInfo],
    pub(super) tree: &'a str,
    pub(super) range_patch_id: Option<&'a str>,
    /// Whether the reviewed state is committed, so the head's own patch-id may match.
    pub(super) committed: bool,
}

/// What earlier passes already reviewed of the commits a pass is about to cover: the passes
/// covering the whole head, each commit's marks, the commits nobody reviewed and a hint. It
/// is information only; the pass still covers the full range.
pub(super) fn already_reviewed(ctx: &Ctx, requested: &Requested) -> Result<Value> {
    let scope = requested.scope;
    let target = scope.existing.as_ref();
    let others = other_targets(ctx, target)?;
    let except = (requested.kind != PassKind::Full)
        .then_some(requested.run)
        .flatten();
    let targets = Targets {
        target,
        others: &others,
    };
    let (reviewed, repaired) = targets.reviewed(except);

    // A changed merge nobody reviewed voids the head's coverage, as for `status`, and the ones
    // in the requested commits' range count among the unreviewed entries. That range starts at
    // the pass's own base, which on the default branch or for a continuing pass is not the
    // range start.
    let every: Vec<&Target> = target.into_iter().chain(&others).collect();
    let unreviewed_in = |history: &[LogEntry]| -> Result<HashSet<String>> {
        if !history.iter().any(|entry| entry.parents.len() > 1) {
            return Ok(HashSet::new());
        }
        let reader = Repo::discover()?.read_only()?;
        let merges = changed_merges(&reader, history)?;
        let origins = merge_origins(&ctx.repo, &merges, &every)?;
        Ok(unreviewed_merges(&merges, &origins)
            .into_iter()
            .map(str::to_owned)
            .collect())
    };
    let wide = ctx.repo.log(requested.range_base, &scope.head)?;
    let narrow;
    let history = if requested.base == requested.range_base {
        &wide
    } else {
        narrow = ctx.repo.log(requested.base, &scope.head)?;
        &narrow
    };
    let unreviewed_merge = unreviewed_in(history)?;
    let merge_after = !unreviewed_merge.is_empty() || !unreviewed_in(&wide)?.is_empty();
    // Only a head that is the whole range, one commit above the range start, may match by its
    // own patch-id: a fix check's lone commit says nothing about the commits before it.
    let head_patch_id = match requested.commits {
        [only]
            if only.sha == scope.head
                && requested.committed
                && ctx.repo.parent(&only.sha)?.as_deref() == requested.range_base =>
        {
            only.patch_id.clone()
        }
        _ => None,
    };
    let head: Vec<Covered> = if merge_after {
        Vec::new()
    } else {
        targets
            .covered_at(
                requested.tree,
                requested.range_patch_id,
                head_patch_id.as_deref(),
            )
            .into_iter()
            .filter(|covered| except != Some(covered.run))
            .collect()
    };

    let mut commits = Vec::new();
    let mut unreviewed: Vec<&CommitInfo> = Vec::new();
    for commit in requested.commits {
        let (_, marks) = commit_marks(commit, &reviewed, &repaired);
        if marks.is_empty() {
            unreviewed.push(commit);
        } else {
            commits.push(json!({
                "sha": commit.sha,
                "subject": commit.subject,
                "via": marks.first().map(|mark| mark.via),
                "by": marks.iter().map(Mark::json).collect::<Vec<_>>(),
            }));
        }
    }
    let total = requested.commits.len();
    let done = commits.len();
    // Unreviewed commits and changed merges, oldest first. `history` starts at the range start,
    // which on the default branch or for a continuing pass is not where the requested commits
    // start: a commit missing from it keeps its place among the requested commits.
    let place = |sha: &str| history.iter().position(|entry| entry.sha == sha);
    let mut pending: Vec<&str> = unreviewed
        .iter()
        .map(|commit| commit.sha.as_str())
        .collect();
    pending.extend(
        history
            .iter()
            .map(|entry| entry.sha.as_str())
            .filter(|sha| unreviewed_merge.contains(*sha)),
    );
    pending.sort_by_key(|sha| place(sha).unwrap_or(0));
    let hint = match pending.first() {
        _ if done == 0 => Value::Null,
        None => json!(format!("all {total} commits already reviewed")),
        Some(oldest) => {
            // A base at the range start, or at the pass's own base, would be the pass already
            // requested, not a partial one.
            let start = ctx.repo.parent(oldest)?.filter(|start| {
                Some(start.as_str()) != requested.range_base
                    && Some(start.as_str()) != requested.base
            });
            match start {
                Some(sha) => {
                    let rest = ctx.repo.commits(Some(&sha), &scope.head)?.len();
                    if unreviewed_merge.is_empty() && rest == unreviewed.len() {
                        json!(format!(
                            "{done} of {total} already reviewed; --base {sha} reviews only the other {rest} (partial)"
                        ))
                    } else {
                        json!(format!(
                            "{done} of {total} already reviewed; --base {sha} starts at the oldest unreviewed commit or merge and reviews {rest} (partial)"
                        ))
                    }
                }
                None => json!(format!("{done} of {total} already reviewed")),
            }
        }
    };
    let unreviewed_shas = pending;
    Ok(json!({
        "head": coverage_json(&head),
        "commits": commits,
        "unreviewed": unreviewed_shas,
        "hint": hint,
    }))
}

pub(super) fn status(ctx: &Ctx, head_arg: Option<&str>) -> Result<Value> {
    let mut scope = ctx.scope()?;
    if let Some(rev) = head_arg {
        scope.head = ctx.repo.commit(rev)?;
        scope.head_known = true;
    }
    status_of(ctx, &scope, head_arg.is_some())
}

/// Whether the work tree belongs to the target. That needs its branch checked out and no head
/// given.
fn work_tree_is_target(ctx: &Ctx, scope: &Scope, head_given: bool) -> Result<bool> {
    Ok(!head_given
        && scope.kind == TargetKind::Branch
        && scope.branch.is_some()
        && ctx.repo.current_branch()? == scope.branch)
}

/// The `worktree` block of `status` and the passes covering the work tree. `state` is the
/// head's tree and whether a merge came after the last review. `coverage` is the targets and
/// the passes covering the head.
fn worktree_view<'a>(
    ctx: &Ctx,
    scope: &Scope,
    state: (&str, bool),
    coverage: (&Targets<'a>, &[Covered<'a>]),
) -> Result<(Value, Vec<Covered<'a>>)> {
    let (head_tree, merge_after) = state;
    let (targets, covered) = coverage;
    let tree = ctx.repo.worktree_tree()?;
    let dirty = tree != head_tree;
    let worktree_covered = if dirty && !merge_after {
        let range = ctx.repo.range_patch_id(scope.base.as_deref(), &tree)?;
        targets.covered_at(&tree, range.as_deref(), None)
    } else {
        covered.to_vec()
    };
    let view = json!({
        "dirty": dirty,
        "tree": tree,
        "reviewed": !worktree_covered.is_empty(),
        "reviews": count(&worktree_covered),
        "covered_by": coverage_json(&worktree_covered),
    });
    Ok((view, worktree_covered))
}

/// The target's threads, plus those of other targets with a pass in `covering`. A covering
/// pass counts for the head, so that target's open threads show too.
fn threads_view(
    ctx: &Ctx,
    scope: &Scope,
    others: &[Target],
    covering: Vec<&Covered>,
) -> ThreadViews {
    let target = scope.existing.as_ref();
    let mut locator = Locator {
        repo: &ctx.repo,
        head: Some(scope.head.clone()),
        diffs: HashMap::new(),
    };
    let mut threads = thread_views(target, &mut locator);
    for view in &mut threads.open {
        view["target"] = json!(target.map(|_| &scope.key));
    }
    let mut shown = HashSet::new();
    for other in others.iter().filter(|other| {
        covering.iter().any(|covered| covered.target == other.key) && shown.insert(&other.key)
    }) {
        let views = thread_views(Some(other), &mut locator);
        threads.open.extend(views.open.into_iter().map(|mut view| {
            view["target"] = json!(other.key);
            view
        }));
        threads.held.extend(views.held);
    }
    threads
}

/// The imported records of `target` at `head`. It leaves out records of its own runs and of
/// runs covering the head. Those already count through their passes.
fn records_at_head<'a>(
    target: Option<&'a Target>,
    head: &str,
    covered: &[Covered],
) -> Vec<&'a ImportedRecord> {
    target
        .iter()
        .flat_map(|target| &target.records)
        .filter(|record| {
            record.head == head || (record.head.len() >= 7 && head.starts_with(&record.head))
        })
        .filter(|record| {
            !target.is_some_and(|target| target.runs.iter().any(|run| run.id == record.run))
                && !covered.iter().any(|covered| covered.run == record.run)
        })
        .collect()
}

/// `status` of `scope`. `head_given` means a head was passed, so the work tree is left out.
pub(super) fn status_of(ctx: &Ctx, scope: &Scope, head_given: bool) -> Result<Value> {
    if !scope.head_known {
        return Ok(status_without_head(ctx, scope));
    }
    let target = scope.existing.as_ref();
    let head = scope.head.clone();
    let head_tree = ctx.repo.tree_of(&head)?;
    let commits = ctx.repo.commits(scope.base.as_deref(), &head)?;
    let history = ctx.repo.log(scope.base.as_deref(), &head)?;
    let merges = changed_merges(&ctx.repo, &history)?;
    let last_reviewed = last_reviewed_head(ctx, &head)?;
    let others = other_targets(ctx, target)?;
    let every: Vec<&Target> = target.into_iter().chain(&others).collect();
    let merge_origins = merge_origins(&ctx.repo, &merges, &every)?;
    let merge_after = !unreviewed_merges(&merges, &merge_origins).is_empty();
    let targets = Targets {
        target,
        others: &others,
    };
    let covered = if merge_after {
        Vec::new()
    } else {
        head_coverage(
            &ctx.repo,
            &targets,
            scope.base.as_deref(),
            &head,
            &head_tree,
            &commits,
        )?
    };

    let (reviewed, repaired) = targets.reviewed(None);
    let commit_views = commit_views(
        &commits,
        &merges,
        &merge_origins,
        &history,
        (&reviewed, &repaired),
    );
    let unreviewed: Vec<&Value> = commit_views
        .iter()
        .filter(|view| view["reviewed"] == false)
        .map(|view| &view["sha"])
        .collect();
    // Where the next review starts: before the oldest unreviewed commit, else after the last
    // reviewed head.
    let review_from = match unreviewed.first().and_then(|sha| sha.as_str()) {
        Some(oldest) => ctx.repo.parent(oldest)?,
        None => last_reviewed.clone(),
    };

    let (worktree, worktree_covered) = if work_tree_is_target(ctx, scope, head_given)? {
        worktree_view(ctx, scope, (&head_tree, merge_after), (&targets, &covered))?
    } else {
        (Value::Null, Vec::new())
    };

    let threads = threads_view(
        ctx,
        scope,
        &others,
        covered.iter().chain(&worktree_covered).collect(),
    );
    let records = records_at_head(target, &head, &covered);
    let imported: u32 = records.iter().map(|record| record.reviews_at_head).sum();
    let local = count(&covered);
    let already_reviewed = commit_views.len() - unreviewed.len();
    // Without a pass covering the whole head, each commit since the merge-base must be reviewed.
    let every_commit = !commit_views.is_empty() && unreviewed.is_empty();
    let mut status = json!({
        "repo": ctx.repo_key,
        "target": target.map(|_| &scope.key),
        "review": target.and_then(|target| target.review.as_ref()),
        "kind": scope.kind,
        "branch": scope.branch,
        "base": scope.base,
        "head": head,
        "head_tree": head_tree,
        "reviewed": !covered.is_empty() || imported > 0 || every_commit,
        "reviews_at_head": local + usize::try_from(imported).unwrap_or(usize::MAX),
        "last_reviewed_head": last_reviewed,
        "review_from": review_from,
        "covered_by": coverage_json(&covered),
        "imported_records": records,
        "worktree": worktree,
        "commits": commit_views,
        "unreviewed_commits": unreviewed,
        "already_reviewed": already_reviewed,
        "open_threads": threads.open,
        "outdated_threads": threads.outdated,
        "held_questions": threads.held,
        "runs": run_views(target),
        // Checks are judged against the work tree only where the worktree block read it.
        "qa": super::qa::qa_state(
            target,
            &head,
            Some(worktree["tree"].as_str().unwrap_or(&head_tree)),
        ),
    });
    super::report::extend(&mut status, ctx, target, &history);
    Ok(status)
}

/// For each unreviewed commit whose subject and author match a commit a stored pass recorded
/// under another patch, adds `earlier_version` (the pass) to its entry in `commits`: the
/// commit was probably reviewed before it changed. It is shown only and never counts as
/// reviewed.
pub(super) fn earlier_versions(ctx: &Ctx, status: &mut Value) -> Result<()> {
    let unreviewed: Vec<String> = status["unreviewed_commits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|sha| sha.as_str().map(str::to_owned))
        .collect();
    if unreviewed.is_empty() {
        return Ok(());
    }
    let stored = ctx.store.targets(&ctx.dir)?;
    let mut recorded: Vec<(&str, &str, &str, &CommitPatch)> = Vec::new();
    // Only this target's own passes: a repeated subject such as "fix lint" on another branch
    // says nothing about this commit.
    let own = status["target"].as_str();
    // A commit still in the history is a different commit, not an earlier form of this one.
    let current: HashSet<&str> = status["commits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|view| view["sha"].as_str())
        .collect();
    for target in stored
        .iter()
        .filter(|target| Some(target.key.as_str()) == own)
    {
        for run in &target.runs {
            for pass in run.passes.iter().filter(|pass| pass.ended_at.is_some()) {
                for commit in pass.read_commits() {
                    if !current.contains(commit.sha.as_str()) {
                        recorded.push((&target.key, &run.id, &pass.id, commit));
                    }
                }
            }
        }
    }
    let shas: Vec<&str> = unreviewed
        .iter()
        .map(String::as_str)
        .chain(recorded.iter().map(|(_, _, _, commit)| commit.sha.as_str()))
        .collect();
    let authored = ctx.repo.authored(&shas)?;
    let Some(commits) = status["commits"].as_array_mut() else {
        return Ok(());
    };
    for view in commits.iter_mut().filter(|view| view["reviewed"] == false) {
        let Some(sha) = view["sha"].as_str().map(str::to_owned) else {
            continue;
        };
        let patch_id = view["patch_id"].as_str().map(str::to_owned);
        let Some(mine) = authored.get(&sha) else {
            continue;
        };
        let earlier = recorded.iter().find(|(_, _, _, commit)| {
            commit.patch_id != patch_id && authored.get(&commit.sha) == Some(mine)
        });
        if let Some((target, run, pass, commit)) = earlier {
            view["earlier_version"] = json!({
                "target": target,
                "run": run,
                "pass": pass,
                "sha": commit.sha,
            });
        }
    }
    Ok(())
}

/// `status` without the per-commit list, runs, imported records and tree ids; `--full`
/// prints them.
pub(super) fn brief_status(mut status: Value) -> Value {
    if let Some(fields) = status.as_object_mut() {
        for field in ["commits", "runs", "head_tree"] {
            fields.remove(field);
        }
        if let Some(worktree) = fields.get_mut("worktree").and_then(Value::as_object_mut) {
            worktree.remove("tree");
        }
    }
    status
}

/// `status` for a branch target with no branch, PR/MR head or pass: nothing is reviewed and
/// local anchors have no current place.
pub(super) fn status_without_head(ctx: &Ctx, scope: &Scope) -> Value {
    let target = scope.existing.as_ref();
    let threads = thread_views(
        target,
        &mut Locator {
            repo: &ctx.repo,
            head: None,
            diffs: HashMap::new(),
        },
    );
    let mut status = json!({
        "repo": ctx.repo_key,
        "target": target.map(|_| &scope.key),
        "review": target.and_then(|target| target.review.as_ref()),
        "kind": scope.kind,
        "branch": scope.branch,
        "base": scope.base,
        "head": null,
        "head_tree": null,
        "reviewed": false,
        "reviews_at_head": 0,
        "last_reviewed_head": null,
        "review_from": null,
        "covered_by": [],
        "imported_records": [],
        "worktree": null,
        "commits": [],
        "unreviewed_commits": [],
        "already_reviewed": 0,
        "open_threads": threads.open,
        "outdated_threads": threads.outdated,
        "held_questions": threads.held,
        "runs": run_views(target),
        "qa": super::qa::qa_state(target, "", None),
    });
    super::report::extend(&mut status, ctx, target, &[]);
    status
}

/// The reviewed head nearest to `head` among its ancestors: whole-branch pass heads and
/// repaired heads of this repository's branch and range targets. It scopes the next review,
/// such as on the default branch after a merge.
pub(super) fn last_reviewed_head(ctx: &Ctx, head: &str) -> Result<Option<String>> {
    let targets = ctx.store.targets(&ctx.dir)?;
    let mut candidates: Vec<Candidate> = Vec::new();
    for run in targets
        .iter()
        .filter(|target| matches!(target.kind, TargetKind::Branch | TargetKind::Range))
        .flat_map(|target| &target.runs)
    {
        candidates.extend(
            run.passes
                .iter()
                .filter(|pass| pass.ended_at.is_some() && !pass.dirty && !pass.partial)
                .map(|pass| Candidate {
                    head: &pass.head,
                    must_descend_from: None,
                }),
        );
        // A run of only partial passes repaired a delta, not the branch; and a repaired head
        // that does not descend from the run's last pass (a rebase before `run end`) names
        // commits that no pass of the run saw.
        if let (Some(repaired), Some(last)) = (&run.repaired_head, run.passes.last())
            && run.passes.iter().any(|pass| !pass.partial)
        {
            candidates.push(Candidate {
                head: repaired,
                must_descend_from: Some(&last.head),
            });
        }
    }
    let heads: Vec<&str> = candidates.iter().map(|candidate| candidate.head).collect();
    let reachable = ctx.repo.ancestors_of(head, &heads)?;
    candidates.retain(|candidate| reachable.contains(candidate.head));
    // A reachable commit exists, so one that is its own required ancestor needs no check.
    let required: Vec<(&str, &str)> = candidates
        .iter()
        .filter_map(|candidate| Some((candidate.must_descend_from?, candidate.head)))
        .filter(|(earlier, head)| earlier != head)
        .collect();
    let mut required_ok = ctx.repo.ancestor_pairs(&required)?.into_iter();
    let mut eligible: Vec<&str> = Vec::new();
    for candidate in &candidates {
        let needs_check = candidate
            .must_descend_from
            .is_some_and(|earlier| earlier != candidate.head);
        if !needs_check || required_ok.next() == Some(true) {
            eligible.push(candidate.head);
        }
    }
    // A candidate that another descends from is never the nearest. Count distance only for the
    // rest.
    let mut best: Option<(u64, &str)> = None;
    for tip in ctx.repo.independent(&eligible)? {
        let distance = ctx.repo.distance(tip, head)?;
        if best.is_none_or(|(nearest, _)| distance < nearest) {
            best = Some((distance, tip));
        }
    }
    Ok(best.map(|(_, sha)| sha.to_owned()))
}

/// A head that may stand for the last reviewed one. It MUST descend from `must_descend_from`,
/// when set.
struct Candidate<'a> {
    head: &'a str,
    must_descend_from: Option<&'a str>,
}

/// Merge commits whose tree is not git's automatic merge of their parents: a conflict
/// resolution or another hand edit nobody reviewed. Octopus merges always count.
pub(super) fn changed_merges<'a>(
    repo: &Repo,
    history: &'a [LogEntry],
) -> Result<Vec<&'a LogEntry>> {
    let mut changed = Vec::new();
    for entry in history.iter().filter(|entry| entry.parents.len() > 1) {
        let automatic = match entry.parents.as_slice() {
            [ours, theirs] => repo.merge_tree(ours, theirs)?,
            _ => None,
        };
        if automatic.as_deref() != Some(entry.tree.as_str()) {
            changed.push(entry);
        }
    }
    Ok(changed)
}
