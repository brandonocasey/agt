//! `agt ci watch` polls PRs and MRs and prints one JSON event per change. A final event ends it
//! once each target meets `--until` or cannot.

use std::time::Duration;

use serde_json::{Map, Value, json};

use super::classify::{State, is_query_error, query_error, reason, status};
use super::events::{Event, Kind, diff};
use super::poll::{Checked, failure, snapshot};
use super::poller::{self, Limits, Mode, Observed, Read, Subject, Tracked, Verdict, write_event};
use super::snapshot::{Conversation, Snapshot};
use super::target::Resolved;
use crate::core::output;
use crate::forge::service::{ReviewService, ReviewSubject, kind as service_kind};
use crate::forge::transport::TransportError;
use crate::store::model::ReviewState;

/// What ends the watch of a target.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Until {
    /// An event of this kind.
    Kind(Kind),
    Merged,
    /// Closed or merged: the PR or MR is no longer open.
    Closed,
    /// The checks finished, passed or not.
    ChecksDone,
}

/// The reasons of a checks state that are final: every check ran to an end or none is left to run.
const CHECKS_FINAL: [&str; 6] = [
    "required_checks_passed",
    "required_checks_missing",
    "check_failed",
    "check_cancelled",
    "manual_action_required",
    "unknown_check_state",
];

/// Right after a push, the host may not have started any check yet. This reason is final only
/// when two polls of the same head both read it.
const NO_CHECKS: &str = "no_required_checks";

impl Until {
    /// A `--until` value: `merged`, `closed`, `checks_done` or an event kind.
    pub fn parse(text: &str) -> std::result::Result<Self, String> {
        match text {
            "merged" => Ok(Self::Merged),
            "closed" => Ok(Self::Closed),
            "checks_done" => Ok(Self::ChecksDone),
            other => Kind::parse(other).map(Self::Kind).ok_or_else(|| {
                format!(
                    "expected merged, closed, checks_done or one of {}",
                    Kind::names()
                )
            }),
        }
    }

    fn met(self, snapshot: &Snapshot, prior: Option<&Snapshot>, changes: &[Event]) -> bool {
        match self {
            Self::Kind(kind) => changes.iter().any(|change| change.kind == kind),
            Self::Merged => snapshot.state() == Some(ReviewState::Merged),
            Self::Closed => is_over(snapshot),
            Self::ChecksDone => checks_done(snapshot, prior),
        }
    }

    /// Whether a poll has to read the conversation for this condition.
    fn needs_conversation(self) -> bool {
        matches!(self, Self::Kind(Kind::Comment | Kind::Review))
    }
}

/// Whether the checks of `snapshot` ended, `prior` being the poll before it.
fn checks_done(snapshot: &Snapshot, prior: Option<&Snapshot>) -> bool {
    let now = reason(&snapshot.checks);
    (CHECKS_FINAL.contains(&now) && !has_pending_check(&snapshot.checks))
        || (now == NO_CHECKS
            && prior.is_some_and(|prior| {
                reason(&prior.checks) == NO_CHECKS && prior.pull.head_sha == snapshot.pull.head_sha
            }))
}

/// Whether a check is still running. A failed or cancelled check is reported as soon as it ends,
/// while others may still run.
fn has_pending_check(checks: &State) -> bool {
    checks["checks"]
        .as_array()
        .is_some_and(|list| list.iter().any(|check| check["bucket"] == "pending"))
}

/// An `--on` value: an event kind.
pub fn parse_kind(text: &str) -> std::result::Result<Kind, String> {
    Kind::parse(text).ok_or_else(|| format!("expected one of {}", Kind::names()))
}

pub struct Options {
    pub targets: Vec<Resolved>,
    /// The kinds to print; every kind when empty.
    pub on: Vec<Kind>,
    pub until: Vec<Until>,
    pub timeout: Duration,
    pub interval: Duration,
    pub max_interval: Duration,
}

impl Options {
    fn prints(&self, kind: Kind) -> bool {
        self.on.is_empty() || self.on.contains(&kind)
    }

    /// Whether a poll has to read the checks in full: no kind that prints or ends the watch
    /// needs them otherwise, so a GitLab job read that the host refuses cannot end the watch.
    fn reads_checks(&self) -> bool {
        self.prints(Kind::Checks)
            || self
                .until
                .iter()
                .any(|until| matches!(until, Until::Kind(Kind::Checks) | Until::ChecksDone))
    }

    /// Whether a poll has to read comments and reviews: they are not read when no kind that
    /// prints or ends the watch needs them.
    fn reads_conversation(&self) -> bool {
        let wanted = |kind| self.prints(kind);
        wanted(Kind::Comment)
            || wanted(Kind::Review)
            || self.until.iter().any(|until| until.needs_conversation())
    }
}

