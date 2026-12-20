//! `agt qa`: QA runs and their checks (what was tested, where, and the outcome), the threads a
//! check found, and the QA approval. They live in the review target, so threads, `status` and
//! `publish` are shared with the review.

use std::collections::HashSet;

use serde_json::{Value, json};

use super::approve::is_open;
use super::edit::{delete, edit};
use super::findings::{self, Workflow, author, linked_issue};
use super::input::{implementer_name, limited};
use super::report::{self, Section};
use super::view::{Locator, threads_prompt};
use super::{
    Ctx, Opening, auto, find_in, find_in_mut, fresh_id, only_open_run, open_ctx, publish,
    run_of_id, sync, sync_first_for, usage, view,
};
use crate::core::error::{Error, Result, fail};
use crate::core::output::{self, Format, Output};
use crate::core::text::argument_or_stdin;
use crate::forge::auto::Offline;
use crate::review::cli::{
    AuthorArgs, CheckArgs, CommentArgs, PublishScope, QaCli, QaCommand, QaFindingArgs, QaListArgs,
    QaRunAction, SyncArgs,
};
use crate::store::model::{
    Author, Check, Outcome, QaApproval, QaRun, Target, Thread, ThreadType, last_number,
};

const QA_ID_PREFIX: &str = "qa-";
const QA_ID_CHARS: usize = 4;

pub fn run_qa(cli: QaCli) -> Result<Output> {
    let reading = matches!(
        cli.command,
        QaCommand::List { .. } | QaCommand::Show { .. } | QaCommand::Status { .. }
    );
    let preview = matches!(
        cli.command,
        QaCommand::Publish { dry_run: true, .. } | QaCommand::Sync(SyncArgs { dry_run: true, .. })
    );
    let publishing = matches!(cli.command, QaCommand::Publish { .. } | QaCommand::Sync(_));
    if publishing {
        Offline::current().forbid("qa sync and publish")?;
    }
    if let QaCommand::Status { sync, report, .. } = &cli.command
        && sync.sync
    {
        Offline::current().forbid("qa status --sync")?;
        sync_first_for(&cli.selection, Some(report), sync)?;
    }
    let mut ctx = open_ctx(
        cli.selection,
        Opening {
            read_only: reading || preview,
            // Publish writes no git objects and needs `merge-tree` for its records' coverage.
            scratch_git: reading || publishing,
            preview,
            reading,
            run: run_hint(&cli.command),
            report: match &cli.command {
                QaCommand::Status { report, .. } => Some(report),
                _ => None,
            },
        },
    )?;
    let value = match cli.command {
        QaCommand::Run {
            action:
                QaRunAction::Start {
                    env,
                    tester,
                    implementer,
                    round,
                    issue,
                },
        } => run_start(
            &ctx,
            RunStart {
                env,
                tester,
                implementer,
                round,
                issue,
            },
        )?,
        QaCommand::Run {
            action: QaRunAction::End { run, usage },
        } => {
            let run = only_open_run(&ctx, run, true)?;
            let usage = usage::read_role_usage_opt(usage.as_deref())?;
            let mut ended = run_end(&ctx, &run, usage)?;
            auto::publish_ended(&mut ctx, &run, Offline::current());
            let mut ended_status = status(&ctx, None)?;
            if let Some(fields) = ended_status.as_object_mut() {
                fields.remove("commits");
                fields.remove("qa_runs");
            }
            ended["status"] = ended_status;
            ended
        }
        QaCommand::Check(args) => check(&ctx, args)?,
        QaCommand::Finding(args) => finding(&ctx, args)?,
        QaCommand::Comment(args) => {
            findings::comment(&ctx, &args.comment, true, args.check.as_deref())?
        }
        QaCommand::Reply(args) => findings::reply(&ctx, &args, true)?,
        QaCommand::Edit(args) => edit(&ctx, &args)?,
        QaCommand::Delete(args) => delete(&ctx, &args)?,
        QaCommand::Resolve(args) => findings::resolve(&ctx, &args, true)?,
        QaCommand::List(args) => return list(&ctx, &args),
        QaCommand::Show { id } => view::show(&ctx, &id)?,
        QaCommand::Status { head, report, .. } => {
            return report::run(
                &mut ctx,
                &report,
                Section::Qa,
                report::Shown {
                    head: head.as_deref(),
                    ..report::Shown::default()
                },
            );
        }
        QaCommand::Sync(args) => sync::sync_command(&ctx, &args)?,
        QaCommand::Approve => approve(&ctx)?,
        QaCommand::Publish {
            dry_run,
            not_own,
            scope: PublishScope { only, pr, remote },
        } => publish::publish(
            &mut ctx,
            pr.as_deref(),
            remote.as_deref(),
            &publish::Options {
                dry_run,
                not_own,
                keep_not_own_local: false,
                only,
                approval: None,
                run: None,
                what: "publish",
            },
        )?,
    };
    Ok(Output::Json(value))
}

