mod coverage;

use std::collections::{BTreeSet, HashMap, HashSet};

use serde_json::{Map, Value, json};

use crate::core::error::Result;
use crate::core::output;
use crate::core::parallel::{parallel, workers};
use crate::git::{CommitInfo, LogEntry, Repo};
use crate::store::model::{
    CODE_REVIEW, CommitPatch, ImportedRecord, Pass, PassKind, Target, TargetKind,
};

use self::coverage::{
    Covered, Mark, Origin, Reviewed, commit_marks, count, coverage, coverage_json, ended_runs,
    merge_origins, unreviewed_merges,
};
use super::view::{Locator, ThreadViews, run_views, thread_views};
use super::{Ctx, Scope};

/// Patch-ids a pass may match by: the range's, plus a one-commit head's own.
fn head_ids(
    repo: &Repo,
    base: Option<&str>,
    head: &str,
    commits: &[CommitInfo],
) -> Result<(Option<String>, Option<String>)> {
    let head_patch_id = match commits {
        [only] if only.sha == head => only.patch_id.clone(),
        _ => None,
    };
    Ok((repo.range_patch_id(base, head)?, head_patch_id))
}

/// Passes covering `head` itself; a changed merge the caller found unreviewed voids them all.
fn head_coverage<'a>(
    repo: &Repo,
    targets: &Targets<'a>,
    base: Option<&str>,
    head: &str,
    head_tree: &str,
    commits: &[CommitInfo],
) -> Result<Vec<Covered<'a>>> {
    let (range_patch_id, head_patch_id) = head_ids(repo, base, head, commits)?;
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
    let runs = ended_runs(&all, CODE_REVIEW);
    let origins = merge_origins(&ctx.repo, &merges, base.as_deref(), &runs)?;
    if !unreviewed_merges(&merges, &origins).is_empty() {
        return Ok(0);
    }
    let commits = ctx.repo.commits(base.as_deref(), head)?;
    let tree = ctx.repo.tree_of(head)?;
    // Only the run's own target counts for its record.
    let targets = Targets {
        target: Some(target),
        others: &[],
        review: CODE_REVIEW,
    };
    let covered: Vec<_> =
        head_coverage(&ctx.repo, &targets, base.as_deref(), head, &tree, &commits)?
            .into_iter()
            .filter(|covered| covered.run == run)
            .collect();
    Ok(count(&covered))
}

/// The `stored` targets other than `target`.
fn other_targets<'a>(stored: &'a [Target], target: Option<&Target>) -> Vec<&'a Target> {
    stored
        .iter()
        .filter(|other| Some(&other.key) != target.map(|target| &target.key))
        .collect()
}

