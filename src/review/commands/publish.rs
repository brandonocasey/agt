//! `publish`: plan what to post ([`plan`]), render the comments ([`render`]) and the summary
//! ([`summary`]), and run the writes ([`exec`]).

mod exec;
mod plan;
mod render;
mod summary;

use serde_json::{Value, json};

use super::sync::{self, Connection};
use super::{Ctx, random_id};
use crate::core::config::{Config, Kind, Mode};
use crate::core::error::{Error, ErrorKind, Result, fail};
use crate::forge::auto;
use crate::forge::service::Capabilities;
use crate::store::model::{PostState, RemoteKind, RemoteThread, Target};
use exec::run_writes;
use plan::Planner;
use plan::skips::Skipped;

/// `publish` flags.
pub(super) struct Options {
    pub dry_run: bool,
    pub not_own: bool,
    /// A PR/MR by someone else is skipped with a note, not refused: the push half of a sync.
    pub keep_not_own_local: bool,
    pub only: Vec<String>,
    /// The approval thread `--approve` just recorded: always posted, whatever `only` names.
    pub approval: Option<String>,
    pub run: Option<String>,
    /// What the command is called in the line that says a push stayed local: `publish`, or
    /// `push` for the push half of `sync`.
    pub what: &'static str,
}

/// The result for target `key` when its PR/MR is by someone else and the sync leaves it local.
pub(in crate::review::commands) fn skipped_not_own(key: &str) -> Value {
    json!({"target": key, "skipped": "not your PR/MR"})
}

/// A PR/MR by someone else is refused unless `--not-own`; the push half of a sync skips it with
/// a note instead, which this returns.
fn refuse_not_own(
    review: &crate::store::model::Review,
    connection: &sync::Connection,
    options: &Options,
) -> Result<Option<Value>> {
    let author = review.author.as_deref();
    if options.not_own || author == Some(connection.login.as_str()) {
        return Ok(None);
    }
    if options.keep_not_own_local {
        return Ok(Some(skipped_not_own(&connection.key)));
    }
    fail(format!(
        "{} is authored by {}, not {}; pass --not-own to post anyway",
        review.url,
        author.unwrap_or("an unknown user"),
        connection.login
    ))
}

pub(super) fn publish(
    ctx: &mut Ctx,
    pr: Option<&str>,
    remote: Option<&str>,
    options: &Options,
) -> Result<Value> {
    let dry_run = options.dry_run;
    let config = Config::load_for_repo(&ctx.repo)?;
    let chosen = sync::choose(ctx, &config, pr, remote)?;
    if !dry_run {
        let selected = &chosen.selected;
        // An automatic publish runs only where `push` is `auto`; it stays quiet elsewhere.
        if options.run.is_some() && selected.push_mode() != Mode::Auto {
            return Ok(json!({"dry_run": false, "posted": []}));
        }
        if let Some(reason) = auto::kept_local(
            options.what,
            Kind::PullRequests,
            &selected.name(),
            selected.push,
        ) {
            return Ok(json!({
                "dry_run": false,
                "posted": [],
                "approval": options.approval,
                "kept_local": reason,
            }));
        }
    }
    let connection = sync::connect_chosen(ctx, chosen)?;
    let _publish_lock = if dry_run {
        None
    } else if options.run.is_some() {
        Some(
            ctx.store
                .try_publish_lock(&ctx.dir, &connection.key)?
                .ok_or_else(|| Error::of(ErrorKind::Conflict, "publish is busy"))?,
        )
    } else {
        Some(ctx.store.publish_lock(&ctx.dir, &connection.key)?)
    };
    let plan = sync::plan(ctx, &connection)?;
    if let Some(refused) = refuse_not_own(&plan.review, &connection, options)? {
        return Ok(refused);
    }
    if dry_run {
        let target = plan.preview(ctx, &connection);
        return dry(ctx, &connection, target, options);
    }
    sync::sync_planned(ctx, &connection, plan)?;
    ctx.selection.target = Some(connection.key.clone());
    if let Some(selected) = &options.run {
        let target = load(ctx, &connection)?;
        let url = target
            .review
            .as_ref()
            .ok_or_else(|| Error::new("synced target has no PR/MR"))?
            .url
            .clone();
        exec::change(ctx, &target, |target| select_run(target, selected, url))?;
    }
    // One attempt id per publish: sync claims a marked note only for a write of that attempt.
    let attempt = random_id().replacen("rv-", "at-", 1);
    let mut posted = Vec::new();
    let mut skipped = Vec::new();
    let target = load(ctx, &connection)?;
    let (writes, skips, _) =
        planner(ctx, &connection, &target, &attempt, options)?.threads(&target);
    skipped.extend(skips);
    run_writes(ctx, &connection, &target, writes, &attempt, &mut posted)?;
    sync::sync_with(ctx, &connection)?;
    let target = load(ctx, &connection)?;
    let (writes, skips) = planner(ctx, &connection, &target, &attempt, options)?.replies(&target);
    skipped.extend(skips);
    run_writes(ctx, &connection, &target, writes, &attempt, &mut posted)?;
    let target = load(ctx, &connection)?;
    let (writes, skips) =
        planner(ctx, &connection, &target, &attempt, options)?.records(&target)?;
    skipped.extend(skips);
    run_writes(ctx, &connection, &target, writes, &attempt, &mut posted)?;
    let synced = sync::sync_with(ctx, &connection)?;
    Ok(json!({
        "target": connection.key,
        "dry_run": false,
        "posted": posted,
        "skipped": skipped.iter().map(Skipped::view).collect::<Vec<_>>(),
        "sync": synced,
    }))
}

