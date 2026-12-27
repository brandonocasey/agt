use std::collections::HashSet;
use std::path::PathBuf;

use serde_json::Value;

use crate::core::error::{Error, Result, usage};
use crate::core::output::{Confirm, Output};
use crate::core::text::cut;
use crate::git::Repo;
use crate::review::cli::{
    AuthorArgs, Cli, Command, FindingAction, PassAction, PublishScope, ReportArgs, RunAction,
    Selection, StartArgs, StatusArgs, StatusCli, SyncArgs, SyncFirst,
};
use crate::store::model::{
    KilledFinding, Pass, PassKind, QaRun, Reveal, Run, Severity, Target, TargetKind, Thread,
    ThreadType,
};
use crate::store::{Namespace, Store};

mod approve;
mod auto;
mod edit;
mod findings;
mod gate;
mod input;
mod packet;
pub mod prune;
mod publish;
mod qa;
mod report;
mod run;

pub fn run(cli: Cli) -> Result<Output> {
    // The packet reads git alone: it opens no store and runs no sync.
    if let Command::Packet(args) = &cli.command {
        return packet::packet(&cli.selection, args);
    }
    run_with(cli, Section::Review)
}
mod scope;
mod status;
mod sync;
mod usage;
mod view;
use self::approve::approve;
use self::edit::{delete, edit};
use self::findings::{comment, finding_kill, reply, resolve};
pub use self::gate::{
    SetupScope, branch_review, import_pull, setup_status, stored_default_branch, stored_pull_url,
};
pub use self::packet::rule_paths;

/// The key of every stored review target of this repository, read without writing.
pub fn target_keys() -> Result<Vec<String>> {
    let repo = Repo::discover()?;
    let store = Store::inspect_repo(Namespace::Reviews, &repo)?;
    let dir = store.repo_dir(&repo.repo_key()?)?;
    Ok(store
        .targets(&dir)?
        .into_iter()
        .map(|target| target.key)
        .collect())
}
pub use self::qa::run_qa;
use self::report::{Section, Shown};
use self::run::{PassMeta, pass_abort, pass_dry_run, pass_end, pass_start, run_end, run_start};
use self::status::{brief_status, status};
use self::view::{list, show};

struct Ctx {
    repo: Repo,
    read_only: bool,
    store: Store,
    repo_key: String,
    dir: PathBuf,
    selection: Selection,
}

/// The target a command works on, with the base and head it is evaluated at.
struct Scope {
    key: String,
    kind: TargetKind,
    branch: Option<String>,
    birth: Option<String>,
    base: Option<String>,
    head: String,
    /// False only for a reading command on a branch target with no branch, PR/MR head or
    /// pass; `head` is then empty.
    head_known: bool,
    /// The default branch the base was taken against: `--default-branch`, else the target's.
    default_branch: Option<String>,
    existing: Option<Target>,
}

/// `agt status`: the review command's status over review and QA together.
pub fn run_status(cli: StatusCli) -> Result<Output> {
    run_with(
        Cli {
            selection: cli.selection,
            command: Command::Status(cli.status),
        },
        Section::All,
    )
}

/// `--sync` before a read: imports the PR/MR that `--pr`, a NAME that is a PR/MR, or the NAME's
/// target names, through its own writable repository so the read itself stays read-only.
fn sync_first_for(
    selection: &Selection,
    report: Option<&ReportArgs>,
    first: &SyncFirst,
) -> Result<()> {
    let mut writer = Ctx::new(selection.clone(), false, false, false)?;
    let mut pr = first.pr.clone();
    if let Some(args) = report {
        report::check_flags(
            selection.target.is_some() || selection.range.is_some(),
            args,
        )?;
        if args.all {
            return crate::core::error::usage(
                "--sync syncs one PR/MR and cannot be combined with --all",
            );
        }
        // A NAME that is a PR/MR is the one to import, as `sync --pr` would, even before
        // its branch has a target here.
        let name_pr = args
            .name
            .as_deref()
            .filter(|name| pr.is_none() && crate::forge::parse_pr(name).is_ok());
        if let Some(name) = name_pr {
            pr = Some(name.to_owned());
        } else if args.name.is_some() {
            report::select(&mut writer, args)?;
            let pinned = writer.selection.target.clone();
            let has_review = match &pinned {
                Some(key) => writer
                    .store
                    .load(&writer.dir, key)?
                    .is_some_and(|target| target.review.is_some()),
                None => true,
            };
            if !has_review && first.pr.is_none() {
                return crate::core::error::usage(
                    "--sync needs a NAME whose target has a PR/MR; pass --pr",
                );
            }
        }
    }
    sync::sync(&writer, pr.as_deref(), first.remote.as_deref())?;
    Ok(())
}