/// The target and the repository's other targets, whose `review` passes can cover a head.
struct Targets<'a> {
    target: Option<&'a Target>,
    others: &'a [&'a Target],
    review: &'a str,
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
        let own = ended_runs(self.target.as_slice(), self.review);
        let mut covered = coverage(&own, tree, range, head_id);
        for mut other in coverage(&ended_runs(self.others, self.review), tree, range, head_id) {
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
        let own: Vec<&Target> = self.target.into_iter().collect();
        for (targets, own) in [(own.as_slice(), true), (self.others, false)] {
            // A repair counts for a review only if its run ended a pass of it.
            for ended in ended_runs(targets, self.review) {
                let (target, run) = (&ended.target.key, &ended.run.id);
                if except != Some(run.as_str()) {
                    for pass in ended.passes {
                        let origin = Origin {
                            target,
                            run,
                            pass: Some(pass),
                        };
                        reviewed.add_pass(origin, own && !pass.partial);
                    }
                }
                let origin = Origin {
                    target,
                    run,
                    pass: None,
                };
                for commit in &ended.run.repair {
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
    /// The review the pass belongs to; only passes of it are reported.
    pub(super) review: &'a str,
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
    let stored = ctx.store.targets(&ctx.dir)?;
    let others = other_targets(&stored, target);
    let except = (requested.kind != PassKind::Full)
        .then_some(requested.run)
        .flatten();
    let targets = Targets {
        target,
        others: &others,
        review: requested.review,
    };
    let (reviewed, repaired) = targets.reviewed(except);

    // A changed merge nobody reviewed voids the head's coverage, as for `status`, and the ones
    // in the requested commits' range count among the unreviewed entries. That range starts at
    // the pass's own base, which on the default branch or for a continuing pass is not the
    // range start.
    let every: Vec<&Target> = target.into_iter().chain(others.iter().copied()).collect();
    let runs = ended_runs(&every, requested.review);
    let unreviewed_in = |history: &[LogEntry], base: Option<&str>| -> Result<HashSet<String>> {
        if !history.iter().any(|entry| entry.parents.len() > 1) {
            return Ok(HashSet::new());
        }
        let reader = Repo::discover()?.read_only()?;
        let merges = changed_merges(&reader, history)?;
        let origins = merge_origins(&ctx.repo, &merges, base, &runs)?;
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
    let unreviewed_merge = unreviewed_in(history, requested.base)?;
    let merge_after =
        !unreviewed_merge.is_empty() || !unreviewed_in(&wide, requested.range_base)?.is_empty();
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
                            "{done} of {total} already reviewed; --since {sha} reviews only the other {rest} (partial)"
                        ))
                    } else {
                        json!(format!(
                            "{done} of {total} already reviewed; --since {sha} starts at the oldest unreviewed commit or merge and reviews {rest} (partial)"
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
    let scope = scope_at_head(ctx, head_arg)?;
    status_of(ctx, &scope, head_arg.is_some())
}

/// One `reviews` entry for `name`, present even without a pass; `code` gives the top-level fields.
pub(super) fn review_entry(ctx: &Ctx, head_arg: Option<&str>, name: &str) -> Result<Value> {
    let scope = scope_at_head(ctx, head_arg)?;
    let wanted = Wanted {
        head_given: head_arg.is_some(),
        review: Some(name),
    };
    let status = status_for(ctx, &scope, &ctx.store.targets(&ctx.dir)?, &wanted)?;
    if name != CODE_REVIEW {
        return Ok(status["reviews"][name].clone());
    }
    let mut entry = Map::new();
    for field in REVIEW_FIELDS {
        entry.insert(field.to_owned(), status[field].clone());
    }
    Ok(Value::Object(entry))
}

fn scope_at_head(ctx: &Ctx, head_arg: Option<&str>) -> Result<Scope> {
    let mut scope = ctx.scope()?;
    if let Some(rev) = head_arg {
        scope.head = ctx.repo.commit(rev)?;
        scope.head_known = true;
    }
    Ok(scope)
}

/// The status fields a review entry repeats from the top level.
const REVIEW_FIELDS: [&str; 5] = [
    "reviewed",
    "reviews_at_head",
    "last_reviewed_head",
    "review_from",
    "unreviewed_commits",
];

/// The head and its history, which each review judges its own passes against.
struct HeadView<'a> {
    head: &'a str,
    tree: &'a str,
    commits: &'a [CommitInfo],
    history: &'a [LogEntry],
    merges: &'a [&'a LogEntry],
    /// Every stored target, and those other than the reported one.
    stored: &'a [Target],
    others: &'a [&'a Target],
}

/// What one review (`code`, `writing`, ...) says about the head: the coverage of its own passes.
struct ReviewState<'a> {
    targets: Targets<'a>,
    merge_after: bool,
    covered: Vec<Covered<'a>>,
    commit_views: Vec<Value>,
    unreviewed: Vec<Value>,
    last_reviewed: Option<String>,
    review_from: Option<String>,
}

impl ReviewState<'_> {
    /// `imported` is the reviews at the head that imported records recorded; only `code` has any.
    fn reviewed(&self, imported: u32) -> bool {
        // Without a pass covering the whole head, each commit since the merge-base must be reviewed.
        let every_commit = !self.commit_views.is_empty() && self.unreviewed.is_empty();
        !self.covered.is_empty() || imported > 0 || every_commit
    }

    fn reviews_at_head(&self, imported: u32) -> usize {
        count(&self.covered) + usize::try_from(imported).unwrap_or(usize::MAX)
    }

    /// The entry of `status`'s `reviews`: a review with no imported records.
    fn entry(&self) -> Value {
        json!({
            "reviewed": self.reviewed(0),
            "reviews_at_head": self.reviews_at_head(0),
            "last_reviewed_head": self.last_reviewed,
            "review_from": self.review_from,
            "unreviewed_commits": self.unreviewed,
        })
    }
}

fn review_state<'a>(
    ctx: &Ctx,
    scope: &'a Scope,
    view: &HeadView<'a>,
    review: &'a str,
) -> Result<ReviewState<'a>> {
    let target = scope.existing.as_ref();
    let last_reviewed = last_reviewed_head(&ctx.repo, view.stored, view.head, review)?;
    let every: Vec<&Target> = target
        .into_iter()
        .chain(view.others.iter().copied())
        .collect();
    let runs = ended_runs(&every, review);
    let origins = merge_origins(&ctx.repo, view.merges, scope.base.as_deref(), &runs)?;
    let merge_after = !unreviewed_merges(view.merges, &origins).is_empty();
    let targets = Targets {
        target,
        others: view.others,
        review,
    };
    let covered = if merge_after {
        Vec::new()
    } else {
        head_coverage(
            &ctx.repo,
            &targets,
            scope.base.as_deref(),
            view.head,
            view.tree,
            view.commits,
        )?
    };
    let (reviewed, repaired) = targets.reviewed(None);
    let commit_views = commit_views(
        view.commits,
        view.merges,
        &origins,
        view.history,
        (&reviewed, &repaired),
    );
    let unreviewed: Vec<Value> = commit_views
        .iter()
        .filter(|view| view["reviewed"] == false)
        .map(|view| view["sha"].clone())
        .collect();
    // The next review starts before the oldest unreviewed commit.
    // With none unreviewed, it starts after the last reviewed head.
    let review_from = match unreviewed.first().and_then(Value::as_str) {
        Some(oldest) => ctx.repo.parent(oldest)?,
        None => last_reviewed.clone(),
    };
    Ok(ReviewState {
        targets,
        merge_after,
        covered,
        commit_views,
        unreviewed,
        last_reviewed,
        review_from,
    })
}

