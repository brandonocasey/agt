//! One poll of a target: the reads through `src/forge` and the state they add up to.

use std::collections::HashSet;

use serde_json::json;

use super::classify::{
    Head, State, blocked, classify, classify_commit_pipelines, classify_gitlab, classify_pipeline,
    latest_pipelines, present, rollup_grace_secs, select_named, status, with,
};
use super::target::Resolved;
use crate::forge::PullNode;
use crate::forge::gitlab::project_path;
use crate::forge::transport::TransportError;
use crate::forge::{forgejo, github, gitlab};
use crate::store::model::Forge;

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
fn failure(error: &TransportError) -> (State, bool) {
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
    let mut state = blocked(reason);
    state["detail"] = json!(detail);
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
    /// When the rollup went idle with a required context or a named job missing, carried from
    /// the previous poll.
    pub idle_since: Option<i64>,
    /// The PR or MR itself, when the read had it.
    #[expect(dead_code, reason = "read by `agt ci watch`")]
    pub pull: Option<PullNode>,
}

/// The state of `target` and what to carry to the next poll. While `awaiting`, a head or
/// pipeline that has not caught up with the pinned commit is pending, not changed.
pub fn snapshot(
    target: &Resolved,
    head: Option<String>,
    awaiting: bool,
    waited_secs: i64,
    idle_since: Option<i64>,
) -> Checked {
    let result = match target.target.platform {
        Forge::Github => github(target, head.clone(), awaiting, waited_secs, idle_since),
        Forge::Gitlab if target.target.pipeline => {
            pipeline(target).map(|state| Found::new(state, head.clone()))
        }
        Forge::Gitlab if target.target.commit => gitlab_commit(target, head.clone(), waited_secs)
            .map(|(state, head)| Found::new(state, head)),
        Forge::Gitlab => {
            gitlab(target, head.clone(), awaiting, waited_secs).map(|(state, head, pull)| Found {
                pull,
                ..Found::new(state, head)
            })
        }
        Forge::Forgejo => forgejo(target, head.clone(), awaiting, (waited_secs, idle_since)),
    };
    match result {
        Ok(found) => Checked {
            state: found.state,
            head: found.head,
            transient: false,
            idle_since: found.idle_since,
            pull: found.pull,
        },
        Err(error) => {
            let (state, retry) = failure(&error);
            Checked {
                state,
                head,
                transient: retry,
                idle_since,
                pull: None,
            }
        }
    }
}

/// What a read that succeeded found.
struct Found {
    state: State,
    head: Option<String>,
    idle_since: Option<i64>,
    pull: Option<PullNode>,
}

impl Found {
    fn new(state: State, head: Option<String>) -> Self {
        Self {
            state,
            head,
            idle_since: None,
            pull: None,
        }
    }
}

type Polled = Result<(State, Option<String>), TransportError>;

/// The shortest `@SHA` that may name a longer head, git's default abbreviation: a shorter one
/// could match the old head before the host shows the pushed commit, and pass the wrong commit.
const MIN_ABBREV: usize = 7;