fn run_with(cli: Cli, section: Section) -> Result<Output> {
    let cli = Cli {
        selection: cli.selection,
        command: cli.command.canonical(),
    };
    let approving = matches!(
        &cli.command,
        Command::Publish { approval, .. } if approval.approve
    );
    let dry_pass = matches!(
        &cli.command,
        Command::Pass {
            action: PassAction::Start { start, .. }
        } if start.dry_run
    );
    let dry_sync = matches!(&cli.command, Command::Sync(SyncArgs { dry_run: true, .. }));
    let reading = matches!(
        cli.command,
        Command::Status(_) | Command::List(_) | Command::Show { .. }
    );
    let read_only = dry_pass
        || dry_sync
        || reading
        || matches!(cli.command, Command::Publish { dry_run: true, .. }) && !approving;
    // Publish writes no git objects and needs `merge-tree` for its records' coverage.
    let scratch_git = read_only || matches!(cli.command, Command::Publish { .. });
    if matches!(cli.command, Command::Sync { .. } | Command::Publish { .. }) {
        crate::forge::auto::Offline::current().forbid("review sync and publish")?;
    }
    let sync_first = match &cli.command {
        Command::Status(StatusArgs { sync, .. }) => Some(sync),
        Command::List(args) => Some(&args.sync),
        _ => None,
    }
    .filter(|first| first.sync);
    if sync_first.is_some() {
        crate::forge::auto::Offline::current().forbid("review status and list --sync")?;
    }
    let preview =
        dry_sync || matches!(cli.command, Command::Publish { dry_run: true, .. }) && !approving;
    // `--sync` writes through its own repository so the read itself stays read-only.
    if let Some(first) = sync_first {
        let report = match &cli.command {
            Command::Status(args) => Some(&args.report),
            _ => None,
        };
        sync_first_for(&cli.selection, report, first)?;
    }
    let mut ctx = open_ctx(
        cli.selection,
        Opening {
            read_only,
            scratch_git,
            preview,
            reading,
            run: run_hint(&cli.command),
            report: match &cli.command {
                Command::Status(args) => Some(&args.report),
                _ => None,
            },
        },
    )?;
    let status_selection = ctx.selection.clone();
    let value = match cli.command {
        Command::Run {
            action:
                RunAction::End {
                    run,
                    reveal_agree,
                    reveal_disagree,
                    head,
                    usage,
                },
        } => {
            let run = only_open_run(&ctx, run, false)?;
            let reveal = reveal_agree
                .zip(reveal_disagree)
                .map(|(agree, disagree)| Reveal { agree, disagree });
            let usage = usage::read_role_usage_opt(usage.as_deref())?;
            let mut ended = run_end(&ctx, &run, reveal, head.as_deref(), usage)?;
            auto::publish_ended(&mut ctx, &run, crate::forge::auto::Offline::current());
            // The status the caller would check next, from a read-only repository so
            // merge checks write no objects.
            let mut reader_selection = status_selection;
            if reader_selection.target.is_some()
                && let Some(target) = ctx
                    .store
                    .targets(&ctx.dir)?
                    .into_iter()
                    .find(|target| target.runs.iter().any(|known| known.id == run))
            {
                reader_selection.target = Some(target.key);
            }
            let reader = Ctx::new(reader_selection, true, true, false)?;
            ended["status"] = brief_status(status(&reader, head.as_deref())?);
            ended
        }
        Command::Pass {
            action: PassAction::Start { run, kind, start },
        } if start.dry_run => {
            let meta = pass_meta(&ctx, &start)?;
            pass_dry_run(
                &ctx,
                run.as_deref(),
                kind,
                start.since.as_deref(),
                start.head.as_deref(),
                &meta,
            )?
        }
        Command::Pass {
            action: PassAction::Start { run, kind, start },
        } => start_pass(&ctx, run, kind, &start)?,
        Command::Pass {
            action:
                PassAction::End {
                    run,
                    pass,
                    lock,
                    findings,
                    reviewer,
                },
        } => pass_end(
            &ctx,
            &only_open_run(&ctx, run, false)?,
            &pass,
            lock,
            findings.as_deref(),
            reviewer.as_deref(),
        )?,
        Command::Pass {
            action: PassAction::Abort { run, pass, yes },
        } => pass_abort(
            &ctx,
            &only_open_run(&ctx, run, false)?,
            pass.as_deref(),
            Confirm::new(yes),
        )?,
        Command::Finding {
            action: FindingAction::Kill { id, reason, yes },
        } => finding_kill(&ctx, &id, &reason, Confirm::new(yes))?,
        Command::Comment(args) => comment(&ctx, &args, false, None)?,
        Command::Reply(args) => reply(&ctx, &args, false)?,
        Command::Edit(args) => edit(&ctx, &args)?,
        Command::Delete(args) => delete(&ctx, &args)?,
        Command::Resolve(args) => resolve(&ctx, &args, false)?,
        Command::List(args) => return list(&ctx, &args),
        Command::Show { id } => show(&ctx, &id)?,
        Command::Packet(_) => unreachable!("handled before the store opens"),
        Command::Status(StatusArgs {
            head,
            review,
            report,
            ..
        }) => {
            return report::run(
                &mut ctx,
                &report,
                section,
                Shown {
                    head: head.as_deref(),
                    review: review.as_deref(),
                },
            );
        }
        Command::Sync(args) => sync::sync_command(&ctx, &args)?,
        Command::Setup(_) => unreachable!("cli runs review setup, which joins other domains"),
        Command::Approve(_)
        | Command::Run {
            action: RunAction::Start(_),
        } => {
            unreachable!("canonical() turns approve and run start into other commands")
        }
        Command::Publish {
            dry_run,
            not_own,
            scope: PublishScope { only, pr, remote },
            approval,
        } => {
            let mut approval_id = None;
            if !approval.approve && approval.details.is_set() {
                return crate::core::error::usage(
                    "--formal, --body and the author flags need --approve",
                );
            }
            if approval.approve {
                let approved = approve(&ctx, &approval.details)?;
                approval_id = approved["thread"]["id"].as_str().map(str::to_owned);
            }
            publish::publish(
                &mut ctx,
                pr.as_deref(),
                remote.as_deref(),
                &publish::Options {
                    dry_run,
                    not_own,
                    keep_not_own_local: false,
                    only,
                    approval: approval_id,
                    run: None,
                    what: "publish",
                },
            )?
        }
    };
    Ok(Output::Json(value))
}

