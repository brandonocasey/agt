//! Turns one poll's data into a state: `status` (`complete`, `pending` or `blocked`), a
//! `reason` and the evidence.

use std::collections::HashMap;

use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::forge::checks::{Check, PullView};
use crate::forge::{github_state, gitlab_state};
use crate::store::model::ReviewState;

/// A JSON object that starts with `status` and `reason`.
pub type State = Value;

pub fn status(state: &State) -> &str {
    state["status"].as_str().unwrap_or("")
}

pub fn reason(state: &State) -> &str {
    state["reason"].as_str().unwrap_or("")
}

/// The reasons that mean the target could not be read, not that it needs action.
pub fn is_query_error(state: &State) -> bool {
    status(state) == "blocked"
        && matches!(
            reason(state),
            "query_error" | "authentication_error" | "permission_error"
        )
}

/// The state as `agt ci wait --merged` sees it. A merged, closed, conflicting, unreadable or
/// unknown PR or MR keeps its status. Any other state is pending, with its own reason.
pub fn until_merged(mut state: State) -> State {
    let ends_wait = is_query_error(&state)
        || matches!(
            reason(&state),
            "merged"
                | "closed"
                | "merge_conflict"
                | "missing_pull_request_data"
                | "unknown_pull_request_state"
        );
    if !ends_wait {
        state["status"] = json!("pending");
    }
    state
}

/// A pipeline or head that has not caught up with the commit being awaited.
pub fn is_waiting(state: &State) -> bool {
    reason(state) == "waiting_for_pipeline"
}

pub(super) fn with(status: &str, reason: &str, more: Value) -> State {
    let mut state = Map::new();
    state.insert("status".to_owned(), status.into());
    state.insert("reason".to_owned(), reason.into());
    if let Value::Object(more) = more {
        state.extend(more);
    }
    Value::Object(state)
}

pub fn blocked(reason: &str) -> State {
    with("blocked", reason, json!({}))
}

/// A blocked state that says why, in `detail`.
pub fn blocked_detail(reason: &str, detail: &str) -> State {
    let mut state = blocked(reason);
    state["detail"] = json!(detail);
    state
}

/// A `query_error` state for a read that could not be made.
pub fn query_error(detail: &str) -> State {
    blocked_detail("query_error", detail)
}

/// Whether a field is set: not null, false or an empty string.
pub fn present(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::String(text) => !text.is_empty(),
        _ => true,
    }
}

/// An item that a `--job` name picks.
pub trait Named {
    fn name(&self) -> Option<&str>;
}

impl Named for Value {
    fn name(&self) -> Option<&str> {
        self["name"].as_str()
    }
}

impl Named for Check {
    fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }
}

/// The items whose `name` is in `wanted`, and the wanted names no item has.
pub fn select_named<T: Named + Clone>(items: &[T], wanted: &[String]) -> (Vec<T>, Vec<String>) {
    let has = |item: &T, name: &String| item.name() == Some(name.as_str());
    let selected: Vec<T> = items
        .iter()
        .filter(|item| wanted.iter().any(|name| has(item, name)))
        .cloned()
        .collect();
    let missing = wanted
        .iter()
        .filter(|name| !selected.iter().any(|item| has(item, name)))
        .cloned()
        .collect();
    (selected, missing)
}

fn sorted(mut items: Vec<Value>) -> Vec<Value> {
    items.sort_by_cached_key(Value::to_string);
    items
}

fn normalize_checks(checks: &[Check]) -> Vec<Value> {
    sorted(
        checks
            .iter()
            .map(|check| {
                json!({
                    "name": check.name,
                    "state": check.state,
                    "bucket": check.bucket,
                    "description": check.description,
                    "link": check.link,
                    "workflow": check.workflow,
                    "event": check.event,
                })
            })
            .collect(),
    )
}

/// The head a PR or MR must have, and whether it may still be catching up to it.
pub struct Head<'a> {
    pub expected: &'a str,
    pub awaiting: bool,
    /// Seconds since the wait began.
    pub waited_secs: i64,
}

/// Seconds after a wait begins during which a head with no checks at all is still pending:
/// right after a push the rollup can be empty before any check run exists.
const ROLLUP_GRACE_SECS: i64 = 120;

// Test-only override of the grace, so it can be checked without waiting two minutes.
const GRACE_OVERRIDE: &str = "AGT_ROLLUP_GRACE_SECS";

/// The grace in seconds: `ROLLUP_GRACE_SECS`, or the test override when set.
pub fn rollup_grace_secs() -> i64 {
    std::env::var(GRACE_OVERRIDE)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(ROLLUP_GRACE_SECS)
}

