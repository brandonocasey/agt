use std::collections::HashSet;
use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::core::clock;
use crate::core::error::{Error, Result, fail, usage, usage_ctx};
use crate::core::harness::Identity;
use crate::core::local::read_source;
use crate::core::output;
use crate::git::CommitInfo;
use crate::store::model::{
    Author, CODE_REVIEW, CommitPatch, Pass, PassKind, Reveal, Reviewer, Risk, RoleUsage, Run,
    Target, TaskType, Thread,
};

use super::findings::{FindingInput, add_findings, issue_key, link_review, parse_findings};
use super::input::implementer_name;
use super::prune::prune_dir;
use super::status::{Requested, already_reviewed};
use super::usage::{USAGE_FIELDS, UsageInput, run_spend};
use super::{
    Ctx, Scope, find_pass_mut, find_run, find_run_mut, fresh_id, major_found, pass_missing,
    random_id,
};

pub(super) fn run_start(ctx: &Ctx) -> Result<Value> {
    let scope = ctx.scope()?;
    // Run ids are unique in the repository, so `--run` alone finds the target.
    let taken: HashSet<String> = ctx
        .store
        .targets(&ctx.dir)?
        .into_iter()
        .flat_map(|target| target.runs.into_iter().map(|run| run.id))
        .collect();
    let run = ctx.update(&scope, |target, now| {
        let id = fresh_id(
            &taken,
            |id| target.runs.iter().any(|run| run.id == id),
            random_id,
        );
        target.runs.push(Run {
            id: id.clone(),
            started_at: now.to_owned(),
            ended_at: None,
            passes: Vec::new(),
            repaired_head: None,
            repair: Vec::new(),
            reveal: None,
            record: None,
            publication_target: None,
            usage: Vec::new(),
            task_type: None,
            implementer: None,
            issue: None,
        });
        Ok(id)
    })?;
    Ok(json!({ "target": scope.key, "id": run, "run": run }))
}

pub(super) fn run_end(
    ctx: &Ctx,
    run_id: &str,
    reveal: Option<Reveal>,
    head: Option<&str>,
    usage: Vec<RoleUsage>,
) -> Result<Value> {
    let scope = ctx.scope_at(head)?;
    let Some(existing) = &scope.existing else {
        return Err(Error::not_found_in(
            format!("run {run_id}"),
            format!("target {}", scope.key),
        ));
    };
    let adoption = ctx.adoption(&scope)?;
    let repair = match existing.runs.iter().find(|run| run.id == run_id) {
        Some(run) => repaired_commits(ctx, &scope, run)?,
        None => Vec::new(),
    };
    let (ended_at, recorded, spent) = ctx.update(&scope, |target, now| {
        let run = find_run_mut(target, run_id)?;
        if run.ended_at.is_some() {
            return fail(format!("run {run_id} already ended"));
        }
        if let Some(open) = run.passes.iter().find(|pass| pass.ended_at.is_none()) {
            return fail(format!(
                "pass {run_id}.{} is still open; end it first",
                open.id
            ));
        }
        run.ended_at = Some(now.to_owned());
        run.repaired_head = Some(scope.head.clone());
        run.repair = repair;
        run.reveal = reveal;
        run.usage = usage;
        let spent = run_spend(run);
        Ok((now.to_owned(), adoption.apply(target), spent))
    })?;
    let pruned = prune_dir(&ctx.store, &ctx.dir, clock::now_secs()?)?;
    Ok(json!({
        "target": scope.key,
        "id": run_id,
        "run": run_id,
        "ended_at": ended_at,
        "recorded": recorded,
        "repaired_head": scope.head,
        "pruned": pruned,
        "spent": spent,
    }))
}