/// The QA run a command names, through `--run` or an id that starts with one (`qa-xxxx...`).
fn run_hint(command: &QaCommand) -> Option<String> {
    let from_id = |id: &str| run_of_id(id, is_qa_run_id);
    match command {
        QaCommand::Run {
            action: QaRunAction::End { run, .. },
        } => run.clone(),
        QaCommand::Check(args) => args.run.clone(),
        QaCommand::Finding(args) => from_id(&args.check),
        QaCommand::Comment(args) => args.check.as_deref().and_then(from_id),
        QaCommand::Reply(args) => from_id(&args.id),
        QaCommand::Edit(args) => from_id(&args.id),
        QaCommand::Delete(args) => from_id(&args.id),
        QaCommand::Resolve(args) => args.ids.first().and_then(|id| from_id(id)),
        QaCommand::List(args) => args.run.clone(),
        QaCommand::Show { id } => from_id(id),
        _ => None,
    }
}

fn is_qa_run_id(text: &str) -> bool {
    text.len() == QA_ID_PREFIX.len() + QA_ID_CHARS && text.starts_with(QA_ID_PREFIX)
}

/// The latest check of one name, and whether it ran against the state being evaluated.
pub(super) struct CheckState<'a> {
    pub(super) run: &'a QaRun,
    pub(super) check: &'a Check,
    pub(super) current: bool,
}

/// The latest check of each name, in the order the names were first tested. A check is current
/// when it ran against `tree`, so a rebase that changes no content keeps it.
pub(super) fn latest<'a>(runs: &[&'a QaRun], tree: Option<&str>) -> Vec<CheckState<'a>> {
    let mut latest: Vec<CheckState> = Vec::new();
    for run in runs {
        for check in &run.checks {
            let state = CheckState {
                run,
                check,
                current: tree == Some(check.tree.as_str()),
            };
            match latest
                .iter_mut()
                .find(|known| known.check.name == check.name)
            {
                Some(known) if known.check.recorded_at <= check.recorded_at => *known = state,
                Some(_) => {}
                None => latest.push(state),
            }
        }
    }
    latest
}

/// Threads a QA check found.
pub(super) fn qa_threads(target: &Target) -> impl Iterator<Item = &Thread> {
    target
        .threads
        .iter()
        .filter(|thread| thread.check.is_some())
}

/// The run's environment with the check's facts added, a check's value replacing the run's.
pub(super) fn environment(run: &QaRun, check: &Check) -> Vec<String> {
    let key = |fact: &String| {
        fact.split_once('=')
            .map_or(fact.clone(), |(key, _)| key.to_owned())
    };
    let mut facts: Vec<String> = run
        .env
        .iter()
        .filter(|fact| !check.env.iter().any(|own| key(own) == key(fact)))
        .cloned()
        .collect();
    facts.extend(check.env.iter().cloned());
    facts
}

