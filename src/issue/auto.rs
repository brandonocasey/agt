//! Auto-sync for the reads: before `list`, `show`, `search`, `status` and `find`, sync each
//! configured tracker in scope whose last sync is older than the max age. Nothing configured
//! means nothing to do. A tracker that cannot be synced is reported on stderr and its local
//! data is read as it is.

use super::sync::sync_tracker;
use super::trackers;
use crate::core::config::{Kind, Mode, Tracker};
use crate::core::error::{Error, Result};
use crate::forge::auto::{self, Offline, Policy};
use crate::store::Store;
use crate::store::issues::{TRACKER_FILE, TrackerDoc};

/// Held while a tracker syncs, so two reads do not fetch the same tracker twice.
const SYNC_LOCK: &str = "sync";
/// Held by `push` for the whole tracker; a sync does not run under it.
const PUSH_LOCK: &str = "push";
/// The failure of a tracker's sync is remembered under this key in the tracker's directory.
pub(super) const FAILURE_KEY: &str = "sync";

pub fn sync_stale(
    store: &Store,
    repo: &crate::git::Repo,
    filter: Option<&str>,
    offline: Offline,
) -> Result<()> {
    let Some(policy) = Policy::resolve_for_repo(repo, offline, Kind::Issues) else {
        return Ok(());
    };
    let destinations = match trackers::destinations(&policy.config, repo, filter, true) {
        Ok(destinations) => destinations,
        Err(error) => {
            auto::skipped(&error.message);
            return Ok(());
        }
    };
    // A filter that matches nothing is the read's own error to report.
    let Ok(mut configured) = trackers::configured(&destinations, filter) else {
        return Ok(());
    };
    configured.retain(|tracker| tracker.pull == Mode::Auto);
    let mut due = Vec::new();
    for tracker in configured {
        let key = trackers::tracker_key(tracker.forge, &tracker.host, &tracker.repo);
        let dir = store.repo_dir(&key)?;
        let doc = store.load_doc::<TrackerDoc>(&dir, TRACKER_FILE)?;
        let synced_at = doc.as_ref().and_then(|doc| doc.synced_at.as_deref());
        if policy.is_stale(synced_at)? && !policy.backed_off(store, &dir, FAILURE_KEY)? {
            due.push((tracker, dir));
        }
    }
    if due.is_empty() {
        return Ok(());
    }
    // One deadline for all trackers, and one line for the first that fails.
    auto::attempt(|| {
        let mut first_failure = None;
        for (tracker, dir) in due {
            let result = sync_one(store, tracker, &dir);
            if let Err(Stop::Failed(_)) = &result {
                auto::record_failure(store, &dir, FAILURE_KEY);
            }
            if let Err(Stop::Busy(error) | Stop::Failed(error)) = result
                && first_failure.is_none()
            {
                first_failure = Some(error);
            }
        }
        first_failure.map_or(Ok(()), Err)
    });
    Ok(())
}

/// Why a tracker was not synced: another agt holds it (not a failure of the host), or the sync
/// failed, which keeps the next reads from trying for a while.
enum Stop {
    Busy(Error),
    Failed(Error),
}

fn sync_one(store: &Store, configured: &Tracker, dir: &std::path::Path) -> Result<(), Stop> {
    let busy = |why: &str| Stop::Busy(Error::new(why));
    let _locks = auto::lock_for_sync(
        store,
        dir,
        SYNC_LOCK,
        Some((PUSH_LOCK, "a push is running")),
    )
    .map_err(Stop::Failed)?
    .map_err(busy)?;
    let tracker = trackers::ensure(store, configured).map_err(Stop::Failed)?;
    sync_tracker(store, tracker, Some(10))
        .map(drop)
        .map_err(Stop::Failed)
}

pub(super) fn destination<'a>(
    trackers: &'a [Tracker],
    filter: Option<&str>,
    preview: bool,
) -> Result<&'a Tracker> {
    let targets = trackers::configured(trackers, filter)?;
    let [target] = targets.as_slice() else {
        return crate::core::error::usage("several issue destinations; pass --tracker");
    };
    let target = *target;
    if !preview && target.push_mode() == Mode::Off {
        return crate::core::error::fail(format!(
            "push is off for {}; set `push = \"manual\"` under `[issues]`, `[sync]` or the tracker",
            target.name()
        ));
    }
    Ok(target)
}