/// The commits after the run's last reviewed commit, which `run end` records as repaired.
/// After a rebase, patch-id finds that commit; with no match, nothing is recorded and a warning says why.
fn repaired_commits(ctx: &Ctx, scope: &Scope, run: &Run) -> Result<Vec<CommitPatch>> {
    // The last `code` pass decides what counts as repaired for `code`.
    // Passes of other reviews never change it.
    // A run with no `code` pass measures from its own last pass.
    let last_pass = run
        .passes
        .iter()
        .rev()
        .find(|pass| pass.is_review(CODE_REVIEW))
        .or(run.passes.last());
    let Some(last_pass) = last_pass else {
        return Ok(Vec::new());
    };
    if ctx.repo.is_ancestor(&last_pass.head, &scope.head)? {
        let fixes = ctx
            .repo
            .commits_first_parent(Some(&last_pass.head), &scope.head)?;
        return Ok(commit_patches(&fixes));
    }
    let reviewed_patch_id = run
        .passes
        .iter()
        .rev()
        .filter(|pass| pass.review == last_pass.review)
        .find_map(|pass| pass.commits.last())
        .and_then(|commit| commit.patch_id.as_deref());
    let current = ctx
        .repo
        .commits_first_parent(scope.base.as_deref(), &scope.head)?;
    let matched = reviewed_patch_id.and_then(|id| {
        current
            .iter()
            .rposition(|commit| commit.patch_id.as_deref() == Some(id))
    });
    let Some(matched) = matched else {
        let reason = if reviewed_patch_id.is_some() {
            "no commit of the branch has the patch-id of the run's last reviewed commit"
        } else {
            "no pass of the run recorded a patch-id for its last commit"
        };
        eprintln!(
            "warning: pass head {} is not in the history of {} (a rebase?) and {reason}, so no fix commits were recorded as repaired",
            last_pass.head, scope.head
        );
        return Ok(Vec::new());
    };
    Ok(commit_patches(&current[matched + 1..]))
}

fn commit_patches(commits: &[CommitInfo]) -> Vec<CommitPatch> {
    commits
        .iter()
        .map(|commit| CommitPatch {
            sha: commit.sha.clone(),
            patch_id: commit.patch_id.clone(),
        })
        .collect()
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReviewerInput {
    pub(super) id: Option<String>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) harness: Option<String>,
    pub(super) harness_version: Option<String>,
    pub(super) starting_context: Option<String>,
    pub(super) session: Option<String>,
}

pub(super) fn read_reviewers(source: Option<&Path>) -> Result<Vec<ReviewerInput>> {
    let Some(source) = source else {
        return Ok(Vec::new());
    };
    serde_json::from_str(&read_source(source, "reviewers")?)
        .map_err(usage_ctx("parse reviewers (expected a JSON array)"))
}

/// The reviewer id of the fixer, which signs fix replies. `manual` is the main session's own pass.
pub(super) const FIX_REVIEWER: &str = "fix";

/// Whether `id` is a reviewer id: a lowercase letter, then lowercase letters, digits or
/// hyphens. A dot is not allowed, since it separates a finding id's parts.
pub(super) fn is_reviewer_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && chars.all(|char| char.is_ascii_lowercase() || char.is_ascii_digit() || char == '-')
}

/// Fails unless `name` is a review name: shaped like a reviewer id.
pub(super) fn check_review_name(name: &str) -> Result<()> {
    if is_reviewer_id(name) {
        return Ok(());
    }
    fail(format!(
        "review name must be lowercase letters, digits and hyphens, starting with a letter, such as code or writing: {name:?}"
    ))
}

pub(super) fn reviewer_number(id: &str) -> Option<u32> {
    id.strip_prefix('r')?.parse().ok()
}

fn assign_reviewers(passes: &[Pass], inputs: Vec<ReviewerInput>) -> Result<Vec<Reviewer>> {
    let known: Vec<&Reviewer> = passes.iter().flat_map(|pass| &pass.reviewers).collect();
    let mut next = known
        .iter()
        .filter_map(|reviewer| reviewer_number(&reviewer.id))
        .chain(
            inputs
                .iter()
                .filter_map(|input| input.id.as_deref().and_then(reviewer_number)),
        )
        .max()
        .unwrap_or(0);
    let mut reviewers: Vec<Reviewer> = Vec::new();
    for input in inputs {
        let id = match input.id {
            Some(id) => {
                if !is_reviewer_id(&id) {
                    return usage(format!(
                        "reviewer id must be lowercase letters, digits and hyphens, starting with a letter, such as r1, w1, manual or fix: {id}"
                    ));
                }
                id
            }
            None => {
                next += 1;
                format!("r{next}")
            }
        };
        if reviewers.iter().any(|reviewer| reviewer.id == id) {
            return usage(format!("reviewer {id} is listed twice"));
        }
        let earlier = known.iter().rev().find(|reviewer| reviewer.id == id);
        let identity = Identity {
            model: input.model,
            effort: input.effort,
            harness: input.harness,
            harness_version: input.harness_version,
            session: input.session,
        }
        .or_same_harness(
            earlier.map_or_else(Identity::default, |reviewer| reviewer.identity.clone()),
        );
        if identity.model.is_none() {
            return usage(format!("reviewer {id} needs a model"));
        }
        if identity.harness.is_none() {
            return usage(format!("reviewer {id} needs a harness"));
        }
        reviewers.push(Reviewer {
            identity: Identity {
                effort: Some(identity.effort.unwrap_or_else(|| "default".to_owned())),
                ..identity
            },
            starting_context: input.starting_context.unwrap_or_else(|| "fresh".to_owned()),
            usage: None,
            id,
        });
    }
    Ok(reviewers)
}

