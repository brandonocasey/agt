//! One poll of a target and the state it adds up to. Each forge's reads are in `provider`.

use serde_json::json;

use super::classify::{State, blocked_detail, rollup_grace_secs};
use super::provider::provider;
use super::target::Resolved;
use crate::forge::transport::TransportError;
use crate::forge::{Mergeability, PullNode};

/// Whether repeating the read may succeed: a rate limit, a timeout, a server error or a failure
/// with no HTTP status (the tool or network). Authentication and permission errors are not.
fn transient(error: &TransportError) -> bool {
    match error.status {
        Some(status) => matches!(status, 408 | 425 | 429) || status >= 500,
        None => true,
    }
}

/// A blocked state for a read that failed, named by what the host or tool said, and whether
/// the failure is transient.
pub(super) fn failure(error: &TransportError) -> (State, bool) {
    let detail = error.message.trim();
    let normalized = detail.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| normalized.contains(word));
    let rate_limited = error.status == Some(429);
    let reason = if rate_limited {
        "query_error"
    } else if error.status == Some(401) || has(&["auth", "login", "token", "credential"]) {
        "authentication_error"
    } else if error.status == Some(403)
        || has(&[
            "forbidden",
            "permission",
            "resource not accessible",
            "denied",
        ])
    {
        "permission_error"
    } else {
        "query_error"
    };
    let state = blocked_detail(reason, detail);
    let retry = reason == "query_error" && transient(error);
    (state, retry)
}

/// What one poll of a target read.
pub struct Checked {
    pub state: State,
    /// The head the target is pinned to: the one it was given, expanded to the full head it
    /// abbreviates once the host shows it, or, when it had none, the head read now.
    pub head: Option<String>,
    /// Whether repeating a failed read may succeed.
    pub transient: bool,
    pub carried: Carried,
    /// The PR or MR itself, when the read had it.
    pub pull: Option<PullNode>,
}

/// What one poll of a target hands to the next.
#[derive(Clone, Default)]
pub struct Carried {
    /// When the rollup went idle with a required context or a named job missing.
    pub idle_since: Option<i64>,
    /// Where the last read found a PR that may conflict.
    pub suspect: Option<Suspect>,
}

/// The commits at which the forge said a PR conflicts or is still being checked.
#[derive(Clone, PartialEq, Eq)]
pub struct Suspect {
    head: String,
    base_tip: Option<String>,
}

/// Turns the second [`Mergeability::ConflictOrChecking`] in a row at the same commits into a
/// conflict, since a check ends within seconds. Returns the commits for the next poll to compare.
fn confirm_conflict(pull: &mut PullNode, before: Option<&Suspect>) -> Option<Suspect> {
    let Mergeability::ConflictOrChecking { base_tip } = &pull.mergeability else {
        return None;
    };
    let suspect = Suspect {
        head: pull.head_sha.clone(),
        base_tip: base_tip.clone(),
    };
    if before == Some(&suspect) {
        pull.mergeability = Mergeability::Conflict;
    }
    Some(suspect)
}

/// The state of `target` and what to carry to the next poll. While `awaiting`, a head or
/// pipeline that has not caught up with the pinned commit is pending, not changed.
pub fn snapshot(
    target: &Resolved,
    head: Option<String>,
    awaiting: bool,
    waited_secs: i64,
    carried: &Carried,
) -> Checked {
    let progress = Progress {
        awaiting,
        waited_secs,
        idle_since: carried.idle_since,
    };
    let result = provider(target.target.platform).poll(target, head.clone(), progress);
    match result {
        Ok(mut found) => {
            let suspect = found
                .pull
                .as_mut()
                .and_then(|pull| confirm_conflict(pull, carried.suspect.as_ref()));
            Checked {
                state: found.state,
                head: found.head,
                transient: false,
                carried: Carried {
                    idle_since: found.idle_since,
                    suspect,
                },
                pull: found.pull,
            }
        }
        Err(error) => {
            let (state, retry) = failure(&error);
            Checked {
                state,
                head,
                transient: retry,
                carried: carried.clone(),
                pull: None,
            }
        }
    }
}

/// How far the wait had come when a poll started; the fields come from the arguments of [`snapshot`].
#[derive(Clone, Copy)]
pub(super) struct Progress {
    pub(super) awaiting: bool,
    pub(super) waited_secs: i64,
    pub(super) idle_since: Option<i64>,
}

/// What a read that succeeded found.
pub(super) struct Found {
    pub(super) state: State,
    pub(super) head: Option<String>,
    pub(super) idle_since: Option<i64>,
    pub(super) pull: Option<PullNode>,
}

impl Found {
    pub(super) fn new(state: State, head: Option<String>) -> Self {
        Self {
            state,
            head,
            idle_since: None,
            pull: None,
        }
    }
}