/// Pending while `young`, since a push can precede its first check. Blocked after.
fn no_checks(young: bool) -> State {
    if young {
        return with("pending", "checks_pending", json!({"checks": []}));
    }
    with("blocked", "no_required_checks", json!({"checks": []}))
}

fn head_mismatch(head: &Head, observed: impl Serialize, url: impl Serialize) -> State {
    if head.awaiting {
        return with(
            "pending",
            "waiting_for_pipeline",
            json!({"expectedHead": head.expected, "observedHead": observed}),
        );
    }
    with(
        "blocked",
        "head_changed",
        json!({"expectedHead": head.expected, "observedHead": observed, "url": url}),
    )
}

/// Whether a field is set: not null and not an empty string.
fn is_set(text: &Option<String>) -> bool {
    text.as_deref().is_some_and(|text| !text.is_empty())
}

/// The state of a PR from its `view`, the `rollup` size (every check, required or not) and its
/// selected `checks`.
pub fn classify(head: &Head, view: &PullView, rollup: usize, checks: &[Check]) -> State {
    let url = &view.url;
    let (Some(observed), Some(state_text)) = (&view.head_ref_oid, &view.state) else {
        return with(
            "blocked",
            "missing_pull_request_data",
            json!({"view": view}),
        );
    };
    if observed != head.expected {
        return head_mismatch(head, observed, url);
    }
    let state = github_state(state_text);
    if state == Some(ReviewState::Merged) || is_set(&view.merged_at) {
        return with("complete", "merged", json!({"url": url}));
    }
    if state == Some(ReviewState::Closed) || view.closed == Some(true) {
        return with("blocked", "closed", json!({"url": url}));
    }
    if state != Some(ReviewState::Open) {
        return with(
            "blocked",
            "unknown_pull_request_state",
            json!({"state": state_text}),
        );
    }
    if checks.is_empty() {
        return no_checks(rollup == 0 && head.waited_secs < rollup_grace_secs());
    }
    let normalized = normalize_checks(checks);
    let incomplete = checks
        .iter()
        .any(|check| !is_set(&check.name) || !is_set(&check.state) || check.bucket.is_empty());
    if incomplete {
        return with(
            "blocked",
            "missing_check_data",
            json!({"checks": normalized}),
        );
    }
    let has = |wanted: &str| checks.iter().any(|check| check.bucket == wanted);
    if has("fail") || has("cancel") {
        let reason = if has("cancel") {
            "check_cancelled"
        } else {
            "check_failed"
        };
        return with("blocked", reason, json!({"checks": normalized}));
    }
    let known = ["pass", "pending", "skipping"];
    if checks
        .iter()
        .any(|check| !known.contains(&check.bucket.as_str()))
    {
        return with(
            "blocked",
            "unknown_check_state",
            json!({"checks": normalized}),
        );
    }
    if has("pending") {
        return with("pending", "checks_pending", json!({"checks": normalized}));
    }
    with(
        "complete",
        "required_checks_passed",
        json!({"checks": normalized}),
    )
}

fn normalize_jobs(jobs: &[Value]) -> Vec<Value> {
    sorted(
        jobs.iter()
            .map(|job| {
                json!({
                    "name": job["name"],
                    "state": job["status"],
                    "stage": job["stage"],
                    "link": job["web_url"],
                    "allowFailure": job["allow_failure"],
                })
            })
            .collect(),
    )
}

fn pipeline_reason(status: &str) -> (&'static str, &'static str) {
    match status {
        "success" => ("complete", "required_checks_passed"),
        "failed" => ("blocked", "check_failed"),
        "canceled" | "canceling" => ("blocked", "check_cancelled"),
        "manual" => ("blocked", "manual_action_required"),
        "created"
        | "waiting_for_resource"
        | "preparing"
        | "pending"
        | "running"
        | "scheduled"
        | "waiting_for_callback" => ("pending", "checks_pending"),
        _ => ("blocked", "unknown_check_state"),
    }
}

/// Reasons ranked as GitHub ranks them: a cancelled job over a failed one over any other blocker.
const BLOCKER_RANK: [&str; 3] = ["check_cancelled", "check_failed", "manual_action_required"];