/// What a pass about to start records, computed before anything is written.
struct Plan {
    review: String,
    scope: Scope,
    commit: Option<String>,
    tree: String,
    base: Option<String>,
    partial: bool,
    commits: Vec<CommitInfo>,
    range_base: Option<String>,
    range_patch_id: Option<String>,
    head_patch_id: Option<String>,
}

fn plan(
    ctx: &Ctx,
    run_id: Option<&str>,
    kind: PassKind,
    base: Option<&str>,
    head: Option<&str>,
    review: &str,
) -> Result<Plan> {
    let scope = ctx.scope_at(head)?;
    let (commit, tree) = ctx.reviewed_state(&scope)?;
    let previous = scope.existing.as_ref().and_then(|target| {
        target
            .runs
            .iter()
            .find(|run| Some(run.id.as_str()) == run_id)
            .and_then(|run| run.passes.iter().rev().find(|pass| pass.is_review(review)))
    });
    let previous_head = previous.map(|pass| pass.head.clone());
    let base = match (base, kind) {
        (Some(rev), _) => Some(ctx.repo.commit(rev)?),
        (None, PassKind::Full) => scope.base.clone(),
        (None, PassKind::FixCheck | PassKind::Reveal) => {
            previous_head.clone().or_else(|| scope.base.clone())
        }
    };
    // A pass that starts after the merge-base reviews only its own delta, unless it continues a
    // whole-branch pass from that pass's head. The default branch has no merge-base: its
    // reviews always start at an explicit or earlier head and cover the branch.
    let continues = previous.is_some_and(|pass| !pass.partial) && base == previous_head;
    let partial = base != scope.base && !continues && !ctx.is_default_branch(&scope)?;
    let range_base = if partial {
        base.clone()
    } else {
        scope.base.clone()
    };
    let commits = ctx.repo.commits(base.as_deref(), &scope.head)?;
    let range_patch_id = ctx.repo.range_patch_id(range_base.as_deref(), &tree)?;
    let head_patch_id = match (&commit, commits.last()) {
        (Some(_), Some(last)) if last.sha == scope.head => last.patch_id.clone(),
        _ => None,
    };
    Ok(Plan {
        review: review.to_owned(),
        scope,
        commit,
        tree,
        base,
        partial,
        commits,
        range_base,
        range_patch_id,
        head_patch_id,
    })
}

/// What earlier passes already reviewed of the commits `plan` covers.
fn overlap(ctx: &Ctx, plan: &Plan, run_id: Option<&str>, kind: PassKind) -> Result<Value> {
    already_reviewed(
        ctx,
        &Requested {
            scope: &plan.scope,
            run: run_id,
            kind,
            review: &plan.review,
            range_base: plan.range_base.as_deref(),
            base: plan.base.as_deref(),
            commits: &plan.commits,
            tree: &plan.tree,
            range_patch_id: plan.range_patch_id.as_deref(),
            committed: plan.commit.is_some(),
        },
    )
}

/// Fails when `run` cannot take a new pass.
fn check_startable(run: &Run, run_id: &str) -> Result<()> {
    if run.ended_at.is_some() {
        return fail(format!("run {run_id} already ended"));
    }
    if let Some(open) = run.passes.iter().find(|pass| pass.ended_at.is_none()) {
        return fail(format!(
            "pass {run_id}.{} is still open; end it first",
            open.id
        ));
    }
    Ok(())
}