/// The shortest `@SHA` that may name a longer head, git's default abbreviation: a shorter one
/// could match the old head before the host shows the pushed commit, and pass the wrong commit.
const MIN_ABBREV: usize = 7;

/// The pinned head, with an abbreviated (at least `MIN_ABBREV` digits) or differently cased SHA
/// replaced by the full `observed` head it names, so comparisons with the host's full SHA match.
/// Any other head is kept: when none is pinned yet, the observed head.
pub(super) fn pin(head: Option<String>, observed: Option<&str>) -> Option<String> {
    match head {
        Some(head) => Some(
            observed
                .filter(|full| {
                    (head.len() >= MIN_ABBREV || full.len() == head.len())
                        && full
                            .get(..head.len())
                            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(&head))
                })
                .map_or(head, str::to_owned),
        ),
        None => observed.map(str::to_owned),
    }
}

/// Check names that have not reported yet, and the reason the wait ends with when they never do.
pub(super) struct Missing {
    pub(super) names: Vec<String>,
    pub(super) reason: &'static str,
}

/// A passed state, or one with no checks, is held back while `missing` names have not reported:
/// pending while something runs, and after `rollup_grace_secs` of continuous idleness the wait
/// ends with `missing.reason`. Returns the idleness start to carry to the next poll: `None` while
/// something runs, and when the state is not held.
pub(super) fn hold_missing(
    mut state: State,
    missing: Missing,
    idle: bool,
    clock: (i64, Option<i64>),
) -> (State, Option<i64>) {
    if missing.names.is_empty()
        || !matches!(
            state["reason"].as_str(),
            Some("required_checks_passed" | "no_required_checks")
        )
    {
        return (state, None);
    }
    let (waited_secs, idle_since) = clock;
    let since = idle.then(|| idle_since.unwrap_or(waited_secs));
    if since.is_some_and(|since| waited_secs - since >= rollup_grace_secs()) {
        state["status"] = json!("blocked");
        state["reason"] = json!(missing.reason);
    } else {
        state["status"] = json!("pending");
        state["reason"] = json!("checks_pending");
        state["idle"] = json!(idle);
    }
    state["missingChecks"] = json!(missing.names);
    (state, since)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_a_failure_by_what_the_host_said() {
        let error = |status, message: &str| TransportError {
            status,
            message: message.to_owned(),
            timed_out: false,
        };
        let reason = |status, message: &str| failure(&error(status, message)).0["reason"].clone();
        assert_eq!(
            reason(Some(401), "gh api failed: nope"),
            "authentication_error"
        );
        assert_eq!(
            reason(None, "glab: 401 Unauthorized, run glab auth login"),
            "authentication_error"
        );
        assert_eq!(reason(Some(403), "gh api failed: nope"), "permission_error");
        assert_eq!(
            reason(None, "Resource not accessible by integration"),
            "permission_error"
        );
        assert_eq!(reason(Some(500), "gh api failed: boom"), "query_error");
        assert_eq!(
            reason(Some(429), "rate limit exceeded for token"),
            "query_error"
        );
        let retried = |status, message: &str| failure(&error(status, message)).1;
        assert!(retried(Some(500), "boom"));
        assert!(retried(Some(429), "rate limit"));
        assert!(retried(None, "run gh: No such file"));
        assert!(!retried(Some(404), "Not Found"));
        assert!(!retried(Some(401), "nope"));
        assert!(!retried(Some(403), "forbidden"));
    }

    #[test]
    fn pins_an_abbreviated_sha_to_the_full_head_it_names() {
        let full = "5eafee2fc228271177ace288081fbd621b5f0723";
        let pinned =
            |head: Option<&str>, observed: Option<&str>| pin(head.map(str::to_owned), observed);
        assert_eq!(pinned(Some("5eafee2fc"), Some(full)).as_deref(), Some(full));
        assert_eq!(pinned(Some("5EAFEE2FC"), Some(full)).as_deref(), Some(full));
        assert_eq!(pinned(Some(full), Some(full)).as_deref(), Some(full));
        assert_eq!(pinned(None, Some(full)).as_deref(), Some(full));
        // A head that has not reached the commit yet keeps the pin as given.
        assert_eq!(
            pinned(Some("5eafee2fc"), Some("0123456789abcdef")).as_deref(),
            Some("5eafee2fc")
        );
        assert_eq!(pinned(Some(full), Some("5eafee2fc")).as_deref(), Some(full));
        // Below the minimum a prefix is not enough: it could be the old head's.
        assert_eq!(
            pinned(Some("5eafee"), Some(full)).as_deref(),
            Some("5eafee")
        );
        assert_eq!(
            pinned(Some("ABC123"), Some("abc123")).as_deref(),
            Some("abc123")
        );
        assert_eq!(pinned(Some("abc"), None).as_deref(), Some("abc"));
        assert_eq!(pinned(None, None), None);
    }
}