/// The pinned head, with an abbreviated (at least `MIN_ABBREV` digits) or differently cased SHA
/// replaced by the full `observed` head it names, so comparisons with the host's full SHA match.
/// Any other head is kept: when none is pinned yet, the observed head.
fn pin(head: Option<String>, observed: Option<&str>) -> Option<String> {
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

fn github(
    target: &Resolved,
    head: Option<String>,
    awaiting: bool,
    waited_secs: i64,
    idle_since: Option<i64>,
) -> Result<Found, TransportError> {
    let github = github::connect(&target.host);
    let subject = &target.target;
    let pull = if subject.commit {
        github.commit_checks(&target.repo, subject.sha.as_deref().unwrap_or_default())?
    } else if subject.pipeline {
        github.run_checks(&target.repo, subject.number)?
    } else {
        github.pull_checks(&target.repo, subject.number)?
    };
    // A commit or run is read by its own id. Its head is what the host names, not a pin.
    let head = if subject.commit || subject.pipeline {
        pull.view.head_ref_oid.clone()
    } else {
        pin(head, pull.view.head_ref_oid.as_deref())
    };
    let expected = head.as_deref().unwrap_or("");
    let head_state = Head {
        expected,
        awaiting,
        waited_secs,
    };
    if !target.jobs.is_empty() {
        let (state, idle_since) = watch_jobs(target, &pull, &head_state, (waited_secs, idle_since));
        return Ok(found(
            hold_open_run(state, subject.pipeline && pull.running),
            head,
            idle_since,
            pull.node,
        ));
    }
    let checks = if pull.checks.is_empty() {
        &pull.all_checks
    } else {
        &pull.checks
    };
    let state = classify(&head_state, &pull.view, pull.rollup, checks);
    let (state, idle_since) = require_reported(
        &github,
        target,
        &pull,
        &head_state,
        state,
        (waited_secs, idle_since),
    )?;
    Ok(found(
        hold_open_run(state, subject.pipeline && pull.running),
        head,
        idle_since,
        pull.node,
    ))
}

fn found(
    state: State,
    head: Option<String>,
    idle_since: Option<i64>,
    pull: Option<PullNode>,
) -> Found {
    Found {
        state,
        head,
        idle_since,
        pull,
    }
}

/// An unfinished run is pending even when its jobs so far passed.
fn hold_open_run(state: State, open_run: bool) -> State {
    if open_run && status(&state) == "complete" {
        return with(
            "pending",
            "checks_pending",
            json!({"checks": state["checks"]}),
        );
    }
    state
}

/// Check names that have not reported yet, and the reason the wait ends with when they never do.
struct Missing {
    names: Vec<String>,
    reason: &'static str,
}

/// The state of the checks `--job` names, among every check of the head, required or not.
/// A passed state is held back while a named check has not reported, as [`require_reported`] does.
fn watch_jobs(
    target: &Resolved,
    pull: &github::ci::Pull,
    head: &Head,
    clock: (i64, Option<i64>),
) -> (State, Option<i64>) {
    let (selected, names) = select_named(&pull.all_checks, &target.jobs);
    let state = classify(head, &pull.view, pull.rollup, &selected);
    let missing = Missing {
        names,
        reason: "job_not_found",
    };
    hold_missing(state, missing, !pull.running, clock)
}

/// A passed state, or one with no checks, is held back while `missing` names have not reported:
/// pending while something runs, and after `rollup_grace_secs` of continuous idleness the wait
/// ends with `missing.reason`. Returns the idleness start to carry to the next poll: `None` while
/// something runs, and when the state is not held.
fn hold_missing(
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

/// Configured contexts MUST be reported by checks GitHub marks required for this PR.
/// A passed state is held back while a context the base branch requires has not reported: the
/// rollup lists only checks that exist, so a required job that starts late is absent from it.
/// Each source of required contexts (rulesets, classic branch protection) is read on its own, so
/// one source refusing the token never hides what the other lists. A context still missing holds
/// the state back. When a source cannot be read for want of permission and nothing known is
/// missing, the state stands, marked `requiredContexts`; any other failure of a read fails the
/// poll, which is retried.
///
/// A missing context is held only while something can still produce it: while any check in the
/// rollup is not completed the hold stands with `idle: false`. Once none is, the rollup is idle,
/// and a context that stays missing for `rollup_grace_secs` of continuous idleness (a required job
/// that starts late gets that grace) ends the wait as `required_checks_missing`. `clock` is the
/// seconds into the wait and when the idleness began; the returned value is the idleness start to
/// carry to the next poll, `None` when the rollup is not idle with a context missing.
fn require_reported(
    github: &github::Github,
    target: &Resolved,
    pull: &github::ci::Pull,
    head: &Head,
    state: State,
    clock: (i64, Option<i64>),
) -> Result<(State, Option<i64>), TransportError> {
    let (waited_secs, idle_since) = clock;
    let base = pull.base.as_str();
    let fallback = pull.checks.is_empty();
    if base.is_empty()
        || (!fallback && state["reason"] != "required_checks_passed")
        || (fallback && !state["checks"].is_array())
    {
        return Ok((state, None));
    }
    let mut contexts = Vec::new();
    let mut unreadable_source = false;
    for read in [
        github.rule_contexts(&target.repo, base),
        github.protection_contexts(&target.repo, base),
    ] {
        match read {
            Ok(found) => contexts.extend(found),
            Err(error) if unreadable(&error) => unreadable_source = true,
            Err(error) => return Err(error),
        }
    }
    contexts.sort();
    contexts.dedup();
    let mut state = state;
    if fallback && !contexts.is_empty() {
        // An optional namesake may come from another app; GitHub alone marks required checks.
        state = classify(head, &pull.view, pull.rollup, &pull.checks);
    }
    let reported: HashSet<&str> = pull
        .checks
        .iter()
        .filter_map(|check| check.name.as_deref())
        .collect();
    let names: Vec<String> = contexts
        .into_iter()
        .filter(|context| !reported.contains(context.as_str()))
        .collect();
    if names.is_empty() {
        if unreadable_source {
            state["requiredContexts"] = json!("unreadable");
        }
        return Ok((state, None));
    }
    let missing = Missing {
        names,
        reason: "required_checks_missing",
    };
    Ok(hold_missing(
        state,
        missing,
        !pull.running,
        (waited_secs, idle_since),
    ))
}

/// Whether a read failed because the token may not see it (or it does not exist), as opposed
/// to a failure that repeating the poll can cure.
fn unreadable(error: &TransportError) -> bool {
    matches!(error.status, Some(403 | 404))
        || error
            .message
            .to_lowercase()
            .contains("resource not accessible")
}

/// The PR's statuses are all the evidence: Forgejo marks none of them required. With `--job`
/// only the statuses of those names count, and a name no status has is held as on GitHub.
fn forgejo(
    target: &Resolved,
    head: Option<String>,
    awaiting: bool,
    clock: (i64, Option<i64>),
) -> Result<Found, TransportError> {
    let forgejo = forgejo::connect(&target.host);
    let (pull, head) = match target
        .target
        .sha
        .as_deref()
        .filter(|_| target.target.commit)
    {
        Some(sha) => (
            forgejo.commit_checks(&target.repo, sha)?,
            Some(sha.to_owned()),
        ),
        None => {
            let pull = forgejo.pull_checks(&target.repo, target.target.number)?;
            let head = pin(head, pull.view.head_ref_oid.as_deref());
            (pull, head)
        }
    };
    let expected = head.as_deref().unwrap_or("");
    let head_state = Head {
        expected,
        awaiting,
        waited_secs: clock.0,
    };
    let rollup = pull.checks.len();
    if target.jobs.is_empty() {
        let state = classify(&head_state, &pull.view, rollup, &pull.checks);
        return Ok(found(state, head, None, pull.node));
    }
    let (selected, names) = select_named(&pull.checks, &target.jobs);
    let state = classify(&head_state, &pull.view, rollup, &selected);
    let missing = Missing {
        names,
        reason: "job_not_found",
    };
    let idle = !pull.checks.iter().any(|check| check.bucket == "pending");
    let (state, idle_since) = hold_missing(state, missing, idle, clock);
    Ok(found(state, head, idle_since, pull.node))
}

fn pipeline(target: &Resolved) -> Result<State, TransportError> {
    let gitlab = gitlab::connect(&target.host);
    let base = project_path(&target.repo);
    let pipeline = gitlab.pipeline(&base, target.target.number)?;
    let jobs = gitlab.pipeline_jobs(&base, target.target.number, false)?;
    Ok(classify_pipeline(&pipeline, &jobs, &target.jobs))
}

/// The newest pipeline of each ref and source of one commit. The full commit id, once known, is
/// the head pin.
fn gitlab_commit(target: &Resolved, head: Option<String>, waited_secs: i64) -> Polled {
    let gitlab = gitlab::connect(&target.host);
    let base = project_path(&target.repo);
    let sha = head
        .as_deref()
        .or(target.target.sha.as_deref())
        .unwrap_or_default();
    let (full, pipelines) = gitlab.commit_pipelines(&base, sha)?;
    let pipelines = latest_pipelines(&pipelines);
    let mut jobs = Vec::new();
    if !target.jobs.is_empty() {
        for pipeline in &pipelines {
            let id = pipeline["id"].as_u64().unwrap_or_default();
            jobs.extend(gitlab.pipeline_jobs(&base, id, false)?);
        }
    }
    let state = classify_commit_pipelines(&pipelines, &jobs, &target.jobs, waited_secs);
    Ok((state, Some(full)))
}

type Merge = Result<(State, Option<String>, Option<PullNode>), TransportError>;

fn gitlab(target: &Resolved, head: Option<String>, awaiting: bool, waited_secs: i64) -> Merge {
    let gitlab = gitlab::connect(&target.host);
    let base = project_path(&target.repo);
    let mr = gitlab.merge_request(&base, target.target.number)?;
    let node = Some(gitlab::pull_node(&mr));
    let head = pin(head, mr["sha"].as_str());
    let expected = head.as_deref().unwrap_or("");
    let pending = Head {
        expected,
        awaiting,
        waited_secs,
    };
    let id = &mr["head_pipeline"]["id"];
    if awaiting && mr["state"] == "opened" {
        let caught_up =
            mr["sha"] == expected && gitlab.pipeline_runs(&base, &mr["head_pipeline"], expected)?;
        if !caught_up {
            let state = with(
                "pending",
                "waiting_for_pipeline",
                json!({
                    "expectedHead": expected,
                    "observedHead": mr["sha"],
                    "mergeStatus": mr["detailed_merge_status"],
                }),
            );
            return Ok((state, head, node));
        }
    }
    if mr["sha"] != expected || mr["state"] != "opened" || !present(id) {
        return Ok((
            classify_gitlab(&pending, &mr, None, &target.jobs),
            head,
            node,
        ));
    }
    // GitLab can hide an MR's jobs from a user who sees the MR. A merge wait needs only the
    // pipeline status, so a refused job read cannot end it.
    if target.merged {
        return Ok((
            classify_gitlab(&pending, &mr, Some(&[]), &target.jobs),
            head,
            node,
        ));
    }
    // A fork MR pipeline runs in the source project, so its jobs are not under the target project.
    let pipeline_base = mr["head_pipeline"]["project_id"]
        .as_i64()
        .map_or_else(|| base.clone(), crate::forge::gitlab::ci::base_of_id);
    let jobs = gitlab.pipeline_jobs(&pipeline_base, id.as_u64().unwrap_or(0), false)?;
    let state = classify_gitlab(&pending, &mr, Some(&jobs), &target.jobs);
    if super::classify::status(&state) != "complete" {
        return Ok((state, head, node));
    }
    let latest = gitlab.merge_request(&base, target.target.number)?;
    let latest_id = &latest["head_pipeline"]["id"];
    if latest["state"] == "opened" && latest["sha"] == expected && latest_id != id {
        let state = with(
            "pending",
            "pipeline_changed",
            json!({
                "expectedPipeline": id,
                "observedPipeline": latest_id,
                "mergeStatus": latest["detailed_merge_status"],
            }),
        );
        return Ok((state, head, node));
    }
    Ok((
        classify_gitlab(&pending, &latest, Some(&jobs), &target.jobs),
        head,
        Some(gitlab::pull_node(&latest)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_a_failure_by_what_the_host_said() {
        let error = |status, message: &str| TransportError {
            status,
            message: message.to_owned(),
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
