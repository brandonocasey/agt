//! `agt ci wait`: polls the checks of PRs, MRs, pipelines, commits and Actions runs, and prints
//! one JSON event per line when a target's state first appears or changes, then a final event.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::classify::{
    State, blocked, failed_checks, is_query_error, is_waiting, status, until_merged,
};
use super::poll::snapshot;
use super::target::Resolved;
use crate::core::clock;
use crate::core::output::{FAILED, INTERRUPTED, TERMINATED, TIMED_OUT, write_stdout};

pub struct Options {
    pub targets: Vec<Resolved>,
    pub timeout: Duration,
    pub interval: Duration,
    pub max_interval: Duration,
    /// Wait for each PR or MR to merge or close instead of for its checks.
    pub merged: bool,
}

impl Options {
    /// The reason of the `final` event once every target is complete.
    fn complete_reason(&self) -> &'static str {
        if self.merged {
            "merged"
        } else {
            "checks_complete"
        }
    }
}

/// Exit status when a target needs action.
const BLOCKED: u8 = 1;

static SIGNAL: AtomicI32 = AtomicI32::new(0);
static CANCEL: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(signal: i32) {
    SIGNAL.store(signal, Ordering::SeqCst);
    CANCEL.store(true, Ordering::SeqCst);
}

fn install_handlers() {
    let handler = on_signal as extern "C" fn(i32) as libc::sighandler_t;
    // SAFETY: the handler only stores to atomics, which is async-signal-safe.
    unsafe {
        libc::signal(libc::SIGINT, handler);
        libc::signal(libc::SIGTERM, handler);
    }
}

fn signal_exit() -> u8 {
    if SIGNAL.load(Ordering::SeqCst) == libc::SIGINT {
        INTERRUPTED
    } else {
        TERMINATED
    }
}

fn cancelled() -> bool {
    CANCEL.load(Ordering::SeqCst)
}

/// Writes one event line and returns `false` once the reader has closed stdout. Any other write
/// error is ignored, so the wait goes on.
fn write_event(event: Value) -> bool {
    let mut fields = Map::new();
    fields.insert(
        "at".to_owned(),
        clock::now_iso_millis().unwrap_or_default().into(),
    );
    if let Value::Object(event) = event {
        fields.extend(event);
    }
    let mut line = Value::Object(fields).to_string();
    line.push('\n');
    write_stdout(line.as_bytes()).unwrap_or(true)
}

/// The wait before poll number `attempt` (from 0): the interval, doubling up to the maximum.
fn backoff(attempt: u32, interval: Duration, max: Duration) -> Duration {
    interval
        .saturating_mul(1_u32.checked_shl(attempt).unwrap_or(u32::MAX))
        .min(max)
}

fn sleep(duration: Duration) {
    let until = Instant::now() + duration;
    while !cancelled() {
        let now = Instant::now();
        if now >= until {
            return;
        }
        thread::sleep((until - now).min(Duration::from_millis(20)));
    }
}

struct Tracked {
    target: Resolved,
    /// The head the target is pinned to: its `@SHA` (expanded to the full head it abbreviates
    /// once a poll reads it), else the head the first poll read; none with `--merged`.
    head: Option<String>,
    /// The pinned head came from `@SHA` and the host may not show it yet.
    awaiting: bool,
    /// The last state written.
    prior: Option<State>,
    done: bool,
    /// Failed polls in a row that repeating may fix.
    transient_failures: u32,
    /// Unix seconds when the wait began.
    started: i64,
    /// Seconds into the wait at which the rollup went idle with a required context or a named job missing, while
    /// it has stayed so.
    idle_since: Option<i64>,
}

/// Transient failures in a row after which a target is reported as a query error.
const TRANSIENT_LIMIT: u32 = 5;

enum Polled {
    Read(State),
    /// A transient failure to try again, with nothing to report.
    Retry,
    /// The deadline passed or the wait was cancelled before the read finished.
    Interrupted,
}

/// Reads one target on its own thread, so a hung `gh` or `glab` cannot hold the wait past its
/// deadline or a signal.
fn poll(tracked: &mut Tracked, deadline: Instant) -> Polled {
    let (target, head, awaiting, idle_since) = (
        tracked.target.clone(),
        tracked.head.clone(),
        tracked.awaiting,
        tracked.idle_since,
    );
    let waited = clock::now_secs().map_or(0, |now| (now - tracked.started).max(0));
    let (send, receive) = channel();
    thread::spawn(move || {
        let _ = send.send(snapshot(&target, head, awaiting, waited, idle_since));
    });
    loop {
        let now = Instant::now();
        if cancelled() || now >= deadline {
            return Polled::Interrupted;
        }
        match receive.recv_timeout((deadline - now).min(Duration::from_millis(20))) {
            Ok((state, head, transient, idle_since)) => {
                tracked.head = head;
                tracked.idle_since = idle_since;
                tracked.transient_failures = if transient {
                    tracked.transient_failures + 1
                } else {
                    0
                };
                if transient && tracked.transient_failures < TRANSIENT_LIMIT {
                    return Polled::Retry;
                }
                if tracked.awaiting && !is_waiting(&state) && !is_query_error(&state) {
                    tracked.awaiting = false;
                }
                return Polled::Read(state);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                let mut state = blocked("query_error");
                state["detail"] = json!("the poll stopped unexpectedly");
                return Polled::Read(state);
            }
        }
    }
}

