//! `agt status` with the host's view: PR/MR, checks, pushed and landable.

use serde_json::Value;

use crate::support::{Env, OutputText};

pub fn status(env: &Env, args: &[&str]) -> Value {
    let output = env
        .bin(&env.repo)
        .arg("status")
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", output.stderr_text());
    serde_json::from_slice(&output.stdout).unwrap()
}

fn on_a_branch() -> Env {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("first");
    env.git(&["switch", "-q", "-c", "feat"]);
    env.write("b.txt", "b\n");
    env.commit_all("second");
    env
}

#[test]
fn offline_the_host_fields_are_null_and_landable_is_read() {
    let env = on_a_branch();
    let shown = status(&env, &["--offline"]);
    for key in ["pr", "ci", "pushed"] {
        assert_eq!(shown[key], Value::Null, "{key}");
    }
    assert_eq!(shown["landable"]["status"], 0);
    assert_eq!(shown["landable"]["report"]["ahead"], 1);
}

#[test]
fn without_a_tracker_there_is_no_pr_and_no_error() {
    let env = on_a_branch();
    let shown = status(&env, &[]);
    assert_eq!(shown["pr"], Value::Null);
    assert_eq!(shown["ci"], Value::Null);
    assert!(shown["pushed"]["error"].is_string() || shown["pushed"]["status"].is_number());
    assert_eq!(shown["landable"]["status"], 0);
}

#[test]
fn a_text_report_ends_with_the_host_lines() {
    let env = on_a_branch();
    let output = env
        .bin(&env.repo)
        .args(["status", "--offline", "--format", "text"])
        .output()
        .unwrap();
    let text = output.stdout_text();
    assert!(
        text.contains("pr: -\nci: -\npushed: -\nlandable: yes\n"),
        "{text}"
    );
}

#[test]
fn online_without_a_tracker_a_text_report_says_the_pr_is_none() {
    let env = on_a_branch();
    let output = env
        .bin(&env.repo)
        .args(["status", "--format", "text"])
        .output()
        .unwrap();
    let text = output.stdout_text();
    assert!(text.contains("pr: none\n"), "{text}");
}

#[test]
fn a_text_report_of_all_targets_has_no_host_lines() {
    let env = on_a_branch();
    let output = env
        .bin(&env.repo)
        .args(["status", "--all", "--format", "text"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", output.stderr_text());
    let text = output.stdout_text();
    assert!(!text.contains("landable:"), "{text}");
    assert!(!text.contains("pr: "), "{text}");
}

#[test]
fn the_host_fields_follow_the_listing_with_all() {
    let env = on_a_branch();
    let shown = status(&env, &["--offline", "--all"]);
    assert!(shown.get("pr").is_none());
}

fn text_with_pr_lookup(env: &Env, lookup: Option<&str>) -> String {
    env.git(&["remote", "add", "origin", "https://github.com/o/r.git"]);
    let args = [
        "api",
        "graphql",
        "-f",
        "query=PrList",
        "-f",
        "owner=o",
        "-f",
        "name=r",
        "-f",
        "branch=feat",
    ];
    match lookup {
        Some(error) => env.fail_call_with(&args, error),
        None => env.respond(
            &args,
            r#"{"data":{"viewer":{"login":"me"},"repository":{"pullRequests":{"nodes":[]}}}}"#,
        ),
    }
    let output = env
        .bin(&env.repo)
        .args(["status", "--format", "text"])
        .output()
        .unwrap();
    output.stdout_text()
}

#[test]
fn a_failed_pr_lookup_is_not_reported_as_no_pr() {
    let env = on_a_branch();
    let text = text_with_pr_lookup(&env, Some("gh: HTTP 401 Unauthorized"));
    assert!(text.contains("pr: -\n"), "{text}");
    let shown = status(&env, &[]);
    assert_eq!(shown["pr"], Value::Null);
}

#[test]
fn a_lookup_that_finds_no_pr_says_none() {
    let env = on_a_branch();
    let text = text_with_pr_lookup(&env, None);
    assert!(text.contains("pr: none\n"), "{text}");
}