/// The reason for the named jobs, from their own statuses; `pipeline_status` says whether a
/// `missing` job can still appear, and whether a job that has not started ever will.
fn named_jobs_reason(
    pipeline_status: &str,
    checks: &[Value],
    missing: &[String],
) -> (&'static str, &'static str) {
    let reasons: Vec<_> = checks
        .iter()
        .map(|check| pipeline_reason(check["state"].as_str().unwrap_or("")))
        .collect();
    let blocker = reasons
        .iter()
        .filter(|(status, _)| *status == "blocked")
        .min_by_key(|(_, reason)| {
            BLOCKER_RANK
                .iter()
                .position(|ranked| ranked == reason)
                .unwrap_or(BLOCKER_RANK.len())
        });
    if let Some(blocker) = blocker {
        return *blocker;
    }
    let pending = reasons.iter().any(|(status, _)| *status == "pending");
    let (pipeline_kind, pipeline_why) = pipeline_reason(pipeline_status);
    if pending && pipeline_kind == "blocked" {
        return (pipeline_kind, pipeline_why);
    }
    if !missing.is_empty() && pipeline_kind != "pending" {
        return ("blocked", "job_not_found");
    }
    if pending || !missing.is_empty() {
        return ("pending", "checks_pending");
    }
    ("complete", "required_checks_passed")
}

/// The checks of `jobs`, limited to `wanted`, and the wanted names that match no job.
fn named_checks(jobs: &[Value], wanted: &[String]) -> (Vec<Value>, Vec<String>) {
    if wanted.is_empty() {
        return (normalize_jobs(jobs), Vec::new());
    }
    let (selected, missing) = select_named(jobs, wanted);
    let mut checks = normalize_jobs(&selected);
    // A job asked for by name is reported when it fails. This holds even if the pipeline allows
    // it to fail.
    for check in &mut checks {
        if let Some(fields) = check.as_object_mut() {
            fields.remove("allowFailure");
        }
    }
    (checks, missing)
}

/// The state of a pipeline and its jobs, or, when `wanted` names jobs, of those jobs alone.
/// `merge_status` is the MR's `detailed_merge_status`; a pipeline of its own has none.
fn pipeline_state(
    pipeline: &Value,
    jobs: &[Value],
    merge_status: Option<&Value>,
    wanted: &[String],
) -> State {
    let summary = json!({
        "id": pipeline["id"],
        "status": pipeline["status"],
        "link": pipeline["web_url"],
    });
    let head = |extra: Value| {
        let mut fields = json!({"pipeline": summary});
        if let Some(merge_status) = merge_status {
            fields["mergeStatus"] = merge_status.clone();
        }
        fields
            .as_object_mut()
            .expect("an object")
            .extend(extra.as_object().cloned().unwrap_or_default());
        fields
    };
    let (checks, missing) = named_checks(jobs, wanted);
    if !present(&pipeline["id"])
        || !present(&pipeline["status"])
        || checks
            .iter()
            .any(|check| !present(&check["name"]) || !present(&check["state"]))
    {
        return with(
            "blocked",
            "missing_check_data",
            head(json!({"checks": checks})),
        );
    }
    let pipeline_status = pipeline["status"].as_str().unwrap_or("");
    if wanted.is_empty() {
        let (status, reason) = pipeline_reason(pipeline_status);
        return with(status, reason, head(json!({"checks": checks})));
    }
    let (status, reason) = named_jobs_reason(pipeline_status, &checks, &missing);
    let mut extra = json!({"checks": checks});
    if !missing.is_empty() {
        extra["missingChecks"] = json!(missing);
    }
    with(status, reason, head(extra))
}

pub fn classify_pipeline(pipeline: &Value, jobs: &[Value], wanted: &[String]) -> State {
    pipeline_state(pipeline, jobs, None, wanted)
}

/// The newest pipeline of each (`ref`, `source`) pair, in input order. One with no numeric `id` is
/// kept.
pub fn latest_pipelines(pipelines: &[Value]) -> Vec<Value> {
    let pair = |pipeline: &Value| (pipeline["ref"].to_string(), pipeline["source"].to_string());
    let mut newest: HashMap<(String, String), u64> = HashMap::new();
    for pipeline in pipelines {
        if let Some(id) = pipeline["id"].as_u64() {
            let entry = newest.entry(pair(pipeline)).or_default();
            *entry = (*entry).max(id);
        }
    }
    pipelines
        .iter()
        .filter(|pipeline| {
            pipeline["id"]
                .as_u64()
                .is_none_or(|id| newest.get(&pair(pipeline)) == Some(&id))
        })
        .cloned()
        .collect()
}

