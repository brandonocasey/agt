//! The loop behind `agt ci wait` and `agt ci watch`. It reads each target on its own thread.
//! It retries transient failures and writes JSON event lines. It stops on a verdict, the deadline
//! or a signal.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::core::clock;
use crate::core::output::{INTERRUPTED, TERMINATED, TIMED_OUT, write_stdout};

/// Exit status when a target needs action.
const BLOCKED: u8 = 1;
/// Exit status when a target could not be read.
const QUERY_ERROR: u8 = crate::core::output::RUNTIME_ERROR;

/// Transient failures in a row after which a target is reported as a query error.
const TRANSIENT_LIMIT: u32 = 5;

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
/// error is ignored, so the loop goes on.
pub fn write_event(event: Value) -> bool {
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

/// One target and what its polls carry from one to the next.
pub trait Subject: Clone + Send + 'static {
    /// What a read of the target found.
    type Value: Clone + Send + 'static;

    /// Reads the target; `waited_secs` is the seconds since the loop began. Runs on its own
    /// thread, so it keeps no state: what the next read needs comes back in [`Read::next`].
    fn read(&self, waited_secs: i64) -> Read<Self>;

    /// The value for a read whose thread ended without a result.
    fn unreadable() -> Self::Value;
}

pub struct Read<S: Subject> {
    pub value: S::Value,
    /// The subject for the next read.
    pub next: S,
    /// Whether repeating the read may succeed.
    pub transient: bool,
}

pub struct Tracked<S: Subject> {
    pub subject: S,
    /// The last value written.
    pub prior: Option<S::Value>,
    pub done: bool,
    /// Failed polls in a row that repeating may fix.
    transient_failures: u32,
    /// Unix seconds when the loop began.
    pub started: i64,
}

/// What a value means for the loop.
pub enum Verdict {
    Continue,
    /// The target needs nothing more.
    Done,
    /// The target needs action, or could not be read when `query_error`.
    Blocked {
        query_error: bool,
    },
}

pub struct Observed {
    /// The reader still has stdout open.
    pub open: bool,
    pub verdict: Verdict,
}

/// What the loop is for: the events a read produces and the final event.
pub trait Mode {
    type Subject: Subject;

    /// Writes the events for a value just read and records it as `prior`.
    fn observe(
        &self,
        tracked: &mut Tracked<Self::Subject>,
        value: <Self::Subject as Subject>::Value,
    ) -> Observed;

    /// The reason of the `final` event once every target is done.
    fn complete_reason(&self) -> &'static str;

    /// Writes the `final` event for `reason`.
    fn finish(&self, tracked: &[Tracked<Self::Subject>], reason: &str);
}

pub struct Limits {
    pub timeout: Duration,
    pub interval: Duration,
    pub max_interval: Duration,
}

enum Polled<S: Subject> {
    Read(S::Value),
    /// A transient failure to try again, with nothing to report.
    Retry,
    /// The deadline passed or the loop was cancelled before the read finished.
    Interrupted,
}

/// Reads one target on its own thread, so a hung `gh` or `glab` cannot hold the loop past its
/// deadline or a signal.
fn poll<S: Subject>(tracked: &mut Tracked<S>, deadline: Instant) -> Polled<S> {
    let subject = tracked.subject.clone();
    let waited = clock::now_secs().map_or(0, |now| (now - tracked.started).max(0));
    let (send, receive) = channel();
    thread::spawn(move || {
        let _ = send.send(subject.read(waited));
    });
    loop {
        let now = Instant::now();
        if cancelled() || now >= deadline {
            return Polled::Interrupted;
        }
        match receive.recv_timeout((deadline - now).min(Duration::from_millis(20))) {
            Ok(read) => {
                tracked.subject = read.next;
                tracked.transient_failures = if read.transient {
                    tracked.transient_failures + 1
                } else {
                    0
                };
                if read.transient && tracked.transient_failures < TRANSIENT_LIMIT {
                    return Polled::Retry;
                }
                return Polled::Read(read.value);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Polled::Read(S::unreadable()),
        }
    }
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

/// Polls each unfinished target once and writes the events for the values it reads.
fn poll_round<M: Mode>(mode: &M, tracked: &mut [Tracked<M::Subject>], deadline: Instant) -> Round {
    let mut round = Round {
        blocker: false,
        query_error: false,
        reader_closed: false,
    };
    for entry in tracked.iter_mut().filter(|entry| !entry.done) {
        let value = match poll(entry, deadline) {
            Polled::Read(value) => value,
            Polled::Retry => continue,
            Polled::Interrupted => break,
        };
        let observed = mode.observe(entry, value);
        if !observed.open {
            round.reader_closed = true;
            break;
        }
        match observed.verdict {
            Verdict::Done => entry.done = true,
            Verdict::Blocked { query_error } => {
                round.blocker = true;
                round.query_error |= query_error;
            }
            Verdict::Continue => {}
        }
    }
    round
}

/// Why the loop must stop now, and its exit status: a signal or the deadline.
fn interrupted(deadline: Instant) -> Option<(&'static str, u8)> {
    if cancelled() {
        Some(("cancelled", signal_exit()))
    } else if Instant::now() >= deadline {
        Some(("deadline_exceeded", TIMED_OUT))
    } else {
        None
    }
}

impl Round {
    /// Why the loop ends after this round, and its exit status.
    fn ending<M: Mode>(
        &self,
        mode: &M,
        tracked: &[Tracked<M::Subject>],
    ) -> Option<(&'static str, u8)> {
        if self.blocker {
            let code = if self.query_error {
                QUERY_ERROR
            } else {
                BLOCKED
            };
            return Some(("action_required", code));
        }
        tracked
            .iter()
            .all(|entry| entry.done)
            .then(|| (mode.complete_reason(), 0))
    }
}

/// Polls until every target is done or one stops the loop. Returns the exit status.
pub fn run<M: Mode>(mode: &M, subjects: Vec<M::Subject>, limits: &Limits) -> u8 {
    let deadline = Instant::now() + limits.timeout;
    let started = clock::now_secs().unwrap_or(0);
    let mut tracked: Vec<Tracked<M::Subject>> = subjects
        .into_iter()
        .map(|subject| Tracked {
            subject,
            prior: None,
            done: false,
            transient_failures: 0,
            started,
        })
        .collect();
    install_handlers();
    for attempt in 0.. {
        let mut ending = interrupted(deadline);
        if ending.is_none() {
            let round = poll_round(mode, &mut tracked, deadline);
            if round.reader_closed {
                // There is no result yet, so there is no status to report.
                return 0;
            }
            ending = interrupted(deadline).or_else(|| round.ending(mode, &tracked));
        }
        if let Some((reason, code)) = ending {
            // A closed pipe cannot hide the result: the exit status still carries it.
            mode.finish(&tracked, reason);
            return code;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        sleep(backoff(attempt, limits.interval, limits.max_interval).min(remaining));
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
