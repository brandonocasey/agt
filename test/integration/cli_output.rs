//! Covers what every command shares: JSON error lines, exit statuses, `--format`, `--pick`,
//! `AGT_TRACE` and durations.

use std::process::Output;

use serde_json::Value;

use crate::support::{Env, OutputText};

fn agt(env: &Env, args: &[&str]) -> Output {
    env.bin(&env.repo).args(args).output().expect("agt runs")
}

/// The `error` object of the one JSON line a piped command leaves on stderr.
fn error_of(output: &Output) -> Value {
    let stderr = output.stderr_text();
    assert_eq!(stderr.trim_end().lines().count(), 1, "{stderr}");
    let line: Value = serde_json::from_str(stderr.trim_end()).expect(&stderr);
    line["error"].clone()
}

#[test]
fn piped_errors_are_one_json_line_with_a_kind_and_the_status_of_that_kind() {
    let env = Env::with_branch();
    let cases: [(&[&str], &str, i32); 4] = [
        (&["review", "show", "h99"], "not_found", 6),
        (&["--offline", "ci", "wait", "#1"], "offline", 6),
        (
            &[
                "ci",
                "wait",
                "#1",
                "--interval",
                "10s",
                "--max-interval",
                "5s",
            ],
            "usage",
            2,
        ),
        (&["frobnicate"], "usage", 2),
    ];
    for (args, kind, status) in cases {
        let output = agt(&env, args);
        assert_eq!(output.status.code(), Some(status), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        let error = error_of(&output);
        assert_eq!(error["kind"], kind, "{args:?}: {error}");
        assert!(
            !error["message"].as_str().unwrap().is_empty(),
            "{args:?}: {error}"
        );
    }
}

#[test]
fn a_failed_split_retry_is_a_usage_json_line_with_the_hint() {
    let env = Env::with_branch();
    let output = agt(&env, &["review", "show", "--nope x"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let error = error_of(&output);
    assert_eq!(error["kind"], "usage", "{error}");
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("--nope"), "{message}");
    assert!(
        message.contains("hint: \"--nope x\" looks like several arguments"),
        "{message}"
    );
}

#[test]
fn invalid_option_values_the_command_checks_are_usage_errors() {
    let env = Env::with_branch();
    let made = agt(&env, &["issue", "create", "--title", "T"]);
    assert!(made.status.success(), "{}", made.stderr_text());
    let key = serde_json::from_slice::<Value>(&made.stdout).unwrap()["key"]
        .as_str()
        .expect("created issue key")
        .to_owned();
    let cases: [Vec<&str>; 3] = [
        vec!["sessions", "report", "--by", "x"],
        vec!["sessions", "report", "--since", "yesterday"],
        vec!["issue", "link", &key, "--pr", "abc"],
    ];
    for args in cases {
        let output = agt(&env, &args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert_eq!(error_of(&output)["kind"], "usage", "{args:?}");
    }
}

#[test]
fn a_missing_thing_reads_not_found_whatever_the_command() {
    let env = Env::with_branch();
    let cases: [&[&str]; 3] = [
        &["review", "show", "h99"],
        &["task", "show", "nosuchtask"],
        &["secrets", "no-such-path"],
    ];
    for args in cases {
        let output = agt(&env, args);
        assert_eq!(output.status.code(), Some(6), "{args:?}");
        let error = error_of(&output);
        assert_eq!(error["kind"], "not_found", "{args:?}: {error}");
        assert!(
            error["message"].as_str().unwrap().contains(" not found"),
            "{args:?}: {error}"
        );
    }
}

#[test]
fn format_table_keeps_the_terminal_error_line() {
    let env = Env::with_branch();
    let output = agt(&env, &["--format", "table", "review", "show", "h99"]);
    assert_eq!(output.status.code(), Some(6));
    let stderr = output.stderr_text();
    assert!(stderr.starts_with("agt: error: "), "{stderr}");
    assert!(!stderr.contains("\"kind\""), "{stderr}");
}

#[test]
fn pick_on_text_output_fails_with_status_6() {
    let env = Env::with_branch();
    let output = agt(&env, &["doctor", "--format", "table", "--pick", "status"]);
    assert_eq!(output.status.code(), Some(6));
    assert!(output.stdout.is_empty());
    assert!(
        output.stderr_text().contains("--pick"),
        "{}",
        output.stderr_text()
    );
}

#[test]
fn trace_logs_each_git_call_with_its_duration_only_when_asked() {
    let env = Env::with_branch();
    let quiet = agt(&env, &["review", "list"]);
    assert!(!quiet.stderr_text().contains("agt: trace:"));
    let traced = env
        .bin(&env.repo)
        .args(["review", "list"])
        .env("AGT_TRACE", "1")
        .output()
        .unwrap();
    assert!(traced.status.success());
    let stderr = traced.stderr_text();
    let line = stderr
        .lines()
        .find(|line| line.starts_with("agt: trace: git "))
        .unwrap_or_else(|| panic!("{stderr}"));
    assert!(line.contains("ms,"), "{line}");
}

#[test]
fn durations_take_suffixes_plain_seconds_and_fractions() {
    let env = Env::new();
    for timeout in ["90s", "1m", "0.5", "1h"] {
        let output = agt(
            &env,
            &[
                "wait",
                "--timeout",
                timeout,
                "--interval",
                "1s",
                "--",
                "true",
            ],
        );
        assert!(
            output.status.success(),
            "{timeout}: {}",
            output.stderr_text()
        );
    }
    let slept = agt(&env, &["wait", "--timeout", "0.1s"]);
    assert_eq!(slept.stdout_text(), "agt wait: slept 0.1s\n");
    for bad in ["5x", "-1", "", "0"] {
        let output = agt(&env, &["wait", "--timeout", bad, "--", "true"]);
        assert_eq!(output.status.code(), Some(2), "{bad:?}");
    }
}

#[test]
fn piped_secrets_doctor_and_sessions_print_json_and_format_text_prints_the_table() {
    let env = Env::new();
    let secrets = agt(&env, &["secrets"]);
    assert_eq!(
        serde_json::from_str::<Value>(&secrets.stdout_text()).unwrap(),
        serde_json::json!({"count": 0, "findings": []})
    );
    let doctor = env
        .bin(&env.repo)
        .env("AGT_MISE_BIN", env.path("none"))
        .arg("doctor")
        .output()
        .unwrap();
    let report: Value = serde_json::from_str(&doctor.stdout_text()).unwrap();
    assert!(report["checks"].is_array(), "{report}");
    let table = agt(&env, &["doctor", "--format", "text"]);
    assert!(serde_json::from_str::<Value>(&table.stdout_text()).is_err());
    let sessions = agt(&env, &["sessions", "report", "--sections", "cost"]);
    assert!(sessions.status.success(), "{}", sessions.stderr_text());
    assert!(serde_json::from_str::<Value>(&sessions.stdout_text()).is_ok());
    let tables = agt(
        &env,
        &[
            "sessions",
            "report",
            "--sections",
            "cost",
            "--format",
            "table",
        ],
    );
    assert!(serde_json::from_str::<Value>(&tables.stdout_text()).is_err());
    let live = agt(&env, &["ps"]);
    let rows: Value = serde_json::from_str(&live.stdout_text()).unwrap();
    assert!(rows["agents"].is_array(), "{rows}");
}