fn attach(
    store: &Store,
    configured: &Tracker,
    source: &trackers::Tracker,
    issue: &crate::store::issues::Issue,
) -> Result<trackers::Tracker> {
    let target = trackers::ensure(store, configured)?;
    if let Some(parent) = &issue.fields.parent {
        let (parent_tracker, _) = trackers::find(store, None, parent)?;
        if parent_tracker.doc.forge.is_some() && parent_tracker.doc.key != target.doc.key {
            return crate::core::error::usage(
                "a child must publish to its parent's tracker; select that tracker with --tracker",
            );
        }
    }
    let name = issue.doc_name();
    store.update_existing_doc(
        &source.dir,
        &name,
        |issue: &mut crate::store::issues::Issue| {
            issue.tracker.clone_from(&target.doc.key);
            Ok(())
        },
    )?;
    store.attach_issue(&source.dir, &target.dir, &name)?;
    Ok(target)
}

pub fn attach_pending(store: &Store, trackers: &[Tracker], filter: Option<&str>) -> Result<()> {
    let _lock = store.publish_lock(store.root(), "hierarchy")?;
    let locals = trackers::stored(store, Some("local")).unwrap_or_default();
    let mut target = None;
    for source in locals {
        for issue in store.docs::<crate::store::issues::Issue>(&source.dir, &[TRACKER_FILE])? {
            let target = match target {
                Some(target) => target,
                None => *target.insert(destination(trackers, filter, false)?),
            };
            attach(store, target, &source, &issue)?;
        }
    }
    Ok(())
}

pub fn push_changed(
    store: &Store,
    repo: &crate::git::Repo,
    filter: Option<&str>,
    offline: Offline,
    value: &mut serde_json::Value,
) {
    let Some(config) = auto::push_config(repo, offline, Kind::Issues) else {
        return;
    };
    let Some(key) = value
        .get("key")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
    else {
        return;
    };
    let mut destination_dir = None;
    // `Ok(None)`: the tracker does not push on its own, which is nothing to report.
    let result = auto::attempt(|| {
        let (source, issue) = trackers::find(store, None, &key)?;
        let target = if source.doc.forge.is_none() {
            let destinations = trackers::destinations(&config, repo, filter, true)?;
            let target = trackers::configured(&destinations, filter)
                .ok()
                .and_then(|found| found.first().copied());
            if target.is_none_or(|target| target.push_mode() != Mode::Auto) {
                return Ok(None);
            }
            let configured = destination(&destinations, filter, false)?;
            let index = super::hierarchy::Index::load(store, &source)?;
            let mut target = None;
            for name in index.family(&issue.doc_name()) {
                let parent = store
                    .load_doc::<crate::store::issues::Issue>(&source.dir, &name)?
                    .ok_or_else(|| Error::new(format!("issue {name} vanished")))?;
                target = Some(attach(store, configured, &source, &parent)?);
            }
            target.ok_or_else(|| Error::new("changed issue vanished"))?
        } else {
            let all = config.trackers_for(repo, Kind::Issues)?;
            let mut pushes = false;
            for target in &all {
                if trackers::tracker_key(target.forge, &target.host, &target.repo) == source.doc.key
                {
                    trackers::check_identity(&source.doc, target)?;
                    pushes = target.push_mode() == Mode::Auto;
                }
            }
            if !pushes {
                return Ok(None);
            }
            source
        };
        destination_dir = Some(target.dir.clone());
        let name = issue.doc_name();
        let report = super::push::one(store, &target, &name)?;
        if report["failed"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
        {
            return crate::core::error::fail("issue upload failed; changes remain queued");
        }
        trackers::find(store, Some(&target.doc.key), &key)
            .map(|(_, issue)| Some(super::view::summary(&issue)))
    })
    .flatten();
    if let Some(updated) = result {
        *value = updated;
    } else if let Some(dir) = destination_dir {
        let saved = store.docs::<crate::store::issues::Issue>(&dir, &[TRACKER_FILE]);
        if let Ok(saved) = saved
            && let Some(issue) = saved.iter().find(|issue| {
                issue.key == key
                    || issue
                        .create
                        .as_ref()
                        .and_then(|create| create.sent.as_deref())
                        .and_then(crate::forge::markers::agent_id)
                        .as_deref()
                        == Some(key.as_str())
            })
        {
            *value = super::view::summary(issue);
        }
    }
}