/// Writes the final event, with the failed checks of each target, and returns `code`.
fn finish(tracked: &[Tracked], reason: &str, code: u8) -> u8 {
    let results: Vec<Value> = tracked
        .iter()
        .map(|tracked| {
            let state = tracked.prior.clone().unwrap_or_else(|| blocked(reason));
            let mut fields = Map::new();
            fields.insert("target".to_owned(), tracked.target.key.clone().into());
            fields.extend(state.as_object().cloned().unwrap_or_default());
            fields.insert("failed".to_owned(), failed_checks(&state).into());
            Value::Object(fields)
        })
        .collect();
    // A closed pipe cannot hide the result: the exit status still carries it.
    write_event(json!({"event": "final", "reason": reason, "results": results}));
    code
}

/// Writes the event for a new or changed state.
/// Returns `false` once the reader has closed stdout.
fn emit(tracked: &mut Tracked, state: &State) -> bool {
    let text = state.to_string();
    let previous = tracked.prior.as_ref().map(Value::to_string);
    if previous.as_deref() == Some(text.as_str()) {
        return true;
    }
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
    event.insert("target".to_owned(), tracked.target.key.clone().into());
    event.extend(state.as_object().cloned().unwrap_or_default());
    let open = write_event(Value::Object(event));
    tracked.prior = Some(state.clone());
    open
}

/// What one pass over the unfinished targets found.
struct Round {
    /// A target needs action.
    blocker: bool,
    /// A blocked target failed to be read.
    query_error: bool,
    /// The reader closed stdout while an event was written.
    reader_closed: bool,
}

/// Polls each unfinished target once and writes the events for the states it reads.
fn poll_round(tracked: &mut [Tracked], deadline: Instant, merged: bool) -> Round {
    let mut round = Round {
        blocker: false,
        query_error: false,
        reader_closed: false,
    };
    for entry in tracked.iter_mut().filter(|entry| !entry.done) {
        let state = match poll(entry, deadline) {
            Polled::Read(state) if merged => {
                // A pinned head would turn a push or rebase before the merge into
                // `head_changed`, which hides the merge.
                entry.head = None;
                until_merged(state)
            }
            Polled::Read(state) => state,
            Polled::Retry => continue,
            Polled::Interrupted => break,
        };
        if !emit(entry, &state) {
            round.reader_closed = true;
            break;
        }
        match status(&state) {
            "complete" => entry.done = true,
            "blocked" => {
                round.blocker = true;
                round.query_error |= is_query_error(&state);
            }
            _ => {}
        }
    }
    round
}

/// Polls until every target completes or one stops the wait. Returns the exit status.
pub fn run(options: &Options) -> u8 {
    let deadline = Instant::now() + options.timeout;
    let started = clock::now_secs().unwrap_or(0);
    let mut tracked: Vec<Tracked> = options
        .targets
        .iter()
        .map(|target| Tracked {
            target: target.clone(),
            head: target.target.sha.clone(),
            awaiting: target.target.awaiting,
            prior: None,
            done: false,
            transient_failures: 0,
            started,
            idle_since: None,
        })
        .collect();
    install_handlers();
    for attempt in 0.. {
        if cancelled() {
            return finish(&tracked, "cancelled", signal_exit());
        }
        if Instant::now() >= deadline {
            return finish(&tracked, "deadline_exceeded", TIMED_OUT);
        }
        let round = poll_round(&mut tracked, deadline, options.merged);
        if round.reader_closed {
            // The wait has no result yet, so there is no status to report.
            return 0;
        }
        if cancelled() {
            return finish(&tracked, "cancelled", signal_exit());
        }
        if Instant::now() >= deadline {
            return finish(&tracked, "deadline_exceeded", TIMED_OUT);
        }
        if round.blocker {
            return finish(
                &tracked,
                "action_required",
                if round.query_error { FAILED } else { BLOCKED },
            );
        }
        if tracked.iter().all(|entry| entry.done) {
            return finish(&tracked, options.complete_reason(), 0);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        sleep(backoff(attempt, options.interval, options.max_interval).min(remaining));
    }
    unreachable!("the loop only returns")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubles_the_wait_up_to_the_maximum() {
        let wait = |attempt| backoff(attempt, Duration::from_secs(10), Duration::from_secs(35));
        let delays: Vec<u64> = [0, 1, 2, 3, 40]
            .iter()
            .map(|n| wait(*n).as_secs())
            .collect();
        assert_eq!(delays, [10, 20, 35, 35, 35]);
    }
}