/// `pass start`: adds a pass to `run`, or for a full pass without `--run` starts the run too.
fn start_pass(ctx: &Ctx, run: Option<String>, kind: PassKind, start: &StartArgs) -> Result<Value> {
    let meta = pass_meta(ctx, start)?;
    let (since, head) = (start.since.as_deref(), start.head.as_deref());
    let Some(run) = run else {
        if kind != PassKind::Full {
            return usage("--run is required unless --kind is full, which starts the run");
        }
        // Checked before the run exists, so a refusal leaves nothing behind.
        meta.check_reviewers(&[])?;
        let started = run_start(ctx)?;
        let run = started["run"].as_str().unwrap_or_default().to_owned();
        let pass = pass_start(ctx, &run, kind, since, head, &meta);
        // A first pass that fails leaves no empty run behind.
        if pass.is_err() {
            let scope = ctx.scope()?;
            ctx.update(&scope, |target, _| {
                target
                    .runs
                    .retain(|known| known.id != run || !known.passes.is_empty());
                Ok(())
            })?;
        }
        return pass;
    };
    pass_start(ctx, &run, kind, since, head, &meta)
}

/// What a pass records, read from the flags of `pass start` or `run start`.
fn pass_meta(ctx: &Ctx, start: &StartArgs) -> Result<PassMeta> {
    PassMeta::new(start.task_type, start.risk, start.implementer.clone())?
        .with_review(start.review.clone())?
        .with_issue(ctx, start.issue.as_deref())?
        .with_cover(ctx, &start.cover, start.head.as_deref())?
        .with_reviewers(start.reviewers.as_deref())
}

/// How a command opens its [`Ctx`].
struct Opening<'a> {
    read_only: bool,
    scratch_git: bool,
    preview: bool,
    /// A pure read: it pulls a stale PR/MR first, except for `status --all`.
    reading: bool,
    /// The run whose target the command works on, when it names one.
    run: Option<String>,
    /// The status report whose target is selected, for a status command.
    report: Option<&'a ReportArgs>,
}