/// Fails when `pass start` would refuse to add a pass for `meta` to run `run_id`.
fn check_pass_start(target: &Target, run_id: &str, meta: &PassMeta) -> Result<()> {
    let run = find_run(target, run_id)?;
    check_startable(run, run_id)?;
    meta.check(run, run_id)?;
    meta.check_reviewers(&run.passes)
}

/// `pass start --dry-run`: the report `pass start` adds, and nothing written.
pub(super) fn pass_dry_run(
    ctx: &Ctx,
    run_id: Option<&str>,
    kind: PassKind,
    base: Option<&str>,
    head: Option<&str>,
    meta: &PassMeta,
) -> Result<Value> {
    if run_id.is_none() && kind != PassKind::Full {
        return usage("--run is required unless --kind is full, which starts the run");
    }
    if run_id.is_none() {
        meta.check_reviewers(&[])?;
    }
    let plan = plan(ctx, run_id, kind, base, head, &meta.review)?;
    if let Some(run_id) = run_id {
        ctx.check_first(&plan.scope, |target| check_pass_start(target, run_id, meta))?;
    }
    let already_reviewed = overlap(ctx, &plan, run_id, kind)?;
    let mut view = json!({
        "target": plan.scope.key,
        "run": run_id,
        "dry_run": true,
        "base": plan.base,
        "head": plan.scope.head,
        "partial": plan.partial,
        "commit_count": plan.commits.len(),
        "already_reviewed": already_reviewed,
    });
    if !meta.covered.is_empty() {
        view["covered_count"] = json!(meta.covered.len());
    }
    Ok(view)
}

/// The optional inputs of `pass start`: `task_type`, `implementer` and `issue` belong to the run,
/// `risk` and the reviewers to the pass.
pub(super) struct PassMeta {
    task_type: Option<TaskType>,
    risk: Option<Risk>,
    implementer: Option<String>,
    /// The host key of the issue, once `with_issue` resolved it.
    issue: Option<String>,
    reviewers: Vec<ReviewerInput>,
    /// The commits `--cover` named, once `with_cover` resolved them.
    covered: Vec<CommitPatch>,
    /// The review the pass belongs to, once `with_review` checked it.
    review: String,
}

impl PassMeta {
    pub(super) fn new(
        task_type: Option<TaskType>,
        risk: Option<Risk>,
        implementer: Option<String>,
    ) -> Result<Self> {
        Ok(Self {
            task_type,
            risk,
            implementer: implementer.map(implementer_name).transpose()?,
            issue: None,
            reviewers: Vec::new(),
            covered: Vec::new(),
            review: CODE_REVIEW.to_owned(),
        })
    }

    /// Reads `--review`; a bad name fails before anything is written.
    pub(super) fn with_review(mut self, name: Option<String>) -> Result<Self> {
        if let Some(name) = name {
            check_review_name(&name)?;
            self.review = name;
        }
        Ok(self)
    }

    /// Reads `--reviewers`; a bad file fails before anything is written.
    pub(super) fn with_reviewers(mut self, source: Option<&Path>) -> Result<Self> {
        self.reviewers = read_reviewers(source)?;
        Ok(self)
    }

    /// Fails when the reviewers cannot join a run whose passes so far are `passes`.
    pub(super) fn check_reviewers(&self, passes: &[Pass]) -> Result<()> {
        assign_reviewers(passes, self.reviewers.clone()).map(drop)
    }

    /// Resolves `--issue` to its host key; a bad key fails before anything is written.
    pub(super) fn with_issue(mut self, ctx: &Ctx, issue: Option<&str>) -> Result<Self> {
        self.issue = issue.map(|text| issue_key(ctx, text)).transpose()?;
        Ok(self)
    }