/// Marks the completed run `selected` as published to the PR/MR at `url`.
fn select_run(target: &mut Target, selected: &str, url: String) -> Result<()> {
    let missing = || Error::not_found(format!("completed run {selected}"));
    let publication = match target
        .runs
        .iter_mut()
        .find(|run| run.id == selected && run.ended_at.is_some())
    {
        Some(run) => &mut run.publication_target,
        None => {
            &mut target
                .qa_runs
                .iter_mut()
                .find(|run| run.id == selected && run.ended_at.is_some())
                .ok_or_else(missing)?
                .publication_target
        }
    };
    *publication = Some(url);
    Ok(())
}

fn load(ctx: &Ctx, connection: &Connection) -> Result<Target> {
    ctx.store
        .load(&ctx.dir, &connection.key)?
        .ok_or_else(|| Error::new(format!("target {} vanished during publish", connection.key)))
}

fn planner<'a>(
    ctx: &'a Ctx,
    connection: &'a Connection,
    target: &'a Target,
    attempt: &'a str,
    options: &'a Options,
) -> Result<Planner<'a>> {
    Planner::new(ctx, connection, target, attempt, options)
}

/// Every payload a publish would send, from an in-memory sync; nothing is written.
fn dry(ctx: &Ctx, connection: &Connection, mut target: Target, options: &Options) -> Result<Value> {
    // A dry run sends nothing, so its markers name no real attempt.
    let attempt = "<attempt>";
    // The real publish marks the selected run first, so the summary shows it.
    if let (Some(selected), Some(review)) = (&options.run, &target.review) {
        let url = review.url.clone();
        select_run(&mut target, selected, url)?;
    }
    let (threads, skipped, expected) =
        planner(ctx, connection, &target, attempt, options)?.threads(&target);
    // Treat the threads above as posted so their replies and resolves show too.
    for (id, kind) in expected {
        if let Some(thread) = target.thread_mut(&id) {
            thread.remote = Some(placeholder(&id, kind, connection.service.caps()));
            if let Some(first) = thread.comments.first_mut() {
                first.delivery.post = PostState::Posted;
                first.remote = Some(exec::own(
                    format!("<remote id of {}>", first.id),
                    None,
                    &connection.login,
                    None,
                ));
            }
        }
    }
    let planner = planner(ctx, connection, &target, attempt, options)?;
    let (replies, more) = planner.replies(&target);
    let (records, held) = planner.records(&target)?;
    let writes: Vec<Value> = threads
        .iter()
        .chain(&replies)
        .chain(&records)
        .flat_map(|write| write.views(connection))
        .collect();
    let skipped: Vec<Value> = skipped
        .iter()
        .chain(&more)
        .chain(&held)
        .map(Skipped::view)
        .collect();
    Ok(json!({
        "target": connection.key,
        "dry_run": true,
        "writes": writes,
        "skipped": skipped,
    }))
}

fn placeholder(id: &str, kind: RemoteKind, caps: &Capabilities) -> RemoteThread {
    RemoteThread::new(
        kind,
        format!("<remote id of {id}>"),
        kind != RemoteKind::General || caps.general_resolvable,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selected_run_is_marked_as_published_here() {
        let mut target: Target = serde_json::from_value(json!({
            "version": 1, "revision": 1, "key": "k", "repo": "r", "kind": "branch",
            "branch": null, "branch_birth": null, "base": null, "head": null,
            "created_at": "t", "updated_at": "t", "review": null, "records": [], "threads": [],
            "runs": [{
                "id": "rv-1", "started_at": "t", "ended_at": "t", "passes": [],
                "repaired_head": null, "repair": [], "reveal": null, "record": null,
            }],
        }))
        .unwrap();
        select_run(&mut target, "rv-1", "https://h/pr/1".into()).unwrap();
        assert_eq!(
            target.runs[0].publication_target.as_deref(),
            Some("https://h/pr/1")
        );
        assert!(select_run(&mut target, "rv-2", "https://h/pr/1".into()).is_err());
    }
}