/// A target to read on each poll.
#[derive(Clone)]
pub struct Watched {
    target: Resolved,
    /// Carried between polls for the checks read.
    idle_since: Option<i64>,
    /// Whether a poll reads the conversation.
    conversation: bool,
    /// The head the last read found.
    head: Option<String>,
}

/// What a poll saw: the PR or MR, or the reason it could not be read.
#[derive(Clone)]
pub enum Seen {
    Read(Box<Snapshot>),
    Failed(State),
}

impl Watched {
    /// The service of the target's forge and the PR or MR on it.
    fn service(&self) -> (Box<dyn ReviewService>, ReviewSubject<'_>) {
        let service = (service_kind(self.target.target.platform).connect)(&self.target.host);
        let subject = ReviewSubject {
            repo: &self.target.repo,
            number: self.target.target.number,
        };
        (service, subject)
    }

    fn conversation(&self) -> Result<Conversation, String> {
        let (service, subject) = self.service();
        service
            .conversation(subject)
            .map(Conversation::of)
            .map_err(|error| error.to_string())
    }

    /// Whether the head moved from `from` to `to` by a force-push, when the host says. A failed
    /// lookup warns and is unknown: it does not fail the poll.
    fn forced_push(&self, from: &str, to: &str) -> Option<bool> {
        let (service, subject) = self.service();
        service
            .push_forced(subject, from, to)
            .unwrap_or_else(|error| {
                eprintln!("agt: could not tell whether the push to {to} was forced: {error}");
                None
            })
    }

    fn head_moved(&self, checked: &Checked) -> bool {
        matches!(
            (self.head.as_deref(), &checked.pull),
            (Some(before), Some(pull)) if before != pull.head_sha
        )
    }

    /// What the poll saw, and whether repeating a failed read may succeed.
    fn seen(&self, checked: Checked) -> (Seen, bool) {
        if is_query_error(&checked.state) || checked.pull.is_none() {
            return (Seen::Failed(checked.state), checked.transient);
        }
        let conversation = if self.conversation {
            match self.conversation() {
                Ok(conversation) => Some(conversation),
                Err(detail) => {
                    let (state, retry) = failure(&TransportError::new(detail));
                    return (Seen::Failed(state), retry);
                }
            }
        } else {
            None
        };
        let Some(mut snapshot) = Snapshot::of(checked, conversation) else {
            return (
                Seen::Failed(query_error("the read had no pull request")),
                false,
            );
        };
        let to = snapshot.pull.head_sha.as_str();
        if let Some(from) = self
            .head
            .as_deref()
            .filter(|from| !to.is_empty() && *from != to)
        {
            snapshot.forced_push = self.forced_push(from, to);
        }
        (Seen::Read(Box::new(snapshot)), false)
    }
}

impl Subject for Watched {
    type Value = Seen;

    fn read(&self, waited_secs: i64) -> Read<Self> {
        // No head is pinned: a push is an event, not a reason to stop reading.
        let mut checked = snapshot(&self.target, None, false, waited_secs, self.idle_since);
        // The idle clock of the old head says nothing about a new one: read again without it.
        if self.idle_since.is_some() && self.head_moved(&checked) {
            checked = snapshot(&self.target, None, false, waited_secs, None);
        }
        let idle_since = checked.idle_since;
        let (value, transient) = self.seen(checked);
        let head = match &value {
            Seen::Read(snapshot) => Some(snapshot.pull.head_sha.clone()),
            Seen::Failed(_) => self.head.clone(),
        };
        let next = Self {
            idle_since,
            head,
            ..self.clone()
        };
        Read {
            value,
            next,
            transient,
        }
    }

    fn unreadable() -> Seen {
        Seen::Failed(query_error("the poll stopped unexpectedly"))
    }
}

/// Whether the PR or MR is closed or merged.
fn is_over(snapshot: &Snapshot) -> bool {
    matches!(
        snapshot.state(),
        Some(ReviewState::Closed | ReviewState::Merged)
    )
}

fn state_name(snapshot: &Snapshot) -> &'static str {
    snapshot.state().map_or("unknown", ReviewState::as_str)
}

fn checks_summary(state: &State) -> Value {
    json!({"status": status(state), "reason": reason(state)})
}

/// The first event of a target: where it stands now.
fn initial_event(key: &str, snapshot: &Snapshot) -> Value {
    let pull = &snapshot.pull;
    let mut fields = json!({
        "event": "initial", "target": key, "kind": "snapshot",
        "state": state_name(snapshot), "draft": pull.draft, "head": pull.head_sha,
        "base": {"branch": pull.base, "sha": pull.base_sha},
        "title": pull.title, "labels": pull.labels, "reviewers": pull.reviewers,
        "conflicting": pull.mergeable.map(|clean| !clean),
        "checks": checks_summary(&snapshot.checks),
    });
    if let Some(conversation) = &snapshot.conversation {
        fields["comments"] = json!(conversation.comments.len());
        fields["reviews"] = json!(conversation.reviews.len());
    }
    fields
}