/// Why QA cannot approve `tree`: no checks, a failing, blocked or stale latest check, or an open
/// blocking thread a check found.
fn blockers(target: &Target, tree: Option<&str>) -> Vec<String> {
    let runs: Vec<&QaRun> = target.qa_runs.iter().collect();
    let states = latest(&runs, tree);
    let mut reasons = Vec::new();
    if states.is_empty() {
        reasons.push("no checks recorded".to_owned());
    }
    for state in &states {
        let check = state.check;
        if check.outcome.blocks_approval() {
            reasons.push(format!(
                "{} {}: {}",
                check.id,
                check.outcome.as_str(),
                check.name
            ));
        } else if !state.current {
            reasons.push(format!("{} is stale: {}", check.id, check.name));
        }
    }
    for thread in
        qa_threads(target).filter(|thread| is_open(thread) && thread.kind.blocks_approval())
    {
        reasons.push(format!("{} is open", thread.id));
    }
    reasons
}

/// A check's report; its `issue` appears only when set.
fn check_view(state: &CheckState) -> Value {
    let check = state.check;
    let mut view = json!({
        "id": check.id,
        "name": check.name,
        "kind": check.kind,
        "outcome": check.outcome,
        "current": state.current,
        "head": check.head,
        "env": environment(state.run, check),
        "evidence": check.evidence,
        "note": check.note,
        "recorded_at": check.recorded_at,
    });
    if let (Some(fields), Some(issue)) = (view.as_object_mut(), &check.issue) {
        fields.insert("issue".to_owned(), json!(issue));
    }
    view
}

fn thread_view(thread: &Thread) -> Value {
    json!({
        "id": thread.id,
        "type": thread.kind,
        "severity": thread.severity,
        "check": thread.check,
        "open": is_open(thread),
        "resolution": thread.resolution,
        "body": thread.comments.first().map(|first| first.body.as_str()),
    })
}

/// The QA state of `target` at `head` (with tree `tree`); `null` when nothing was tested.
pub(super) fn qa_state(target: Option<&Target>, head: &str, tree: Option<&str>) -> Value {
    let Some(target) = target.filter(|target| !target.qa_runs.is_empty()) else {
        return Value::Null;
    };
    let runs: Vec<&QaRun> = target.qa_runs.iter().collect();
    let states = latest(&runs, tree);
    let tally = |outcome: Outcome| {
        states
            .iter()
            .filter(|state| state.check.outcome == outcome)
            .count()
    };
    let blockers = blockers(target, tree);
    json!({
        "checks": states.iter().map(check_view).collect::<Vec<_>>(),
        "pass": tally(Outcome::Pass),
        "fail": tally(Outcome::Fail),
        "blocked": tally(Outcome::Blocked),
        "skipped": tally(Outcome::Skipped),
        "stale": states.iter().filter(|state| !state.current).count(),
        "open_threads": qa_threads(target)
            .filter(|thread| is_open(thread))
            .map(|thread| thread.id.as_str())
            .collect::<Vec<_>>(),
        "approvable": blockers.is_empty(),
        "blockers": blockers,
        "approved": target
            .qa_runs
            .iter()
            .any(|run| run.approval.as_ref().is_some_and(|approval| approval.head == head)),
        "runs": target
            .qa_runs
            .iter()
            .map(run_summary)
            .collect::<Vec<_>>(),
    })
}

/// A QA run's id, whether it ended and, when set, its `implementer`, `round` and `issue`.
fn run_summary(run: &QaRun) -> Value {
    let mut summary = json!({ "id": run.id, "ended": run.ended_at.is_some() });
    add_qa_meta(&mut summary, run);
    summary
}

/// Adds the run's `implementer`, `round` and `issue` to `view`; an unset field adds nothing.
fn add_qa_meta(view: &mut Value, run: &QaRun) {
    if let Some(fields) = view.as_object_mut() {
        if let Some(implementer) = &run.implementer {
            fields.insert("implementer".to_owned(), json!(implementer));
        }
        if let Some(round) = run.round {
            fields.insert("round".to_owned(), json!(round));
        }
        if let Some(issue) = &run.issue {
            fields.insert("issue".to_owned(), json!(issue));
        }
    }
}

/// `key=value` facts, each with a key.
fn facts(env: Vec<String>) -> Result<Vec<String>> {
    env.into_iter()
        .map(|fact| match fact.split_once('=') {
            Some((key, _)) if !key.trim().is_empty() => limited(fact, "--env"),
            _ => crate::core::error::usage(format!("--env must be key=value: {fact}")),
        })
        .collect()
}