/// The [`Ctx`] a command runs on, with the status target selected. A read pulls a stale PR/MR
/// first, except for `status --all`.
fn open_ctx(selection: Selection, opening: Opening) -> Result<Ctx> {
    let mut ctx = Ctx::new(
        selection,
        opening.read_only,
        opening.scratch_git,
        opening.preview,
    )?;
    if let Some(run) = opening.run {
        ctx.select_run_target(&run)?;
    }
    if let Some(report) = opening.report {
        report::select(&mut ctx, report)?;
    }
    if opening.reading && !opening.report.is_some_and(|report| report.all) {
        auto::sync_stale(&ctx, crate::forge::auto::Offline::current())?;
        if let Some(report) = opening.report {
            report::reselect(&mut ctx, report)?;
        }
    }
    Ok(ctx)
}

/// The run an id `<run>` or `<run>.<rest>` names, when `is_run` accepts the run.
fn run_of_id(id: &str, is_run: fn(&str) -> bool) -> Option<String> {
    let run = id.split('.').next()?;
    is_run(run).then(|| run.to_owned())
}

/// The run a command names, through `--run` or an id that starts with one (`rv-xxxx...`).
fn run_hint(command: &Command) -> Option<String> {
    let from_id = |id: &str| run_of_id(id, is_run_id);
    match command {
        Command::Run {
            action: RunAction::End { run, .. },
        }
        | Command::Pass {
            action: PassAction::End { run, .. } | PassAction::Abort { run, .. },
        } => run.clone(),
        Command::Pass {
            action: PassAction::Start { run, .. },
        } => run.clone(),
        Command::Finding {
            action: FindingAction::Kill { id, .. },
        }
        | Command::Show { id } => from_id(id),
        Command::Reply(args) => author_run(&args.author).or_else(|| from_id(&args.id)),
        Command::Edit(args) => from_id(&args.id),
        Command::Delete(args) => from_id(&args.id),
        Command::Resolve(args) => {
            author_run(&args.author).or_else(|| args.ids.first().and_then(|id| from_id(id)))
        }
        Command::Publish { approval, .. } => author_run(&approval.details.author),
        Command::List(args) => args.run.clone(),
        _ => None,
    }
}

/// The run of an agent author's `--reviewer <run>.<pass>.<reviewer>`.
fn author_run(author: &AuthorArgs) -> Option<String> {
    let run = author.reviewer.as_deref()?.split('.').next()?;
    is_run_id(run).then(|| run.to_owned())
}

fn passes(target: &Target) -> impl Iterator<Item = &Pass> {
    target.runs.iter().flat_map(|run| run.passes.iter())
}

fn killed(target: &Target) -> impl Iterator<Item = &KilledFinding> {
    passes(target).flat_map(|pass| pass.killed.iter())
}

/// The patch-ids of what the pass walked.
fn walked_patch_ids(pass: &Pass) -> impl Iterator<Item = &String> {
    pass.commits
        .iter()
        .filter_map(|commit| commit.patch_id.as_ref())
        .chain(pass.range_patch_id.as_ref())
        .chain(pass.head_patch_id.as_ref())
}

/// The patch-ids of what the pass read: [`walked_patch_ids`] and the covered commits.
fn pass_patch_ids(pass: &Pass) -> impl Iterator<Item = &String> {
    walked_patch_ids(pass).chain(
        pass.covered
            .iter()
            .filter_map(|commit| commit.patch_id.as_ref()),
    )
}

/// A joined list of `names`, or `none` when there are none.
fn list_or_none<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let names: Vec<&str> = names.collect();
    if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    }
}

/// A fresh id from `make` that is neither in `taken` nor already in the target (`in_target`).
fn fresh_id(
    taken: &HashSet<String>,
    in_target: impl Fn(&str) -> bool,
    make: impl Fn() -> String,
) -> String {
    loop {
        let id = make();
        if !taken.contains(&id) && !in_target(&id) {
            return id;
        }
    }
}

/// The `given` run, else the target's only open run (QA run with `qa`). With none or several
/// open, it errors and lists them.
fn only_open_run(ctx: &Ctx, given: Option<String>, qa: bool) -> Result<String> {
    if let Some(run) = given {
        return Ok(run);
    }
    let scope = ctx.scope()?;
    let kind = if qa { QaRun::KIND } else { Run::KIND };
    let open = match (&scope.existing, qa) {
        (Some(target), true) => open_ids(&target.qa_runs),
        (Some(target), false) => open_ids(&target.runs),
        (None, _) => Vec::new(),
    };
    match open.as_slice() {
        [only] => Ok((*only).to_owned()),
        _ => usage(format!(
            "--run is needed: target {} has {} open {kind}s: {}",
            scope.key,
            open.len(),
            list_or_none(open.iter().copied())
        )),
    }
}

