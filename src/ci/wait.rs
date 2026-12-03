//! `agt ci wait`: polls the checks of PRs, MRs, pipelines, commits and Actions runs, and prints
//! one JSON event per line when a target's state first appears or changes, then a final event.

use std::time::Duration;

use serde_json::{Map, Value, json};

use super::classify::{
    State, blocked, failed_checks, is_query_error, is_waiting, status, until_merged,
};
use super::poll::{Checked, snapshot};
use super::poller::{self, Limits, Mode, Observed, Read, Subject, Tracked, Verdict, write_event};
use super::target::Resolved;

pub struct Options {
    pub targets: Vec<Resolved>,
    pub timeout: Duration,
    pub interval: Duration,
    pub max_interval: Duration,
    /// Wait for each PR or MR to merge or close instead of for its checks.
    pub merged: bool,
}

/// A target and what one poll carries to the next.
#[derive(Clone)]
pub struct Pinned {
    target: Resolved,
    /// The head the target is pinned to: its `@SHA` (expanded to the full head it abbreviates
    /// once a poll reads it), else the head the first poll read; none with `--merged`.
    head: Option<String>,
    /// The pinned head came from `@SHA` and the host may not show it yet.
    awaiting: bool,
    /// Seconds into the wait at which the rollup went idle with a required context or a named job missing, while
    /// it has stayed so.
    idle_since: Option<i64>,
    merged: bool,
}

impl Subject for Pinned {
    type Value = State;

    fn read(&self, waited_secs: i64) -> Read<Self> {
        let Checked {
            state,
            head,
            transient,
            idle_since,
            ..
        } = snapshot(
            &self.target,
            self.head.clone(),
            self.awaiting,
            waited_secs,
            self.idle_since,
        );
        let mut next = Self {
            head,
            idle_since,
            ..self.clone()
        };
        if next.awaiting && !is_waiting(&state) && !is_query_error(&state) {
            next.awaiting = false;
        }
        let value = if self.merged {
            // A pinned head would turn a push or rebase before the merge into
            // `head_changed`. That hides the merge.
            next.head = None;
            until_merged(state)
        } else {
            state
        };
        Read {
            value,
            next,
            transient,
        }
    }

    fn unreadable() -> State {
        let mut state = blocked("query_error");
        state["detail"] = json!("the poll stopped unexpectedly");
        state
    }
}

impl Mode for Options {
    type Subject = Pinned;

    /// Writes the event for a new or changed state.
    fn observe(&self, tracked: &mut Tracked<Pinned>, state: State) -> Observed {
        let text = state.to_string();
        let previous = tracked.prior.as_ref().map(Value::to_string);
        let mut open = true;
        if previous.as_deref() != Some(text.as_str()) {
            let mut event = Map::new();
            event.insert(
                "event".to_owned(),
                if previous.is_some() {
                    "change"
                } else {
                    "initial"
                }
                .into(),
            );
            event.insert(
                "target".to_owned(),
                tracked.subject.target.key.clone().into(),
            );
            event.extend(state.as_object().cloned().unwrap_or_default());
            open = write_event(Value::Object(event));
            tracked.prior = Some(state.clone());
        }
        let verdict = match status(&state) {
            "complete" => Verdict::Done,
            "blocked" => Verdict::Blocked {
                query_error: is_query_error(&state),
            },
            _ => Verdict::Continue,
        };
        Observed { open, verdict }
    }

    fn complete_reason(&self) -> &'static str {
        if self.merged {
            "merged"
        } else {
            "checks_complete"
        }
    }

    /// Writes the final event, with the failed checks of each target.
    fn finish(&self, tracked: &[Tracked<Pinned>], reason: &str) {
        let results: Vec<Value> = tracked
            .iter()
            .map(|tracked| {
                let state = tracked.prior.clone().unwrap_or_else(|| blocked(reason));
                let mut fields = Map::new();
                fields.insert(
                    "target".to_owned(),
                    tracked.subject.target.key.clone().into(),
                );
                fields.extend(state.as_object().cloned().unwrap_or_default());
                fields.insert("failed".to_owned(), failed_checks(&state).into());
                Value::Object(fields)
            })
            .collect();
        write_event(json!({"event": "final", "reason": reason, "results": results}));
    }
}

/// Polls until every target completes or one stops the wait. Returns the exit status.
pub fn run(options: &Options) -> u8 {
    let subjects = options
        .targets
        .iter()
        .map(|target| Pinned {
            target: target.clone(),
            head: target.target.sha.clone(),
            awaiting: target.target.awaiting,
            idle_since: None,
            merged: options.merged,
        })
        .collect();
    let limits = Limits {
        timeout: options.timeout,
        interval: options.interval,
        max_interval: options.max_interval,
    };
    poller::run(options, subjects, &limits)
}