/// A tester or finder: the flags' author, an agent tied to `run` so its run's publish posts its
/// threads.
/// The QA run holding check `check`.
pub(super) fn check_run<'a>(target: &'a Target, check: &str) -> Result<&'a QaRun> {
    target
        .qa_runs
        .iter()
        .find(|run| run.checks.iter().any(|known| known.id == check))
        .ok_or_else(|| {
            Error::not_found_in(format!("check {check}"), format!("target {}", target.key))
        })
}

pub(super) fn qa_author(
    args: &AuthorArgs,
    target: &Target,
    default: Option<Author>,
    run: Option<&str>,
) -> Result<Author> {
    if args.reviewer.is_some() {
        return crate::core::error::usage(
            "--reviewer names a review pass reviewer; QA takes --model and --harness",
        );
    }
    let mut found = author(args, target, default, Workflow::Qa)?;
    if let (Author::Agent { run: owner, .. }, Some(run)) = (&mut found, run) {
        *owner = Some(run.to_owned());
    }
    Ok(found)
}

/// The flags of `qa run start`.
struct RunStart {
    env: Vec<String>,
    tester: AuthorArgs,
    implementer: Option<String>,
    round: Option<u32>,
    issue: Option<String>,
}

fn run_start(ctx: &Ctx, start: RunStart) -> Result<Value> {
    let RunStart {
        env,
        tester,
        implementer,
        round,
        issue,
    } = start;
    let scope = ctx.scope()?;
    let env = facts(env)?;
    let implementer = implementer.map(implementer_name).transpose()?;
    let default = ctx.default_author()?;
    ctx.check_first(&scope, |target| {
        qa_author(&tester, target, default.clone(), None).map(drop)
    })?;
    // QA run ids are unique in the repository, so `--run` alone finds the target.
    let taken: HashSet<String> = ctx
        .store
        .targets(&ctx.dir)?
        .into_iter()
        .flat_map(|target| target.qa_runs.into_iter().map(|run| run.id))
        .collect();
    let issue = linked_issue(ctx, issue.as_deref(), &scope.key)?;
    let run = ctx.update(&scope, |target, now| {
        let id = fresh_id(
            &taken,
            |id| target.qa_runs.iter().any(|run| run.id == id),
            || crate::core::random::token(QA_ID_PREFIX, QA_ID_CHARS),
        );
        let run = QaRun {
            tester: qa_author(&tester, target, default, Some(&id))?,
            id,
            started_at: now.to_owned(),
            ended_at: None,
            env,
            checks: Vec::new(),
            record: None,
            approval: None,
            publication_target: None,
            usage: Vec::new(),
            implementer,
            round,
            issue,
        };
        target.qa_runs.push(run.clone());
        Ok(run)
    })?;
    let mut started =
        json!({ "target": scope.key, "id": run.id, "run": run.id, "tester": run.tester });
    add_qa_meta(&mut started, &run);
    Ok(started)
}

/// Fails unless QA run `id` exists and has not ended.
fn open_qa_run<'a>(target: &'a Target, id: &str) -> Result<&'a QaRun> {
    let run = find_in(&target.key, &target.qa_runs, id)?;
    if run.ended_at.is_some() {
        return fail(format!("QA run {id} already ended"));
    }
    Ok(run)
}

fn run_end(ctx: &Ctx, id: &str, usage: Vec<crate::store::model::RoleUsage>) -> Result<Value> {
    let scope = ctx.scope()?;
    let run = ctx.update(&scope, |target, now| {
        let run = find_in_mut(&target.key, &mut target.qa_runs, id)?;
        if run.ended_at.is_some() {
            return fail(format!("QA run {id} already ended"));
        }
        run.ended_at = Some(now.to_owned());
        run.usage = usage;
        Ok(run.clone())
    })?;
    Ok(json!({ "target": scope.key, "id": run.id, "run": run }))
}