/// What the run lookups need of a review run or a QA run.
trait RunRecord {
    /// What a message calls the run.
    const KIND: &'static str;
    fn id(&self) -> &str;
    fn is_open(&self) -> bool;
}

impl RunRecord for Run {
    const KIND: &'static str = "run";
    fn id(&self) -> &str {
        &self.id
    }
    fn is_open(&self) -> bool {
        self.ended_at.is_none()
    }
}

impl RunRecord for QaRun {
    const KIND: &'static str = "QA run";
    fn id(&self) -> &str {
        &self.id
    }
    fn is_open(&self) -> bool {
        self.ended_at.is_none()
    }
}

fn open_ids<T: RunRecord>(runs: &[T]) -> Vec<&str> {
    runs.iter()
        .filter(|run| run.is_open())
        .map(RunRecord::id)
        .collect()
}

/// Names the open runs, so a wrong id costs no second lookup.
fn run_missing<T: RunRecord>(target_key: &str, runs: &[T], id: &str) -> Error {
    let kind = T::KIND;
    Error::not_found_in(
        format!("{kind} {}", cut(id, 40, 37)),
        format!("target {target_key}"),
    )
    .with_hint(format!(
        "open {kind}s: {}",
        list_or_none(open_ids(runs).into_iter())
    ))
}

fn find_in<'a, T: RunRecord>(target_key: &str, runs: &'a [T], id: &str) -> Result<&'a T> {
    runs.iter()
        .find(|run| run.id() == id)
        .ok_or_else(|| run_missing(target_key, runs, id))
}

fn find_in_mut<'a, T: RunRecord>(
    target_key: &str,
    runs: &'a mut [T],
    id: &str,
) -> Result<&'a mut T> {
    match runs.iter().position(|run| run.id() == id) {
        Some(index) => Ok(&mut runs[index]),
        None => Err(run_missing(target_key, runs, id)),
    }
}

/// Names the run's passes, so a wrong id costs no second lookup.
fn pass_missing(run: &Run, pass: &str) -> Error {
    Error::not_found(format!("pass {}.{pass}", run.id)).with_hint(format!(
        "its passes: {}",
        list_or_none(run.passes.iter().map(|pass| pass.id.as_str()))
    ))
}

fn find_run<'a>(target: &'a Target, id: &str) -> Result<&'a Run> {
    find_in(&target.key, &target.runs, id)
}

fn find_run_mut<'a>(target: &'a mut Target, id: &str) -> Result<&'a mut Run> {
    find_in_mut(&target.key, &mut target.runs, id)
}

fn find_pass<'a>(target: &'a Target, run: &str, pass: &str) -> Result<&'a Pass> {
    let run = find_run(target, run)?;
    run.passes
        .iter()
        .find(|candidate| candidate.id == pass)
        .ok_or_else(|| pass_missing(run, pass))
}

fn find_pass_mut<'a>(target: &'a mut Target, run: &str, pass: &str) -> Result<&'a mut Pass> {
    let run = find_run_mut(target, run)?;
    match run.passes.iter().position(|candidate| candidate.id == pass) {
        Some(index) => Ok(&mut run.passes[index]),
        None => Err(pass_missing(run, pass)),
    }
}

fn find_thread_mut<'a>(target: &'a mut Target, id: &str) -> Result<&'a mut Thread> {
    target
        .thread_mut(id)
        .ok_or_else(|| Error::not_found(format!("thread {id}")))
}

fn is_major(kind: ThreadType, severity: Option<Severity>) -> bool {
    kind == ThreadType::Bug && matches!(severity, Some(Severity::High | Severity::Medium))
}

fn major_found(target: &Target, run: &str, pass: &str) -> bool {
    target.threads.iter().any(|thread| {
        thread
            .finding
            .as_ref()
            .is_some_and(|finding| finding.run == run && finding.pass == pass)
            && is_major(thread.kind, thread.severity)
    })
}

const RUN_ID_PREFIX: &str = "rv-";
const RUN_ID_CHARS: usize = 4;

fn is_run_id(text: &str) -> bool {
    text.len() == RUN_ID_PREFIX.len() + RUN_ID_CHARS && text.starts_with(RUN_ID_PREFIX)
}

fn random_id() -> String {
    crate::core::random::token(RUN_ID_PREFIX, RUN_ID_CHARS)
}