/// The `reviews` object: each review other than `code` that can cover the head, plus `requested`.
fn named_reviews<'a>(
    ctx: &Ctx,
    scope: &'a Scope,
    view: &HeadView<'a>,
    requested: Option<&'a str>,
) -> Result<Map<String, Value>> {
    let named = |targets: &[&'a Target]| -> BTreeSet<&'a str> {
        targets
            .iter()
            .flat_map(|target| &target.runs)
            .flat_map(|run| &run.passes)
            .map(|pass| pass.review.as_str())
            .filter(|name| *name != CODE_REVIEW)
            .collect()
    };
    let own: Vec<&Target> = scope.existing.iter().collect();
    // A review with a pass on the target always gets an entry.
    let mut names = named(&own);
    names.extend(requested.filter(|name| *name != CODE_REVIEW));
    // Another target's review gets an entry only if its pass can cover this head.
    let elsewhere: Vec<&str> = named(view.others).difference(&names).copied().collect();
    if !elsewhere.is_empty() {
        let (range, head_id) = head_ids(&ctx.repo, scope.base.as_deref(), view.head, view.commits)?;
        for name in elsewhere {
            let targets = Targets {
                target: None,
                others: view.others,
                review: name,
            };
            if !targets
                .covered_at(view.tree, range.as_deref(), head_id.as_deref())
                .is_empty()
            {
                names.insert(name);
            }
        }
    }
    let mut reviews = Map::new();
    for name in names {
        let state = review_state(ctx, scope, view, name)?;
        let on_target = own
            .iter()
            .flat_map(|target| &target.runs)
            .flat_map(|run| &run.passes)
            .any(|pass| pass.is_review(name));
        if on_target || requested == Some(name) || !state.covered.is_empty() {
            reviews.insert(name.to_owned(), state.entry());
        }
    }
    Ok(reviews)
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
    others: &[&Target],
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
    let wanted = Wanted {
        head_given,
        review: None,
    };
    status_for(ctx, scope, &ctx.store.targets(&ctx.dir)?, &wanted)
}

/// The status of the target `key`, for a caller that asks about several and has read `stored`,
/// every stored target, once for all of them.
pub(super) fn status_among(ctx: &Ctx, stored: &[Target], key: &str) -> Result<Value> {
    let wanted = Wanted {
        head_given: false,
        review: None,
    };
    status_for(ctx, &ctx.scope_for_key(key)?, stored, &wanted)
}

/// What a status is asked for beyond its target.
struct Wanted<'a> {
    /// Whether it named the head, so the work tree is not the target's.
    head_given: bool,
    /// A review that `reviews` holds even with no pass of that name.
    review: Option<&'a str>,
}