/// Judges the newest `pipelines` of a commit, each as a check named `pipeline <id>`. With none, it
/// is pending until `rollup_grace_secs` pass, then blocked.
pub fn classify_commit_pipelines(
    pipelines: &[Value],
    jobs: &[Value],
    wanted: &[String],
    waited_secs: i64,
) -> State {
    if pipelines.is_empty() {
        return no_checks(waited_secs < rollup_grace_secs());
    }
    let as_jobs: Vec<Value> = pipelines
        .iter()
        .map(|pipeline| {
            json!({
                "name": format!("pipeline {}", pipeline["id"]),
                "status": pipeline["status"],
                "web_url": pipeline["web_url"],
            })
        })
        .collect();
    let (checks, missing) = named_checks(if wanted.is_empty() { &as_jobs } else { jobs }, wanted);
    let running = pipelines
        .iter()
        .any(|pipeline| pipeline_reason(pipeline["status"].as_str().unwrap_or("")).0 == "pending");
    let (status, reason) = named_jobs_reason(
        if running { "running" } else { "success" },
        &checks,
        &missing,
    );
    let mut extra = json!({"checks": checks});
    if !missing.is_empty() {
        extra["missingChecks"] = json!(missing);
    }
    with(status, reason, extra)
}

/// An MR whose head pipeline's jobs were read, or `None` when it has no pipeline.
pub fn classify_gitlab(
    head: &Head,
    mr: &Value,
    jobs: Option<&[Value]>,
    wanted: &[String],
) -> State {
    let state_text = &mr["state"];
    if !mr["sha"].is_string() || !state_text.is_string() {
        return with("blocked", "missing_pull_request_data", json!({"view": mr}));
    }
    let url = &mr["web_url"];
    if mr["sha"] != head.expected {
        return head_mismatch(head, &mr["sha"], url);
    }
    let state = state_text.as_str().and_then(gitlab_state);
    if state == Some(ReviewState::Merged) {
        return with("complete", "merged", json!({"url": url}));
    }
    if state == Some(ReviewState::Closed) {
        return with("blocked", "closed", json!({"url": url}));
    }
    let merge_status = &mr["detailed_merge_status"];
    // GitLab reports `locked` while it merges; the next poll shows `merged`.
    if state_text == "locked" {
        return with(
            "pending",
            "merge_in_progress",
            json!({"url": url, "mergeStatus": merge_status}),
        );
    }
    if state != Some(ReviewState::Open) {
        return with(
            "blocked",
            "unknown_pull_request_state",
            json!({"state": state_text}),
        );
    }
    let pipeline = &mr["head_pipeline"];
    if pipeline.is_null() {
        return with(
            "blocked",
            "no_required_checks",
            json!({"checks": [], "mergeStatus": merge_status}),
        );
    }
    let Some(jobs) = jobs else {
        return with(
            "blocked",
            "missing_check_data",
            json!({
                "pipeline": {"id": pipeline["id"], "status": pipeline["status"], "link": pipeline["web_url"]},
                "mergeStatus": merge_status,
            }),
        );
    };
    pipeline_state(pipeline, jobs, Some(merge_status), wanted)
}

/// The checks of a final state that failed or were canceled; GitLab jobs allowed to fail do not
/// count.
pub fn failed_checks(state: &State) -> Vec<Value> {
    state["checks"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter(|check| match check["bucket"].as_str() {
            Some(bucket) => matches!(bucket, "fail" | "cancel"),
            None => check["state"] == "failed" && check["allowFailure"] != true,
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reason_at(waited_secs: i64, rollup: usize) -> (String, String) {
        let head = Head {
            expected: "abc",
            awaiting: false,
            waited_secs,
        };
        let view = PullView {
            head_ref_oid: Some("abc".to_owned()),
            state: Some("OPEN".to_owned()),
            url: Some("u".to_owned()),
            ..PullView::default()
        };
        let state = classify(&head, &view, rollup, &[]);
        (status(&state).to_owned(), reason(&state).to_owned())
    }

    #[test]
    fn an_empty_rollup_is_pending_for_the_first_two_minutes_only() {
        assert_eq!(reason_at(0, 0), ("pending".into(), "checks_pending".into()));
        assert_eq!(
            reason_at(119, 0),
            ("pending".into(), "checks_pending".into())
        );
        assert_eq!(
            reason_at(120, 0),
            ("blocked".into(), "no_required_checks".into())
        );
    }

    #[test]
    fn a_nonempty_rollup_without_selected_checks_is_blocked() {
        assert_eq!(
            reason_at(0, 2),
            ("blocked".into(), "no_required_checks".into())
        );
    }
}