    /// Resolves `--cover` to commits of the target's range. One outside it fails before any write.
    pub(super) fn with_cover(
        mut self,
        ctx: &Ctx,
        revs: &[String],
        head: Option<&str>,
    ) -> Result<Self> {
        if revs.is_empty() {
            return Ok(self);
        }
        let scope = ctx.scope_at(head)?;
        let range = range_text(&scope);
        let commits = ctx.repo.commits(scope.base.as_deref(), &scope.head)?;
        if commits.is_empty() {
            let why = if ctx.is_default_branch(&scope)? {
                format!("{} is the default branch", scope.key)
            } else {
                format!("{} has none", scope.key)
            };
            return fail(format!(
                "--cover needs a target with commits to review; {why}, so its range {range} is empty"
            ));
        }
        for rev in revs {
            let sha = ctx.repo.commit(rev).map_err(|cause| {
                Error::new(format!(
                    "--cover {rev} is not a commit of {range}: {}",
                    cause.message
                ))
            })?;
            let Some(commit) = commits.iter().find(|commit| commit.sha == sha) else {
                return fail(not_coverable(ctx, &scope, rev, &sha)?);
            };
            if !self.covered.iter().any(|known| known.sha == sha) {
                self.covered.push(CommitPatch {
                    sha,
                    patch_id: commit.patch_id.clone(),
                });
            }
        }
        Ok(self)
    }

    /// A pass after the run's first may repeat the run-level fields, never differ, and cannot add
    /// one the run lacks. The run's first pass takes whatever it is given.
    fn check(&self, run: &Run, run_id: &str) -> Result<()> {
        if run.passes.is_empty() {
            return Ok(());
        }
        if self.task_type.is_some() && self.task_type != run.task_type {
            return fail(match run.task_type {
                Some(stored) => format!(
                    "run {run_id} has task type {}; --task-type is set by the pass that starts the run and cannot change",
                    stored.as_str()
                ),
                None => format!(
                    "run {run_id} has no task type; only the pass that starts the run can set --task-type"
                ),
            });
        }
        if self.implementer.is_some() && self.implementer != run.implementer {
            return fail(match &run.implementer {
                Some(stored) => format!(
                    "run {run_id} has implementer {stored}; --implementer is set by the pass that starts the run and cannot change"
                ),
                None => format!(
                    "run {run_id} has no implementer; only the pass that starts the run can set --implementer"
                ),
            });
        }
        self.check_issue(run, run_id)
    }

    /// Records the review in the links of `--issue`, if given, once `check_pass_start` accepts the
    /// pass.
    fn link(&self, ctx: &Ctx, scope: &Scope, run_id: &str) -> Result<()> {
        let Some(issue) = &self.issue else {
            return Ok(());
        };
        ctx.check_first(scope, |target| check_pass_start(target, run_id, self))?;
        link_review(ctx, issue, &scope.key)
    }

    /// Like `--implementer`: a later pass may repeat the run's issue, never change or add one.
    fn check_issue(&self, run: &Run, run_id: &str) -> Result<()> {
        if self.issue.is_none() || self.issue == run.issue {
            return Ok(());
        }
        fail(match &run.issue {
            Some(stored) => format!(
                "run {run_id} has issue {stored}; --issue is set by the pass that starts the run and cannot change"
            ),
            None => format!(
                "run {run_id} has no issue; only the pass that starts the run can set --issue"
            ),
        })
    }

    /// The pass that starts a run sets its run-level fields; `check` refuses a later pass that
    /// contradicts them.
    fn apply(&self, run: &mut Run, run_id: &str) -> Result<()> {
        self.check(run, run_id)?;
        if run.passes.is_empty() {
            run.task_type = self.task_type;
            run.implementer.clone_from(&self.implementer);
            run.issue.clone_from(&self.issue);
        }
        Ok(())
    }
}

/// Why `--cover <rev>`, which resolved to `sha`, names no commit `--cover` can take: a merge
/// inside `scope`'s range, or a commit outside it.
fn not_coverable(ctx: &Ctx, scope: &Scope, rev: &str, sha: &str) -> Result<String> {
    let range = range_text(scope);
    let before_base = match scope.base.as_deref() {
        Some(base) => ctx.repo.is_ancestor(sha, base)?,
        None => false,
    };
    if !before_base && ctx.repo.is_ancestor(sha, &scope.head)? {
        return Ok(format!(
            "--cover {rev} is a merge commit of {range}; name the non-merge commits it brings in"
        ));
    }
    Ok(format!(
        "--cover {rev} is not a commit of {range}; it must be a non-merge commit between the target's base and head"
    ))
}