fn status_for(ctx: &Ctx, scope: &Scope, stored: &[Target], wanted: &Wanted) -> Result<Value> {
    if !scope.head_known {
        return Ok(status_without_head(ctx, scope, wanted.review));
    }
    let target = scope.existing.as_ref();
    let head = scope.head.clone();
    let head_tree = ctx.repo.tree_of(&head)?;
    let commits = ctx.repo.commits(scope.base.as_deref(), &head)?;
    let history = ctx.repo.log(scope.base.as_deref(), &head)?;
    let merges = changed_merges(&ctx.repo, &history)?;
    let others = other_targets(stored, target);
    let view = HeadView {
        head: &head,
        tree: &head_tree,
        commits: &commits,
        history: &history,
        merges: &merges,
        stored,
        others: &others,
    };
    let code = review_state(ctx, scope, &view, CODE_REVIEW)?;
    let reviews = named_reviews(ctx, scope, &view, wanted.review)?;
    let (worktree, worktree_covered) = if work_tree_is_target(ctx, scope, wanted.head_given)? {
        worktree_view(
            ctx,
            scope,
            (&head_tree, code.merge_after),
            (&code.targets, &code.covered),
        )?
    } else {
        (Value::Null, Vec::new())
    };

    let threads = threads_view(
        ctx,
        scope,
        &others,
        code.covered.iter().chain(&worktree_covered).collect(),
    );
    let records = records_at_head(target, &head, &code.covered);
    let imported: u32 = records.iter().map(|record| record.reviews_at_head).sum();
    let already_reviewed = code.commit_views.len() - code.unreviewed.len();
    let mut status = json!({
        "repo": ctx.repo_key,
        "target": target.map(|_| &scope.key),
        "review": target.and_then(|target| target.review.as_ref()),
        "kind": scope.kind,
        "branch": scope.branch,
        "base": scope.base,
        "head": head,
        "head_tree": head_tree,
        "reviewed": code.reviewed(imported),
        "reviews_at_head": code.reviews_at_head(imported),
        "last_reviewed_head": code.last_reviewed,
        "review_from": code.review_from,
        "covered_by": coverage_json(&code.covered),
        "imported_records": records,
        "worktree": worktree,
        "commits": code.commit_views,
        "unreviewed_commits": code.unreviewed,
        "already_reviewed": already_reviewed,
        "reviews": reviews,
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
    let owned: Vec<&Target> = stored
        .iter()
        .filter(|target| Some(target.key.as_str()) == own)
        .collect();
    for ended in ended_runs(&owned, CODE_REVIEW) {
        for pass in ended.passes {
            for commit in pass.read_commits() {
                if !current.contains(commit.sha.as_str()) {
                    recorded.push((&ended.target.key, &ended.run.id, &pass.id, commit));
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

/// `status` without the per-commit list, runs and tree ids, as `run end` prints it. The
/// `imported_records` stay.
pub(super) fn brief_status(mut status: Value) -> Value {
    output::leave_out(&mut status, output::STATUS_SHORT);
    status
}

/// `status` for a branch target with no branch, PR/MR head or pass: nothing is reviewed and
/// local anchors have no current place.
pub(super) fn status_without_head(ctx: &Ctx, scope: &Scope, requested: Option<&str>) -> Value {
    let target = scope.existing.as_ref();
    let threads = thread_views(
        target,
        &mut Locator {
            repo: &ctx.repo,
            head: None,
            diffs: HashMap::new(),
        },
    );
    // Nothing is reviewed without a head, for every review.
    let mut reviews = Map::new();
    if let Some(name) = requested.filter(|name| *name != CODE_REVIEW) {
        reviews.insert(
            name.to_owned(),
            json!({
                "reviewed": false,
                "reviews_at_head": 0,
                "last_reviewed_head": null,
                "review_from": null,
                "unreviewed_commits": [],
            }),
        );
    }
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
        "reviews": reviews,
        "open_threads": threads.open,
        "outdated_threads": threads.outdated,
        "held_questions": threads.held,
        "runs": run_views(target),
        "qa": super::qa::qa_state(target, "", None),
    });
    super::report::extend(&mut status, ctx, target, &[]);
    status
}

/// The nearest reviewed ancestor of `head`, from `review` passes and repairs of branch and
/// range targets.
fn last_reviewed_head(
    repo: &Repo,
    targets: &[Target],
    head: &str,
    review: &str,
) -> Result<Option<String>> {
    let mut candidates: Vec<Candidate> = Vec::new();
    for run in targets
        .iter()
        .filter(|target| matches!(target.kind, TargetKind::Branch | TargetKind::Range))
        .flat_map(|target| &target.runs)
    {
        let named: Vec<&Pass> = run
            .passes
            .iter()
            .filter(|pass| pass.is_review(review))
            .collect();
        candidates.extend(
            named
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
        if let (Some(repaired), Some(last)) = (&run.repaired_head, named.last())
            && named.iter().any(|pass| !pass.partial)
        {
            candidates.push(Candidate {
                head: repaired,
                must_descend_from: Some(&last.head),
            });
        }
    }
    let heads: Vec<&str> = candidates.iter().map(|candidate| candidate.head).collect();
    let reachable = repo.ancestors_of(head, &heads)?;
    candidates.retain(|candidate| reachable.contains(candidate.head));
    // Each check is one git call, so they run on several threads.
    let descends = parallel(&candidates, workers(), |candidate| {
        match candidate.must_descend_from {
            // A reachable commit exists, so one that is its own required ancestor needs no check.
            Some(earlier) if earlier != candidate.head => repo.is_ancestor(earlier, candidate.head),
            _ => Ok(true),
        }
    });
    let mut eligible: Vec<&str> = Vec::new();
    for (candidate, descends) in candidates.iter().zip(descends) {
        if descends? {
            eligible.push(candidate.head);
        }
    }
    // A candidate that another descends from is never the nearest. Count distance only for the
    // rest.
    let mut best: Option<(u64, &str)> = None;
    for tip in repo.independent(&eligible)? {
        let distance = repo.distance(tip, head)?;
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
