//! Short output by default and `--full` for the long text: each changed command prints a
//! one-line summary of its long fields and `trimmed: true`, and `--full` prints the whole text.

use std::io::Write;
use std::process::Stdio;

use serde_json::{Value, json};

use crate::support::{Env, OutputText, numbered};

const REVIEWERS: &str = r#"[{"model":"claude-opus-5-5","effort":"xhigh","harness":"claude-code","harness_version":"2.1.296"}]"#;

/// A text whose first line is `first` and whose whole is far longer than a summary.
fn long(first: &str) -> String {
    format!("{first}\n{}", "x".repeat(300))
}

fn branch() -> Env {
    let env = Env::with_branch().offline();
    env.write("a.txt", &numbered(10, &[(3, "three")]));
    env.commit_all("change");
    env
}

fn run_stdin(env: &Env, domain: &str, args: &[&str], stdin: &str) -> Value {
    let mut child = env
        .bin(&env.repo)
        .arg(domain)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "agt {domain} {args:?}: {}",
        output.stderr_text()
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn run(env: &Env, domain: &str, args: &[&str]) -> Value {
    run_stdin(env, domain, args, "")
}

/// The value at the dotted `path`, where a number indexes an array.
fn at(value: &Value, path: &str) -> Value {
    value
        .pointer(&format!("/{}", path.replace('.', "/")))
        .cloned()
        .unwrap_or(Value::Null)
}

/// `short` has the summary of `whole` at `path` with its length beside it and `trimmed: true`;
/// `full` has `whole`, no length and no `trimmed`.
#[track_caller]
fn assert_cut(short: &Value, full: &Value, path: &str, whole: &str) {
    let summary = whole.lines().next().unwrap();
    assert_eq!(at(short, path), json!(summary), "{short}");
    assert_eq!(at(full, path), json!(whole), "{full}");
    assert_eq!(short["trimmed"], true, "{short}");
    assert!(full.get("trimmed").is_none(), "{full}");
    let length = format!("{path}_chars");
    assert_eq!(at(short, &length), json!(whole.chars().count()), "{short}");
    assert_eq!(at(full, &length), Value::Null, "{full}");
}

#[test]
fn thread_commands_cut_comment_bodies_unless_full() {
    let env = branch();
    let body = long("Opening comment");
    let comment = |extra: &[&str]| {
        let mut args = vec!["comment", "--body", &body, "--author", "me"];
        args.extend(extra);
        run(&env, "review", &args)
    };
    let (short, full) = (comment(&[]), comment(&["--full"]));
    assert_cut(&short, &full, "thread.comments.0.body", &body);

    let again = |thread: &str, extra: &[&str]| {
        let mut args = vec!["reply", thread, "--body", &body, "--author", "me"];
        args.extend(extra);
        run(&env, "review", &args)
    };
    assert_cut(
        &again("h1", &[]),
        &again("h2", &["--full"]),
        "thread.comments.1.body",
        &body,
    );

    let edited = long("Edited comment");
    let edit = |comment: &str, extra: &[&str]| {
        let mut args = vec!["edit", comment, "--body", &edited];
        args.extend(extra);
        run(&env, "review", &args)
    };
    assert_cut(
        &edit("h1/c1", &[]),
        &edit("h2/c1", &["--full"]),
        "thread.comments.0.body",
        &edited,
    );

    let resolve = |thread: &str, extra: &[&str]| {
        let mut args = vec!["resolve", thread, "--stale"];
        args.extend(extra);
        run(&env, "review", &args)
    };
    assert_cut(
        &resolve("h1", &[]),
        &resolve("h2", &["--full"]),
        "thread.comments.0.body",
        &edited,
    );

    let (short, full) = (
        run(&env, "review", &["list"]),
        run(&env, "review", &["list", "--full"]),
    );
    assert_cut(&short, &full, "threads.0.comments.0.body", &edited);
    assert_eq!(short["count"], full["count"]);
}

#[test]
fn killed_findings_are_cut_in_pass_end_list_and_finding_kill() {
    let env = branch();
    let scenario = long("A scenario");
    let killed = long("A killed scenario");
    let findings = json!([
        {"type": "bug", "severity": "high", "path": "a.txt", "line": 3, "scenario": scenario},
        {"type": "bug", "severity": "low", "path": "a.txt", "line": 3, "scenario": killed,
         "killed": true, "reason": "not reproducible"},
        {"type": "bug", "severity": "low", "path": "a.txt", "line": 4, "scenario": scenario},
    ])
    .to_string();
    let pass = |extra: &[&str]| {
        let started = run_stdin(
            &env,
            "review",
            &["pass", "start", "--kind", "full", "--reviewers", "-"],
            REVIEWERS,
        );
        let id = started["run"].as_str().unwrap().to_owned();
        let mut args = vec![
            "pass",
            "end",
            "--run",
            &id,
            "--pass",
            "c1p0",
            "--findings",
            "-",
            "--reviewer",
            "r1",
        ];
        args.extend(extra);
        let ended = run_stdin(&env, "review", &args, &findings);
        (id, ended)
    };
    let ((first, short), (second, full)) = (pass(&[]), pass(&["--full"]));
    assert_cut(&short, &full, "pass.killed.0.scenario", &killed);
    assert_eq!(
        at(&short, "pass.killed.0.tests_run"),
        Value::Null,
        "{short}"
    );
    assert_eq!(at(&full, "pass.killed.0.tests_run"), json!([]), "{full}");

    let (short, full) = (
        run(&env, "review", &["list"]),
        run(&env, "review", &["list", "--full"]),
    );
    assert_cut(&short, &full, "killed.0.scenario", &killed);

    let kill = |run_id: &str, extra: &[&str]| {
        let id = format!("{run_id}.c1p0.r1.f3");
        let mut args = vec!["finding", "kill", &id, "--reason", "no", "--yes"];
        args.extend(extra);
        run(&env, "review", &args)
    };
    assert_cut(
        &kill(&first, &[]),
        &kill(&second, &["--full"]),
        "killed.scenario",
        &scenario,
    );

    let pick = |extra: &[&str]| {
        env.bin(&env.repo)
            .args(["review", "list", "--pick", "killed.0.tests_run"])
            .args(extra)
            .output()
            .unwrap()
    };
    let dropped = pick(&[]);
    assert_eq!(dropped.status.code(), Some(6));
    assert!(
        dropped.stderr_text().contains("--full"),
        "{}",
        dropped.stderr_text()
    );
    let full = pick(&["--full"]);
    assert!(full.status.success(), "{}", full.stderr_text());
    assert_eq!(full.stdout_text().trim(), "[]");
}

/// A QA run with one failing check whose steps, evidence and note are long.
fn qa_run(env: &Env, steps: &str, evidence: &str, note: &str) -> (String, String) {
    let started = run(
        env,
        "qa",
        &["run", "start", "--model", "m1", "--harness", "claude-code"],
    );
    let id = started["run"].as_str().unwrap().to_owned();
    let check = run(
        env,
        "qa",
        &[
            "check",
            "--run",
            &id,
            "--name",
            "login",
            "--outcome",
            "fail",
            "--steps",
            steps,
            "--evidence",
            evidence,
            "--note",
            note,
        ],
    );
    (id, check["id"].as_str().unwrap().to_owned())
}

#[test]
fn qa_commands_cut_checks_and_threads_unless_full() {
    let env = branch();
    let (steps, evidence, note) = (long("Steps"), long("Evidence"), long("Note"));
    let (first, check) = qa_run(&env, &steps, &evidence, &note);
    let finding = long("A finding");
    let comment = |extra: &[&str]| {
        let mut args = vec!["comment", "--check", &check, "--body", &finding];
        args.extend(extra);
        run(&env, "qa", &args)
    };
    assert_cut(
        &comment(&[]),
        &comment(&["--full"]),
        "thread.comments.0.body",
        &finding,
    );
    let opened = |extra: &[&str]| {
        let mut args = vec![
            "finding",
            "--check",
            &check,
            "--type",
            "bug",
            "--severity",
            "low",
            "--body",
            &finding,
        ];
        args.extend(extra);
        run(&env, "qa", &args)
    };
    assert_cut(
        &opened(&[]),
        &opened(&["--full"]),
        "thread.comments.0.body",
        &finding,
    );

    let (short, full) = (
        run(&env, "qa", &["list"]),
        run(&env, "qa", &["list", "--full"]),
    );
    assert_cut(&short, &full, "checks.0.note", &note);
    assert_eq!(short["checks"][0]["evidence"][0], "Evidence");
    assert_eq!(full["checks"][0]["evidence"][0], evidence.as_str());
    assert_eq!(
        short["checks"][0]["evidence_chars"],
        evidence.chars().count()
    );
    assert_eq!(short["threads"][0]["body"], "A finding");
    assert_eq!(full["threads"][0]["body"], finding.as_str());

    let status = |extra: &[&str]| {
        let mut args = vec!["status"];
        args.extend(extra);
        run(&env, "qa", &args)
    };
    assert_cut(
        &status(&[]),
        &status(&["--full"]),
        "qa.checks.0.note",
        &note,
    );

    let ended = |id: &str, extra: &[&str]| {
        let mut args = vec!["run", "end", "--run", id];
        args.extend(extra);
        run(&env, "qa", &args)
    };
    let (second, _) = qa_run(&env, &steps, &evidence, &note);
    let (short, full) = (ended(&first, &[]), ended(&second, &["--full"]));
    assert_cut(&short, &full, "run.checks.0.note", &note);
    assert_cut(&short, &full, "run.checks.0.steps", &steps);
    assert_cut(&short, &full, "status.qa.checks.0.note", &note);
}

#[test]
fn task_commands_cut_free_text_unless_full() {
    let env = Env::new();
    let objective = long("Fix the login");
    let create = |id: &str, extra: &[&str]| {
        let mut args = vec!["create", id, "--objective", &objective];
        args.extend(extra);
        run(&env, "task", &args)
    };
    let (short, full) = (create("t1", &[]), create("t2", &["--full"]));
    assert_cut(&short, &full, "objective", &objective);

    let next = long("Next step");
    let edit = |id: &str, extra: &[&str]| {
        let mut args = vec!["edit", id, "--revision", "1", "--next-step", &next];
        args.extend(extra);
        run(&env, "task", &args)
    };
    let (short, full) = (edit("t1", &[]), edit("t2", &["--full"]));
    assert_cut(&short, &full, "next_step", &next);
    assert_cut(&short, &full, "objective", &objective);

    let (short, full) = (
        run(&env, "task", &["list"]),
        run(&env, "task", &["list", "--full"]),
    );
    assert_cut(&short, &full, "tasks.0.objective", &objective);

    let shown = run(&env, "task", &["show", "t1"]);
    assert_eq!(shown["objective"], objective.as_str(), "show stays whole");
    assert!(shown.get("trimmed").is_none(), "{shown}");

    let delete = |id: &str, extra: &[&str]| {
        let mut args = vec!["delete", id];
        args.extend(extra);
        run(&env, "task", &args)
    };
    assert_cut(
        &delete("t1", &[]),
        &delete("t2", &["--full"]),
        "objective",
        &objective,
    );
}

#[test]
fn full_is_a_global_flag_before_the_subcommand() {
    let env = branch();
    let body = long("Opening");
    let output = env
        .bin(&env.repo)
        .args([
            "--full", "review", "comment", "--body", &body, "--author", "me",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", output.stderr_text());
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["thread"]["comments"][0]["body"], body.as_str());
}

/// `run end --full` prints the brief nested `status` as `run end` always has: whole check text,
/// without the per-commit list, runs and tree ids, and without `trimmed`.
#[test]
fn run_end_full_keeps_the_brief_nested_status() {
    let env = branch();
    let (id, _) = qa_run(&env, &long("Steps"), &long("Evidence"), &long("Note"));
    let qa = run(&env, "qa", &["run", "end", "--run", &id, "--full"]);
    assert!(qa.get("trimmed").is_none(), "{qa}");
    assert_eq!(
        qa["status"]["qa"]["checks"][0]["note"],
        long("Note").as_str()
    );
    for key in ["commits", "qa_runs"] {
        assert!(qa["status"].get(key).is_none(), "{key}: {qa}");
    }

    let started = run_stdin(
        &env,
        "review",
        &["pass", "start", "--kind", "full", "--reviewers", "-"],
        REVIEWERS,
    );
    let id = started["run"].as_str().unwrap().to_owned();
    run_stdin(
        &env,
        "review",
        &[
            "pass",
            "end",
            "--run",
            &id,
            "--pass",
            "c1p0",
            "--findings",
            "-",
            "--reviewer",
            "r1",
        ],
        "[]",
    );
    let review = run(&env, "review", &["run", "end", "--run", &id, "--full"]);
    for path in ["commits", "runs", "head_tree", "worktree.tree"] {
        assert!(at(&review["status"], path).is_null(), "{path}: {review}");
    }
    assert_eq!(review["status"]["target"], review["target"], "{review}");
}

/// `agt <domain> status` with `--pick`, giving the process output.
fn pick_status(env: &Env, domain: &str, path: &str, extra: &[&str]) -> std::process::Output {
    env.bin(&env.repo)
        .args([domain, "status", "--pick", path])
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn status_commands_mark_the_fields_short_output_leaves_out() {
    let env = branch();
    let cases: [(&str, &[&str], &str); 2] = [
        (
            "review",
            &["commits", "runs", "head_tree", "worktree.tree"],
            "commits",
        ),
        ("qa", &["commits", "qa_runs"], "qa_runs"),
    ];
    for (domain, left_out, picked) in cases {
        let short = run(&env, domain, &["status"]);
        assert_eq!(short["trimmed"], true, "{domain}: {short}");
        let full = run(&env, domain, &["status", "--full"]);
        assert!(full.get("trimmed").is_none(), "{domain}: {full}");
        for path in left_out {
            assert!(at(&short, path).is_null(), "{domain} {path}: {short}");
            assert!(!at(&full, path).is_null(), "{domain} {path}: {full}");
        }
        let failed = pick_status(&env, domain, picked, &[]);
        assert_eq!(failed.status.code(), Some(6), "{}", failed.stderr_text());
        assert!(
            failed.stderr_text().contains("--full"),
            "{}",
            failed.stderr_text()
        );
        let shown = pick_status(&env, domain, picked, &["--full"]);
        assert!(shown.status.success(), "{}", shown.stderr_text());
    }
}

#[test]
fn picking_cut_check_text_notes_on_stderr_that_full_has_the_whole() {
    let env = branch();
    qa_run(&env, &long("Steps"), &long("Evidence"), &long("Note"));
    let pick = |path: &str, extra: &[&str]| {
        env.bin(&env.repo)
            .args(["qa", "list", "--pick", path])
            .args(extra)
            .output()
            .unwrap()
    };
    for path in [
        "checks.0.note",
        "checks.0.evidence.0",
        "checks.0.evidence.*",
    ] {
        let short = pick(path, &[]);
        assert!(short.status.success(), "{}", short.stderr_text());
        let note = short.stderr_text();
        assert!(note.contains("--full"), "{path}: {note}");
        let full = pick(path, &["--full"]);
        assert!(full.status.success(), "{}", full.stderr_text());
        assert!(!full.stderr_text().contains("--full"), "{path}");
    }
}
