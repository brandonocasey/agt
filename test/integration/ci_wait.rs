//! `agt ci wait`: a fake gh/glab replays numbered steps (`test/fixtures/fake-steps.sh`) and the
//! events on stdout and the exit status are checked.

use std::fs;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::support::forge::pull::{forgejo_pull, overlay};
use crate::support::steps::{Step, step};
use crate::support::{Env, OutputText};

const FAKE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/test/fixtures/fake-steps.sh");
const GITHUB_TARGET: &str = "owner/repo#42";
const GITLAB_TARGET: &str = "group/sub/project!7";
const GITLAB_PROJECT: &str = "projects/group%2Fsub%2Fproject";
const GET: &str = "api -X GET";

fn failing(includes: &str, stderr: &str, code: i32) -> Step {
    Step {
        includes: includes.to_owned(),
        stdout: None,
        stderr: Some(stderr.to_owned()),
        code,
        delay: None,
    }
}

impl Step {
    fn delay(mut self, seconds: f64) -> Self {
        self.delay = Some(seconds);
        self
    }
}

struct Scenario {
    env: Env,
    dir: std::path::PathBuf,
}

impl Scenario {
    fn new(steps: &[Step]) -> Self {
        let env = Env::new();
        let dir = env.path("steps");
        fs::create_dir_all(&dir).unwrap();
        for (index, step) in steps.iter().enumerate() {
            let put = |ext: &str, text: &str| {
                fs::write(dir.join(format!("{index}.{ext}")), text).unwrap()
            };
            put("includes", &step.includes);
            if let Some(text) = &step.stdout {
                put("stdout", text);
            }
            if let Some(text) = &step.stderr {
                put("stderr", text);
            }
            put("code", &step.code.to_string());
            if let Some(seconds) = step.delay {
                put("delay", &seconds.to_string());
            }
        }
        Self { env, dir }
    }

    fn command(&self, args: &[&str], env: &[(&str, &str)]) -> Command {
        let mut command = self.env.bin(&self.env.repo);
        command
            .args(["ci", "wait"])
            .args(args)
            .env("AGT_GH_BIN", FAKE)
            .env("AGT_GLAB_BIN", FAKE)
            .env("FAKE_STEPS_DIR", &self.dir)
            .env("GITLAB_HOST", "");
        for (key, value) in env {
            command.env(key, value);
        }
        command
    }
}

pub(crate) struct Outcome {
    status: i32,
    stderr: String,
    pub(crate) events: Vec<Value>,
}