fn change_event(key: &str, change: &Event) -> Value {
    let mut fields = Map::new();
    fields.insert("event".to_owned(), "change".into());
    fields.insert("target".to_owned(), key.into());
    fields.insert("kind".to_owned(), change.kind.name().into());
    fields.extend(change.fields.clone());
    let mut line = Value::Object(fields);
    output::shorten(&mut line, change.kind.long_fields());
    line
}

impl Options {
    /// Writes the events that print; returns `false` once the reader has closed stdout.
    fn write_changes(&self, key: &str, changes: &[Event]) -> bool {
        changes
            .iter()
            .filter(|change| self.prints(change.kind))
            .all(|change| write_event(change_event(key, change)))
    }

    fn verdict(&self, snapshot: &Snapshot, prior: Option<&Snapshot>, changes: &[Event]) -> Verdict {
        if self
            .until
            .iter()
            .any(|until| until.met(snapshot, prior, changes))
        {
            Verdict::Done
        } else if is_over(snapshot) {
            Verdict::Blocked { query_error: false }
        } else {
            Verdict::Continue
        }
    }
}

impl Mode for Options {
    type Subject = Watched;

    fn observe(&self, tracked: &mut Tracked<Watched>, seen: Seen) -> Observed {
        let Seen::Read(mut snapshot) = seen else {
            tracked.prior = Some(seen);
            return Observed {
                open: true,
                verdict: Verdict::Blocked { query_error: true },
            };
        };
        let key = tracked.subject.target.key.clone();
        let prior = match &tracked.prior {
            Some(Seen::Read(prior)) => Some(prior.as_ref()),
            _ => None,
        };
        let (open, changes) = match prior {
            Some(prior) => {
                snapshot.keep_known(prior);
                let changes = diff(prior, &snapshot);
                (self.write_changes(&key, &changes), changes)
            }
            None => (write_event(initial_event(&key, &snapshot)), Vec::new()),
        };
        let verdict = self.verdict(&snapshot, prior, &changes);
        tracked.prior = Some(Seen::Read(snapshot));
        Observed { open, verdict }
    }

    fn complete_reason(&self) -> &'static str {
        "matched"
    }

    fn finish(&self, tracked: &[Tracked<Watched>], reason: &str) {
        let results: Vec<Value> = tracked.iter().map(result).collect();
        let reason = final_reason(tracked, reason);
        write_event(json!({"event": "final", "reason": reason, "results": results}));
    }
}

/// Where a target stands at the end.
fn result(tracked: &Tracked<Watched>) -> Value {
    let key = &tracked.subject.target.key;
    match &tracked.prior {
        Some(Seen::Read(snapshot)) => json!({
            "target": key, "state": state_name(snapshot), "head": snapshot.pull.head_sha,
            "checks": checks_summary(&snapshot.checks),
        }),
        Some(Seen::Failed(state)) => {
            json!({"target": key, "state": "unknown", "detail": state["detail"]})
        }
        None => json!({"target": key, "state": "unknown"}),
    }
}

/// The reason of the final event. A target blocked before its condition is named by what ended
/// it: `closed`, `merged` or `query_error`.
fn final_reason(tracked: &[Tracked<Watched>], reason: &str) -> String {
    if reason != "action_required" {
        return reason.to_owned();
    }
    if tracked
        .iter()
        .any(|entry| matches!(entry.prior, Some(Seen::Failed(_))))
    {
        return "query_error".to_owned();
    }
    tracked
        .iter()
        .filter(|entry| !entry.done)
        .find_map(|entry| match &entry.prior {
            Some(Seen::Read(snapshot)) if is_over(snapshot) => Some(state_name(snapshot)),
            _ => None,
        })
        .unwrap_or("action_required")
        .to_owned()
}

/// Polls until every target meets an `--until` condition or one stops the watch. Returns the
/// exit status.
pub fn run(options: &Options) -> u8 {
    let reads_conversation = options.reads_conversation();
    // The summary of the checks stays, from the pipeline status alone, when nothing needs more.
    let pipeline_status_only = !options.reads_checks();
    let subjects = options
        .targets
        .iter()
        .map(|target| Watched {
            target: Resolved {
                pipeline_status_only,
                ..target.clone()
            },
            idle_since: None,
            conversation: reads_conversation,
            head: None,
        })
        .collect();
    let limits = Limits {
        timeout: options.timeout,
        interval: options.interval,
        max_interval: options.max_interval,
    };
    poller::run(options, subjects, &limits)
}