/// `scope`'s range as `base..head`, for messages.
fn range_text(scope: &Scope) -> String {
    format!(
        "{}..{}",
        scope.base.as_deref().unwrap_or_default(),
        scope.head
    )
}

pub(super) fn pass_start(
    ctx: &Ctx,
    run_id: &str,
    kind: PassKind,
    base: Option<&str>,
    head: Option<&str>,
    meta: &PassMeta,
) -> Result<Value> {
    let plan = plan(ctx, Some(run_id), kind, base, head, &meta.review)?;
    let already_reviewed = overlap(ctx, &plan, Some(run_id), kind)?;
    let Plan {
        scope,
        commit,
        tree,
        base,
        partial,
        commits,
        range_patch_id,
        head_patch_id,
        ..
    } = plan;
    meta.link(ctx, &scope, run_id)?;
    let pass = ctx.update(&scope, |target, now| {
        let run = find_run_mut(target, run_id)?;
        check_startable(run, run_id)?;
        meta.apply(run, run_id)?;
        // A full pass opens a cycle after the run's highest cycle.
        // A fix-check or reveal joins the latest cycle of its own review.
        // A pass of another review never moves it.
        let last_of_review = run
            .passes
            .iter()
            .rev()
            .find(|pass| pass.is_review(&meta.review));
        let (cycle, number) = match (kind, last_of_review) {
            (PassKind::Full, _) => (
                run.passes.iter().map(|pass| pass.cycle).max().unwrap_or(0) + 1,
                0,
            ),
            (_, Some(last)) => {
                let number = run
                    .passes
                    .iter()
                    .filter(|pass| pass.cycle == last.cycle)
                    .map(|pass| pass.number)
                    .max()
                    .unwrap_or(0);
                (last.cycle, number + 1)
            }
            (_, None) => {
                return fail(format!(
                    "a fix-check or reveal pass needs a full pass of the {} review first",
                    meta.review
                ));
            }
        };
        let reviewers = assign_reviewers(&run.passes, meta.reviewers.clone())?;
        let pass = Pass {
            id: format!("c{cycle}p{number}"),
            cycle,
            number,
            kind,
            base,
            head: scope.head.clone(),
            tree,
            dirty: commit.is_none(),
            commits: commit_patches(&commits),
            covered: meta.covered.clone(),
            range_patch_id,
            head_patch_id,
            partial,
            reviewers,
            started_at: now.to_owned(),
            ended_at: None,
            locked: false,
            major_found: false,
            killed: Vec::new(),
            risk: meta.risk,
            review: meta.review.clone(),
        };
        run.passes.push(pass.clone());
        Ok(pass)
    })?;
    Ok(json!({
        "target": scope.key,
        "id": pass.id,
        "run": run_id,
        "pass": pass_view(&pass),
        "already_reviewed": already_reviewed,
    }))
}

/// `pass abort`: deletes the open pass of a run, and the run when that leaves it without
/// passes. The pass counts for nothing.
pub(super) fn pass_abort(
    ctx: &Ctx,
    run_id: &str,
    pass_id: Option<&str>,
    confirmed: bool,
) -> Result<Value> {
    let scope = ctx.scope()?;
    let (pass, run_removed) = ctx.update_or_plan(&scope, confirmed, |target, _| {
        let run = find_run_mut(target, run_id)?;
        let index = match pass_id {
            Some(id) => {
                let index = run
                    .passes
                    .iter()
                    .position(|pass| pass.id == id)
                    .ok_or_else(|| pass_missing(run, id))?;
                if run.passes[index].ended_at.is_some() {
                    return fail(format!(
                        "pass {run_id}.{id} already ended; only an open pass can be aborted"
                    ));
                }
                index
            }
            None => run
                .passes
                .iter()
                .position(|pass| pass.ended_at.is_none())
                .ok_or_else(|| Error::new(format!("run {run_id} has no open pass")))?,
        };
        let id = run.passes[index].id.clone();
        // A fix-check reviewer can reopen a thread or reply while its pass is still open.
        let wrote = |thread: &Thread| {
            thread.comments.iter().any(|comment| {
                matches!(
                    &comment.author,
                    Author::Agent { run: Some(run), pass: Some(pass), .. }
                        if run == run_id && *pass == id
                )
            })
        };
        if target.threads.iter().any(|thread| {
            wrote(thread)
                || thread
                    .finding
                    .as_ref()
                    .is_some_and(|finding| finding.run == run_id && finding.pass == id)
        }) {
            return fail(format!(
                "pass {run_id}.{id} has findings or replies and cannot be aborted"
            ));
        }
        let run = find_run_mut(target, run_id)?;
        let pass = run.passes.remove(index);
        let empty = run.passes.is_empty();
        if empty {
            target.runs.retain(|known| known.id != run_id);
        }
        Ok((pass, empty))
    })?;
    let mut result = json!({
        "target": scope.key,
        "id": pass.id,
        "run": run_id,
        "run_removed": run_removed,
    });
    if !confirmed {
        return Ok(output::plan(result, "abort the pass"));
    }
    result["aborted"] = json!(pass.id);
    Ok(result)
}