fn check(ctx: &Ctx, args: CheckArgs) -> Result<Value> {
    let scope = ctx.scope()?;
    if !scope.head_known {
        return crate::core::error::usage(
            "a check needs a head: check out the branch or pass --target",
        );
    }
    let run = only_open_run(ctx, args.run.clone(), true)?;
    let name = limited(args.name.trim().to_owned(), "--name")?;
    if name.is_empty() {
        return crate::core::error::usage("--name must not be empty");
    }
    let steps = match &args.steps {
        Some(steps) => Some(limited(argument_or_stdin(steps, "steps")?, "--steps")?),
        None => None,
    };
    let command = args
        .command
        .map(|command| limited(command, "--command"))
        .transpose()?;
    let note = args.note.map(|note| limited(note, "--note")).transpose()?;
    let evidence = args
        .evidence
        .into_iter()
        .map(|item| limited(item, "--evidence"))
        .collect::<Result<Vec<_>>>()?;
    let env = facts(args.env)?;
    ctx.check_first(&scope, |target| open_qa_run(target, &run).map(drop))?;
    let (head, tree) = ctx.reviewed_state(&scope)?;
    let issue = linked_issue(ctx, args.issue.as_deref(), &scope.key)?;
    let check = ctx.update(&scope, |target, now| {
        open_qa_run(target, &run)?;
        let run = find_in_mut(&target.key, &mut target.qa_runs, &run)?;
        let prefix = format!("{}.k", run.id);
        let number = last_number(run.checks.iter().map(|check| &check.id), &prefix) + 1;
        let check = Check {
            id: format!("{prefix}{number}"),
            name,
            kind: args.kind,
            steps,
            command,
            env,
            outcome: args.outcome,
            evidence,
            note,
            head,
            tree,
            recorded_at: now.to_owned(),
            issue,
        };
        run.checks.push(check.clone());
        Ok(check)
    })?;
    Ok(json!({ "target": scope.key, "id": check.id, "check": check }))
}

/// Who found a QA finding on `check`: the author flags, else the tester of the check's run.
pub(super) fn finding_author(
    flags: &AuthorArgs,
    target: &Target,
    default: Option<Author>,
    check: &str,
) -> Result<Author> {
    let run = check_run(target, check)?;
    if flags.is_set() {
        qa_author(flags, target, default, Some(&run.id))
    } else {
        Ok(run.tester.clone())
    }
}

fn finding(ctx: &Ctx, args: QaFindingArgs) -> Result<Value> {
    if args.kind == ThreadType::Bug && args.severity.is_none() {
        return crate::core::error::usage("a bug needs --severity");
    }
    let comment = CommentArgs {
        body: args.body,
        kind: args.kind,
        severity: args.severity,
        path: None,
        line: None,
        old_line: None,
        side: None,
        start_line: None,
        commit: None,
        issue: args.issue,
        author: args.author,
    };
    findings::comment(ctx, &comment, true, Some(&args.check))
}

/// The tree checks are judged against: `--head`'s, else the work tree of a checked-out branch.
fn evaluated(ctx: &Ctx, head: Option<&str>) -> Result<Option<(String, String)>> {
    if let Some(rev) = head {
        let head = ctx.repo.commit(rev)?;
        let tree = ctx.repo.tree_of(&head)?;
        return Ok(Some((head, tree)));
    }
    let scope = ctx.scope()?;
    if !scope.head_known {
        return Ok(None);
    }
    let (_, tree) = ctx.reviewed_state(&scope)?;
    Ok(Some((scope.head, tree)))
}

/// The QA status, with every commit and whether a check covers it, and every QA run with its
/// checks.
pub(super) fn status(ctx: &Ctx, head: Option<&str>) -> Result<Value> {
    let scope = ctx.scope()?;
    let evaluated = evaluated(ctx, head)?;
    let (head, tree) = match &evaluated {
        Some((head, tree)) => (head.as_str(), Some(tree.as_str())),
        None => ("", None),
    };
    let history = if head.is_empty() {
        Vec::new()
    } else {
        ctx.repo.log(scope.base.as_deref(), head)?
    };
    let mut status = json!({
        "target": scope.existing.as_ref().map(|_| &scope.key),
        "head": (!head.is_empty()).then_some(head),
        "qa": qa_state(scope.existing.as_ref(), head, tree),
    });
    report::extend(&mut status, ctx, scope.existing.as_ref(), &history);
    report::add_commits(&mut status, &history);
    status["qa_runs"] = json!(
        scope
            .existing
            .as_ref()
            .map_or(&[][..], |target| &target.qa_runs)
    );
    Ok(status)
}

