//! `agt issue`: GitHub, GitLab and Forgejo issues kept locally. Reads are local, after an
//! auto-sync of the trackers whose last sync is older than `sync.max_age_secs` (see [`auto`]);
//! `sync` fetches; every write is queued in the local copy and sent by `push`.

mod auto;
mod cli;
mod fixes;
mod hierarchy;
mod local;
mod merge;
pub mod prune;
mod push;
mod refs;
mod sync;
mod trackers;
mod view;

pub use cli::Cli;
pub use fixes::close_fixed;

/// The key of every stored issue, read without any sync.
pub fn keys() -> Result<Vec<String>> {
    let store = Store::inspect_repo(Namespace::Issues, &Repo::discover()?)?;
    let found = view::all(&store, None)?;
    Ok(found
        .into_iter()
        .flat_map(|(_, issues)| issues)
        .map(|issue| issue.key)
        .collect())
}

use cli::Command;

use crate::core::config::{Config, Mode};
use crate::core::error::{Error, Result};
use crate::core::output::{self, Confirm, Output, RUNTIME_ERROR};
use crate::git::Repo;
use crate::store::{Namespace, Store};

/// The push half of `sync`: send the queued changes of every tracker whose push is manual or
/// auto, the way `push` does. When none sends, the changes stay local and the report says so.
fn push_after_pull(
    store: &Store,
    destinations: &[crate::core::config::Tracker],
    filter: Option<&str>,
) -> Result<serde_json::Value> {
    let sending: Vec<crate::core::config::Tracker> = trackers::configured(destinations, filter)?
        .into_iter()
        .filter(|tracker| tracker.push_mode() != Mode::Off)
        .cloned()
        .collect();
    if sending.is_empty() {
        let names = trackers::configured(destinations, filter)?
            .iter()
            .map(|tracker| tracker.name())
            .collect::<Vec<_>>()
            .join(", ");
        let mut report = serde_json::json!({ "dry_run": false, "trackers": [] });
        if let Some(reason) = crate::forge::auto::kept_local(
            "issue sync",
            crate::core::config::Kind::Issues,
            &names,
            None,
        ) {
            report["kept_local"] = serde_json::json!(reason);
        }
        return Ok(report);
    }
    if sending.len() == 1 {
        auto::attach_pending(store, &sending, None)?;
    }
    push::run(
        store,
        destinations,
        filter,
        &push::Options {
            dry_run: false,
            force: false,
        },
    )
}

/// The issue trackers from the configuration, or `None` with a warning when it cannot be read.
/// Push then shows the flag stored at the last sync.
fn current_issue_trackers(repo: &Repo) -> Option<Vec<crate::core::config::Tracker>> {
    match Config::load_for_repo(repo)
        .and_then(|config| config.trackers_for(repo, crate::core::config::Kind::Issues))
    {
        Ok(current) => Some(current),
        Err(error) => {
            eprintln!(
                "agt: {error}; push shows the flag stored at the last sync, not the configured mode"
            );
            None
        }
    }
}

/// `push`: sends the queued changes of the configured trackers, or with `dry_run` shows the
/// requests.
fn push_queued(
    store: &Store,
    repo: &Repo,
    filter: Option<&str>,
    options: &push::Options,
) -> Result<serde_json::Value> {
    let config = Config::load_for_repo(repo)?;
    let destinations = trackers::destinations(&config, repo, filter, false)?;
    let sends = trackers::configured(&destinations, filter)?
        .iter()
        .any(|tracker| tracker.push_mode() != Mode::Off);
    if !options.dry_run && sends {
        auto::attach_pending(store, &destinations, filter)?;
    }
    push::run(store, &destinations, filter, options)
}

/// `issue list --pr <url>` from the local copy alone. The second value says whether a tracker was
/// ever synced into it. No stale tracker is pulled first.
pub fn linked_to(url: &str) -> Result<(serde_json::Value, bool)> {
    let repo = Repo::discover()?;
    let store = Store::open_repo(Namespace::Issues, &repo, true)?;
    let args = cli::ListArgs {
        pr: Some(url.to_owned()),
        ..cli::ListArgs::default()
    };
    let is_synced = trackers::stored(&store, None)?
        .iter()
        .any(|tracker| tracker.doc.synced_at.is_some());
    Ok((view::list(&store, None, &args)?, is_synced))
}