/// A pass without its per-commit patch-ids, which only coverage needs; `show` prints them.
pub(super) fn pass_view(pass: &Pass) -> Value {
    let mut view = json!(pass);
    if let Some(fields) = view.as_object_mut() {
        fields.remove("commits");
        fields.insert("commit_count".to_owned(), json!(pass.commits.len()));
        if fields.remove("covered").is_some() {
            fields.insert("covered_count".to_owned(), json!(pass.covered.len()));
        }
    }
    view
}

pub(super) fn pass_end(
    ctx: &Ctx,
    run_id: &str,
    pass_id: &str,
    lock: bool,
    findings: Option<&Path>,
    reviewer: Option<&str>,
) -> Result<Value> {
    let scope = ctx.scope()?;
    let (findings, usage) = match findings {
        Some(source) => read_pass_input(source)?,
        None => (Vec::new(), Vec::new()),
    };
    // Group by reviewer, keeping input order, so each reviewer's ids number in order; the
    // output lists ids in input order.
    let mut groups: Vec<ReviewerGroup> = Vec::new();
    let mut is_killed = Vec::new();
    let mut linked: Vec<String> = Vec::new();
    for (index, mut finding) in findings.into_iter().enumerate() {
        let id = finding
            .reviewer
            .take()
            .or_else(|| reviewer.map(str::to_owned))
            .ok_or_else(|| {
                Error::usage(format!(
                    "finding {index}: no reviewer; add one or --reviewer"
                ))
            })?;
        is_killed.push(finding.reason.is_some());
        if let Some(issue) = swap_in_host_issue_key(ctx, &mut finding)?
            && !linked.contains(&issue)
        {
            linked.push(issue);
        }
        add_to_group(&mut groups, id, index, finding);
    }
    let end = PassEnd {
        ids: (run_id, pass_id),
        is_killed,
        usage,
        lock,
    };
    if !linked.is_empty() {
        // A pass end its run or pass refuses links nothing: dry-run it on a copy first.
        ctx.check_first(&scope, |target| {
            end.apply(&mut target.clone(), groups.clone(), &clock::now()?)
                .map(drop)
        })?;
    }
    for issue in &linked {
        link_review(ctx, issue, &scope.key)?;
    }
    let (pass, added, killed) = ctx.update(&scope, |target, now| end.apply(target, groups, now))?;
    Ok(json!({
        "target": scope.key,
        "id": pass.id,
        "run": run_id,
        "pass": pass_view(&pass),
        "added": added,
        "killed": killed,
    }))
}

/// What `pass end` writes to the pass `ids`: its findings, usage and closing fields.
struct PassEnd<'a> {
    ids: (&'a str, &'a str),
    /// Whether the finding at each input position is a killed one.
    is_killed: Vec<bool>,
    usage: Vec<UsageInput>,
    lock: bool,
}

