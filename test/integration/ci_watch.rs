//! Tests run `agt ci watch` against a fake gh, glab and tea. Each replays numbered steps from
//! `test/fixtures/fake-steps.sh`. They check the events on stdout and the exit status.

use std::fs;
use std::process::Command;

use serde_json::{Value, json};

use crate::support::steps::{Step, step};
use crate::support::{Env, OutputText};

const FAKE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/test/fixtures/fake-steps.sh");
pub(crate) const GITHUB_TARGET: &str = "owner/repo#42";
const GITLAB_TARGET: &str = "group/sub/project!7";
const GITLAB_PROJECT: &str = "projects/group%2Fsub%2Fproject";
const FORGEJO_TARGET: &str = "https://codeberg.org/o/r/pulls/5";
const FAST: [&str; 6] = [
    "--interval",
    "0.001",
    "--max-interval",
    "0.002",
    "--timeout",
    "2",
];

fn failing(includes: &str, stderr: &str) -> Step {
    Step {
        includes: includes.to_owned(),
        stdout: None,
        stderr: Some(stderr.to_owned()),
        code: 1,
        delay: None,
    }
}

pub(crate) struct Outcome {
    status: i32,
    stderr: String,
    pub(crate) events: Vec<Value>,
}

impl Outcome {
    /// `kind` of each `change` event, in order.
    fn kinds(&self) -> Vec<&str> {
        self.events
            .iter()
            .filter(|event| event["event"] == "change")
            .map(|event| event["kind"].as_str().unwrap())
            .collect()
    }

    /// The first `change` event of `kind`.
    fn change(&self, kind: &str) -> &Value {
        self.events
            .iter()
            .find(|event| event["event"] == "change" && event["kind"] == kind)
            .unwrap_or_else(|| panic!("no {kind} event in {:?}", self.events))
    }

    fn last(&self) -> &Value {
        self.events.last().unwrap()
    }
}