fn events(stdout: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(stdout)
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

const FAST: [&str; 6] = [
    "--interval",
    "0.001",
    "--max-interval",
    "0.002",
    "--timeout",
    "2",
];

fn run_args(steps: &[Step], targets: &[&str], extra: &[&str], env: &[(&str, &str)]) -> Outcome {
    let scenario = Scenario::new(steps);
    let mut args = targets.to_vec();
    if !extra.contains(&"--timeout") {
        args.extend(FAST);
    }
    args.extend(extra);
    let output = scenario.command(&args, env).output().unwrap();
    Outcome {
        status: output.status.code().unwrap(),
        stderr: output.stderr_text(),
        events: events(&output.stdout),
    }
}

fn run_with(steps: &[Step], target: &str, extra: &[&str], env: &[(&str, &str)]) -> Outcome {
    run_args(steps, &[target], extra, env)
}

pub(crate) fn run(steps: &[Step]) -> Outcome {
    run_with(steps, GITHUB_TARGET, &[], &[])
}

/// The reply to the one GraphQL read of a PR: its fields and its status check rollup.
pub(crate) fn pull(fields: Value, contexts: &[Value]) -> String {
    let pull = overlay(
        json!({
        "number": 42,
        "url": "https://github.com/owner/repo/pull/42",
        "state": "OPEN",
        "mergedAt": null,
        "closed": false,
        "headRefOid": "abc123",
        "commits": {"nodes": [{"commit": {"statusCheckRollup": {"contexts": {
            "pageInfo": {"hasNextPage": false, "endCursor": null},
            "nodes": contexts,
        }}}}]},
        }),
        &fields,
    );
    json!({"data": {"repository": {"pullRequest": pull}}}).to_string()
}

pub(crate) fn run_node(name: &str, status: &str, conclusion: Option<&str>) -> Value {
    json!({
        "__typename": "CheckRun", "name": name, "status": status, "conclusion": conclusion,
        "title": "", "detailsUrl": "https://github.com/owner/repo/actions/runs/1",
        "isRequired": true,
        "checkSuite": {"workflowRun": {"event": "pull_request", "workflow": {"name": "CI"}}},
    })
}

pub(crate) fn open(contexts: &[Value]) -> String {
    pull(json!({}), contexts)
}

fn reasons(outcome: &Outcome) -> Vec<&str> {
    outcome
        .events
        .iter()
        .map(|event| event["reason"].as_str().unwrap())
        .collect()
}

fn names(outcome: &Outcome) -> Vec<&str> {
    outcome
        .events
        .iter()
        .map(|event| event["event"].as_str().unwrap())
        .collect()
}

fn last(outcome: &Outcome) -> &Value {
    outcome.events.last().unwrap()
}

#[test]
fn emits_initial_changed_and_final_events_once() {
    let outcome = run(&[
        step(
            "PullChecks",
            &open(&[run_node("test", "IN_PROGRESS", None)]),
        ),
        step(
            "PullChecks",
            &open(&[run_node("test", "COMPLETED", Some("SUCCESS"))]),
        ),
    ]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(names(&outcome), ["initial", "change", "final"]);
    assert_eq!(outcome.events[0]["target"], "owner/repo#42");
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
    assert_eq!(outcome.events[1]["reason"], "required_checks_passed");
    assert_eq!(last(&outcome)["reason"], "checks_complete");
    assert_eq!(
        last(&outcome)["results"][0]["reason"],
        "required_checks_passed"
    );
    assert_eq!(last(&outcome)["results"][0]["failed"], json!([]));
}

fn rules(contexts: &[&str]) -> String {
    let checks: Vec<Value> = contexts.iter().map(|c| json!({"context": c})).collect();
    json!([
        {"type": "pull_request", "parameters": {}},
        {"type": "required_status_checks", "ruleset_id": 1,
         "parameters": {"required_status_checks": checks}},
    ])
    .to_string()
}

const BRANCH: &str = "repos/owner/repo/branches/main";

/// The reply to the read of a branch: classic protection requiring `contexts`.
fn branch(contexts: &[&str]) -> String {
    json!({"name": "main", "protected": !contexts.is_empty(), "protection": {
        "enabled": !contexts.is_empty(),
        "required_status_checks": {"contexts": contexts, "checks": []},
    }})
    .to_string()
}

fn based(contexts: &[Value]) -> String {
    pull(json!({"baseRefName": "main"}), contexts)
}

#[test]
fn a_required_context_that_has_not_reported_keeps_the_wait_pending() {
    let passed = run_node("test", "COMPLETED", Some("SUCCESS"));
    let gate = run_node("CI gate", "COMPLETED", Some("SUCCESS"));
    let outcome = run(&[
        step("PullChecks", &based(std::slice::from_ref(&passed))),
        step("rules/branches/main", &rules(&["test", "CI gate"])),
        step(BRANCH, &branch(&[])),
        step("PullChecks", &based(&[passed, gate])),
        step("rules/branches/main", &rules(&["test", "CI gate"])),
        step(BRANCH, &branch(&[])),
    ]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
    assert_eq!(outcome.events[0]["missingChecks"], json!(["CI gate"]));
    assert_eq!(outcome.events[1]["reason"], "required_checks_passed");
    assert_eq!(last(&outcome)["reason"], "checks_complete");
}

#[test]
fn unreadable_required_contexts_keep_the_passed_state_and_say_so() {
    let passed = run_node("test", "COMPLETED", Some("SUCCESS"));
    let outcome = run(&[
        step("PullChecks", &based(&[passed])),
        failing("rules/branches/main", "HTTP 403", 1),
        step(BRANCH, &branch(&[])),
    ]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "required_checks_passed");
    assert_eq!(outcome.events[0]["requiredContexts"], "unreadable");
}

#[test]
fn a_refused_source_does_not_hide_a_context_the_other_lists() {
    let passed = run_node("test", "COMPLETED", Some("SUCCESS"));
    let gate = run_node("CI gate", "COMPLETED", Some("SUCCESS"));
    let outcome = run(&[
        step("PullChecks", &based(std::slice::from_ref(&passed))),
        step("rules/branches/main", &rules(&["test", "CI gate"])),
        failing(BRANCH, "HTTP 403", 1),
        step("PullChecks", &based(&[passed, gate])),
        step("rules/branches/main", &rules(&["test", "CI gate"])),
        failing(BRANCH, "HTTP 403", 1),
    ]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
    assert_eq!(outcome.events[0]["missingChecks"], json!(["CI gate"]));
    assert_eq!(outcome.events[1]["reason"], "required_checks_passed");
    assert_eq!(outcome.events[1]["requiredContexts"], "unreadable");
}

#[test]
fn classic_protection_is_read_from_the_branch_not_the_admin_endpoint() {
    let passed = run_node("test", "COMPLETED", Some("SUCCESS"));
    let legacy = run_node("legacy", "COMPLETED", Some("SUCCESS"));
    let outcome = run(&[
        step("PullChecks", &based(std::slice::from_ref(&passed))),
        step("rules/branches/main", "[]"),
        step(BRANCH, &branch(&["test", "legacy"])),
        step("PullChecks", &based(&[passed, legacy])),
        step("rules/branches/main", "[]"),
        step(BRANCH, &branch(&["test", "legacy"])),
    ]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
    assert_eq!(outcome.events[0]["missingChecks"], json!(["legacy"]));
    assert_eq!(outcome.events[1]["reason"], "required_checks_passed");
}

#[test]
fn an_unreadable_branch_marks_the_passed_state() {
    let passed = run_node("test", "COMPLETED", Some("SUCCESS"));
    let outcome = run(&[
        step("PullChecks", &based(&[passed])),
        step("rules/branches/main", "[]"),
        failing(BRANCH, "HTTP 403", 1),
    ]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "required_checks_passed");
    assert_eq!(outcome.events[0]["requiredContexts"], "unreadable");
}

#[test]
fn a_transient_rules_failure_is_retried_not_reported_as_passed() {
    let passed = run_node("test", "COMPLETED", Some("SUCCESS"));
    let gate = run_node("CI gate", "COMPLETED", Some("SUCCESS"));
    let outcome = run(&[
        step("PullChecks", &based(std::slice::from_ref(&passed))),
        failing("rules/branches/main", "HTTP 502", 1),
        step("PullChecks", &based(std::slice::from_ref(&passed))),
        step("rules/branches/main", &rules(&["test", "CI gate"])),
        step(BRANCH, &branch(&[])),
        step("PullChecks", &based(&[passed, gate])),
        step("rules/branches/main", &rules(&["test", "CI gate"])),
        step(BRANCH, &branch(&[])),
    ]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
    assert_eq!(outcome.events[0]["missingChecks"], json!(["CI gate"]));
    assert_eq!(outcome.events[1]["reason"], "required_checks_passed");
    assert!(outcome.events[1].get("requiredContexts").is_none());
}

#[test]
fn the_rules_read_asks_for_every_page() {
    let passed = run_node("test", "COMPLETED", Some("SUCCESS"));
    let outcome = run(&[
        step("PullChecks", &based(&[passed])),
        step(
            "--paginate repos/owner/repo/rules/branches/main?per_page=100",
            "[]",
        ),
        step(BRANCH, &branch(&[])),
    ]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "required_checks_passed");
    assert!(outcome.events[0].get("requiredContexts").is_none());
}

#[test]
fn events_keep_their_field_order() {
    let scenario = Scenario::new(&[step(
        "PullChecks",
        &open(&[run_node("test", "COMPLETED", Some("SUCCESS"))]),
    )]);
    let output = scenario
        .command(&[GITHUB_TARGET, "--timeout", "2"], &[])
        .output()
        .unwrap();
    let lines: Vec<String> = output.stdout_text().lines().map(str::to_owned).collect();
    assert_eq!(output.status.code(), Some(0));
    let keys = |line: &str| -> Vec<String> {
        serde_json::from_str::<serde_json::Map<String, Value>>(line)
            .unwrap()
            .keys()
            .cloned()
            .collect()
    };
    assert_eq!(
        keys(&lines[0]),
        [
            "occurred_at",
            "event",
            "target",
            "status",
            "reason",
            "checks"
        ]
    );
    assert_eq!(
        keys(&lines[1]),
        ["occurred_at", "event", "reason", "results"]
    );
    let check: Vec<String> = serde_json::from_str::<Value>(&lines[0]).unwrap()["checks"][0]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    assert_eq!(
        check,
        [
            "name",
            "state",
            "bucket",
            "description",
            "link",
            "workflow",
            "event"
        ]
    );
}

#[test]
fn keeps_only_required_checks_and_maps_their_buckets() {
    let mut optional = run_node("optional", "COMPLETED", Some("FAILURE"));
    optional["isRequired"] = json!(false);
    let status = json!({
        "__typename": "StatusContext", "context": "ci/legacy", "state": "SUCCESS",
        "description": "ok", "targetUrl": "https://ci.example/1", "isRequired": true,
    });
    let outcome = run(&[step(
        "PullChecks",
        &open(&[
            optional,
            status,
            run_node("skipped", "COMPLETED", Some("SKIPPED")),
            run_node("test", "COMPLETED", Some("SUCCESS")),
        ]),
    )]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    let checks = outcome.events[0]["checks"].as_array().unwrap();
    let found: Vec<(&str, &str)> = checks
        .iter()
        .map(|c| (c["name"].as_str().unwrap(), c["bucket"].as_str().unwrap()))
        .collect();
    assert_eq!(
        found,
        [
            ("ci/legacy", "pass"),
            ("skipped", "skipping"),
            ("test", "pass")
        ]
    );
}

#[test]
fn follows_the_check_rollup_pages() {
    let first = open(&[run_node("a", "COMPLETED", Some("SUCCESS"))]).replace(
        "\"hasNextPage\":false,\"endCursor\":null",
        "\"hasNextPage\":true,\"endCursor\":\"c1\"",
    );
    let outcome = run(&[
        step("PullChecks", &first),
        step(
            "cursor=c1",
            &open(&[run_node("b", "COMPLETED", Some("SUCCESS"))]),
        ),
    ]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["checks"].as_array().unwrap().len(), 2);
}

#[test]
fn a_check_rollup_that_repeats_its_cursor_is_an_error() {
    let stuck = open(&[run_node("a", "COMPLETED", Some("SUCCESS"))]).replace(
        "\"hasNextPage\":false,\"endCursor\":null",
        "\"hasNextPage\":true,\"endCursor\":\"c1\"",
    );
    // No HTTP status here, so the wait retries until the fifth failure in a row.
    let steps: Vec<Step> = (0..5)
        .flat_map(|_| [step("PullChecks", &stuck), step("cursor=c1", &stuck)])
        .collect();
    let outcome = run_with(&steps, GITHUB_TARGET, &QUICK_RETRIES_30S, &[]);
    assert_eq!(outcome.status, 6, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "query_error");
    assert!(
        outcome.events[0]["detail"]
            .as_str()
            .unwrap()
            .contains("repeated a page cursor"),
        "{}",
        outcome.events[0]
    );
}

#[test]
fn a_rollup_entry_this_code_cannot_read_counts_as_not_completed() {
    let unknown_kind = json!({"__typename": "SomethingNew", "name": "x"});
    for (what, node) in [("unknown kind", unknown_kind), ("null", Value::Null)] {
        let outcome = run_jobs(
            &[
                step(
                    "PullChecks",
                    &open(&[run_node("lint", "COMPLETED", Some("SUCCESS")), node]),
                ),
                step(
                    "PullChecks",
                    &open(&[run_node("build", "COMPLETED", Some("SUCCESS"))]),
                ),
            ],
            &["build"],
            &grace("0"),
        );
        assert_eq!(outcome.status, 0, "{what}: {}", outcome.stderr);
        assert_eq!(outcome.events[0]["reason"], "checks_pending", "{what}");
        assert_eq!(outcome.events[0]["idle"], false, "{what}");
    }
}

#[test]
fn a_reply_field_of_the_wrong_type_fails_the_read_naming_what_was_read() {
    let commit_reply = commit(Some(&[])).replace(
        "\"url\":\"https://github.com/owner/repo/commit/abc123\"",
        "\"url\":7",
    );
    let cases = [
        (
            GITHUB_TARGET,
            "PullChecks",
            pull(json!({"number": "forty-two"}), &[]),
            "unexpected pull request reply",
        ),
        (
            "owner/repo@abc123",
            "CommitChecks",
            commit_reply,
            "unexpected commit reply",
        ),
    ];
    for (target, query, reply, message) in cases {
        // No HTTP status here, so the wait retries until the fifth failure in a row.
        let steps: Vec<Step> = (0..5).map(|_| step(query, &reply)).collect();
        let outcome = run_with(&steps, target, &SLOW, &[]);
        assert_eq!(outcome.status, 6, "{target}: {}", outcome.stderr);
        assert_eq!(outcome.events[0]["reason"], "query_error", "{target}");
        let detail = outcome.events[0]["detail"].as_str().unwrap();
        assert!(detail.contains(message), "{target}: {detail}");
    }
}

#[test]
fn reports_a_head_change() {
    let outcome = run(&[
        step("PullChecks", &open(&[run_node("t", "IN_PROGRESS", None)])),
        step("PullChecks", &pull(json!({"headRefOid": "def456"}), &[])),
    ]);
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.events[1]["reason"], "head_changed");
    assert_eq!(outcome.events[1]["expectedHead"], "abc123");
    assert_eq!(outcome.events[1]["observedHead"], "def456");
    assert_eq!(last(&outcome)["reason"], "action_required");
}

#[test]
fn pins_the_head_read_at_the_start_without_a_sha() {
    let outcome = run_with(
        &[
            step("PullChecks", &open(&[run_node("t", "IN_PROGRESS", None)])),
            step(
                "PullChecks",
                &pull(
                    json!({"headRefOid": "def456"}),
                    &[run_node("t", "IN_PROGRESS", None)],
                ),
            ),
        ],
        "owner/repo#42",
        &[],
        &[],
    );
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(
        reasons(&outcome),
        ["checks_pending", "head_changed", "action_required"]
    );
    assert_eq!(outcome.events[1]["expectedHead"], "abc123");
}

#[test]
fn sha_waits_for_the_head_to_reach_the_commit() {
    let outcome = run_with(
        &[
            step("PullChecks", &pull(json!({"headRefOid": "old000"}), &[])),
            step(
                "PullChecks",
                &open(&[run_node("t", "COMPLETED", Some("SUCCESS"))]),
            ),
        ],
        "owner/repo#42@abc123",
        &[],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(
        reasons(&outcome)[..2],
        ["waiting_for_pipeline", "required_checks_passed"]
    );
}

#[test]
fn an_abbreviated_sha_matches_the_full_head() {
    let outcome = run_with(
        &[step(
            "PullChecks",
            &pull(
                json!({"headRefOid": "abc1234def5678"}),
                &[run_node("t", "COMPLETED", Some("SUCCESS"))],
            ),
        )],
        "owner/repo#42@ABC1234",
        &["--timeout", "5"],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(
        reasons(&outcome),
        ["required_checks_passed", "checks_complete"]
    );
}

#[test]
fn the_sha_flag_is_gone_in_favour_of_the_target_suffix() {
    let flag = run_args(&[], &["o/r#1"], &["--sha", "abc123"], &[]);
    assert_eq!(flag.status, 2);
    assert!(flag.stderr.contains("--sha"), "{}", flag.stderr);
}

#[test]
fn reports_merged_and_closed_pull_requests() {
    let cases = [
        (
            json!({"state": "MERGED", "mergedAt": "2026-10-02T12:00:00Z", "closed": true}),
            0,
            "merged",
        ),
        (
            json!({"state": "CLOSED", "mergedAt": null, "closed": true}),
            1,
            "closed",
        ),
    ];
    for (fields, status, reason) in cases {
        let outcome = run(&[step("PullChecks", &pull(fields, &[]))]);
        assert_eq!(outcome.status, status, "{}", outcome.stderr);
        assert_eq!(outcome.events[0]["reason"], reason);
    }
}

#[test]
fn merged_ends_only_when_the_pull_request_merges_closes_or_cannot_be_read() {
    let failed = open(&[run_node("t", "COMPLETED", Some("FAILURE"))]);
    let pushed = pull(
        json!({"headRefOid": "def456"}),
        &[run_node("t", "IN_PROGRESS", None)],
    );
    let merged = pull(
        json!({"state": "MERGED", "mergedAt": "2026-10-02T12:00:00Z", "closed": true,
            "headRefOid": "def456"}),
        &[],
    );
    let closed = pull(json!({"state": "CLOSED", "closed": true}), &[]);
    let cases = [
        (
            vec![
                step("PullChecks", &failed),
                step("PullChecks", &pushed),
                step("PullChecks", &merged),
            ],
            0,
            vec!["check_failed", "checks_pending", "merged", "merged"],
        ),
        (
            vec![step("PullChecks", &failed), step("PullChecks", &closed)],
            1,
            vec!["check_failed", "closed", "action_required"],
        ),
        (
            vec![failing(
                "PullChecks",
                "authentication required: run gh auth login",
                1,
            )],
            6,
            vec!["authentication_error", "action_required"],
        ),
        (
            vec![step("PullChecks", &pull(json!({"state": "MYSTERY"}), &[]))],
            1,
            vec!["unknown_pull_request_state", "action_required"],
        ),
        (
            vec![step("PullChecks", &pull(json!({"headRefOid": null}), &[]))],
            1,
            vec!["missing_pull_request_data", "action_required"],
        ),
    ];
    for (steps, status, expected) in cases {
        let outcome = run_with(&steps, GITHUB_TARGET, &["--merged"], &[]);
        assert_eq!(outcome.status, status, "{}", outcome.stderr);
        assert_eq!(reasons(&outcome), expected);
        if status == 0 {
            assert_eq!(outcome.events[0]["status"], "pending");
            assert_eq!(outcome.events[1]["status"], "pending");
        }
    }
}

#[test]
fn merged_refuses_targets_that_cannot_merge() {
    let cases = [
        (vec!["owner/repo#42@abc123"], "without @SHA"),
        (vec!["owner/repo@abc1234"], "takes a PR or MR"),
        (
            vec!["https://github.com/owner/repo/actions/runs/5"],
            "takes a PR or MR",
        ),
        (
            vec!["https://gitlab.example.test/group/sub/project/-/pipelines/99"],
            "takes a PR or MR",
        ),
        (vec![GITHUB_TARGET, "--job", "t"], "--job"),
    ];
    for (args, message) in cases {
        let outcome = run_args(&[], &args, &["--merged"], &[]);
        assert_eq!(outcome.status, 2, "{args:?}: {}", outcome.stderr);
        assert!(
            outcome.stderr.contains(message),
            "{args:?}: {}",
            outcome.stderr
        );
        assert!(outcome.events.is_empty(), "{args:?}");
    }
}

#[test]
fn optional_checks_wait_until_terminal_without_required_contexts() {
    for (conclusion, status) in [("SUCCESS", 0), ("FAILURE", 1)] {
        let optional = |state, conclusion| {
            let mut node = run_node("optional", state, conclusion);
            node["isRequired"] = json!(false);
            node
        };
        let outcome = run(&[
            step("PullChecks", &based(&[optional("IN_PROGRESS", None)])),
            step("rules/branches/main", &rules(&[])),
            step(BRANCH, &branch(&[])),
            step(
                "PullChecks",
                &based(&[optional("COMPLETED", Some(conclusion))]),
            ),
            step("rules/branches/main", &rules(&[])),
            step(BRANCH, &branch(&[])),
        ]);
        assert_eq!(outcome.events[0]["reason"], "checks_pending");
        assert_eq!(outcome.status, status, "{}", outcome.stderr);
        assert_eq!(outcome.events[1]["checks"][0]["name"], "optional");
    }
}

#[test]
fn missing_required_contexts_override_optional_failures() {
    let mut optional = run_node("optional", "COMPLETED", Some("FAILURE"));
    optional["isRequired"] = json!(false);
    let outcome = run(&[
        step("PullChecks", &based(&[optional])),
        step("rules/branches/main", &rules(&["gate"])),
        step(BRANCH, &branch(&[])),
        step(
            "PullChecks",
            &based(&[run_node("gate", "COMPLETED", Some("SUCCESS"))]),
        ),
        step("rules/branches/main", &rules(&["gate"])),
        step(BRANCH, &branch(&[])),
    ]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
    assert_eq!(outcome.events[0]["missingChecks"], json!(["gate"]));
}

#[test]
fn fallback_uses_rest_required_contexts_instead_of_optional_failures() {
    let optional = |name, conclusion| {
        let mut node = run_node(name, "COMPLETED", Some(conclusion));
        node["isRequired"] = json!(false);
        node
    };
    let outcome = run(&[
        step(
            "PullChecks",
            &based(&[optional("gate", "SUCCESS"), optional("optional", "FAILURE")]),
        ),
        step("rules/branches/main", &rules(&[])),
        step(BRANCH, &branch(&["gate"])),
        step(
            "PullChecks",
            &based(&[
                run_node("gate", "COMPLETED", Some("SUCCESS")),
                optional("optional", "FAILURE"),
            ]),
        ),
        step("rules/branches/main", &rules(&[])),
        step(BRANCH, &branch(&["gate"])),
    ]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
    assert_eq!(outcome.events[0]["missingChecks"], json!(["gate"]));
    assert_eq!(outcome.events[1]["checks"].as_array().unwrap().len(), 1);
    assert_eq!(outcome.events[1]["checks"][0]["name"], "gate");
}

#[test]
fn a_same_name_check_from_the_wrong_app_cannot_satisfy_a_requirement() {
    for classic in [false, true] {
        for sibling in [false, true] {
            let mut wrong = run_node("build", "COMPLETED", Some("SUCCESS"));
            wrong["isRequired"] = json!(false);
            let mut initial = vec![wrong];
            if sibling {
                initial.push(run_node("lint", "COMPLETED", Some("SUCCESS")));
            }
            let mut ready = initial.clone();
            ready.push(run_node("build", "COMPLETED", Some("SUCCESS")));
            let rule = if classic {
                rules(&[])
            } else {
                json!([{"type":"required_status_checks","parameters":{"required_status_checks":[{"context":"build","integration_id":123}]}}]).to_string()
            };
            let protection = if classic {
                json!({"protection":{"required_status_checks":{"contexts":["build"],"checks":[{"context":"build","app_id":123}]}}}).to_string()
            } else {
                branch(&[])
            };
            let outcome = run(&[
                step("PullChecks", &based(&initial)),
                step("rules/branches/main", &rule),
                step(BRANCH, &protection),
                step("PullChecks", &based(&ready)),
                step("rules/branches/main", &rule),
                step(BRANCH, &protection),
            ]);
            assert_eq!(
                outcome.events[0]["reason"], "checks_pending",
                "classic={classic}, sibling={sibling}: {:?}",
                outcome.events
            );
            assert_eq!(outcome.events[0]["missingChecks"], json!(["build"]));
            assert_eq!(outcome.status, 0, "{}", outcome.stderr);
        }
    }
}

#[test]
fn fallback_preserves_unreadable_contexts_and_retries_transient_reads() {
    let mut node = run_node("optional", "COMPLETED", Some("SUCCESS"));
    node["isRequired"] = json!(false);
    let outcome = run(&[
        step("PullChecks", &based(std::slice::from_ref(&node))),
        failing("rules/branches/main", "HTTP 503", 1),
        step(BRANCH, &branch(&[])),
        step("PullChecks", &based(&[node])),
        failing("rules/branches/main", "HTTP 403", 1),
        step(BRANCH, &branch(&[])),
    ]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "required_checks_passed");
    assert_eq!(outcome.events[0]["requiredContexts"], "unreadable");
}

#[test]
fn reports_unknown_checks_failures_and_cancellation() {
    let cases = [
        (
            vec![run_node("test", "COMPLETED", Some("MYSTERY"))],
            "unknown_check_state",
        ),
        (
            vec![run_node("test", "COMPLETED", Some("FAILURE"))],
            "check_failed",
        ),
        (
            vec![run_node("test", "COMPLETED", Some("CANCELLED"))],
            "check_cancelled",
        ),
    ];
    for (nodes, reason) in cases {
        let outcome = run(&[step("PullChecks", &open(&nodes))]);
        assert_eq!(outcome.status, 1, "{}", outcome.stderr);
        assert_eq!(outcome.events[0]["reason"], reason);
    }
}

#[test]
fn the_final_event_lists_the_failed_checks() {
    let outcome = run(&[step(
        "PullChecks",
        &open(&[
            run_node("lint", "COMPLETED", Some("SUCCESS")),
            run_node("test", "COMPLETED", Some("FAILURE")),
        ]),
    )]);
    let failed = &last(&outcome)["results"][0]["failed"];
    assert_eq!(failed.as_array().unwrap().len(), 1, "{failed}");
    assert_eq!(failed[0]["name"], "test");
    assert_eq!(
        failed[0]["link"],
        "https://github.com/owner/repo/actions/runs/1"
    );
}

#[test]
fn reports_missing_pull_request_data() {
    let outcome = run(&[step("PullChecks", &pull(json!({"headRefOid": null}), &[]))]);
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "missing_pull_request_data");
}

#[test]
fn query_failures_name_their_cause_and_exit_2() {
    let cases = [
        (
            "authentication required: run gh auth login",
            "authentication_error",
        ),
        (
            "gh: Resource not accessible by integration (HTTP 403)",
            "permission_error",
        ),
        ("gh: Not Found (HTTP 404)", "query_error"),
    ];
    for (stderr, reason) in cases {
        let outcome = run(&[failing("PullChecks", stderr, 1)]);
        assert_eq!(outcome.status, 6, "{}", outcome.stderr);
        assert_eq!(outcome.events[0]["reason"], reason);
        assert!(
            outcome.events[0]["detail"]
                .as_str()
                .unwrap()
                .contains(stderr),
            "{}",
            outcome.events[0]
        );
        assert_eq!(last(&outcome)["reason"], "action_required");
    }
}

#[test]
fn a_missing_tool_is_a_query_error() {
    let outcome = run_with(
        &[],
        GITHUB_TARGET,
        &[],
        &[("AGT_GH_BIN", "/nonexistent/agt-test-gh")],
    );
    assert_eq!(outcome.status, 6, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "query_error");
}

#[test]
fn a_missing_pull_request_is_a_query_error() {
    let outcome = run(&[step(
        "PullChecks",
        r#"{"data":{"repository":{"pullRequest":null}}}"#,
    )]);
    assert_eq!(outcome.status, 6, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "query_error");
}

#[test]
fn stops_at_the_timeout_with_status_3() {
    let outcome = run_with(
        &[step(
            "PullChecks",
            &open(&[run_node("test", "IN_PROGRESS", None)]),
        )],
        GITHUB_TARGET,
        &["--interval", "2", "--max-interval", "2", "--timeout", "1"],
        &[],
    );
    assert_eq!(outcome.status, 3, "{}", outcome.stderr);
    assert_eq!(names(&outcome), ["initial", "final"]);
    assert_eq!(last(&outcome)["reason"], "deadline_exceeded");
}

#[test]
fn a_tool_still_running_at_the_timeout_ends_the_wait_on_time() {
    let started = Instant::now();
    let outcome = run_with(
        &[step("PullChecks", &open(&[])).delay(5.0)],
        GITHUB_TARGET,
        &["--timeout", "1"],
        &[],
    );
    assert_eq!(outcome.status, 3, "{}", outcome.stderr);
    assert_eq!(last(&outcome)["reason"], "deadline_exceeded");
    assert!(started.elapsed() < Duration::from_millis(3000));
}

#[test]
fn emits_one_final_event_when_terminated() {
    let scenario = Scenario::new(&[step(
        "PullChecks",
        &open(&[run_node("test", "IN_PROGRESS", None)]),
    )]);
    let mut child = scenario
        .command(
            &[
                GITHUB_TARGET,
                "--interval",
                "5",
                "--max-interval",
                "5",
                "--timeout",
                "30",
            ],
            &[],
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let first = lines.next().unwrap().unwrap();
    assert!(first.contains("\"event\":\"initial\""), "{first}");
    let killed = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let rest: Vec<String> = lines.map(Result::unwrap).collect();
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(143));
    let finals: Vec<&String> = rest
        .iter()
        .filter(|l| l.contains("\"event\":\"final\""))
        .collect();
    assert_eq!(finals.len(), 1, "{rest:?}");
    assert!(
        finals[0].contains("\"reason\":\"cancelled\""),
        "{}",
        finals[0]
    );
}

#[test]
fn a_closed_stdout_stops_the_wait_at_the_next_event_without_polling_again() {
    let pending = |checks: &[Value]| step("PullChecks", &open(checks));
    let test = |status, conclusion| run_node("test", status, conclusion);
    let lint = |status, conclusion| run_node("lint", status, conclusion);
    let scenario = Scenario::new(&[
        pending(&[test("IN_PROGRESS", None)]),
        // The reader closes the pipe during this poll. Its event is the first write to it.
        pending(&[test("IN_PROGRESS", None), lint("IN_PROGRESS", None)]).delay(0.5),
        pending(&[
            test("COMPLETED", Some("SUCCESS")),
            lint("IN_PROGRESS", None),
        ]),
        pending(&[
            test("COMPLETED", Some("SUCCESS")),
            lint("COMPLETED", Some("SUCCESS")),
        ]),
    ]);
    let mut child = scenario
        .command(
            &[
                GITHUB_TARGET,
                "--interval",
                "0.001",
                "--max-interval",
                "0.002",
            ],
            &[],
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    stdout.read_line(&mut first).unwrap();
    assert!(first.contains("\"event\":\"initial\""), "{first}");
    drop(stdout);
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stderr_text(), "");
    let calls = fs::read_to_string(scenario.dir.join("calls.log")).unwrap();
    assert_eq!(
        calls.lines().count(),
        2,
        "polled again after the pipe closed"
    );
}

#[test]
fn waits_for_two_targets_and_reports_each_result() {
    let second = pull(
        json!({"number": 43, "url": "https://github.com/owner/repo/pull/43"}),
        &[run_node("test", "COMPLETED", Some("SUCCESS"))],
    );
    let outcome = run_args(
        &[
            step(
                "PullChecks",
                &open(&[run_node("test", "IN_PROGRESS", None)]),
            ),
            step("PullChecks", &second),
            step(
                "PullChecks",
                &open(&[run_node("test", "COMPLETED", Some("SUCCESS"))]),
            ),
        ],
        &[GITHUB_TARGET, "owner/repo#43@abc123"],
        &[],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    let results = last(&outcome)["results"].as_array().unwrap();
    let targets: Vec<&str> = results
        .iter()
        .map(|r| r["target"].as_str().unwrap())
        .collect();
    assert_eq!(targets, ["owner/repo#42", "owner/repo#43"]);
    assert!(
        results
            .iter()
            .all(|r| r["reason"] == "required_checks_passed")
    );
}

#[test]
fn bad_arguments_exit_2() {
    let cases: [&[&str]; 6] = [
        &[],
        &["nope"],
        &["o/r#1", "o/r#1@abc123"],
        &["o/r#1", "--interval", "x"],
        &["o/r#1", "--interval", "0"],
        &["o/r#1", "--interval", "9", "--max-interval", "8"],
    ];
    for args in cases {
        let scenario = Scenario::new(&[]);
        let output = scenario.command(args, &[]).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn a_local_reference_for_the_other_forge_than_origin_is_a_usage_error() {
    for (origin, target, forge) in [
        ("https://github.com/o/r.git", "!5", "GitHub"),
        ("https://gitlab.com/g/p.git", "#5", "GitLab"),
    ] {
        let scenario = Scenario::new(&[]);
        scenario.env.git(&["remote", "add", "origin", origin]);
        let output = scenario.command(&[target], &[]).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{target}");
        assert!(output.stdout.is_empty(), "{target}");
        let stderr = output.stderr_text();
        assert!(stderr.contains(&format!("is {forge}, but")), "{stderr}");
    }
}

/// A repository with the remotes `(name, url)`, and one merged PR #5 answered for `name`.
fn local_target(remotes: &[(&str, &str)], name: &str, extra: &[&str]) -> Outcome {
    let scenario = Scenario::new(&[step(
        &format!("name={name}"),
        &pull(json!({"state": "MERGED", "mergedAt": "x"}), &[]),
    )]);
    for (remote, url) in remotes {
        scenario.env.git(&["remote", "add", remote, url]);
    }
    let mut args = vec!["#5"];
    args.extend(extra);
    args.extend(FAST);
    let output = scenario.command(&args, &[]).output().unwrap();
    Outcome {
        status: output.status.code().unwrap(),
        stderr: output.stderr_text(),
        events: events(&output.stdout),
    }
}

const TWO_REMOTES: [(&str, &str); 2] = [
    ("origin", "https://github.com/o/r.git"),
    ("upstream", "https://github.com/o/up.git"),
];

#[test]
fn a_local_reference_uses_the_origin_tracker_among_several() {
    let outcome = local_target(&TWO_REMOTES, "r", &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["target"], "o/r#5");
}

#[test]
fn remote_picks_the_tracker_of_a_local_reference() {
    let outcome = local_target(&TWO_REMOTES, "up", &["--remote", "upstream"]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["target"], "o/up#5");
    let outcome = local_target(&TWO_REMOTES, "up", &["--remote", "github.com/o/up"]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
}

#[test]
fn several_trackers_without_origin_need_remote() {
    let remotes = [
        ("upstream", "https://github.com/o/up.git"),
        ("fork", "https://github.com/me/fork.git"),
    ];
    let outcome = local_target(&remotes, "up", &[]);
    let stderr = &outcome.stderr;
    assert_eq!(outcome.status, 2, "{stderr}");
    assert!(outcome.events.is_empty());
    assert!(stderr.contains("pass --remote with"), "{stderr}");
    assert!(stderr.contains("`upstream` (github.com/o/up)"), "{stderr}");
    assert!(stderr.contains("`fork` (github.com/me/fork)"), "{stderr}");
    let outcome = local_target(&remotes, "fork", &["--remote", "fork"]);
    assert_eq!(
        outcome.events[0]["target"], "me/fork#5",
        "{}",
        outcome.stderr
    );
}

fn mr_path(suffix: &str) -> String {
    format!("{GITLAB_PROJECT}/{suffix}")
}

fn merge_request(fields: Value) -> String {
    let mut base = json!({
        "iid": 7,
        "web_url": "https://gitlab.example.test/group/sub/project/-/merge_requests/7",
        "state": "opened",
        "sha": "abc123",
        "detailed_merge_status": "ci_still_running",
        "head_pipeline": {"id": 99, "status": "running", "web_url": "https://gitlab.example.test/p/99"},
    });
    for (key, value) in fields.as_object().unwrap() {
        if value.is_null() && key == "sha" {
            base.as_object_mut().unwrap().remove(key);
        } else {
            base[key] = value.clone();
        }
    }
    base.to_string()
}

fn jobs(status: &str) -> String {
    json!([{
        "name": "test", "status": status, "stage": "test",
        "web_url": "https://gitlab.example.test/j/1", "allow_failure": false,
    }])
    .to_string()
}

fn gitlab(steps: &[Step]) -> Outcome {
    run_with(
        steps,
        GITLAB_TARGET,
        &[],
        &[("GITLAB_HOST", "gitlab.example.test")],
    )
}

fn jobs_path() -> String {
    mr_path("pipelines/99/jobs?per_page=100")
}

#[test]
fn waits_for_a_gitlab_pipeline_on_the_host_glab_names() {
    let mr = mr_path("merge_requests/7");
    let passed = merge_request(json!({
        "detailed_merge_status": "mergeable",
        "head_pipeline": {"id": 99, "status": "success", "web_url": "https://gitlab.example.test/p/99"},
    }));
    let outcome = run_with(
        &[
            step("config get host", "gitlab.com\n"),
            step(&format!("{GET} {mr}"), &merge_request(json!({}))),
            step(
                &format!("{GET} --paginate {}", jobs_path()),
                &jobs("running"),
            ),
            step(&format!("{GET} {mr}"), &passed),
            step(
                &format!("{GET} --paginate {}", jobs_path()),
                &jobs("success"),
            ),
            step(&format!("{GET} {mr}"), &passed),
        ],
        GITLAB_TARGET,
        &[],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(names(&outcome), ["initial", "change", "final"]);
    assert_eq!(outcome.events[0]["target"], "group/sub/project!7");
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
    assert_eq!(outcome.events[1]["reason"], "required_checks_passed");
    assert_eq!(outcome.events[1]["mergeStatus"], "mergeable");
    assert_eq!(
        outcome.events[1]["checks"][0]["link"],
        "https://gitlab.example.test/j/1"
    );
    assert_eq!(last(&outcome)["reason"], "checks_complete");
}

#[test]
fn gitlab_host_is_used_without_asking_glab_for_its_host() {
    let outcome = gitlab(&[step(
        &format!("{GET} {}", mr_path("merge_requests/7")),
        &merge_request(json!({"state": "merged"})),
    )]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "merged");
}

#[test]
fn a_missing_gitlab_host_is_a_usage_error() {
    let outcome = run_with(
        &[failing("config get host", "no host", 1)],
        GITLAB_TARGET,
        &[],
        &[],
    );
    assert_eq!(outcome.status, 2);
    assert!(outcome.events.is_empty());
    assert!(outcome.stderr.contains("GitLab host"), "{}", outcome.stderr);
}

#[test]
fn reports_gitlab_merge_request_states_without_querying_jobs() {
    let cases = [
        (json!({"state": "merged"}), 0, "merged"),
        (json!({"state": "closed"}), 1, "closed"),
        (json!({"state": "mystery"}), 1, "unknown_pull_request_state"),
        (json!({"head_pipeline": null}), 1, "no_required_checks"),
        (json!({"sha": null}), 1, "missing_pull_request_data"),
    ];
    for (fields, status, reason) in cases {
        let outcome = gitlab(&[step(
            &format!("{GET} {}", mr_path("merge_requests/7")),
            &merge_request(fields),
        )]);
        assert_eq!(outcome.status, status, "{reason}: {}", outcome.stderr);
        assert_eq!(outcome.events[0]["reason"], reason);
    }
}

#[test]
fn a_gitlab_merge_wait_reads_the_pipeline_status_not_its_jobs() {
    let mr = format!("{GET} {}", mr_path("merge_requests/7"));
    let failed = merge_request(json!({
        "head_pipeline": {"id": 99, "status": "failed", "web_url": "https://gitlab.example.test/p/99"},
    }));
    let outcome = run_with(
        &[
            step(&mr, &failed),
            step(&mr, &merge_request(json!({"state": "merged"}))),
        ],
        GITLAB_TARGET,
        &["--merged"],
        &[("GITLAB_HOST", "gitlab.example.test")],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(reasons(&outcome), ["check_failed", "merged", "merged"]);
    assert_eq!(outcome.events[0]["status"], "pending");
}

#[test]
fn a_gitlab_head_change_after_the_first_read_is_reported() {
    let mr = mr_path("merge_requests/7");
    let outcome = gitlab(&[
        step(
            &format!("{GET} {mr}"),
            &merge_request(json!({"state": "locked"})),
        ),
        step(
            &format!("{GET} {mr}"),
            &merge_request(json!({"state": "locked", "sha": "def456"})),
        ),
    ]);
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.events[1]["reason"], "head_changed");
    assert_eq!(outcome.events[1]["expectedHead"], "abc123");
}

#[test]
fn a_locked_gitlab_merge_request_is_pending() {
    let mr = mr_path("merge_requests/7");
    let outcome = gitlab(&[
        step(
            &format!("{GET} {mr}"),
            &merge_request(json!({"state": "locked"})),
        ),
        step(
            &format!("{GET} {mr}"),
            &merge_request(json!({"state": "merged"})),
        ),
    ]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(
        reasons(&outcome),
        ["merge_in_progress", "merged", "checks_complete"]
    );
}

#[test]
fn reports_gitlab_pipeline_blockers_and_failed_jobs() {
    let cases = [
        ("failed", "check_failed"),
        ("canceled", "check_cancelled"),
        ("manual", "manual_action_required"),
        ("skipped", "unknown_check_state"),
    ];
    for (status, reason) in cases {
        let mr = merge_request(json!({
            "head_pipeline": {"id": 99, "status": status, "web_url": "https://gitlab.example.test/p/99"},
        }));
        let outcome = gitlab(&[
            step(&format!("{GET} {}", mr_path("merge_requests/7")), &mr),
            step(
                &format!("{GET} --paginate {}", jobs_path()),
                &jobs(if status == "failed" {
                    "failed"
                } else {
                    "success"
                }),
            ),
        ]);
        assert_eq!(outcome.status, 1, "{reason}: {}", outcome.stderr);
        assert_eq!(outcome.events[0]["reason"], reason);
        let failed = last(&outcome)["results"][0]["failed"]
            .as_array()
            .unwrap()
            .len();
        assert_eq!(failed, usize::from(status == "failed"), "{reason}");
    }
}

#[test]
fn failed_jobs_allowed_to_fail_are_not_listed() {
    let mr = merge_request(json!({
        "head_pipeline": {"id": 99, "status": "failed", "web_url": "https://gitlab.example.test/p/99"},
    }));
    let jobs = json!([
        {"name": "lint", "status": "failed", "stage": "test", "web_url": "u", "allow_failure": true},
        {"name": "test", "status": "failed", "stage": "test", "web_url": "u2", "allow_failure": false},
    ])
    .to_string();
    let outcome = gitlab(&[
        step(&format!("{GET} {}", mr_path("merge_requests/7")), &mr),
        step(&format!("{GET} --paginate {}", jobs_path()), &jobs),
    ]);
    let failed = &last(&outcome)["results"][0]["failed"];
    assert_eq!(failed.as_array().unwrap().len(), 1, "{failed}");
    assert_eq!(failed[0]["name"], "test");
    assert_eq!(failed[0]["stage"], "test");
}

#[test]
fn reads_fork_merge_request_jobs_from_the_pipeline_project() {
    let mr = merge_request(json!({
        "head_pipeline": {"id": 99, "project_id": 555, "status": "running", "web_url": "u"},
    }));
    let outcome = gitlab(&[
        step(&format!("{GET} {}", mr_path("merge_requests/7")), &mr),
        step(
            &format!("{GET} --paginate projects/555/pipelines/99/jobs?per_page=100"),
            &jobs("running"),
        ),
    ]);
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
}

#[test]
fn rechecks_the_gitlab_head_pipeline_before_reporting_success() {
    let mr = mr_path("merge_requests/7");
    let passed = |id: u64| {
        merge_request(json!({
            "head_pipeline": {"id": id, "status": "success", "web_url": "u"},
        }))
    };
    let outcome = gitlab(&[
        step(&format!("{GET} {mr}"), &passed(99)),
        step(
            &format!("{GET} --paginate {}", jobs_path()),
            &jobs("success"),
        ),
        step(&format!("{GET} {mr}"), &passed(100)),
        step(
            &format!("{GET} {mr}"),
            &merge_request(json!({"state": "merged"})),
        ),
    ]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "pipeline_changed");
    assert_eq!(outcome.events[0]["expectedPipeline"], 99);
    assert_eq!(outcome.events[0]["observedPipeline"], 100);
}

#[test]
fn sha_waits_for_a_gitlab_pipeline_on_the_commit() {
    let mr = mr_path("merge_requests/7");
    let old = merge_request(json!({
        "head_pipeline": {"id": 98, "status": "success", "sha": "old000", "web_url": "u"},
    }));
    let current = |status: &str| {
        merge_request(json!({
            "head_pipeline": {"id": 99, "status": status, "sha": "abc123", "web_url": "u"},
        }))
    };
    let outcome = run_with(
        &[
            step(&format!("{GET} {mr}"), &old),
            step(
                &format!("{GET} {}", mr_path("repository/commits/old000")),
                r#"{"parent_ids": ["x"]}"#,
            ),
            step(&format!("{GET} {mr}"), &current("success")),
            step(
                &format!("{GET} --paginate {}", jobs_path()),
                &jobs("success"),
            ),
            step(&format!("{GET} {mr}"), &current("success")),
        ],
        "group/sub/project!7@abc123",
        &[],
        &[("GITLAB_HOST", "gitlab.example.test")],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(
        reasons(&outcome)[..2],
        ["waiting_for_pipeline", "required_checks_passed"]
    );
}

#[test]
fn a_merged_results_pipeline_runs_the_commit_its_parent_names() {
    let mr = mr_path("merge_requests/7");
    let merged_results = merge_request(json!({
        "head_pipeline": {"id": 99, "status": "success", "sha": "merge1", "web_url": "u"},
    }));
    let outcome = run_with(
        &[
            step(&format!("{GET} {mr}"), &merged_results),
            step(
                &format!("{GET} {}", mr_path("repository/commits/merge1")),
                r#"{"parent_ids": ["abc123", "main1"]}"#,
            ),
            step(
                &format!("{GET} --paginate {}", jobs_path()),
                &jobs("success"),
            ),
            step(&format!("{GET} {mr}"), &merged_results),
        ],
        "group/sub/project!7@abc123",
        &[],
        &[("GITLAB_HOST", "gitlab.example.test")],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "required_checks_passed");
}

#[test]
fn waits_for_a_gitlab_pipeline_by_url() {
    let pipeline =
        json!({"id": 99, "status": "success", "web_url": "https://gitlab.example.test/p/99"});
    let outcome = run_with(
        &[
            step(
                &format!("{GET} {}", mr_path("pipelines/99")),
                &pipeline.to_string(),
            ),
            step(
                &format!("{GET} --paginate {}", jobs_path()),
                &jobs("success"),
            ),
        ],
        "https://gitlab.example.test/group/sub/project/-/pipelines/99",
        &[],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.events[0]["target"],
        "group/sub/project/-/pipelines/99"
    );
    assert_eq!(outcome.events[0]["pipeline"]["status"], "success");
}

#[test]
fn gitlab_permission_and_authentication_errors_are_named() {
    let cases = [
        ("glab: 403 Forbidden (HTTP 403)", "permission_error"),
        ("glab: 401 Unauthorized (HTTP 401)", "authentication_error"),
    ];
    for (stderr, reason) in cases {
        let outcome = gitlab(&[failing(&mr_path("merge_requests/7"), stderr, 1)]);
        assert_eq!(outcome.status, 6, "{}", outcome.stderr);
        assert_eq!(outcome.events[0]["reason"], reason);
    }
}

#[test]
fn pull_request_and_merge_request_arguments_may_be_urls_or_local() {
    let url = run_with(
        &[step(
            "PullChecks",
            &pull(json!({"state": "MERGED", "mergedAt": "x"}), &[]),
        )],
        "https://github.com/owner/repo/pull/42@abc123",
        &[],
        &[],
    );
    assert_eq!(url.status, 0, "{}", url.stderr);
    assert_eq!(url.events[0]["target"], "owner/repo#42");
}

fn bad_gateway() -> Step {
    failing("PullChecks", "gh: Bad Gateway (HTTP 502)", 1)
}

#[test]
fn four_transient_failures_then_success_end_normally() {
    let mut steps: Vec<Step> = (0..4).map(|_| bad_gateway()).collect();
    steps.push(step(
        "PullChecks",
        &open(&[run_node("test", "COMPLETED", Some("SUCCESS"))]),
    ));
    let outcome = run(&steps);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(names(&outcome), ["initial", "final"]);
}

#[test]
fn the_count_resets_after_a_successful_poll() {
    let pending = open(&[run_node("test", "IN_PROGRESS", None)]);
    let mut steps: Vec<Step> = (0..4).map(|_| bad_gateway()).collect();
    steps.push(step("PullChecks", &pending));
    steps.extend((0..4).map(|_| bad_gateway()));
    steps.push(step(
        "PullChecks",
        &open(&[run_node("test", "COMPLETED", Some("SUCCESS"))]),
    ));
    let outcome = run(&steps);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
}

#[test]
fn five_transient_failures_in_a_row_are_a_query_error() {
    let steps: Vec<Step> = (0..5).map(|_| bad_gateway()).collect();
    let outcome = run_with(&steps, GITHUB_TARGET, &QUICK_RETRIES_30S, &[]);
    assert_eq!(outcome.status, 6, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "query_error");
    assert_eq!(names(&outcome), ["initial", "final"]);
}

#[test]
fn a_rate_limit_is_transient() {
    let limited = failing("PullChecks", "gh: API rate limit exceeded (HTTP 403)", 1);
    let outcome = run(&[
        limited,
        step(
            "PullChecks",
            &open(&[run_node("test", "COMPLETED", Some("SUCCESS"))]),
        ),
    ]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
}

#[test]
fn an_empty_rollup_is_pending_right_after_the_wait_starts() {
    let outcome = run(&[
        step("PullChecks", &open(&[])),
        step(
            "PullChecks",
            &open(&[run_node("test", "COMPLETED", Some("SUCCESS"))]),
        ),
    ]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(
        reasons(&outcome),
        [
            "checks_pending",
            "required_checks_passed",
            "checks_complete"
        ]
    );
}

#[test]
fn gitlab_jobs_404_is_permanent() {
    let outcome = gitlab(&[
        step(&mr_path("merge_requests/7"), &merge_request(json!({}))),
        failing(&jobs_path(), "glab: Not Found (HTTP 404)", 1),
        step(&mr_path("merge_requests/7"), &merge_request(json!({}))),
        step(&jobs_path(), &jobs("success")),
    ]);
    assert_eq!(outcome.status, 6, "{}", outcome.stderr);
    assert_eq!(names(&outcome), ["initial", "final"]);
    assert!(
        outcome.events[0]["detail"]
            .as_str()
            .unwrap()
            .contains("Not Found")
    );
    assert_eq!(last(&outcome)["reason"], "action_required");
}

#[test]
fn gitlab_jobs_rate_limit_is_transient() {
    let passed = merge_request(json!({
        "detailed_merge_status": "mergeable",
        "head_pipeline": {"id":99,"status":"success","web_url":"u"}
    }));
    let outcome = gitlab(&[
        step(&mr_path("merge_requests/7"), &passed),
        failing(&jobs_path(), "glab: rate limited (HTTP 429)", 1),
        step(&mr_path("merge_requests/7"), &passed),
        step(&jobs_path(), &jobs("success")),
        step(&mr_path("merge_requests/7"), &passed),
    ]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "required_checks_passed");
    assert_eq!(last(&outcome)["reason"], "checks_complete");
}

/// One poll that finds `CI gate` required by a ruleset and reported by none of `contexts`.
fn held(contexts: &[Value]) -> Vec<Step> {
    vec![
        step("PullChecks", &based(contexts)),
        step("rules/branches/main", &rules(&["test", "CI gate"])),
        step(BRANCH, &branch(&[])),
    ]
}

/// `poll` with its first read waiting `seconds`.
fn delayed(mut poll: Vec<Step>, seconds: f64) -> Vec<Step> {
    let first = poll.remove(0).delay(seconds);
    poll.insert(0, first);
    poll
}

const QUICK_RETRIES_30S: [&str; 6] = [
    "--interval",
    "0.001",
    "--max-interval",
    "0.002",
    "--timeout",
    "30",
];
/// `--timeout 20` with the fast interval, for tests whose fake reads wait.
const SLOW: [&str; 6] = [
    "--interval",
    "0.001",
    "--max-interval",
    "0.002",
    "--timeout",
    "20",
];

fn grace(secs: &'static str) -> [(&'static str, &'static str); 1] {
    [("AGT_ROLLUP_GRACE_SECS", secs)]
}

fn optional_running(name: &str) -> Value {
    let mut node = run_node(name, "IN_PROGRESS", None);
    node["isRequired"] = json!(false);
    node
}

fn idles(outcome: &Outcome) -> Vec<Value> {
    outcome
        .events
        .iter()
        .filter(|event| event["event"] != "final")
        .map(|event| event["idle"].clone())
        .collect()
}

#[test]
fn a_missing_context_is_held_while_another_check_runs() {
    let passed = run_node("test", "COMPLETED", Some("SUCCESS"));
    let gate = run_node("CI gate", "COMPLETED", Some("SUCCESS"));
    let lint = optional_running("lint");
    let mut steps = held(&[passed.clone(), lint.clone()]);
    let slow = delayed(held(&[passed.clone(), lint]), 1.5);
    steps.extend(slow);
    steps.extend(held(&[passed, gate]));
    let outcome = run_with(&steps, GITHUB_TARGET, &SLOW, &grace("1"));
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
    assert_eq!(outcome.events[0]["idle"], false);
    assert_eq!(outcome.events[1]["reason"], "required_checks_passed");
    assert_eq!(last(&outcome)["reason"], "checks_complete");
}

#[test]
fn a_context_still_missing_after_the_rollup_idles_past_the_grace_is_blocked() {
    let passed = run_node("test", "COMPLETED", Some("SUCCESS"));
    let mut steps = held(std::slice::from_ref(&passed));
    steps = delayed(steps, 1.5);
    steps.extend(held(&[passed]));
    let outcome = run_with(&steps, GITHUB_TARGET, &SLOW, &grace("1"));
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(
        reasons(&outcome),
        [
            "checks_pending",
            "required_checks_missing",
            "action_required"
        ]
    );
    assert_eq!(outcome.events[1]["status"], "blocked");
    assert_eq!(outcome.events[1]["missingChecks"], json!(["CI gate"]));
    assert_eq!(
        last(&outcome)["results"][0]["missingChecks"],
        json!(["CI gate"])
    );
}

#[test]
fn an_idle_rollup_within_the_grace_waits_for_the_late_context() {
    let passed = run_node("test", "COMPLETED", Some("SUCCESS"));
    let gate = run_node("CI gate", "COMPLETED", Some("SUCCESS"));
    let mut steps = held(std::slice::from_ref(&passed));
    steps.extend(held(&[passed, gate]));
    let outcome = run(&steps);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
    assert_eq!(outcome.events[0]["idle"], true);
    assert_eq!(outcome.events[1]["reason"], "required_checks_passed");
}

#[test]
fn a_running_check_resets_the_idle_timer() {
    let passed = run_node("test", "COMPLETED", Some("SUCCESS"));
    let gate = run_node("CI gate", "COMPLETED", Some("SUCCESS"));
    let mut steps = held(std::slice::from_ref(&passed));
    let running = delayed(held(&[passed.clone(), optional_running("lint")]), 2.5);
    steps.extend(running);
    steps.extend(held(std::slice::from_ref(&passed)));
    steps.extend(held(&[passed, gate]));
    let outcome = run_with(&steps, GITHUB_TARGET, &SLOW, &grace("2"));
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(
        idles(&outcome),
        [json!(true), json!(false), json!(true), Value::Null]
    );
    assert_eq!(last(&outcome)["reason"], "checks_complete");
}

fn run_jobs(steps: &[Step], jobs: &[&str], env: &[(&str, &str)]) -> Outcome {
    let extra: Vec<&str> = jobs.iter().flat_map(|job| ["--job", job]).collect();
    run_with(steps, GITHUB_TARGET, &extra, env)
}

fn optional(name: &str, status: &str, conclusion: Option<&str>) -> Value {
    let mut node = run_node(name, status, conclusion);
    node["isRequired"] = json!(false);
    node
}

#[test]
fn a_named_check_passing_ends_the_wait_whatever_else_fails_or_runs() {
    let outcome = run_jobs(
        &[step(
            "PullChecks",
            &open(&[
                run_node("lint", "COMPLETED", Some("FAILURE")),
                optional("build", "COMPLETED", Some("SUCCESS")),
                optional("e2e", "IN_PROGRESS", None),
            ]),
        )],
        &["build"],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "required_checks_passed");
    assert_eq!(outcome.events[0]["checks"].as_array().unwrap().len(), 1);
    assert_eq!(last(&outcome)["reason"], "checks_complete");
}

#[test]
fn a_named_check_failing_needs_action_and_is_listed() {
    let outcome = run_jobs(
        &[step(
            "PullChecks",
            &open(&[
                run_node("lint", "COMPLETED", Some("SUCCESS")),
                run_node("build", "COMPLETED", Some("FAILURE")),
            ]),
        )],
        &["build", "lint"],
        &[],
    );
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "check_failed");
    let failed = &last(&outcome)["results"][0]["failed"];
    assert_eq!(failed.as_array().unwrap().len(), 1, "{failed}");
    assert_eq!(failed[0]["name"], "build");
}

#[test]
fn a_named_check_that_has_not_reported_keeps_the_wait_pending() {
    let outcome = run_jobs(
        &[
            step(
                "PullChecks",
                &open(&[run_node("lint", "IN_PROGRESS", None)]),
            ),
            step(
                "PullChecks",
                &open(&[
                    run_node("lint", "IN_PROGRESS", None),
                    run_node("build", "COMPLETED", Some("SUCCESS")),
                ]),
            ),
        ],
        &["build"],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
    assert_eq!(outcome.events[0]["missingChecks"], json!(["build"]));
    assert_eq!(outcome.events[1]["reason"], "required_checks_passed");
}

#[test]
fn a_named_check_that_never_reports_is_not_found_once_the_rollup_is_idle() {
    let outcome = run_jobs(
        &[step(
            "PullChecks",
            &open(&[run_node("lint", "COMPLETED", Some("SUCCESS"))]),
        )],
        &["build"],
        &grace("0"),
    );
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "job_not_found");
    assert_eq!(outcome.events[0]["missingChecks"], json!(["build"]));
}

fn gitlab_jobs(jobs: &[(&str, &str)]) -> String {
    let jobs: Vec<Value> = jobs
        .iter()
        .map(|(name, status)| {
            json!({
                "name": name, "status": status, "stage": "test",
                "web_url": "https://gitlab.example.test/j/1", "allow_failure": false,
            })
        })
        .collect();
    json!(jobs).to_string()
}

pub(crate) fn gitlab_job_wait(
    pipeline_status: &str,
    jobs: &[(&str, &str)],
    names: &[&str],
) -> Outcome {
    let mr = mr_path("merge_requests/7");
    let mr_reply = merge_request(json!({
        "head_pipeline": {"id": 99, "status": pipeline_status, "web_url": "u"},
    }));
    let extra: Vec<&str> = names.iter().flat_map(|name| ["--job", name]).collect();
    run_with(
        &[
            step(&format!("{GET} {mr}"), &mr_reply),
            step(
                &format!("{GET} --paginate {}", jobs_path()),
                &gitlab_jobs(jobs),
            ),
            step(&format!("{GET} {mr}"), &mr_reply),
        ],
        GITLAB_TARGET,
        &extra,
        &[("GITLAB_HOST", "gitlab.example.test")],
    )
}

#[test]
fn a_named_gitlab_job_passing_ends_the_wait_in_a_failing_pipeline() {
    let outcome = gitlab_job_wait(
        "running",
        &[("build", "success"), ("e2e", "running"), ("lint", "failed")],
        &["build"],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "required_checks_passed");
    assert_eq!(outcome.events[0]["checks"].as_array().unwrap().len(), 1);
}

#[test]
fn a_named_gitlab_job_failing_needs_action_in_a_running_pipeline() {
    let outcome = gitlab_job_wait(
        "running",
        &[("build", "failed"), ("e2e", "running")],
        &["build", "e2e"],
    );
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "check_failed");
    let failed = &last(&outcome)["results"][0]["failed"];
    assert_eq!(failed[0]["name"], "build");
}

#[test]
fn a_named_gitlab_job_still_running_is_pending() {
    let outcome = gitlab_job_wait(
        "running",
        &[("build", "success"), ("e2e", "running")],
        &["build", "e2e"],
    );
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
}

#[test]
fn a_missing_gitlab_job_is_pending_while_the_pipeline_runs_and_not_found_after() {
    let running = gitlab_job_wait("running", &[("lint", "running")], &["build"]);
    assert_eq!(running.events[0]["reason"], "checks_pending");
    assert_eq!(running.events[0]["missingChecks"], json!(["build"]));
    let finished = gitlab_job_wait("success", &[("lint", "success")], &["build"]);
    assert_eq!(finished.status, 1, "{}", finished.stderr);
    assert_eq!(finished.events[0]["reason"], "job_not_found");
    assert_eq!(finished.events[0]["missingChecks"], json!(["build"]));
}

#[test]
fn a_job_name_with_a_comma_reaches_the_filter_whole() {
    let name = "musl (ubuntu-latest, x86_64-unknown-linux-musl)";
    let outcome = gitlab_job_wait("running", &[(name, "success"), ("e2e", "running")], &[name]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "required_checks_passed");
    assert_eq!(outcome.events[0]["checks"].as_array().unwrap().len(), 1);
}

#[test]
fn a_blank_job_name_is_a_usage_error() {
    let outcome = run_jobs(&[], &[" "], &[]);
    assert_eq!(outcome.status, 2);
    assert!(
        outcome.stderr.contains("--job needs a job name"),
        "{}",
        outcome.stderr
    );
}

fn gitlab_job(name: &str, status: &str, allow_failure: bool) -> Value {
    json!({
        "name": name, "status": status, "stage": "test",
        "web_url": "https://gitlab.example.test/j/1", "allow_failure": allow_failure,
    })
}

fn gitlab_named(pipeline_status: &str, jobs: &[Value], names: &[&str]) -> Outcome {
    let mr = mr_path("merge_requests/7");
    let reply = merge_request(json!({
        "head_pipeline": {"id": 99, "status": pipeline_status, "web_url": "u"},
    }));
    let extra: Vec<&str> = names.iter().flat_map(|name| ["--job", name]).collect();
    run_with(
        &[
            step(&format!("{GET} {mr}"), &reply),
            step(
                &format!("{GET} --paginate {}", jobs_path()),
                &json!(jobs).to_string(),
            ),
        ],
        GITLAB_TARGET,
        &extra,
        &[("GITLAB_HOST", "gitlab.example.test")],
    )
}

#[test]
fn a_named_gitlab_job_behind_a_manual_job_reports_the_pipeline_block_at_once() {
    let outcome = gitlab_named(
        "manual",
        &[
            gitlab_job("build", "success", false),
            gitlab_job("deploy", "created", false),
        ],
        &["deploy"],
    );
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "manual_action_required");
}

#[test]
fn a_cancelled_or_failed_named_gitlab_job_outranks_a_skipped_one() {
    let jobs = [
        gitlab_job("deploy", "skipped", false),
        gitlab_job("test", "failed", false),
    ];
    let outcome = gitlab_named("failed", &jobs, &["test", "deploy"]);
    assert_eq!(outcome.events[0]["reason"], "check_failed");
    let jobs = [
        gitlab_job("deploy", "failed", false),
        gitlab_job("test", "canceled", false),
    ];
    let outcome = gitlab_named("failed", &jobs, &["test", "deploy"]);
    assert_eq!(outcome.events[0]["reason"], "check_cancelled");
}

#[test]
fn a_named_gitlab_job_allowed_to_fail_is_still_listed_when_it_fails() {
    let jobs = [gitlab_job("lint", "failed", true)];
    let outcome = gitlab_named("failed", &jobs, &["lint"]);
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "check_failed");
    let failed = &last(&outcome)["results"][0]["failed"];
    assert_eq!(failed[0]["name"], "lint", "{failed}");
}

#[test]
fn a_named_check_missing_across_polls_is_not_found_after_the_grace_from_the_first_idle_poll() {
    let idle = open(&[run_node("lint", "COMPLETED", Some("SUCCESS"))]);
    let steps = [
        step("PullChecks", &idle).delay(1.5),
        step("PullChecks", &idle),
    ];
    let extra: Vec<&str> = SLOW.iter().copied().chain(["--job", "build"]).collect();
    let outcome = run_with(&steps, GITHUB_TARGET, &extra, &grace("1"));
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(
        reasons(&outcome),
        ["checks_pending", "job_not_found", "action_required"]
    );
}

const FORGEJO_TARGET: &str = "https://codeberg.org/o/r/pulls/5";
const TEA: [(&str, &str); 1] = [("AGT_TEA_BIN", FAKE)];

/// The login read tea makes before it first reaches a host; one wait makes it once.
fn tea_login() -> Step {
    step(
        "logins list",
        r#"[{"name":"codeberg","url":"https://codeberg.org","user":"me","default":true}]"#,
    )
}

/// The reply of the pull request route for `FORGEJO_TARGET`, with `fields` set over its own.
fn forgejo_reply(fields: Value) -> String {
    let own = json!({"html_url": FORGEJO_TARGET, "head": {"ref": "feat", "sha": "abc123"}});
    forgejo_pull(5, overlay(own, &fields)).to_string()
}

fn commit_status(context: &str, state: &str) -> Value {
    json!({
        "context": context, "status": state, "description": format!("{context} {state}"),
        "target_url": "https://codeberg.org/o/r/actions/runs/1",
    })
}

/// One poll: the PR, then the combined status of its head.
fn forgejo_poll(fields: Value, statuses: &[Value]) -> Vec<Step> {
    let head = fields["head"]["sha"]
        .as_str()
        .unwrap_or("abc123")
        .to_owned();
    vec![
        step("repos/o/r/pulls/5", &forgejo_reply(fields)),
        step(
            &format!("repos/o/r/commits/{head}/status"),
            &json!({"statuses": statuses}).to_string(),
        ),
    ]
}

fn forgejo_run(polls: Vec<Vec<Step>>, target: &str) -> Outcome {
    let steps: Vec<Step> = std::iter::once(tea_login())
        .chain(polls.into_iter().flatten())
        .collect();
    run_with(&steps, target, &[], &TEA)
}

#[test]
fn forgejo_emits_initial_changed_and_final_events_from_the_combined_status() {
    let outcome = forgejo_run(
        vec![
            forgejo_poll(json!({}), &[commit_status("ci/build", "pending")]),
            forgejo_poll(json!({}), &[commit_status("ci/build", "success")]),
        ],
        FORGEJO_TARGET,
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(names(&outcome), ["initial", "change", "final"]);
    assert_eq!(outcome.events[0]["target"], "o/r#5");
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
    assert_eq!(outcome.events[1]["reason"], "required_checks_passed");
    assert_eq!(last(&outcome)["reason"], "checks_complete");
}

#[test]
fn forgejo_counts_every_status_and_lists_the_failed_ones() {
    let outcome = forgejo_run(
        vec![forgejo_poll(
            json!({}),
            &[
                commit_status("ci/build", "success"),
                commit_status("ci/lint", "failure"),
                commit_status("ci/deploy", "error"),
            ],
        )],
        FORGEJO_TARGET,
    );
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "check_failed");
    let failed: Vec<&str> = last(&outcome)["results"][0]["failed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|check| check["name"].as_str().unwrap())
        .collect();
    assert_eq!(failed, ["ci/deploy", "ci/lint"]);
}

#[test]
fn forgejo_passes_when_a_job_skipped_by_its_condition_reports_skipped() {
    let outcome = forgejo_run(
        vec![forgejo_poll(
            json!({}),
            &[
                commit_status("ci/build", "success"),
                commit_status("ci/deploy", "skipped"),
            ],
        )],
        FORGEJO_TARGET,
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "required_checks_passed");
    assert_eq!(last(&outcome)["reason"], "checks_complete");
}

#[test]
fn forgejo_reads_every_page_of_the_combined_status() {
    let statuses: Vec<Value> = (0..120)
        .map(|index| commit_status(&format!("ci/{index}"), "success"))
        .collect();
    let page = |from: usize, to: usize| {
        step(
            &format!("commits/abc123/status?limit=50&page={}", from / 50 + 1),
            &json!({"statuses": &statuses[from..to]}).to_string(),
        )
    };
    let steps = vec![
        tea_login(),
        step("repos/o/r/pulls/5", &forgejo_reply(json!({}))),
        page(0, 50),
        page(50, 100),
        page(100, 120),
    ];
    let outcome = run_with(&steps, FORGEJO_TARGET, &[], &TEA);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "required_checks_passed");
    assert_eq!(
        outcome.events[0]["checks"].as_array().map(Vec::len),
        Some(120)
    );
}

#[test]
fn forgejo_without_statuses_is_pending_right_after_the_wait_starts() {
    let outcome = forgejo_run(
        vec![
            forgejo_poll(json!({}), &[]),
            forgejo_poll(json!({}), &[commit_status("ci/build", "success")]),
        ],
        FORGEJO_TARGET,
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
    assert_eq!(outcome.events[1]["reason"], "required_checks_passed");
}

#[test]
fn forgejo_reports_merged_and_closed_pull_requests() {
    let cases = [
        (
            json!({"state": "closed", "merged": true, "merged_at": "2026-10-02T12:00:00Z"}),
            0,
            "merged",
        ),
        (json!({"state": "closed"}), 1, "closed"),
    ];
    for (fields, status, reason) in cases {
        let outcome = forgejo_run(vec![forgejo_poll(fields, &[])], FORGEJO_TARGET);
        assert_eq!(outcome.status, status, "{}", outcome.stderr);
        assert_eq!(outcome.events[0]["reason"], reason);
    }
}

#[test]
fn forgejo_waits_for_the_head_to_reach_the_commit_the_target_names() {
    let outcome = forgejo_run(
        vec![
            forgejo_poll(
                json!({"head": {"ref": "feat", "sha": "old111"}}),
                &[commit_status("ci/build", "success")],
            ),
            forgejo_poll(json!({}), &[commit_status("ci/build", "success")]),
        ],
        "https://codeberg.org/o/r/pulls/5@abc123",
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "waiting_for_pipeline");
    assert_eq!(outcome.events[1]["reason"], "required_checks_passed");
}

#[test]
fn forgejo_reports_a_head_change_after_the_first_read() {
    let outcome = forgejo_run(
        vec![
            forgejo_poll(json!({}), &[commit_status("ci/build", "pending")]),
            forgejo_poll(
                json!({"head": {"ref": "feat", "sha": "def456"}}),
                &[commit_status("ci/build", "pending")],
            ),
        ],
        FORGEJO_TARGET,
    );
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.events[1]["reason"], "head_changed");
    assert_eq!(outcome.events[1]["expectedHead"], "abc123");
    assert_eq!(outcome.events[1]["observedHead"], "def456");
}

fn forgejo_jobs(polls: Vec<Vec<Step>>, jobs: &[&str], env: &[(&str, &str)]) -> Outcome {
    let env: Vec<(&str, &str)> = TEA.iter().chain(env).copied().collect();
    let steps: Vec<Step> = std::iter::once(tea_login())
        .chain(polls.into_iter().flatten())
        .collect();
    let extra: Vec<&str> = jobs.iter().flat_map(|job| ["--job", job]).collect();
    run_with(&steps, FORGEJO_TARGET, &extra, &env)
}

#[test]
fn a_named_forgejo_status_passing_ends_the_wait_whatever_else_fails_or_runs() {
    let outcome = forgejo_jobs(
        vec![forgejo_poll(
            json!({}),
            &[
                commit_status("ci/lint", "failure"),
                commit_status("ci/build", "success"),
                commit_status("ci/e2e", "pending"),
            ],
        )],
        &["ci/build"],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "required_checks_passed");
    assert_eq!(outcome.events[0]["checks"].as_array().unwrap().len(), 1);
    assert_eq!(last(&outcome)["reason"], "checks_complete");
}

#[test]
fn a_named_forgejo_status_still_pending_keeps_the_wait_pending() {
    let outcome = forgejo_jobs(
        vec![
            forgejo_poll(
                json!({}),
                &[
                    commit_status("ci/lint", "failure"),
                    commit_status("ci/build", "pending"),
                ],
            ),
            forgejo_poll(
                json!({}),
                &[
                    commit_status("ci/lint", "failure"),
                    commit_status("ci/build", "success"),
                ],
            ),
        ],
        &["ci/build"],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
    assert_eq!(outcome.events[1]["reason"], "required_checks_passed");
}

#[test]
fn a_named_forgejo_status_that_never_reports_is_not_found_once_the_head_is_idle() {
    let outcome = forgejo_jobs(
        vec![
            forgejo_poll(json!({}), &[commit_status("ci/lint", "pending")]),
            forgejo_poll(json!({}), &[commit_status("ci/lint", "success")]),
        ],
        &["ci/build"],
        &grace("0"),
    );
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(
        reasons(&outcome),
        ["checks_pending", "job_not_found", "action_required"]
    );
    assert_eq!(outcome.events[0]["idle"], false);
    assert_eq!(outcome.events[1]["missingChecks"], json!(["ci/build"]));
}

#[test]
fn a_forgejo_status_named_in_another_case_is_missing() {
    let outcome = forgejo_jobs(
        vec![forgejo_poll(
            json!({}),
            &[commit_status("CI/Build", "success")],
        )],
        &["ci/build"],
        &grace("0"),
    );
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "job_not_found");
    assert_eq!(outcome.events[0]["missingChecks"], json!(["ci/build"]));
}

#[test]
fn every_forgejo_status_named_passing_but_one_missing_is_not_a_pass() {
    let outcome = forgejo_jobs(
        vec![forgejo_poll(
            json!({}),
            &[commit_status("ci/lint", "success")],
        )],
        &["ci/lint", "ci/build"],
        &grace("0"),
    );
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "job_not_found");
    assert_eq!(outcome.events[0]["missingChecks"], json!(["ci/build"]));
}

#[test]
fn forgejo_query_failures_name_their_cause_and_exit_2() {
    let cases = [
        ("tea: Unauthorized (HTTP 401)", "authentication_error"),
        ("tea: Forbidden (HTTP 403)", "permission_error"),
        ("tea: Not Found (HTTP 404)", "query_error"),
    ];
    for (stderr, reason) in cases {
        let steps = [tea_login(), failing("repos/o/r/pulls/5", stderr, 1)];
        let outcome = run_with(&steps, FORGEJO_TARGET, &[], &TEA);
        assert_eq!(outcome.status, 6, "{}", outcome.stderr);
        assert_eq!(outcome.events[0]["reason"], reason, "{stderr}");
        assert_eq!(last(&outcome)["reason"], "action_required");
    }
}

#[test]
fn forgejo_without_a_tea_login_is_a_query_error_that_names_the_login_command() {
    let steps = [step("logins list", "[]")];
    let outcome = run_with(&steps, FORGEJO_TARGET, &[], &TEA);
    assert_eq!(outcome.status, 6, "{}", outcome.stderr);
    let detail = outcome.events[0]["detail"].as_str().unwrap();
    assert!(
        detail.contains("tea has no login for codeberg.org"),
        "{detail}"
    );
}

#[test]
fn a_missing_tea_is_a_query_error() {
    let outcome = run_with(
        &[],
        FORGEJO_TARGET,
        &[],
        &[("AGT_TEA_BIN", "/nonexistent/agt-test-tea")],
    );
    assert_eq!(outcome.status, 6, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "query_error");
}

#[test]
fn transient_forgejo_failures_are_retried() {
    let mut polls: Vec<Vec<Step>> = (0..4)
        .map(|_| {
            vec![failing(
                "repos/o/r/pulls/5",
                "tea: Bad Gateway (HTTP 502)",
                1,
            )]
        })
        .collect();
    polls.push(forgejo_poll(
        json!({}),
        &[commit_status("ci/build", "success")],
    ));
    let outcome = forgejo_run(polls, FORGEJO_TARGET);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(names(&outcome), ["initial", "final"]);
}

#[test]
fn a_forgejo_actions_run_url_is_refused_as_a_usage_error() {
    let outcome = run_with(&[], "https://codeberg.org/o/r/actions/runs/4", &[], &TEA);
    assert_eq!(outcome.status, 2, "{}", outcome.stderr);
    assert!(outcome.stderr.contains("Actions run"), "{}", outcome.stderr);
}

#[test]
fn a_bare_number_on_a_forgejo_origin_is_its_pull_request() {
    let mut steps = vec![tea_login()];
    steps.push(step(
        "repos/o/r/pulls/7",
        &forgejo_pull(
            7,
            json!({"html_url": "https://codeberg.org/o/r/pulls/7", "head": {"ref": "feat", "sha": "abc123"}}),
        )
        .to_string(),
    ));
    steps.push(step(
        "repos/o/r/commits/abc123/status",
        &json!({"statuses": [commit_status("ci/build", "success")]}).to_string(),
    ));
    let outcome = run_in_repo(&steps, "7", "https://codeberg.org/o/r.git", &TEA);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["target"], "o/r#7");
}

#[test]
fn a_bare_number_on_a_github_origin_is_its_pull_request() {
    let merged = pull(
        json!({"number": 7, "url": "https://github.com/owner/repo/pull/7", "state": "MERGED", "mergedAt": "x"}),
        &[],
    );
    let outcome = run_in_repo(&[step("number=7", &merged)], "7", GITHUB_ORIGIN, &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["target"], "owner/repo#7");
}

#[test]
fn a_bare_number_on_a_gitlab_origin_is_its_merge_request() {
    let merged = merge_request(json!({"state": "merged", "detailed_merge_status": "not_open"}));
    let path = mr_path("merge_requests/7");
    let outcome = run_in_repo(
        &[step(&format!("{GET} {path}"), &merged)],
        "7",
        "https://gitlab.com/group/sub/project.git",
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["target"], "group/sub/project!7");
}

#[test]
fn a_job_filter_with_no_name_is_a_usage_error() {
    for value in ["", " "] {
        let outcome = run_with(&[], GITHUB_TARGET, &["--job", value], &[]);
        assert_eq!(outcome.status, 2, "{value:?}: {}", outcome.stderr);
        assert!(
            outcome.stderr.contains("--job needs a job name"),
            "{}",
            outcome.stderr
        );
    }
}

#[test]
fn a_pipeline_number_is_a_usage_error_off_gitlab() {
    for origin in [GITHUB_ORIGIN, "https://codeberg.org/o/r.git"] {
        let outcome = run_in_repo(&[], "pipeline:7", origin, &TEA);
        assert_eq!(outcome.status, 2, "{origin}: {}", outcome.stderr);
        assert!(
            outcome.stderr.contains("only used on GitLab"),
            "{origin}: {}",
            outcome.stderr
        );
    }
}

#[test]
fn a_pipeline_number_on_a_gitlab_origin_reads_that_pipeline() {
    let pipeline = json!({"id": 7, "status": "success", "web_url": "https://gitlab.com/p/7"});
    let jobs_call = format!("{GET} --paginate {GITLAB_PROJECT}/pipelines/7/jobs?per_page=100");
    let outcome = run_in_repo(
        &[
            step(
                &format!("{GET} {GITLAB_PROJECT}/pipelines/7"),
                &pipeline.to_string(),
            ),
            step(&jobs_call, &jobs("success")),
        ],
        "pipeline:7",
        "https://gitlab.com/group/sub/project.git",
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.events[0]["target"],
        "group/sub/project/-/pipelines/7"
    );
}

#[test]
fn a_bare_hash_reference_names_the_pull_request_of_a_forgejo_origin() {
    let mut steps = vec![tea_login()];
    steps.extend(forgejo_poll(
        json!({}),
        &[commit_status("ci/build", "success")],
    ));
    let scenario = Scenario::new(&steps);
    scenario
        .env
        .git(&["remote", "add", "origin", "https://codeberg.org/o/r.git"]);
    let mut args = vec!["#5"];
    args.extend(FAST);
    let output = scenario.command(&args, &TEA).output().unwrap();
    assert!(output.status.success(), "{}", output.stderr_text());
    assert_eq!(events(&output.stdout)[0]["target"], "o/r#5");

    let scenario = Scenario::new(&[]);
    scenario
        .env
        .git(&["remote", "add", "origin", "https://codeberg.org/o/r.git"]);
    let output = scenario.command(&["!5"], &TEA).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = output.stderr_text();
    assert!(stderr.contains("is Forgejo, but"), "{stderr}");
}

const FULL_SHA: &str = "abc123def4567890abc123def4567890abc12345";
const GITHUB_ORIGIN: &str = "https://github.com/owner/repo.git";

/// The outcome of a wait in a repository whose `origin` is `origin`.
fn run_in_repo(steps: &[Step], target: &str, origin: &str, env: &[(&str, &str)]) -> Outcome {
    let scenario = Scenario::new(steps);
    scenario.env.git(&["remote", "add", "origin", origin]);
    let mut args = vec![target];
    args.extend(FAST);
    let output = scenario.command(&args, env).output().unwrap();
    Outcome {
        status: output.status.code().unwrap(),
        stderr: output.stderr_text(),
        events: events(&output.stdout),
    }
}

/// The reply to the one GraphQL read of a commit. It holds its checks, or none when it has no
/// rollup yet.
fn commit(contexts: Option<&[Value]>) -> String {
    let rollup = contexts.map(|nodes| {
        json!({"contexts": {"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": nodes}})
    });
    json!({"data": {"repository": {"object": {
        "__typename": "Commit", "oid": FULL_SHA,
        "url": "https://github.com/owner/repo/commit/abc123", "statusCheckRollup": rollup,
    }}}})
    .to_string()
}

fn commit_wait(steps: &[Step], extra: &[&str]) -> Outcome {
    run_with(steps, "owner/repo@abc123", extra, &[])
}

#[test]
fn a_github_commit_wait_ends_when_every_check_of_the_commit_passes() {
    let outcome = commit_wait(
        &[
            step(
                "CommitChecks",
                &commit(Some(&[run_node("test", "IN_PROGRESS", None)])),
            ),
            step(
                "CommitChecks",
                &commit(Some(&[run_node("test", "COMPLETED", Some("SUCCESS"))])),
            ),
        ],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(names(&outcome), ["initial", "change", "final"]);
    assert_eq!(outcome.events[0]["target"], "owner/repo@abc123");
    assert_eq!(
        reasons(&outcome)[..2],
        ["checks_pending", "required_checks_passed"]
    );
    assert_eq!(last(&outcome)["reason"], "checks_complete");
    // The abbreviated SHA is expanded once the host names the commit. It is not read as a new
    // head.
    assert!(
        outcome
            .events
            .iter()
            .all(|event| event["reason"] != "head_changed")
    );
}

#[test]
fn a_failed_check_of_a_github_commit_needs_action() {
    let outcome = commit_wait(
        &[step(
            "CommitChecks",
            &commit(Some(&[
                run_node("test", "COMPLETED", Some("FAILURE")),
                run_node("lint", "COMPLETED", Some("SUCCESS")),
            ])),
        )],
        &[],
    );
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "check_failed");
    assert_eq!(last(&outcome)["results"][0]["failed"][0]["name"], "test");
}

#[test]
fn a_github_commit_wait_times_out_with_status_3() {
    let outcome = commit_wait(
        &[step(
            "CommitChecks",
            &commit(Some(&[run_node("test", "IN_PROGRESS", None)])),
        )],
        &["--interval", "2", "--max-interval", "2", "--timeout", "1"],
    );
    assert_eq!(outcome.status, 3, "{}", outcome.stderr);
    assert_eq!(last(&outcome)["reason"], "deadline_exceeded");
}

#[test]
fn a_github_commit_with_no_checks_yet_stays_pending() {
    let outcome = commit_wait(
        &[
            step("CommitChecks", &commit(None)),
            step("CommitChecks", &commit(Some(&[]))),
            step(
                "CommitChecks",
                &commit(Some(&[run_node("test", "COMPLETED", Some("SUCCESS"))])),
            ),
        ],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
    assert_eq!(outcome.events[0]["checks"], json!([]));
    assert_eq!(outcome.events[1]["reason"], "required_checks_passed");
}

#[test]
fn a_github_commit_that_keeps_no_checks_is_blocked_after_the_grace() {
    let outcome = run_with(
        &[step("CommitChecks", &commit(None))],
        "owner/repo@abc123",
        &[],
        &[("AGT_ROLLUP_GRACE_SECS", "0")],
    );
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "no_required_checks");
}

#[test]
fn an_unknown_github_commit_is_a_query_error() {
    let missing = r#"{"data": {"repository": {"object": null}}}"#;
    let steps: Vec<Step> = (0..5).map(|_| step("CommitChecks", missing)).collect();
    let outcome = commit_wait(&steps, &[]);
    assert_eq!(outcome.status, 6, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "query_error");
    assert!(
        outcome.events[0]["detail"]
            .as_str()
            .unwrap()
            .contains("owner/repo@abc123 not found")
    );
}

#[test]
fn a_github_commit_wait_with_job_counts_only_the_named_checks() {
    let outcome = commit_wait(
        &[step(
            "CommitChecks",
            &commit(Some(&[
                run_node("test", "COMPLETED", Some("SUCCESS")),
                run_node("lint", "COMPLETED", Some("FAILURE")),
            ])),
        )],
        &["--job", "test"],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(last(&outcome)["reason"], "checks_complete");
}

#[test]
fn at_sha_waits_on_the_commit_of_the_current_repositorys_tracker() {
    let pass = || {
        [step(
            "CommitChecks",
            &commit(Some(&[run_node("test", "COMPLETED", Some("SUCCESS"))])),
        )]
    };
    let outcome = run_in_repo(&pass(), "@abc123", GITHUB_ORIGIN, &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["target"], "owner/repo@abc123");
    let failing = [step(
        "CommitChecks",
        &commit(Some(&[run_node("test", "COMPLETED", Some("FAILURE"))])),
    )];
    assert_eq!(
        run_in_repo(&failing, "@abc123", GITHUB_ORIGIN, &[]).status,
        1
    );
    let running = [step(
        "CommitChecks",
        &commit(Some(&[run_node("test", "IN_PROGRESS", None)])),
    )];
    let scenario = Scenario::new(&running);
    scenario
        .env
        .git(&["remote", "add", "origin", GITHUB_ORIGIN]);
    let output = scenario
        .command(
            &[
                "@abc123",
                "--interval",
                "2",
                "--max-interval",
                "2",
                "--timeout",
                "1",
            ],
            &[],
        )
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
}

#[test]
fn at_head_waits_on_the_commit_checked_out_in_the_current_repository() {
    let steps = [step(
        "CommitChecks",
        &commit(Some(&[run_node("test", "COMPLETED", Some("SUCCESS"))])),
    )];
    let scenario = Scenario::new(&steps);
    scenario
        .env
        .git(&["remote", "add", "origin", GITHUB_ORIGIN]);
    scenario.env.write("a.txt", "a");
    let head = scenario.env.commit_all("one");
    let mut args = vec!["@HEAD"];
    args.extend(FAST);
    let output = scenario.command(&args, &[]).output().unwrap();
    let events = events(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    assert_eq!(events[0]["target"], format!("owner/repo@{head}"));
}

/// A pipeline of the commit, made by a push to `main`.
fn commit_pipeline(id: u64, status: &str) -> Value {
    commit_pipeline_from(id, status, "main", "push")
}

fn commit_pipeline_from(id: u64, status: &str, git_ref: &str, source: &str) -> Value {
    json!({
        "id": id, "status": status, "sha": FULL_SHA, "ref": git_ref, "source": source,
        "web_url": format!("https://gitlab.example.test/p/{id}"),
    })
}

/// The reads of one poll of the commit `abc123` of `project` (an API project path). They are the
/// commit, then its pipelines.
fn commit_poll_of(project: &str, pipelines: &[Value]) -> Vec<Step> {
    vec![
        step(
            &format!("{GET} {project}/repository/commits/abc123"),
            &json!({"id": FULL_SHA}).to_string(),
        ),
        commit_pipelines_of(project, pipelines),
    ]
}

fn commit_pipelines_of(project: &str, pipelines: &[Value]) -> Step {
    step(
        &format!("{GET} --paginate {project}/pipelines?sha={FULL_SHA}&per_page=100"),
        &json!(pipelines).to_string(),
    )
}

fn gitlab_commit_poll(pipelines: &[Value]) -> Vec<Step> {
    commit_poll_of(GITLAB_PROJECT, pipelines)
}

fn gitlab_commit_pipelines(pipelines: &[Value]) -> Step {
    commit_pipelines_of(GITLAB_PROJECT, pipelines)
}

fn gitlab_commit_wait(steps: &[Step], extra: &[&str]) -> Outcome {
    run_with(
        steps,
        "group/sub/project@abc123",
        extra,
        &[("GITLAB_HOST", "gitlab.example.test")],
    )
}

#[test]
fn a_gitlab_commit_wait_ends_when_every_pipeline_of_the_commit_passes() {
    let mut steps = gitlab_commit_poll(&[
        commit_pipeline_from(11, "success", "release", "push"),
        commit_pipeline(12, "running"),
    ]);
    // The full id is known after the first poll, so the second looks nothing up.
    steps.push(gitlab_commit_pipelines(&[
        commit_pipeline_from(11, "success", "release", "push"),
        commit_pipeline(12, "success"),
    ]));
    let outcome = gitlab_commit_wait(&steps, &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(names(&outcome), ["initial", "change", "final"]);
    assert_eq!(outcome.events[0]["target"], "group/sub/project@abc123");
    assert_eq!(
        reasons(&outcome)[..2],
        ["checks_pending", "required_checks_passed"]
    );
    assert_eq!(outcome.events[1]["checks"][0]["name"], "pipeline 11");
}

#[test]
fn a_failed_pipeline_of_a_gitlab_commit_needs_action() {
    let outcome = gitlab_commit_wait(
        &gitlab_commit_poll(&[
            commit_pipeline_from(11, "failed", "main", "schedule"),
            commit_pipeline(12, "success"),
        ]),
        &[],
    );
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "check_failed");
    assert_eq!(
        last(&outcome)["results"][0]["failed"][0]["name"],
        "pipeline 11"
    );
}

#[test]
fn a_newer_pipeline_of_the_same_ref_and_source_supersedes_an_older_failed_one() {
    for older in ["failed", "canceled"] {
        let outcome = gitlab_commit_wait(
            &gitlab_commit_poll(&[commit_pipeline(12, "success"), commit_pipeline(11, older)]),
            &[],
        );
        assert_eq!(outcome.status, 0, "{older}: {}", outcome.stderr);
        assert_eq!(outcome.events[0]["reason"], "required_checks_passed");
        let checks = outcome.events[0]["checks"].as_array().unwrap();
        assert_eq!(checks.len(), 1, "{older}: {checks:?}");
        assert_eq!(checks[0]["name"], "pipeline 12");
    }
}

#[test]
fn an_older_pipeline_does_not_hide_a_failed_newer_one_or_another_ref_or_source() {
    for pipelines in [
        [
            commit_pipeline(12, "failed"),
            commit_pipeline(11, "success"),
        ],
        [
            commit_pipeline(12, "success"),
            commit_pipeline_from(11, "failed", "main", "schedule"),
        ],
        [
            commit_pipeline(12, "success"),
            commit_pipeline_from(11, "failed", "other", "push"),
        ],
    ] {
        let outcome = gitlab_commit_wait(&gitlab_commit_poll(&pipelines), &[]);
        assert_eq!(outcome.status, 1, "{pipelines:?}: {}", outcome.stderr);
        assert_eq!(outcome.events[0]["reason"], "check_failed");
    }
}

#[test]
fn a_gitlab_commit_wait_with_job_reads_only_the_newest_pipeline_of_each_pair() {
    let mut steps = gitlab_commit_poll(&[
        commit_pipeline(12, "success"),
        commit_pipeline(11, "failed"),
    ]);
    steps.push(step(
        &format!(
            "{GET} --paginate {}",
            mr_path("pipelines/12/jobs?per_page=100")
        ),
        &gitlab_jobs(&[("build", "success")]),
    ));
    let outcome = gitlab_commit_wait(&steps, &["--job", "build"]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "required_checks_passed");
}

#[test]
fn a_gitlab_commit_wait_times_out_with_status_3() {
    let outcome = gitlab_commit_wait(
        &gitlab_commit_poll(&[commit_pipeline(11, "running")]),
        &["--interval", "2", "--max-interval", "2", "--timeout", "1"],
    );
    assert_eq!(outcome.status, 3, "{}", outcome.stderr);
    assert_eq!(last(&outcome)["reason"], "deadline_exceeded");
}

#[test]
fn a_gitlab_commit_with_no_pipeline_yet_stays_pending() {
    let mut steps = gitlab_commit_poll(&[]);
    steps.push(gitlab_commit_pipelines(&[commit_pipeline(11, "success")]));
    let outcome = gitlab_commit_wait(&steps, &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
    assert_eq!(outcome.events[1]["reason"], "required_checks_passed");
}

#[test]
fn a_gitlab_commit_wait_with_job_reads_the_jobs_of_its_pipelines() {
    let mut steps = gitlab_commit_poll(&[commit_pipeline(11, "failed")]);
    steps.push(step(
        &format!(
            "{GET} --paginate {}",
            mr_path("pipelines/11/jobs?per_page=100")
        ),
        &gitlab_jobs(&[("build", "success"), ("test", "failed")]),
    ));
    let outcome = gitlab_commit_wait(&steps, &["--job", "build"]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "required_checks_passed");
    assert_eq!(outcome.events[0]["checks"][0]["name"], "build");
}

#[test]
fn a_gitlab_commit_given_in_full_is_not_looked_up() {
    let steps = [gitlab_commit_pipelines(&[commit_pipeline(11, "success")])];
    let outcome = run_with(
        &steps,
        &format!("group/sub/project@{FULL_SHA}"),
        &[],
        &[("GITLAB_HOST", "gitlab.example.test")],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
}

#[test]
fn a_commit_of_a_two_part_path_uses_the_forge_of_the_trackers_repository() {
    let steps = commit_poll_of("projects/g%2Fp", &[commit_pipeline(11, "success")]);
    for target in ["@abc123", "g/p@abc123"] {
        let outcome = run_in_repo(&steps, target, "https://gitlab.com/g/p.git", &[]);
        assert_eq!(outcome.status, 0, "{target}: {}", outcome.stderr);
        assert_eq!(outcome.events[0]["target"], "g/p@abc123");
    }
}

fn actions_run(status: &str, conclusion: Option<&str>) -> String {
    json!({
        "id": 55, "name": "CI", "event": "push", "status": status, "conclusion": conclusion,
        "head_sha": FULL_SHA, "html_url": "https://github.com/owner/repo/actions/runs/55",
    })
    .to_string()
}

fn actions_job(id: u64, name: &str, status: &str, conclusion: Option<&str>) -> Value {
    json!({
        "id": id, "name": name, "status": status, "conclusion": conclusion,
        "html_url": format!("https://github.com/owner/repo/actions/runs/55/job/{id}"),
    })
}

/// One poll of an Actions run: the run, then its jobs.
fn run_poll(run: &str, jobs: &[Value]) -> Vec<Step> {
    vec![
        step("actions/runs/55", run),
        step(
            "actions/runs/55/jobs?per_page=100&page=1",
            &json!({"total_count": jobs.len(), "jobs": jobs}).to_string(),
        ),
    ]
}

const RUN_URL: &str = "https://github.com/owner/repo/actions/runs/55";

#[test]
fn a_github_actions_run_url_waits_on_that_run() {
    let mut steps = run_poll(
        &actions_run("in_progress", None),
        &[
            actions_job(1, "build", "completed", Some("success")),
            actions_job(2, "test", "in_progress", None),
        ],
    );
    steps.extend(run_poll(
        &actions_run("completed", Some("success")),
        &[
            actions_job(1, "build", "completed", Some("success")),
            actions_job(2, "test", "completed", Some("success")),
        ],
    ));
    let outcome = run_with(&steps, RUN_URL, &[], &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(names(&outcome), ["initial", "change", "final"]);
    assert_eq!(outcome.events[0]["target"], "owner/repo/actions/runs/55");
    assert_eq!(
        reasons(&outcome)[..2],
        ["checks_pending", "required_checks_passed"]
    );
    assert_eq!(outcome.events[1]["checks"][1]["name"], "test");
}

#[test]
fn a_failed_job_of_a_github_actions_run_needs_action() {
    let steps = run_poll(
        &actions_run("completed", Some("failure")),
        &[
            actions_job(1, "build", "completed", Some("success")),
            actions_job(2, "test", "completed", Some("failure")),
        ],
    );
    let outcome = run_with(&steps, RUN_URL, &[], &[]);
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "check_failed");
    assert_eq!(last(&outcome)["results"][0]["failed"][0]["name"], "test");
}

#[test]
fn a_failed_job_on_the_second_page_of_a_runs_jobs_needs_action() {
    let page = |number: u32, jobs: &[Value]| {
        step(
            &format!("actions/runs/55/jobs?per_page=100&page={number}"),
            &json!({"total_count": 101, "jobs": jobs}).to_string(),
        )
    };
    let first: Vec<Value> = (1..=100)
        .map(|id| actions_job(id, &format!("shard {id}"), "completed", Some("success")))
        .collect();
    let steps = [
        step(
            "actions/runs/55",
            &actions_run("completed", Some("failure")),
        ),
        page(1, &first),
        page(2, &[actions_job(101, "late", "completed", Some("failure"))]),
    ];
    let outcome = run_with(&steps, RUN_URL, &[], &[]);
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "check_failed");
    assert_eq!(last(&outcome)["results"][0]["failed"][0]["name"], "late");
}

#[test]
fn a_github_actions_run_wait_times_out_with_status_3() {
    let steps = run_poll(
        &actions_run("in_progress", None),
        &[actions_job(2, "test", "in_progress", None)],
    );
    let outcome = run_with(
        &steps,
        RUN_URL,
        &["--interval", "2", "--max-interval", "2", "--timeout", "1"],
        &[],
    );
    assert_eq!(outcome.status, 3, "{}", outcome.stderr);
    assert_eq!(last(&outcome)["reason"], "deadline_exceeded");
}

#[test]
fn an_unfinished_run_is_pending_even_when_its_jobs_so_far_passed() {
    let mut steps = run_poll(
        &actions_run("in_progress", None),
        &[actions_job(1, "build", "completed", Some("success"))],
    );
    steps.extend(run_poll(
        &actions_run("completed", Some("success")),
        &[actions_job(1, "build", "completed", Some("success"))],
    ));
    let outcome = run_with(&steps, RUN_URL, &[], &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(
        reasons(&outcome)[..2],
        ["checks_pending", "required_checks_passed"]
    );
}

#[test]
fn a_run_with_no_job_is_judged_as_one_check() {
    let queued = run_poll(&actions_run("queued", None), &[]);
    let outcome = run_with(&queued, RUN_URL, &["--timeout", "1"], &[]);
    assert_eq!(outcome.status, 3, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "checks_pending");
    let broken = run_poll(&actions_run("completed", Some("startup_failure")), &[]);
    let outcome = run_with(&broken, RUN_URL, &[], &[]);
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "check_failed");
}

#[test]
fn an_actions_run_url_with_a_trailing_path_is_not_a_target() {
    for tail in [
        "/workflow",
        "/job/9/extra",
        "/attempts/x",
        "/attempts/2/extra",
        "/job/99999999999999999999",
    ] {
        let outcome = run_with(&[], &format!("{RUN_URL}{tail}"), &[], &[]);
        assert_eq!(outcome.status, 2, "{tail}");
        assert!(outcome.events.is_empty(), "{tail}");
        assert!(
            outcome.stderr.contains("invalid target"),
            "{tail}: {}",
            outcome.stderr
        );
    }
}

#[test]
fn an_actions_url_with_run_id_zero_is_not_a_target() {
    for url in [
        "https://github.com/owner/repo/actions/runs/0",
        "https://github.com/owner/repo/actions/runs/0/job/9",
        "https://github.com/owner/repo/actions/runs/55/job/0",
    ] {
        let outcome = run_with(&[], url, &[], &[]);
        assert_eq!(outcome.status, 2, "{url}");
        assert!(outcome.events.is_empty(), "{url}");
        assert!(
            outcome.stderr.contains("invalid target"),
            "{url}: {}",
            outcome.stderr
        );
    }
}

#[test]
fn an_actions_run_url_may_end_in_a_slash_an_attempt_a_job_a_query_or_a_fragment() {
    for tail in ["/", "/attempts/2", "/job/9", "?pr=1", "#summary"] {
        let steps = run_poll(
            &actions_run("completed", Some("success")),
            &[actions_job(1, "build", "completed", Some("success"))],
        );
        let outcome = run_with(&steps, &format!("{RUN_URL}{tail}"), &[], &[]);
        assert_eq!(outcome.status, 0, "{tail}: {}", outcome.stderr);
        assert_eq!(outcome.events[0]["target"], "owner/repo/actions/runs/55");
    }
}

#[test]
fn a_github_run_url_takes_no_sha_and_an_unknown_run_is_an_error() {
    let outcome = run_with(&[], &format!("{RUN_URL}@abc123"), &[], &[]);
    assert_eq!(outcome.status, 2);
    assert!(
        outcome.stderr.contains("an Actions run takes no @SHA"),
        "{}",
        outcome.stderr
    );
    let steps = [failing("actions/runs/55", "gh: Not Found (HTTP 404)", 1)];
    let outcome = run_with(&steps, RUN_URL, &[], &[]);
    assert_eq!(outcome.status, 6, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reason"], "query_error");
}

#[test]
fn at_sha_on_a_forgejo_origin_waits_on_the_statuses_of_the_commit() {
    let status = |state: &str| {
        step(
            "repos/o/r/commits/abc123/status",
            &json!({"statuses": [commit_status("ci/build", state)]}).to_string(),
        )
    };
    let steps = [tea_login(), status("pending"), status("success")];
    let outcome = run_in_repo(&steps, "@abc123", "https://codeberg.org/o/r.git", &TEA);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["target"], "o/r@abc123");
    assert_eq!(
        reasons(&outcome)[..2],
        ["checks_pending", "required_checks_passed"]
    );
    let steps = [tea_login(), status("failure")];
    let outcome = run_in_repo(&steps, "@abc123", "https://codeberg.org/o/r.git", &TEA);
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
}

#[test]
fn a_commit_target_that_is_not_a_commit_is_rejected() {
    for bad in [
        "o/r@abc",
        "o/r@xyz123",
        "@",
        "https://github.com/o/r@abc123",
    ] {
        let outcome = run_with(&[], bad, &[], &[]);
        assert_eq!(outcome.status, 2, "{bad}");
        assert!(
            outcome.stderr.contains("invalid target"),
            "{bad}: {}",
            outcome.stderr
        );
    }
}

// ---- merge conflicts ----

/// The one result of the final event, after asserting that the wait ended with `status`.
fn ended(outcome: &Outcome, status: i32) -> &Value {
    assert_eq!(
        outcome.status, status,
        "{}{:?}",
        outcome.stderr, outcome.events
    );
    &last(outcome)["results"][0]
}

#[test]
fn a_conflict_ends_the_wait_whatever_the_checks_do() {
    let conflicting = |contexts: &[Value]| {
        step(
            "PullChecks",
            &pull(json!({"mergeable": "CONFLICTING"}), contexts),
        )
    };
    let cases: [(&[Value], &[&str]); 5] = [
        (&[], &[]),
        (&[run_node("test", "IN_PROGRESS", None)], &[]),
        (&[run_node("test", "COMPLETED", Some("SUCCESS"))], &[]),
        (&[run_node("test", "IN_PROGRESS", None)], &["--merged"]),
        (&[run_node("test", "IN_PROGRESS", None)], &["--job", "test"]),
    ];
    for (contexts, extra) in cases {
        let outcome = run_with(&[conflicting(contexts)], GITHUB_TARGET, extra, &[]);
        assert_eq!(ended(&outcome, 1)["reason"], "merge_conflict", "{extra:?}");
        assert_eq!(last(&outcome)["reason"], "action_required");
    }
    let failed = [run_node("test", "COMPLETED", Some("FAILURE"))];
    let outcome = run(&[conflicting(&failed)]);
    let result = ended(&outcome, 1);
    assert_eq!(result["reason"], "merge_conflict");
    assert_eq!(result["failed"][0]["name"], "test");
}

#[test]
fn a_conflict_that_appears_during_the_wait_ends_it() {
    let running = [run_node("test", "IN_PROGRESS", None)];
    for extra in [&[][..], &["--merged"][..]] {
        let steps = ["MERGEABLE", "UNKNOWN", "CONFLICTING"]
            .map(|answer| step("PullChecks", &pull(json!({"mergeable": answer}), &running)));
        let outcome = run_with(&steps, GITHUB_TARGET, extra, &[]);
        ended(&outcome, 1);
        assert_eq!(
            reasons(&outcome),
            ["checks_pending", "merge_conflict", "action_required"]
        );
    }
}

#[test]
fn a_conflict_counts_only_for_an_open_pull_request_at_the_awaited_head() {
    let passed = [run_node("test", "COMPLETED", Some("SUCCESS"))];
    let old = json!({"headRefOid": "0ld0ld0", "mergeable": "CONFLICTING"});
    let outcome = run_with(
        &[
            step("PullChecks", &pull(old, &passed)),
            step(
                "PullChecks",
                &pull(json!({"mergeable": "MERGEABLE"}), &passed),
            ),
        ],
        "owner/repo#42@abc123",
        &[],
        &[],
    );
    assert_eq!(ended(&outcome, 0)["reason"], "required_checks_passed");
    for (state, status, reason) in [("MERGED", 0, "merged"), ("CLOSED", 1, "closed")] {
        let fields = json!({"state": state, "mergeable": "CONFLICTING"});
        let outcome = run(&[step("PullChecks", &pull(fields, &passed))]);
        assert_eq!(ended(&outcome, status)["reason"], reason);
    }
}

#[test]
fn a_pass_waits_for_the_host_to_say_whether_the_pull_request_conflicts() {
    let passed = [run_node("test", "COMPLETED", Some("SUCCESS"))];
    let reply = |answer: &str| step("PullChecks", &pull(json!({"mergeable": answer}), &passed));
    for (answer, status, reason) in [
        ("MERGEABLE", 0, "required_checks_passed"),
        ("CONFLICTING", 1, "merge_conflict"),
    ] {
        let outcome = run(&[reply("UNKNOWN"), reply("UNKNOWN"), reply(answer)]);
        ended(&outcome, status);
        assert_eq!(reasons(&outcome)[..2], ["mergeability_pending", reason]);
    }
    let no_grace = [("AGT_ROLLUP_GRACE_SECS", "0")];
    let outcome = run_with(&[reply("UNKNOWN")], GITHUB_TARGET, &[], &no_grace);
    assert_eq!(ended(&outcome, 0)["reason"], "required_checks_passed");
}

#[test]
fn a_failed_poll_does_not_restart_the_time_a_pass_is_held() {
    let passed = [run_node("test", "COMPLETED", Some("SUCCESS"))];
    let unknown = || {
        step(
            "PullChecks",
            &pull(json!({"mergeable": "UNKNOWN"}), &passed),
        )
    };
    let outcome = run_with(
        &[unknown(), bad_gateway(), unknown()],
        GITHUB_TARGET,
        &[
            "--interval",
            "1s",
            "--max-interval",
            "1s",
            "--timeout",
            "20",
        ],
        &[("AGT_ROLLUP_GRACE_SECS", "1")],
    );
    ended(&outcome, 0);
    assert_eq!(
        reasons(&outcome),
        [
            "mergeability_pending",
            "required_checks_passed",
            "checks_complete"
        ]
    );
}

#[test]
fn a_gitlab_conflict_ends_the_wait_once_gitlab_has_checked_for_it() {
    // A poll whose jobs passed reads the MR again before it reports success.
    let poll = |conflicts: bool, merge_status: &str| {
        let reply = merge_request(json!({
            "has_conflicts": conflicts, "merge_status": merge_status,
            "head_pipeline": {"id": 99, "status": "success", "sha": "abc123"},
        }));
        [
            step(&mr_path("merge_requests/7"), &reply),
            step(&jobs_path(), &jobs("success")),
            step(&mr_path("merge_requests/7"), &reply),
        ]
    };
    let steps: Vec<Step> = [poll(false, "checking"), poll(true, "cannot_be_merged")]
        .into_iter()
        .flatten()
        .collect();
    let outcome = gitlab(&steps);
    assert_eq!(ended(&outcome, 1)["reason"], "merge_conflict");
    assert_eq!(outcome.events[0]["reason"], "mergeability_pending");
}

#[test]
fn a_forgejo_conflict_is_two_polls_in_a_row_at_the_same_commits() {
    let passed = [commit_status("ci/build", "success")];
    let read = |mergeable: bool, base: &str| {
        let base = json!({"ref": "main", "sha": base, "repo": {"full_name": "o/r"}});
        forgejo_poll(json!({"mergeable": mergeable, "base": base}), &passed)
    };
    let conflict = forgejo_run(vec![read(false, "b1"), read(false, "b1")], FORGEJO_TARGET);
    ended(&conflict, 1);
    assert_eq!(
        reasons(&conflict),
        ["mergeability_pending", "merge_conflict", "action_required"]
    );
    // The base moved, so the second read may find the check of the new base still running.
    let moved = forgejo_run(
        vec![read(false, "b1"), read(false, "b2"), read(true, "b2")],
        FORGEJO_TARGET,
    );
    assert_eq!(ended(&moved, 0)["reason"], "required_checks_passed");
    // The head moved to the awaited one, so its check may still be running too.
    let old_head = json!({"mergeable": false, "head": {"ref": "feat", "sha": "old1111"}});
    let pushed = forgejo_run(
        vec![
            forgejo_poll(old_head, &passed),
            forgejo_poll(json!({"mergeable": false}), &passed),
            forgejo_poll(json!({"mergeable": true}), &passed),
        ],
        "https://codeberg.org/o/r/pulls/5@abc123",
    );
    assert_eq!(ended(&pushed, 0)["reason"], "required_checks_passed");
    let draft = json!({"draft": true, "mergeable": false});
    let draft = forgejo_run(vec![forgejo_poll(draft, &passed)], FORGEJO_TARGET);
    assert_eq!(ended(&draft, 0)["reason"], "required_checks_passed");
}