impl PassEnd<'_> {
    /// Stores the findings and closes the pass; returns it with the new and the killed ids.
    fn apply(
        &self,
        target: &mut Target,
        groups: Vec<ReviewerGroup>,
        now: &str,
    ) -> Result<(Pass, Vec<String>, Vec<String>)> {
        let (run_id, pass_id) = self.ids;
        let ids = store_findings(target, self.ids, groups, now)?;
        let (killed, added): (Vec<_>, Vec<_>) = ids
            .into_iter()
            .enumerate()
            .partition(|(index, _)| self.is_killed[*index]);
        let added: Vec<String> = added.into_iter().map(|(_, id)| id).collect();
        let killed: Vec<String> = killed.into_iter().map(|(_, id)| id).collect();
        let major = major_found(target, run_id, pass_id);
        let pass = find_pass_mut(target, run_id, pass_id)?;
        if pass.ended_at.is_some() {
            return fail(format!("pass {run_id}.{pass_id} already ended"));
        }
        record_usage(pass, &self.usage, pass_id)?;
        pass.ended_at = Some(now.to_owned());
        pass.locked = self.lock;
        pass.major_found = major;
        Ok((pass.clone(), added, killed))
    }
}

/// One reviewer's id, the input positions of its findings and the findings.
type ReviewerGroup = (String, Vec<usize>, Vec<FindingInput>);

/// Appends `finding`, the one at input position `index`, to the group of `reviewer`.
fn add_to_group(
    groups: &mut Vec<ReviewerGroup>,
    reviewer: String,
    index: usize,
    finding: FindingInput,
) {
    match groups.iter_mut().find(|(known, _, _)| *known == reviewer) {
        Some((_, indexes, group)) => {
            indexes.push(index);
            group.push(finding);
        }
        None => groups.push((reviewer, vec![index], vec![finding])),
    }
}

/// Adds each group's findings to the pass `(run, pass)` and returns the new ids in input order.
fn store_findings(
    target: &mut Target,
    (run_id, pass_id): (&str, &str),
    groups: Vec<ReviewerGroup>,
    now: &str,
) -> Result<Vec<String>> {
    let total = groups.iter().map(|(_, indexes, _)| indexes.len()).sum();
    let mut ids = vec![String::new(); total];
    for (reviewer, indexes, group) in groups {
        let killed: Vec<bool> = group.iter().map(|item| item.reason.is_some()).collect();
        let (new, dead) = add_findings(target, run_id, pass_id, &reviewer, group, now)?;
        let (mut new, mut dead) = (new.into_iter(), dead.into_iter());
        for (index, is_killed) in indexes.into_iter().zip(killed) {
            let next = if is_killed { dead.next() } else { new.next() };
            ids[index] = next.unwrap_or_default();
        }
    }
    Ok(ids)
}

/// Stores each reported usage on the reviewer it names in the pass.
fn record_usage(pass: &mut Pass, usage: &[UsageInput], pass_id: &str) -> Result<()> {
    for spent in usage {
        let id = spent.reviewer.as_str();
        let reviewer = pass
            .reviewers
            .iter_mut()
            .find(|reviewer| reviewer.id == id)
            .ok_or_else(|| Error::new(format!("usage: reviewer {id} is not in pass {pass_id}")))?;
        reviewer.usage = Some(spent.usage());
    }
    Ok(())
}

/// Replaces the finding's issue text with its host key and returns that key.
fn swap_in_host_issue_key(ctx: &Ctx, finding: &mut FindingInput) -> Result<Option<String>> {
    finding.issue = finding
        .issue
        .take()
        .map(|text| issue_key(ctx, &text))
        .transpose()?;
    Ok(finding.issue.clone())
}

/// `pass end --findings` input: a findings array, or `{"findings": [...], "usage": [...]}`.
pub(super) fn read_pass_input(source: &Path) -> Result<(Vec<FindingInput>, Vec<UsageInput>)> {
    let value: Value = serde_json::from_str(&read_source(source, "findings")?)
        .map_err(usage_ctx("parse findings JSON"))?;
    match value {
        Value::Object(mut fields)
            if fields.contains_key("findings") || fields.contains_key("usage") =>
        {
            if let Some(other) = fields
                .keys()
                .find(|key| *key != "findings" && *key != "usage")
            {
                return usage(format!(
                    "unknown field {other}; expected findings and usage"
                ));
            }
            let findings = parse_findings(fields.remove("findings").unwrap_or(json!([])), true)?;
            let usage = serde_json::from_value(fields.remove("usage").unwrap_or(json!([])))
                .map_err(usage_ctx(format!("parse usage ({USAGE_FIELDS})")))?;
            Ok((findings, usage))
        }
        value => Ok((parse_findings(value, true)?, Vec::new())),
    }
}