pub(crate) fn watch(steps: &[Step], target: &str, extra: &[&str], env: &[(&str, &str)]) -> Outcome {
    let scenario = Env::new();
    let dir = scenario.path("steps");
    fs::create_dir_all(&dir).unwrap();
    for (index, step) in steps.iter().enumerate() {
        let put =
            |ext: &str, text: &str| fs::write(dir.join(format!("{index}.{ext}")), text).unwrap();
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
    let mut command: Command = scenario.bin(&scenario.repo);
    command
        .args(["ci", "watch", target])
        .env("AGT_GH_BIN", FAKE)
        .env("AGT_GLAB_BIN", FAKE)
        .env("AGT_TEA_BIN", FAKE)
        .env("FAKE_STEPS_DIR", &dir)
        .env("GITLAB_HOST", "gitlab.example.test");
    if !extra.contains(&"--timeout") {
        command.args(FAST);
    }
    command.args(extra);
    for (key, value) in env {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    Outcome {
        status: output.status.code().unwrap(),
        stderr: output.stderr_text(),
        events: String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect(),
    }
}

/// `defaults` with each field of `fields` set over it.
fn overlay(mut defaults: Value, fields: &Value) -> Value {
    for (key, value) in fields.as_object().unwrap() {
        defaults[key] = value.clone();
    }
    defaults
}

// ---- GitHub ----

fn connection(nodes: &[Value]) -> Value {
    json!({"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": nodes})
}

/// The PullChecks reply: the PR fields over an open, clean PR, and the rollup `contexts`.
fn github_pull(fields: &Value, contexts: &[Value]) -> String {
    let pull = overlay(
        json!({
            "number": 42, "url": "https://github.com/owner/repo/pull/42", "title": "Old",
            "body": "old", "isDraft": false, "mergeable": "MERGEABLE", "updatedAt": "2026-10-01T00:00:00Z",
            "baseRefName": "main", "baseRefOid": "b1", "state": "OPEN", "mergedAt": null,
            "closed": false, "headRefOid": "abc123", "labels": {"nodes": []},
            "reviewRequests": {"nodes": []},
            "commits": {"nodes": [{"commit": {"statusCheckRollup": {"contexts": connection(contexts)}}}]},
        }),
        fields,
    );
    json!({"data": {"repository": {"pullRequest": pull}}}).to_string()
}

fn check_run(status: &str, conclusion: Option<&str>) -> Value {
    json!({
        "__typename": "CheckRun", "name": "test", "status": status, "conclusion": conclusion,
        "title": "", "detailsUrl": "https://github.com/owner/repo/actions/runs/1",
        "isRequired": true,
        "checkSuite": {"workflowRun": {"event": "pull_request", "workflow": {"name": "CI"}}},
    })
}

fn pending() -> Vec<Value> {
    vec![check_run("IN_PROGRESS", None)]
}

fn github_comment(id: u64, body: &str) -> Value {
    json!({
        "databaseId": id, "url": format!("https://github.com/owner/repo/pull/42#c{id}"),
        "body": body, "createdAt": "2026-10-01T00:00:00Z", "author": {"login": "ann"},
    })
}

fn github_review(id: u64, state: &str) -> Value {
    json!({
        "databaseId": id, "url": format!("https://github.com/owner/repo/pull/42#r{id}"),
        "body": "", "state": state, "submittedAt": "2026-10-01T00:00:00Z",
        "author": {"login": "bob"},
    })
}

fn review_thread(comment: &Value) -> Value {
    json!({
        "id": "T1", "isResolved": false, "isOutdated": false, "path": "a.rs", "line": 3,
        "diffSide": "RIGHT", "subjectType": "LINE", "comments": connection(std::slice::from_ref(comment)),
    })
}

/// What a poll finds of the conversation.
#[derive(Default)]
struct Talk {
    threads: Vec<Value>,
    reviews: Vec<Value>,
    comments: Vec<Value>,
}

fn pull_reply(field: &str, nodes: &[Value]) -> String {
    let mut pull = json!({
        "number": 42, "url": "https://github.com/owner/repo/pull/42", "state": "OPEN",
        "headRefName": "topic", "headRefOid": "abc123",
    });
    pull[field] = connection(nodes);
    json!({"data": {"repository": {"pullRequest": pull}}}).to_string()
}

/// One poll: the PullChecks read, then the three reads of the conversation.
fn github_poll(fields: &Value, contexts: &[Value], talk: &Talk) -> Vec<Step> {
    vec![
        step("PullChecks", &github_pull(fields, contexts)),
        step(
            "reviewThreads(first:50",
            &pull_reply("reviewThreads", &talk.threads),
        ),
        step("PullReviews", &pull_reply("reviews", &talk.reviews)),
        step("PullComments", &pull_reply("comments", &talk.comments)),
    ]
}

/// The first poll of the kinds test: an open draft with one label, no reviewer and a running check.
pub(crate) fn github_before() -> Vec<Step> {
    github_poll(
        &json!({"isDraft": true, "labels": {"nodes": [{"name": "bug"}]}}),
        &pending(),
        &Talk::default(),
    )
}

/// The second poll: every field the first has changed, and the PR merged.
pub(crate) fn github_after() -> Vec<Step> {
    let fields = json!({
        "title": "New", "body": "new", "isDraft": false, "mergeable": "CONFLICTING",
        "baseRefName": "release", "baseRefOid": "b2", "headRefOid": "def456",
        "state": "MERGED", "mergedAt": "2026-10-02T00:00:00Z", "closed": true,
        "labels": {"nodes": [{"name": "bug"}, {"name": "ui"}]},
        "reviewRequests": {"nodes": [{"requestedReviewer": {"resourcePath": "/ann"}}]},
    });
    let talk = Talk {
        threads: vec![review_thread(&github_comment(501, "inline"))],
        reviews: vec![github_review(701, "APPROVED")],
        comments: vec![github_comment(601, "general")],
    };
    let mut steps = github_poll(&fields, &pending(), &talk);
    steps.push(step("ForcePushes", &force_pushes(&[("abc123", "def456")])));
    steps
}

/// The reply to the read of a PR's force-push events: `(before, after)` of each.
fn force_pushes(events: &[(&str, &str)]) -> String {
    let nodes: Vec<Value> = events
        .iter()
        .map(|(before, after)| {
            json!({"beforeCommit": {"oid": before}, "afterCommit": {"oid": after}})
        })
        .collect();
    json!({"data": {"repository": {"pullRequest": {"timelineItems": {"nodes": nodes}}}}})
        .to_string()
}

fn all_kinds() -> Vec<&'static str> {
    vec![
        "comment",
        "comment",
        "review",
        "checks",
        "push",
        "base",
        "state",
        "state",
        "conflict",
        "title",
        "body",
        "labels",
        "reviewers",
    ]
}

/// The `change` of each `state` event, in order.
fn state_changes(outcome: &Outcome) -> Vec<&str> {
    outcome
        .events
        .iter()
        .filter(|event| event["kind"] == "state")
        .map(|event| event["change"].as_str().unwrap())
        .collect()
}

fn assert_github_conversation(outcome: &Outcome) {
    let comments: Vec<&Value> = outcome
        .events
        .iter()
        .filter(|event| event["kind"] == "comment")
        .collect();
    assert_eq!(comments[0]["thread"], "review_thread");
    assert_eq!(comments[0]["path"], "a.rs");
    assert_eq!(comments[1]["thread"], "general");
    assert_eq!(comments[1]["body"], "general");
    assert_eq!(comments[1]["author"], "ann");
    assert_eq!(comments[1]["edited"], false);
    let review = outcome.change("review");
    assert_eq!(review["author"], "bob");
    assert_eq!(review["state"], "APPROVED");
    assert_eq!(review["body"], "");
}

fn assert_github_pull_fields(outcome: &Outcome) {
    assert_eq!(outcome.change("checks")["reason"], "merged");
    assert_eq!(outcome.change("push")["from"], "abc123");
    assert_eq!(outcome.change("push")["to"], "def456");
    assert_eq!(
        outcome.change("base")["from"],
        json!({"branch": "main", "sha": "b1"})
    );
    assert_eq!(
        outcome.change("base")["to"],
        json!({"branch": "release", "sha": "b2"})
    );
    assert_eq!(state_changes(outcome), ["merged", "ready"]);
    assert_eq!(outcome.change("conflict")["conflicting"], true);
    assert_eq!(outcome.change("title")["to"], "New");
    assert_eq!(outcome.change("body")["from"], "old");
    assert_eq!(outcome.change("labels")["added"], json!(["ui"]));
    assert_eq!(outcome.change("labels")["removed"], json!([]));
    assert_eq!(outcome.change("reviewers")["added"], json!(["ann"]));
}

#[test]
fn long_bodies_are_cut_to_a_summary_unless_full() {
    let long = format!("first line\n{}", "x".repeat(300));
    let before: Vec<Step> = github_poll(&json!({}), &pending(), &Talk::default());
    let talk = Talk {
        comments: vec![github_comment(601, &long)],
        ..Talk::default()
    };
    let after = github_poll(
        &json!({
            "body": long, "state": "MERGED", "mergedAt": "2026-10-02T00:00:00Z", "closed": true,
        }),
        &pending(),
        &talk,
    );
    let steps: Vec<Step> = before.into_iter().chain(after).collect();
    let events = |extra: &[&str]| {
        let outcome = watch(&steps, GITHUB_TARGET, extra, &[]);
        assert_eq!(outcome.status, 0, "{}", outcome.stderr);
        outcome
    };

    let short = events(&[]);
    let body = short.change("body");
    assert_eq!(body["to"], "first line");
    assert_eq!(body["to_chars"], long.chars().count());
    assert_eq!(body["from"], "old", "a text that is already short stays");
    assert_eq!(body["trimmed"], true);
    let comment = short.change("comment");
    assert_eq!(comment["body"], "first line");
    assert_eq!(comment["body_chars"], long.chars().count());
    assert_eq!(comment["trimmed"], true);

    let full = events(&["--full"]);
    assert_eq!(full.change("body")["to"], long);
    assert_eq!(full.change("comment")["body"], long);
    assert!(full.change("comment").get("trimmed").is_none());
}

#[test]
fn github_reports_every_kind_within_one_poll() {
    let steps: Vec<Step> = github_before().into_iter().chain(github_after()).collect();
    let outcome = watch(&steps, GITHUB_TARGET, &[], &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.kinds(), all_kinds());
    let initial = &outcome.events[0];
    assert_eq!(initial["event"], "initial");
    assert_eq!(initial["target"], "owner/repo#42");
    assert_eq!(initial["state"], "open");
    assert_eq!(initial["draft"], true);
    assert_eq!(initial["conflicting"], false);
    assert_eq!(initial["comments"], 0);
    assert_github_conversation(&outcome);
    assert_github_pull_fields(&outcome);
    let last = outcome.last();
    assert_eq!(last["event"], "final");
    assert_eq!(last["reason"], "matched");
    assert_eq!(last["results"][0]["state"], "merged");
    assert_eq!(last["results"][0]["head"], "def456");
}

#[test]
fn a_comment_of_a_review_that_is_not_submitted_is_a_draft_and_is_not_reported() {
    let draft = overlay(
        github_comment(501, "draft"),
        &json!({"pullRequestReview": {"databaseId": 999}}),
    );
    let sent = overlay(
        github_comment(502, "sent"),
        &json!({"pullRequestReview": {"databaseId": 701}}),
    );
    let talk = Talk {
        threads: vec![review_thread(&draft), review_thread(&sent)],
        reviews: vec![github_review(701, "COMMENTED")],
        comments: vec![],
    };
    let steps: Vec<Step> = github_poll(&json!({}), &pending(), &Talk::default())
        .into_iter()
        .chain(github_poll(&json!({}), &pending(), &talk))
        .collect();
    let outcome = watch(
        &steps,
        GITHUB_TARGET,
        &["--on", "comment", "--until", "comment"],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.kinds(), ["comment"]);
    assert_eq!(outcome.change("comment")["body"], "sent");
}

#[test]
fn on_prints_only_the_chosen_kinds_and_skips_the_conversation_reads() {
    // The fake fails any call a step does not name, so a conversation read would be an error.
    let steps = vec![
        step("PullChecks", &github_pull(&json!({}), &pending())),
        step(
            "PullChecks",
            &github_pull(
                &json!({"title": "New", "headRefOid": "def456", "state": "MERGED", "mergedAt": "x", "closed": true}),
                &pending(),
            ),
        ),
        step("ForcePushes", &force_pushes(&[])),
    ];
    let outcome = watch(&steps, GITHUB_TARGET, &["--on", "push,title"], &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.kinds(), ["push", "title"]);
    assert_eq!(outcome.change("push")["forced"], false);
    assert_eq!(outcome.events[0]["event"], "initial");
    assert!(outcome.events[0].get("comments").is_none());
}

#[test]
fn on_can_be_repeated_and_each_event_keeps_its_target() {
    let steps = vec![
        step("PullChecks", &github_pull(&json!({}), &pending())),
        step(
            "PullChecks",
            &github_pull(
                &json!({"title": "New", "state": "MERGED", "mergedAt": "x", "closed": true}),
                &pending(),
            ),
        ),
    ];
    let outcome = watch(
        &steps,
        GITHUB_TARGET,
        &["--on", "title", "--on", "state"],
        &[],
    );
    assert_eq!(outcome.kinds(), ["state", "title"]);
    assert_eq!(outcome.change("title")["target"], "owner/repo#42");
}

#[test]
fn until_a_kind_ends_at_its_first_event_whatever_on_prints() {
    let before = Talk::default();
    let after = Talk {
        comments: vec![github_comment(601, "hello")],
        ..Talk::default()
    };
    let steps: Vec<Step> = github_poll(&json!({}), &pending(), &before)
        .into_iter()
        .chain(github_poll(&json!({}), &pending(), &after))
        .collect();
    let outcome = watch(
        &steps,
        GITHUB_TARGET,
        &["--until", "comment", "--on", "title"],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.kinds(), Vec::<&str>::new());
    assert_eq!(outcome.last()["reason"], "matched");
    assert_eq!(outcome.last()["results"][0]["state"], "open");
}

#[test]
fn an_edited_comment_is_a_comment_event_marked_edited() {
    let talk = |body: &str| Talk {
        comments: vec![github_comment(601, body)],
        ..Talk::default()
    };
    let steps: Vec<Step> = github_poll(&json!({}), &pending(), &talk("one"))
        .into_iter()
        .chain(github_poll(&json!({}), &pending(), &talk("two")))
        .collect();
    let outcome = watch(&steps, GITHUB_TARGET, &["--until", "comment"], &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.kinds(), ["comment"]);
    assert_eq!(outcome.change("comment")["edited"], true);
    assert_eq!(outcome.change("comment")["body"], "two");
}

#[test]
fn until_checks_done_ends_when_the_checks_fail_too() {
    let steps = vec![
        step("PullChecks", &github_pull(&json!({}), &pending())),
        step(
            "PullChecks",
            &github_pull(&json!({}), &[check_run("COMPLETED", Some("FAILURE"))]),
        ),
    ];
    let outcome = watch(
        &steps,
        GITHUB_TARGET,
        &["--until", "checks_done", "--on", "checks"],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.kinds(), ["checks"]);
    assert_eq!(outcome.change("checks")["reason"], "check_failed");
    assert_eq!(outcome.last()["reason"], "matched");
    assert_eq!(
        outcome.last()["results"][0]["checks"]["reason"],
        "check_failed"
    );
}

#[test]
fn until_checks_done_is_met_by_the_first_read_when_they_already_finished() {
    let steps = vec![step(
        "PullChecks",
        &github_pull(&json!({}), &[check_run("COMPLETED", Some("SUCCESS"))]),
    )];
    // The checks passed, so GitHub's required contexts are read before the state is final.
    let steps: Vec<Step> = steps
        .into_iter()
        .chain([
            step("rules/branches/main", "[]"),
            step("repos/owner/repo/branches/main", r#"{"protection":{}}"#),
        ])
        .collect();
    let outcome = watch(
        &steps,
        GITHUB_TARGET,
        &["--until", "checks_done", "--on", "checks"],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["event"], "initial");
    assert_eq!(outcome.last()["reason"], "matched");
}

const NO_GRACE: [(&str, &str); 1] = [("AGT_ROLLUP_GRACE_SECS", "0")];

/// The reads of a PR with no check: with no grace left it is `no_required_checks`, after the
/// base's required contexts.
fn no_checks_poll(head: &str) -> Vec<Step> {
    vec![
        step(
            "PullChecks",
            &github_pull(&json!({"headRefOid": head}), &[]),
        ),
        step("rules/branches/main", "[]"),
        step("repos/owner/repo/branches/main", r#"{"protection":{}}"#),
    ]
}

#[test]
fn until_checks_done_does_not_take_one_read_without_checks_as_done() {
    // Just after a push the host has started no check: the next poll finds one that fails.
    let steps: Vec<Step> = no_checks_poll("abc123")
        .into_iter()
        .chain([step(
            "PullChecks",
            &github_pull(&json!({}), &[check_run("COMPLETED", Some("FAILURE"))]),
        )])
        .collect();
    let outcome = watch(
        &steps,
        GITHUB_TARGET,
        &["--until", "checks_done", "--on", "checks"],
        &NO_GRACE,
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.events[0]["checks"]["reason"], "no_required_checks",
        "{:?}",
        outcome.events
    );
    assert_eq!(
        outcome.last()["results"][0]["checks"]["reason"],
        "check_failed"
    );
}

#[test]
fn until_checks_done_takes_no_checks_on_two_polls_of_one_head_as_done() {
    let steps: Vec<Step> = no_checks_poll("abc123")
        .into_iter()
        .chain(no_checks_poll("abc123"))
        .collect();
    let outcome = watch(
        &steps,
        GITHUB_TARGET,
        &["--until", "checks_done", "--on", "checks"],
        &NO_GRACE,
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.last()["reason"], "matched");
    assert_eq!(
        outcome.last()["results"][0]["checks"]["reason"],
        "no_required_checks"
    );
}

#[test]
fn until_checks_done_waits_on_when_no_checks_follow_a_new_head() {
    let steps: Vec<Step> = no_checks_poll("abc123")
        .into_iter()
        .chain(no_checks_poll("def456"))
        .chain([step("ForcePushes", &force_pushes(&[]))])
        .chain([step(
            "PullChecks",
            &github_pull(
                &json!({"headRefOid": "def456"}),
                &[check_run("COMPLETED", Some("FAILURE"))],
            ),
        )])
        .collect();
    let outcome = watch(
        &steps,
        GITHUB_TARGET,
        &["--until", "checks_done", "--on", "checks"],
        &NO_GRACE,
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.last()["results"][0]["checks"]["reason"],
        "check_failed"
    );
}

#[test]
fn a_pull_request_closed_before_until_is_met_exits_1() {
    let steps = vec![
        step("PullChecks", &github_pull(&json!({}), &pending())),
        step(
            "PullChecks",
            &github_pull(&json!({"state": "CLOSED", "closed": true}), &pending()),
        ),
    ];
    let outcome = watch(&steps, GITHUB_TARGET, &["--on", "checks,state"], &[]);
    assert_eq!(outcome.status, 1, "{}", outcome.stderr);
    assert_eq!(outcome.kinds(), ["checks", "state"]);
    assert_eq!(outcome.change("state")["change"], "closed");
    assert_eq!(outcome.last()["reason"], "closed");
}

#[test]
fn until_closed_is_met_by_a_close() {
    let steps = vec![
        step("PullChecks", &github_pull(&json!({}), &pending())),
        step(
            "PullChecks",
            &github_pull(&json!({"state": "CLOSED", "closed": true}), &pending()),
        ),
    ];
    let outcome = watch(
        &steps,
        GITHUB_TARGET,
        &["--until", "closed", "--on", "state"],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.last()["reason"], "matched");
    assert_eq!(outcome.last()["results"][0]["state"], "closed");
}

#[test]
fn a_value_the_host_cannot_report_is_null_and_never_an_event() {
    let unknown = json!({"mergeable": "UNKNOWN"});
    let steps = vec![
        step("PullChecks", &github_pull(&unknown, &pending())),
        step("PullChecks", &github_pull(&json!({}), &pending())),
        step("PullChecks", &github_pull(&unknown, &pending())),
        step(
            "PullChecks",
            &github_pull(
                &json!({"mergeable": "UNKNOWN", "state": "MERGED", "mergedAt": "x", "closed": true}),
                &pending(),
            ),
        ),
    ];
    let outcome = watch(&steps, GITHUB_TARGET, &["--on", "conflict,state"], &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert!(outcome.events[0]["conflicting"].is_null());
    assert_eq!(outcome.kinds(), ["state"]);
}

#[test]
fn a_conflict_that_appears_after_an_unknown_read_is_an_event() {
    let steps = vec![
        step(
            "PullChecks",
            &github_pull(&json!({"mergeable": "UNKNOWN"}), &pending()),
        ),
        step(
            "PullChecks",
            &github_pull(&json!({"mergeable": "CONFLICTING"}), &pending()),
        ),
        step(
            "PullChecks",
            &github_pull(
                &json!({"mergeable": "MERGEABLE", "state": "MERGED", "mergedAt": "x", "closed": true}),
                &pending(),
            ),
        ),
    ];
    let outcome = watch(&steps, GITHUB_TARGET, &["--on", "conflict"], &[]);
    assert_eq!(outcome.kinds(), ["conflict", "conflict"]);
    let flags: Vec<&Value> = outcome
        .events
        .iter()
        .filter(|event| event["kind"] == "conflict")
        .map(|event| &event["conflicting"])
        .collect();
    assert_eq!(flags, [&json!(true), &json!(false)]);
}

#[test]
fn a_conflict_that_reads_unknown_for_a_poll_is_not_reported_again() {
    let merged =
        json!({"mergeable": "CONFLICTING", "state": "MERGED", "mergedAt": "x", "closed": true});
    let steps = vec![
        step(
            "PullChecks",
            &github_pull(&json!({"mergeable": "MERGEABLE"}), &pending()),
        ),
        step(
            "PullChecks",
            &github_pull(&json!({"mergeable": "CONFLICTING"}), &pending()),
        ),
        step(
            "PullChecks",
            &github_pull(&json!({"mergeable": "UNKNOWN"}), &pending()),
        ),
        step(
            "PullChecks",
            &github_pull(&json!({"mergeable": "CONFLICTING"}), &pending()),
        ),
        step("PullChecks", &github_pull(&merged, &pending())),
    ];
    let outcome = watch(&steps, GITHUB_TARGET, &["--on", "conflict"], &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.kinds(), ["conflict"]);
}

#[test]
fn a_review_that_disappears_is_reported_as_removed() {
    let talk = |reviews: Vec<Value>| Talk {
        reviews,
        ..Talk::default()
    };
    let steps: Vec<Step> = github_poll(
        &json!({}),
        &pending(),
        &talk(vec![github_review(701, "APPROVED")]),
    )
    .into_iter()
    .chain(github_poll(&json!({}), &pending(), &talk(vec![])))
    .collect();
    let outcome = watch(&steps, GITHUB_TARGET, &["--until", "review"], &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.change("review")["state"], "removed");
    assert_eq!(outcome.change("review")["id"], "701");
}

#[test]
fn a_failed_read_is_a_query_error() {
    let outcome = watch(
        &[failing("PullChecks", "HTTP 403: Forbidden")],
        GITHUB_TARGET,
        &[],
        &[],
    );
    assert_eq!(outcome.status, 6, "{}", outcome.stderr);
    assert_eq!(outcome.last()["reason"], "query_error");
    assert!(outcome.last()["results"][0]["detail"].is_string());
}

#[test]
fn a_failed_conversation_read_is_a_query_error_after_the_retries() {
    let mut steps = vec![step("PullChecks", &github_pull(&json!({}), &pending()))];
    steps.push(failing("reviewThreads(first:50", "HTTP 502: Bad Gateway"));
    let outcome = watch(&steps, GITHUB_TARGET, &[], &[]);
    assert_eq!(outcome.status, 6, "{}", outcome.stderr);
    assert_eq!(outcome.last()["reason"], "query_error");
}

#[test]
fn a_refused_conversation_read_is_not_retried() {
    let steps = vec![
        step("PullChecks", &github_pull(&json!({}), &pending())),
        failing("reviewThreads(first:50", "HTTP 403: Forbidden"),
    ];
    let outcome = watch(&steps, GITHUB_TARGET, &[], &[]);
    assert_eq!(outcome.status, 6, "{}", outcome.stderr);
    let detail = outcome.last()["results"][0]["detail"]
        .as_str()
        .unwrap_or_default();
    assert!(detail.contains("403"), "{detail}");
}

#[test]
fn until_checks_done_waits_for_a_running_check_after_another_failed() {
    let other = |status: &str, conclusion: Option<&str>| {
        overlay(check_run(status, conclusion), &json!({"name": "lint"}))
    };
    let steps = vec![
        step(
            "PullChecks",
            &github_pull(
                &json!({}),
                &[
                    check_run("COMPLETED", Some("FAILURE")),
                    other("IN_PROGRESS", None),
                ],
            ),
        ),
        step(
            "PullChecks",
            &github_pull(
                &json!({}),
                &[
                    check_run("COMPLETED", Some("FAILURE")),
                    other("COMPLETED", Some("SUCCESS")),
                ],
            ),
        ),
    ];
    let outcome = watch(
        &steps,
        GITHUB_TARGET,
        &["--until", "checks_done", "--on", "checks"],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.kinds(), ["checks"]);
    assert_eq!(outcome.last()["reason"], "matched");
}

#[test]
fn until_checks_done_ends_when_a_required_check_never_reports() {
    let rules = json!([
        {"type": "pull_request", "parameters": {}},
        {"type": "required_status_checks", "ruleset_id": 1,
         "parameters": {"required_status_checks": [{"context": "test"}, {"context": "gate"}]}},
    ])
    .to_string();
    let branch =
        json!({"name": "main", "protected": false, "protection": {"enabled": false}}).to_string();
    let poll = |checks: &[Value]| {
        vec![
            step("PullChecks", &github_pull(&json!({}), checks)),
            step("rules/branches/main", &rules),
            step("repos/owner/repo/branches/main", &branch),
        ]
    };
    let passed = [check_run("COMPLETED", Some("SUCCESS"))];
    let steps: Vec<Step> = poll(&passed).into_iter().chain(poll(&passed)).collect();
    let outcome = watch(
        &steps,
        GITHUB_TARGET,
        &["--until", "checks_done", "--on", "checks"],
        &NO_GRACE,
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.last()["reason"], "matched");
}

#[test]
fn a_new_head_does_not_inherit_the_idle_clock_of_the_old_one() {
    let rules = json!([
        {"type": "pull_request", "parameters": {}},
        {"type": "required_status_checks", "ruleset_id": 1,
         "parameters": {"required_status_checks": [{"context": "test"}, {"context": "gate"}]}},
    ])
    .to_string();
    let branch =
        json!({"name": "main", "protected": false, "protection": {"enabled": false}}).to_string();
    let poll = |head: &str, checks: &[Value]| {
        vec![
            step(
                "PullChecks",
                &github_pull(&json!({"headRefOid": head}), checks),
            ),
            step("rules/branches/main", &rules),
            step("repos/owner/repo/branches/main", &branch),
        ]
    };
    let passed = check_run("COMPLETED", Some("SUCCESS"));
    let gate = overlay(
        check_run("COMPLETED", Some("SUCCESS")),
        &json!({"name": "gate"}),
    );
    let mut late = poll("def456", std::slice::from_ref(&passed));
    late[0].delay = Some(1.5);
    let mut steps = poll("abc123", std::slice::from_ref(&passed));
    steps.extend(late);
    steps.extend(poll("def456", std::slice::from_ref(&passed)));
    steps.push(step("ForcePushes", &force_pushes(&[])));
    steps.extend(poll("def456", &[passed, gate]));
    let outcome = watch(
        &steps,
        GITHUB_TARGET,
        &[
            "--until",
            "checks_done",
            "--on",
            "checks",
            "--interval",
            "0.001",
            "--max-interval",
            "0.002",
            "--timeout",
            "60",
        ],
        &[("AGT_ROLLUP_GRACE_SECS", "1")],
    );
    assert_eq!(outcome.status, 0, "{} {:?}", outcome.stderr, outcome.events);
    assert_eq!(
        outcome.last()["results"][0]["checks"]["reason"],
        "required_checks_passed"
    );
}

#[test]
fn the_timeout_ends_the_watch_with_status_3() {
    let mut slow = step("PullChecks", &github_pull(&json!({}), &pending()));
    slow.delay = Some(2.0);
    let outcome = watch(
        &[slow],
        GITHUB_TARGET,
        &["--timeout", "0.3", "--on", "title"],
        &[],
    );
    assert_eq!(outcome.status, 3, "{}", outcome.stderr);
    assert_eq!(outcome.last()["reason"], "deadline_exceeded");
}

#[test]
fn a_target_that_is_not_a_pull_request_is_a_usage_error() {
    for target in [
        "owner/repo@abc1234",
        "owner/repo#42@abc1234",
        "owner/repo/actions/runs/9",
    ] {
        let outcome = watch(&[], target, &[], &[]);
        assert_eq!(outcome.status, 2, "{target}: {}", outcome.stderr);
        assert!(outcome.events.is_empty(), "{target}");
    }
}

#[test]
fn a_forgejo_conflict_is_an_event_at_the_second_poll_that_says_so() {
    let polls = [true, false, false].map(|mergeable| {
        let fields = json!({"title": "Ready", "mergeable": mergeable});
        forgejo_poll(&fields, "pending", &ForgejoTalk::default())
    });
    let steps: Vec<Step> = std::iter::once(step("logins list", FORGEJO_LOGIN))
        .chain(polls.into_iter().flat_map(|poll| poll.into_iter().take(2)))
        .collect();
    let only_conflicts = ["--on", "conflict", "--until", "conflict"];
    let outcome = watch(&steps, FORGEJO_TARGET, &only_conflicts, &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["conflicting"], false);
    assert_eq!(outcome.kinds(), ["conflict"]);
    assert_eq!(outcome.change("conflict")["conflicting"], true);
}

#[test]
fn an_unknown_kind_is_a_usage_error() {
    for args in [
        ["--on", "bogus"],
        ["--until", "bogus"],
        ["--until", "checks_complete"],
    ] {
        let outcome = watch(&[], GITHUB_TARGET, &args, &[]);
        assert_eq!(outcome.status, 2, "{args:?}: {}", outcome.stderr);
        assert!(
            outcome.stderr.contains("expected"),
            "{args:?}: {}",
            outcome.stderr
        );
    }
}

// ---- GitLab ----

fn mr_path(suffix: &str) -> String {
    format!("{GITLAB_PROJECT}/{suffix}")
}

fn merge_request(fields: &Value) -> String {
    overlay(
        json!({
            "iid": 7, "title": "Old", "description": "old", "draft": true,
            "web_url": "https://gitlab.example.test/group/sub/project/-/merge_requests/7",
            "state": "opened", "sha": "abc123", "target_branch": "main",
            "diff_refs": {"base_sha": "b1"}, "has_conflicts": false, "labels": ["bug"],
            "reviewers": [], "updated_at": "2026-10-01T00:00:00Z",
            "detailed_merge_status": "ci_still_running",
            "head_pipeline": {"id": 99, "status": "running", "web_url": "https://gitlab.example.test/p/99"},
        }),
        fields,
    )
    .to_string()
}

fn gitlab_note(id: u64, body: &str) -> Value {
    json!({
        "id": id, "body": body, "created_at": "2026-10-01T00:00:00Z",
        "author": {"username": "ann"}, "system": false,
    })
}

/// A poll: the MR, the jobs of its pipeline while it runs, then the conversation.
fn gitlab_poll(fields: &Value, running: bool, discussions: &Value, approvals: &Value) -> Vec<Step> {
    let mr = mr_path("merge_requests/7");
    let mut steps = vec![step(&format!("-X GET {mr}"), &merge_request(fields))];
    if running {
        steps.push(step(
            &format!("-X GET --paginate {}", mr_path("pipelines/99/jobs?per_page=100")),
            r#"[{"name": "test", "status": "running", "stage": "test", "web_url": "https://gitlab.example.test/j/1", "allow_failure": false}]"#,
        ));
    }
    steps.push(step(&format!("-X GET {mr}"), &merge_request(fields)));
    steps.push(step(
        &format!(
            "-X GET --paginate {}",
            mr_path("merge_requests/7/discussions?per_page=100")
        ),
        &discussions.to_string(),
    ));
    steps.push(step(
        &format!("-X GET {}", mr_path("merge_requests/7/approvals")),
        &approvals.to_string(),
    ));
    steps
}

#[test]
fn gitlab_reports_every_kind_within_one_poll() {
    let none = json!([]);
    let after = json!({
        "title": "New", "description": "new", "draft": false, "has_conflicts": true,
        "sha": "def456", "target_branch": "release", "diff_refs": {"base_sha": "b2"},
        "state": "merged", "merged_at": "2026-10-02T00:00:00Z",
        "labels": ["bug", "ui"], "reviewers": [{"username": "ann"}],
    });
    let discussions = json!([
        {"id": "d1", "individual_note": true, "notes": [gitlab_note(11, "general")]},
        {"id": "d2", "individual_note": false, "notes": [{
            "id": 12, "body": "inline", "created_at": "2026-10-01T00:00:00Z",
            "author": {"username": "ann"}, "system": false, "resolvable": true,
            "position": {"new_path": "a.rs", "new_line": 3, "head_sha": "def456"},
        }]},
        {"id": "d3", "individual_note": true, "notes": [
            {"id": 13, "body": "added 1 commit", "created_at": "2026-10-01T00:00:00Z",
             "author": {"username": "ann"}, "system": true}
        ]},
    ]);
    let steps: Vec<Step> = gitlab_poll(&json!({}), true, &none, &json!({"approved_by": []}))
        .into_iter()
        .chain(gitlab_poll(
            &after,
            false,
            &discussions,
            &json!({"approved_by": [{"user": {"username": "bob"}}]}),
        ))
        .chain([step("repository/merge_base", r#"{"id": "b0"}"#)])
        .collect();
    let outcome = watch(&steps, GITLAB_TARGET, &[], &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    let mut kinds = outcome.kinds();
    kinds.sort_unstable();
    let mut expected = all_kinds();
    expected.sort_unstable();
    assert_eq!(kinds, expected);
    let threads: Vec<&str> = outcome
        .events
        .iter()
        .filter(|event| event["kind"] == "comment")
        .map(|event| event["thread"].as_str().unwrap())
        .collect();
    assert_eq!(threads, ["general", "discussion"]);
    assert_eq!(outcome.change("review")["state"], "APPROVED");
    assert_eq!(outcome.change("review")["author"], "bob");
    assert_eq!(outcome.change("push")["to"], "def456");
    assert_eq!(
        outcome.change("base")["to"],
        json!({"branch": "release", "sha": "b2"})
    );
    assert_eq!(outcome.change("conflict")["conflicting"], true);
    assert_eq!(outcome.change("reviewers")["added"], json!(["ann"]));
    assert_eq!(outcome.last()["reason"], "matched");
}

#[test]
fn gitlab_note_that_becomes_a_discussion_with_a_reply_is_not_a_new_comment() {
    let approvals = json!({"approved_by": []});
    let alone = json!([{"id": "d1", "individual_note": true, "notes": [gitlab_note(11, "hi")]}]);
    let replied = json!([{"id": "d1", "individual_note": false,
        "notes": [gitlab_note(11, "hi"), gitlab_note(12, "reply")]}]);
    let steps: Vec<Step> = gitlab_poll(&json!({}), false, &alone, &approvals)
        .into_iter()
        .chain(gitlab_poll(&json!({}), false, &replied, &approvals))
        .collect();
    let outcome = watch(
        &steps,
        GITLAB_TARGET,
        &["--on", "comment", "--until", "comment"],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.kinds(), ["comment"]);
    assert_eq!(outcome.change("comment")["id"], "12");
}

#[test]
fn gitlab_merge_status_alone_is_not_a_change_of_the_checks() {
    let none = json!([]);
    let approvals = json!({"approved_by": []});
    let merged = json!({"state": "merged", "merged_at": "2026-10-02T00:00:00Z"});
    let steps: Vec<Step> = gitlab_poll(&json!({}), true, &none, &approvals)
        .into_iter()
        .chain(gitlab_poll(
            &json!({"detailed_merge_status": "mergeable"}),
            true,
            &none,
            &approvals,
        ))
        .chain(gitlab_poll(&merged, false, &none, &approvals))
        .collect();
    let outcome = watch(&steps, GITLAB_TARGET, &[], &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    let checks = outcome
        .kinds()
        .iter()
        .filter(|kind| **kind == "checks")
        .count();
    assert_eq!(checks, 1, "{:?}", outcome.kinds());
}

#[test]
fn gitlab_reads_no_jobs_when_no_chosen_kind_needs_the_checks() {
    // The steps hold no read of the jobs: a watch of comments does not make one, as GitLab can
    // refuse it to a user who sees the MR.
    let first = json!([]);
    let second = json!([{"id": "d1", "individual_note": true, "notes": [gitlab_note(11, "hi")]}]);
    let approvals = json!({"approved_by": []});
    let steps: Vec<Step> = gitlab_poll(&json!({}), false, &first, &approvals)
        .into_iter()
        .chain(gitlab_poll(&json!({}), false, &second, &approvals))
        .collect();
    let outcome = watch(
        &steps,
        GITLAB_TARGET,
        &["--on", "comment", "--until", "comment"],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.kinds(), ["comment"]);
}

#[test]
fn gitlab_without_a_readable_approvals_route_has_no_reviews() {
    let steps = vec![
        step(
            &format!("-X GET {}", mr_path("merge_requests/7")),
            &merge_request(&json!({})),
        ),
        step(
            &format!(
                "-X GET --paginate {}",
                mr_path("pipelines/99/jobs?per_page=100")
            ),
            "[]",
        ),
        step(
            &format!("-X GET {}", mr_path("merge_requests/7")),
            &merge_request(&json!({})),
        ),
        step(
            &format!(
                "--paginate {}",
                mr_path("merge_requests/7/discussions?per_page=100")
            ),
            "[]",
        ),
        failing(
            &mr_path("merge_requests/7/approvals"),
            "HTTP 404: Not Found",
        ),
    ];
    let outcome = watch(&steps, GITLAB_TARGET, &[], &[]);
    // The first poll read everything; the next poll finds no step left, which ends the watch.
    assert_eq!(outcome.status, 6, "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["event"], "initial", "{}", outcome.stderr);
    assert_eq!(outcome.events[0]["reviews"], 0);
}

// ---- Forgejo ----

fn forgejo_pull(fields: &Value) -> String {
    overlay(
        json!({
            "number": 5, "html_url": FORGEJO_TARGET, "title": "WIP: Old", "body": "old",
            "state": "open", "merged": false, "merged_at": null, "mergeable": true,
            "merge_base": "b1", "base": {"ref": "main", "sha": "t1"},
            "head": {"ref": "feat", "sha": "abc123"}, "labels": [{"name": "bug"}],
            "requested_reviewers": [], "updated_at": "2026-10-01T00:00:00Z",
        }),
        fields,
    )
    .to_string()
}

fn forgejo_status(state: &str) -> String {
    json!({"statuses": [{
        "context": "ci/build", "status": state, "description": state,
        "target_url": "https://codeberg.org/o/r/actions/runs/1",
    }]})
    .to_string()
}

fn forgejo_review(state: &str, comments: u64) -> Value {
    json!({
        "id": 9, "body": "", "state": state, "submitted_at": "2026-10-01T00:00:00Z",
        "html_url": "https://codeberg.org/o/r/pulls/5#r9", "user": {"login": "bob"},
        "comments_count": comments,
    })
}

fn forgejo_comment(id: u64, body: &str) -> Value {
    json!({
        "id": id, "body": body, "created_at": "2026-10-01T00:00:00Z", "path": "a.rs",
        "position": 3, "original_position": 0, "commit_id": "def456",
        "pull_request_review_id": 9, "html_url": format!("https://codeberg.org/o/r/pulls/5#c{id}"),
        "user": {"login": "ann"},
    })
}

/// What a poll finds of the conversation.
#[derive(Default)]
struct ForgejoTalk {
    reviews: Vec<Value>,
    inline: Vec<Value>,
    notes: Vec<Value>,
}

/// A poll: the PR, the statuses of its head, then the conversation.
fn forgejo_poll(fields: &Value, status: &str, talk: &ForgejoTalk) -> Vec<Step> {
    let head = fields["head"]["sha"]
        .as_str()
        .unwrap_or("abc123")
        .to_owned();
    let mut steps = vec![
        step("repos/o/r/pulls/5", &forgejo_pull(fields)),
        step(
            &format!("repos/o/r/commits/{head}/status"),
            &forgejo_status(status),
        ),
        step(
            "repos/o/r/pulls/5/reviews",
            &json!(talk.reviews).to_string(),
        ),
    ];
    if talk
        .reviews
        .iter()
        .any(|review| review["comments_count"] != 0)
    {
        steps.push(step(
            "repos/o/r/pulls/5/reviews/9/comments",
            &json!(talk.inline).to_string(),
        ));
    }
    steps.push(step(
        "repos/o/r/issues/5/comments",
        &json!(talk.notes).to_string(),
    ));
    steps
}

/// The timeline of the PR: one push to `def456`, forced or not.
fn forgejo_timeline(forced: bool) -> String {
    let body = json!({"is_force_push": forced, "commit_ids": ["def456"]}).to_string();
    json!([{"type": "comment", "body": "hi"}, {"type": "pull_push", "body": body}]).to_string()
}

#[test]
fn forgejo_reports_every_kind_within_one_poll() {
    let login = step(
        "logins list",
        r#"[{"name":"codeberg","url":"https://codeberg.org","user":"me","default":true}]"#,
    );
    let after = json!({
        "title": "New", "body": "new", "mergeable": false, "merge_base": "b2",
        "base": {"ref": "release", "sha": "t2"}, "head": {"ref": "feat", "sha": "def456"},
        "state": "closed", "merged": true, "merged_at": "2026-10-02T00:00:00Z",
        "labels": [{"name": "bug"}, {"name": "ui"}],
        "requested_reviewers": [{"login": "ann"}],
    });
    let steps: Vec<Step> = std::iter::once(login)
        .chain(forgejo_poll(&json!({}), "pending", &ForgejoTalk::default()))
        .chain(forgejo_poll(
            &after,
            "success",
            &ForgejoTalk {
                reviews: vec![forgejo_review("APPROVED", 1)],
                inline: vec![forgejo_comment(31, "inline")],
                notes: vec![json!({
                    "id": 32, "body": "general", "created_at": "2026-10-01T00:00:00Z",
                    "html_url": "https://codeberg.org/o/r/pulls/5#c32", "user": {"login": "ann"},
                })],
            },
        ))
        .chain([step("issues/5/timeline", &forgejo_timeline(true))])
        .collect();
    let outcome = watch(&steps, FORGEJO_TARGET, &[], &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    let mut kinds = outcome.kinds();
    kinds.sort_unstable();
    // One poll cannot tell a Forgejo conflict from a check in progress.
    let mut expected = all_kinds();
    expected.retain(|kind| *kind != "conflict");
    expected.sort_unstable();
    assert_eq!(kinds, expected);
    assert!(outcome.events[0]["conflicting"].is_null());
    assert_eq!(outcome.events[0]["draft"], true);
    assert_eq!(state_changes(&outcome), ["merged", "ready"]);
    assert_eq!(outcome.change("review")["state"], "APPROVED");
    assert_eq!(outcome.change("review")["body"], "");
    assert_eq!(
        outcome.change("base")["from"],
        json!({"branch": "main", "sha": "b1"})
    );
    assert_eq!(outcome.change("push")["to"], "def456");
    assert_eq!(outcome.change("push")["forced"], true);
    assert_eq!(outcome.last()["results"][0]["state"], "merged");
}

const FORGEJO_LOGIN: &str =
    r#"[{"name":"codeberg","url":"https://codeberg.org","user":"me","default":true}]"#;

#[test]
fn a_forgejo_push_that_the_timeline_does_not_list_has_no_forced_flag() {
    let listed_elsewhere = json!([{"type": "pull_push", "body":
        json!({"is_force_push": true, "commit_ids": ["zzz999"]}).to_string()}])
    .to_string();
    let steps: Vec<Step> = std::iter::once(step("logins list", FORGEJO_LOGIN))
        .chain(
            forgejo_poll(&json!({}), "pending", &ForgejoTalk::default())
                .into_iter()
                .take(2),
        )
        .chain(
            forgejo_poll(
                &json!({"head": {"ref": "feat", "sha": "def456"}}),
                "pending",
                &ForgejoTalk::default(),
            )
            .into_iter()
            .take(2),
        )
        .chain([step("issues/5/timeline", &listed_elsewhere)])
        .collect();
    let outcome = watch(
        &steps,
        FORGEJO_TARGET,
        &["--on", "push", "--until", "push"],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert!(
        outcome.change("push")["forced"].is_null(),
        "{:?}",
        outcome.events
    );
}

#[test]
fn a_forgejo_review_request_or_pending_review_is_not_a_review() {
    let with_id = |id: u64, state: &str| overlay(forgejo_review(state, 0), &json!({"id": id}));
    let talk = ForgejoTalk {
        reviews: vec![
            with_id(1, "REQUEST_REVIEW"),
            with_id(2, "PENDING"),
            with_id(3, "APPROVED"),
        ],
        ..ForgejoTalk::default()
    };
    let steps: Vec<Step> = std::iter::once(step("logins list", FORGEJO_LOGIN))
        .chain(forgejo_poll(&json!({}), "pending", &ForgejoTalk::default()))
        .chain(forgejo_poll(&json!({}), "pending", &talk))
        .collect();
    let outcome = watch(
        &steps,
        FORGEJO_TARGET,
        &["--on", "review", "--until", "review"],
        &[],
    );
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.kinds(), ["review"]);
    assert_eq!(outcome.change("review")["state"], "APPROVED");
}

#[test]
fn forgejo_until_a_comment_ends_at_the_first_new_one() {
    let login = step(
        "logins list",
        r#"[{"name":"codeberg","url":"https://codeberg.org","user":"me","default":true}]"#,
    );
    let note = json!({
        "id": 32, "body": "hello", "created_at": "2026-10-01T00:00:00Z",
        "html_url": "https://codeberg.org/o/r/pulls/5#c32", "user": {"login": "ann"},
    });
    let steps: Vec<Step> = std::iter::once(login)
        .chain(forgejo_poll(&json!({}), "pending", &ForgejoTalk::default()))
        .chain(forgejo_poll(
            &json!({}),
            "pending",
            &ForgejoTalk {
                notes: vec![note],
                ..ForgejoTalk::default()
            },
        ))
        .collect();
    let outcome = watch(&steps, FORGEJO_TARGET, &["--until", "comment"], &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.kinds(), ["comment"]);
    assert_eq!(outcome.change("comment")["thread"], "general");
}

/// Two polls that move the head and then end the watch with a merge, with `lookup` answering the
/// question whether the push was forced. `--on push` keeps the conversation unread.
fn forced_after_a_push(lookup: Step) -> Outcome {
    let moved = json!({"headRefOid": "def456", "state": "MERGED", "mergedAt": "x", "closed": true});
    let steps = vec![
        step("PullChecks", &github_pull(&json!({}), &pending())),
        step("PullChecks", &github_pull(&moved, &pending())),
        lookup,
    ];
    watch(&steps, GITHUB_TARGET, &["--on", "push"], &[])
}

#[test]
fn a_push_that_no_force_push_event_names_is_not_forced() {
    let outcome = forced_after_a_push(step("ForcePushes", &force_pushes(&[("other", "else")])));
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert_eq!(outcome.change("push")["forced"], false);
}

#[test]
fn a_force_push_event_that_starts_at_the_old_head_makes_the_push_forced() {
    let outcome = forced_after_a_push(step("ForcePushes", &force_pushes(&[("abc123", "mid")])));
    assert_eq!(outcome.change("push")["forced"], true);
}

#[test]
fn a_push_the_host_cannot_classify_is_null_and_warns() {
    let outcome = forced_after_a_push(failing("ForcePushes", "HTTP 502: Bad Gateway"));
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert!(outcome.change("push")["forced"].is_null());
    assert!(
        outcome.stderr.contains("could not tell whether the push"),
        "{}",
        outcome.stderr
    );
}

#[test]
fn a_gitlab_commit_the_project_does_not_hold_is_a_push_of_unknown_force() {
    let after = json!({"sha": "def456", "state": "merged", "merged_at": "x"});
    let steps: Vec<Step> = gitlab_poll(&json!({}), true, &json!([]), &json!({"approved_by": []}))
        .into_iter()
        .chain(gitlab_poll(
            &after,
            false,
            &json!([]),
            &json!({"approved_by": []}),
        ))
        .chain([failing("repository/merge_base", "HTTP 404: Not Found")])
        .collect();
    let outcome = watch(&steps, GITLAB_TARGET, &[], &[]);
    assert_eq!(outcome.status, 0, "{}", outcome.stderr);
    assert!(outcome.change("push")["forced"].is_null());
}

#[test]
fn a_gitlab_old_head_that_is_the_merge_base_is_a_plain_push() {
    let after = json!({"sha": "def456", "state": "merged", "merged_at": "x"});
    let steps: Vec<Step> = gitlab_poll(&json!({}), true, &json!([]), &json!({"approved_by": []}))
        .into_iter()
        .chain(gitlab_poll(
            &after,
            false,
            &json!([]),
            &json!({"approved_by": []}),
        ))
        .chain([step("repository/merge_base", r#"{"id": "abc123"}"#)])
        .collect();
    let outcome = watch(&steps, GITLAB_TARGET, &[], &[]);
    assert_eq!(outcome.change("push")["forced"], false);
}