pub fn run(cli: Cli) -> Result<Output> {
    let cli = Cli {
        command: cli.command.into_edit(),
        ..cli
    };
    let repo = Repo::discover()?;
    let preview = matches!(
        cli.command,
        Command::Push { dry_run: true, .. } | Command::Sync { dry_run: true }
    );
    let store = Store::open_repo(Namespace::Issues, &repo, preview)?;
    let named = cli
        .tracker
        .as_deref()
        .map(|given| trackers::named_by_remote(&repo, given));
    let filter = named.as_deref();
    if matches!(
        cli.command,
        Command::List(_) | Command::Show { .. } | Command::Status
    ) {
        auto::sync_stale(
            &store,
            &repo,
            filter,
            crate::forge::auto::Offline::current(),
        )?;
    }
    if matches!(cli.command, Command::Sync { .. } | Command::Push { .. }) {
        crate::forge::auto::Offline::current().forbid("issue sync and push")?;
    }
    let publishes = matches!(
        &cli.command,
        Command::Create(_) | Command::Edit(_) | Command::Comment { private: false, .. }
    ) || matches!(&cli.command, Command::Link(args) if args.comment);
    let _hierarchy_lock = if publishes || matches!(cli.command, Command::Delete { yes: true, .. }) {
        Some(store.publish_lock(store.root(), "hierarchy")?)
    } else {
        None
    };
    let mut value = match &cli.command {
        Command::Sync { dry_run: true } => {
            let push = push_queued(
                &store,
                &repo,
                filter,
                &push::Options {
                    dry_run: true,
                    force: false,
                },
            )?;
            serde_json::json!({ "dry_run": true, "push": push })
        }
        Command::Sync { dry_run: false } => {
            let config = Config::load_for_repo(&repo)?;
            let destinations = trackers::destinations(&config, &repo, filter, false)?;
            let synced = sync::run(&store, &destinations, filter)?;
            let mut value = synced.report;
            // A tracker that failed to pull is not pushed to; its changes stay queued.
            let healthy: Vec<crate::core::config::Tracker> = destinations
                .iter()
                .filter(|tracker| {
                    !synced
                        .failed
                        .iter()
                        .any(|(name, _)| *name == tracker.name())
                })
                .cloned()
                .collect();
            // With `--tracker`, the trackers it names may all have failed: nothing is left to push.
            let all_named_failed =
                trackers::configured(&destinations, filter)?
                    .iter()
                    .all(|tracker| {
                        synced
                            .failed
                            .iter()
                            .any(|(name, _)| *name == tracker.name())
                    });
            value["push"] = if healthy.is_empty() || all_named_failed {
                serde_json::json!({ "dry_run": false, "trackers": [] })
            } else {
                push_after_pull(&store, &healthy, filter)?
            };
            if !synced.failed.is_empty() {
                let failures: Vec<String> = synced
                    .failed
                    .iter()
                    .map(|(name, error)| format!("{name}: {error}"))
                    .collect();
                output::report_error(&Error::new(format!(
                    "issue sync failed for {} tracker(s): {}",
                    failures.len(),
                    failures.join("; ")
                )));
                return Ok(Output::Json(value).exiting(RUNTIME_ERROR));
            }
            value
        }
        Command::List(args) => view::list(&store, filter, args)?,
        Command::Show { key } => view::show(&store, filter, key)?,
        Command::Status => {
            let current = current_issue_trackers(&repo);
            view::status(&store, filter, current.as_deref())?
        }
        Command::Link(args) => local::link(&store, filter, args)?,
        Command::Comment {
            key,
            text,
            body,
            private,
        } => {
            let text = text.as_ref().or(body.as_ref()).cloned().unwrap_or_default();
            local::comment(&store, filter, key, &text, *private)?
        }
        Command::Create(args) => {
            let destinations = if filter.is_some() && filter != Some("local") {
                let config = Config::load_for_repo(&repo)?;
                trackers::destinations(&config, &repo, filter, false)?
            } else {
                Vec::new()
            };
            local::create(&store, &destinations, filter, args)?
        }
        Command::Edit(args) => local::edit(&store, filter, args)?,
        Command::Close { .. } | Command::Reopen { .. } => {
            unreachable!("close and reopen run as edit")
        }
        Command::Delete { key, yes } => local::discard(&store, filter, key, Confirm::new(*yes))?,
        Command::Push { dry_run, force } => push_queued(
            &store,
            &repo,
            filter,
            &push::Options {
                dry_run: *dry_run,
                force: *force,
            },
        )?,
    };
    if publishes {
        auto::push_changed(
            &store,
            &repo,
            filter,
            crate::forge::auto::Offline::current(),
            &mut value,
        );
    }
    Ok(Output::Json(value))
}