fn list(ctx: &Ctx, args: &QaListArgs) -> Result<Output> {
    let scope = ctx.scope()?;
    let tree = evaluated(ctx, None)?.map(|(_, tree)| tree);
    let target = scope.existing.as_ref();
    if let (Some(run), Some(target)) = (&args.run, target) {
        find_in(&target.key, &target.qa_runs, run)?;
    }
    let in_run = |id: &str| {
        args.run
            .as_deref()
            .is_none_or(|run| run_of_id(id, is_qa_run_id).as_deref() == Some(run))
    };
    let runs: Vec<&QaRun> = target
        .into_iter()
        .flat_map(|target| &target.qa_runs)
        .filter(|run| in_run(&run.id))
        .collect();
    let threads: Vec<&Thread> = target
        .into_iter()
        .flat_map(qa_threads)
        .filter(|thread| !args.open || is_open(thread))
        .filter(|thread| thread.check.as_deref().is_none_or(in_run))
        .take(crate::core::shape::row_limit(args.limit))
        .collect();
    let checks = latest(&runs, tree.as_deref());
    // Only an explicit `--format text` or `--format table` prints text, as `review list` does.
    if matches!(
        output::explicit_format(),
        Some(Format::Text | Format::Table)
    ) {
        let mut locator = Locator {
            repo: &ctx.repo,
            head: scope.head_known.then(|| scope.head.clone()),
            diffs: Default::default(),
        };
        return Ok(Output::Text(list_text(
            &scope.key,
            &checks,
            &threads,
            &mut locator,
        )));
    }
    Ok(Output::Json(json!({
        "target": target.map(|_| &scope.key),
        "runs": runs.iter().map(|run| run_summary(run)).collect::<Vec<_>>(),
        "checks": checks.iter().map(check_view).collect::<Vec<_>>(),
        "count": threads.len(),
        "threads": threads.iter().map(|thread| thread_view(thread)).collect::<Vec<_>>(),
    })))
}

/// `qa list` as plain text: the latest check of each name, then the QA threads.
fn list_text(
    key: &str,
    checks: &[CheckState],
    threads: &[&Thread],
    locator: &mut Locator,
) -> String {
    let mut out = format!("QA checks for {key} ({}):\n", checks.len());
    if checks.is_empty() {
        out.push_str("- none\n");
    }
    for state in checks {
        let check = state.check;
        let age = if state.current { "current" } else { "stale" };
        out.push_str(&format!(
            "- {} [{}] {} ({age})\n",
            check.id,
            check.outcome.as_str(),
            check.name
        ));
    }
    out.push('\n');
    out.push_str(&threads_prompt(
        &format!("QA threads for {key}"),
        threads,
        locator,
    ));
    out
}

fn approve(ctx: &Ctx) -> Result<Value> {
    let scope = ctx.scope()?;
    if !scope.head_known {
        return crate::core::error::usage(
            "approve needs a head: check out the branch or pass --target",
        );
    }
    let (commit, tree) = ctx.reviewed_state(&scope)?;
    let Some(head) = commit else {
        return fail("the work tree has uncommitted changes; QA approves a commit");
    };
    let blockers = scope.existing.as_ref().map_or_else(
        || vec!["no checks recorded".to_owned()],
        |target| blockers(target, Some(&tree)),
    );
    if !blockers.is_empty() {
        return fail(format!("QA approval is blocked: {}", blockers.join("; ")));
    }
    let approval = ctx.update(&scope, |target, now| {
        let run = target
            .qa_runs
            .last_mut()
            .ok_or_else(|| Error::new("no QA run to approve"))?;
        let approval = QaApproval {
            head: head.clone(),
            approved_at: now.to_owned(),
        };
        run.approval = Some(approval.clone());
        Ok(json!({ "run": run.id, "approval": approval }))
    })?;
    Ok(json!({ "target": scope.key, "id": approval["run"], "approved": approval }))
}
