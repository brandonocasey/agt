//! The optional analysis fields of `pass start` (`--task-type`, `--risk`, `--implementer`) and
//! `qa run start` (`--implementer`, `--round`): stored in the target document, shown with the
//! runs, rejected when invalid or when a later pass contradicts its run, and absent from
//! documents written without them.

use std::fs;
use std::process::Output;

use serde_json::Value;

use crate::support::{Env, OutputText, error_message, numbered};

fn changed_branch() -> Env {
    let env = Env::with_branch().offline();
    env.write("a.txt", &numbered(10, &[(3, "three")]));
    env.commit_all("change");
    env
}

fn qa_exec(env: &Env, args: &[&str]) -> Output {
    env.bin(&env.repo).arg("qa").args(args).output().unwrap()
}

fn qa(env: &Env, args: &[&str]) -> Value {
    let output = qa_exec(env, args);
    assert!(
        output.status.success(),
        "agt qa {args:?} failed: {}",
        output.stderr_text()
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

/// Rewrites the only stored target as `edit` changes its JSON.
fn edit_document(env: &Env, edit: impl FnOnce(&mut Value)) {
    let path = fs::read_dir(env.state())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("branch-") && name.ends_with(".json"))
        })
        .expect("a stored target");
    let mut document: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    edit(&mut document);
    fs::write(&path, serde_json::to_vec_pretty(&document).unwrap()).unwrap();
}

fn pass_start(env: &Env, extra: &[&str]) -> Output {
    let mut args = vec!["pass", "start", "--kind", "full"];
    args.extend(extra);
    env.exec(&args, None, &[])
}

fn json(output: &Output) -> Value {
    assert!(output.status.success(), "failed: {}", output.stderr_text());
    serde_json::from_slice(&output.stdout).unwrap()
}

fn end_pass(env: &Env, run: &str, pass: &str) {
    env.run(&["pass", "end", "--run", run, "--pass", pass]);
}

#[test]
fn review_fields_are_stored_and_shown_where_runs_print() {
    let env = changed_branch();
    let started = json(&pass_start(
        &env,
        &[
            "--task-type",
            "bug",
            "--risk",
            "medium",
            "--implementer",
            "claude-sonnet-5-5",
        ],
    ));
    let run = started["run"].as_str().unwrap().to_owned();
    assert_eq!(started["pass"]["risk"], "medium");
    assert!(started["pass"].get("task_type").is_none());
    end_pass(&env, &run, "c1p0");

    // A later pass repeats the run-level fields and sets its own risk.
    let second = env.run(&[
        "pass",
        "start",
        "--run",
        &run,
        "--kind",
        "fix-check",
        "--task-type",
        "bug",
        "--implementer",
        "claude-sonnet-5-5",
        "--risk",
        "high",
    ]);
    assert_eq!(second["pass"]["risk"], "high");
    end_pass(&env, &run, "c1p1");

    let shown = env.run(&["show", &run]);
    assert_eq!(shown["run"]["task_type"], "bug");
    assert_eq!(shown["run"]["implementer"], "claude-sonnet-5-5");
    assert!(shown["run"].get("risk").is_none());
    let risks: Vec<&Value> = shown["run"]["passes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pass| &pass["risk"])
        .collect();
    assert_eq!(risks, ["medium", "high"]);

    let pass = env.run(&["show", &format!("{run}.c1p0")]);
    assert_eq!(pass["pass"]["risk"], "medium");

    let status = env.run(&["status", "--full"]);
    let listed = &status["runs"][0];
    assert_eq!(listed["task_type"], "bug");
    assert_eq!(listed["implementer"], "claude-sonnet-5-5");
}

#[test]
fn every_task_type_and_risk_is_accepted() {
    for (index, (task_type, risk)) in [
        ("design", "low"),
        ("bug", "medium"),
        ("feature", "high"),
        ("fix", "low"),
        ("other", "medium"),
    ]
    .into_iter()
    .enumerate()
    {
        let env = changed_branch();
        let started = json(&pass_start(
            &env,
            &["--task-type", task_type, "--risk", risk],
        ));
        let run = started["run"].as_str().unwrap();
        let shown = env.run(&["show", run]);
        assert_eq!(shown["run"]["task_type"], task_type, "case {index}");
        assert_eq!(shown["run"]["passes"][0]["risk"], risk, "case {index}");
    }
}

#[test]
fn absent_review_fields_print_nothing() {
    let env = changed_branch();
    let started = json(&pass_start(&env, &[]));
    let run = started["run"].as_str().unwrap().to_owned();
    for field in ["risk", "task_type", "implementer"] {
        assert!(started["pass"].get(field).is_none(), "{field}");
    }
    let shown = env.run(&["show", &run]);
    for field in ["task_type", "implementer"] {
        assert!(shown["run"].get(field).is_none(), "{field}");
    }
    assert!(shown["run"]["passes"][0].get("risk").is_none());
    let status = env.run(&["status", "--full"]);
    for field in ["task_type", "implementer"] {
        assert!(status["runs"][0].get(field).is_none(), "{field}");
    }
}

#[test]
fn invalid_review_values_are_rejected_and_start_nothing() {
    let env = changed_branch();
    for args in [
        ["--task-type", "chore"],
        ["--task-type", "Bug"],
        ["--risk", "critical"],
    ] {
        let output = pass_start(&env, &args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?}: {}",
            output.stderr_text()
        );
        assert!(output.stderr_text().contains("possible values"), "{args:?}");
    }
    for implementer in ["", "  ", "two\nlines"] {
        let output = pass_start(&env, &["--implementer", implementer]);
        assert_eq!(output.status.code(), Some(2), "{implementer:?}");
        assert!(
            output.stderr_text().contains("--implementer"),
            "{implementer:?}"
        );
    }
    assert!(
        env.run(&["status", "--full"])["runs"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_later_pass_may_not_contradict_the_run_level_fields() {
    let env = changed_branch();
    let started = json(&pass_start(
        &env,
        &["--task-type", "feature", "--implementer", "model-a"],
    ));
    let run = started["run"].as_str().unwrap().to_owned();
    end_pass(&env, &run, "c1p0");

    let start = |extra: &[&str]| {
        let mut args = vec!["pass", "start", "--run", &run, "--kind", "fix-check"];
        args.extend(extra);
        env.exec(&args, None, &[])
    };
    let wrong_type = start(&["--task-type", "bug"]);
    assert_eq!(wrong_type.status.code(), Some(6));
    assert!(wrong_type.stderr_text().contains("task type feature"));
    let wrong_model = start(&["--implementer", "model-b"]);
    assert_eq!(wrong_model.status.code(), Some(6));
    assert!(wrong_model.stderr_text().contains("implementer model-a"));
    // Nothing was written by the failed starts.
    let shown = env.run(&["show", &run]);
    assert_eq!(shown["run"]["passes"].as_array().unwrap().len(), 1);

    // Matching and absent values both pass, and a changed risk is fine.
    assert!(
        start(&["--task-type", "feature", "--risk", "low"])
            .status
            .success()
    );
}

#[test]
fn a_later_pass_cannot_add_a_run_field_the_run_lacks() {
    let env = changed_branch();
    let started = json(&pass_start(&env, &[]));
    let run = started["run"].as_str().unwrap().to_owned();
    end_pass(&env, &run, "c1p0");
    let output = env.exec(
        &[
            "pass",
            "start",
            "--run",
            &run,
            "--kind",
            "fix-check",
            "--task-type",
            "bug",
        ],
        None,
        &[],
    );
    assert_eq!(output.status.code(), Some(6));
    assert!(output.stderr_text().contains("has no task type"));
}

/// Every file under the state directory, by name, so a test can see that nothing was written.
fn stored_files(env: &Env) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<(String, Vec<u8>)> = fs::read_dir(env.state())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file())
        .map(|path| {
            (
                path.file_name().unwrap().to_string_lossy().into_owned(),
                fs::read(&path).unwrap(),
            )
        })
        .collect();
    files.sort();
    files
}

#[test]
fn pass_start_dry_run_refuses_what_a_real_start_refuses() {
    let env = changed_branch();
    let started = json(&pass_start(
        &env,
        &["--task-type", "feature", "--implementer", "model-a"],
    ));
    let run = started["run"].as_str().unwrap().to_owned();
    end_pass(&env, &run, "c1p0");
    let before = stored_files(&env);

    for extra in [
        vec!["--task-type", "bug"],
        vec!["--implementer", "model-b"],
        vec!["--implementer", ""],
        vec!["--implementer", "two\nlines"],
    ] {
        let mut args = vec!["pass", "start", "--run", &run, "--kind", "fix-check"];
        args.extend(&extra);
        // A flag value of the wrong form is a usage error.
        // A value the stored run refuses is not.
        let code = if extra[1].is_empty() || extra[1].contains('\n') {
            2
        } else {
            6
        };
        let real = env.exec(&args, None, &[]);
        assert_eq!(real.status.code(), Some(code), "{extra:?} real");
        args.push("--dry-run");
        let dry = env.exec(&args, None, &[]);
        assert_eq!(
            dry.status.code(),
            Some(code),
            "{extra:?} dry: {}",
            dry.stderr_text()
        );
        assert_eq!(dry.stderr_text(), real.stderr_text(), "{extra:?}");
        assert!(dry.stdout.is_empty(), "{extra:?}");
    }
    // An invalid implementer is refused for a run-starting dry run too.
    let dry = env.exec(
        &[
            "pass",
            "start",
            "--kind",
            "full",
            "--implementer",
            " ",
            "--dry-run",
        ],
        None,
        &[],
    );
    assert_eq!(dry.status.code(), Some(2), "{}", dry.stderr_text());
    assert!(dry.stderr_text().contains("--implementer"));
    assert_eq!(stored_files(&env), before, "a refused dry run wrote");
}

#[test]
fn pass_start_dry_run_accepts_valid_fields_and_writes_nothing() {
    let env = changed_branch();
    let started = json(&pass_start(
        &env,
        &["--task-type", "feature", "--implementer", "model-a"],
    ));
    let run = started["run"].as_str().unwrap().to_owned();
    end_pass(&env, &run, "c1p0");
    let before = stored_files(&env);

    // Matching values, no fields, and a first pass with fields all pass.
    let matching = [
        "pass",
        "start",
        "--run",
        run.as_str(),
        "--kind",
        "fix-check",
        "--task-type",
        "feature",
        "--implementer",
        " model-a ",
        "--risk",
        "high",
        "--dry-run",
    ];
    let absent = [
        "pass",
        "start",
        "--run",
        run.as_str(),
        "--kind",
        "fix-check",
        "--dry-run",
    ];
    let first = [
        "pass",
        "start",
        "--kind",
        "full",
        "--task-type",
        "bug",
        "--implementer",
        "model-b",
        "--dry-run",
    ];
    for args in [&matching[..], &absent[..], &first[..]] {
        let output = env.exec(args, None, &[]);
        assert_eq!(json(&output)["dry_run"], true, "{args:?}");
    }
    assert_eq!(stored_files(&env), before, "a dry run wrote");
}

#[test]
fn a_run_field_the_run_lacks_is_described_as_missing() {
    let env = changed_branch();
    let started = json(&pass_start(&env, &[]));
    let run = started["run"].as_str().unwrap().to_owned();
    end_pass(&env, &run, "c1p0");
    let start = |extra: &[&str]| {
        let mut args = vec!["pass", "start", "--run", &run, "--kind", "fix-check"];
        args.extend(extra);
        env.exec(&args, None, &[])
    };
    for (flag, value, name) in [
        ("--task-type", "bug", "task type"),
        ("--implementer", "model-a", "implementer"),
    ] {
        let message = start(&[flag, value]).stderr_text();
        assert!(
            message.contains(&format!("run {run} has no {name}")),
            "{message}"
        );
        assert!(
            message.contains(&format!("only the pass that starts the run can set {flag}")),
            "{message}"
        );
        assert!(!message.contains("none"), "{message}");
    }
}

#[test]
fn a_failed_first_pass_leaves_no_run_with_fields() {
    let env = changed_branch();
    let output = pass_start(
        &env,
        &[
            "--task-type",
            "bug",
            "--reviewers",
            "/nonexistent/reviewers.json",
        ],
    );
    assert!(!output.status.success());
    assert!(
        env.run(&["status", "--full"])["runs"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_review_document_without_the_fields_still_loads_and_takes_them() {
    let env = changed_branch();
    let started = json(&pass_start(
        &env,
        &["--task-type", "bug", "--risk", "low", "--implementer", "m"],
    ));
    let run = started["run"].as_str().unwrap().to_owned();
    end_pass(&env, &run, "c1p0");
    // The document as an earlier build wrote it: none of the new keys.
    edit_document(&env, |document| {
        let run = &mut document["runs"][0];
        run.as_object_mut().unwrap().remove("task_type");
        run.as_object_mut().unwrap().remove("implementer");
        run["passes"][0].as_object_mut().unwrap().remove("risk");
    });
    let shown = env.run(&["show", &run]);
    assert!(shown["run"].get("task_type").is_none());
    assert!(shown["run"]["passes"][0].get("risk").is_none());
    assert_eq!(
        env.run(&["status", "--full"])["runs"][0]["id"],
        run.as_str()
    );
    // It takes writes, and a later pass without fields leaves it without.
    let next = env.run(&[
        "pass",
        "start",
        "--run",
        &run,
        "--kind",
        "fix-check",
        "--risk",
        "high",
    ]);
    assert_eq!(next["pass"]["risk"], "high");
    let shown = env.run(&["show", &run]);
    assert!(shown["run"].get("task_type").is_none());
    assert!(shown["run"]["passes"][0].get("risk").is_none());
    assert_eq!(shown["run"]["passes"][1]["risk"], "high");
}

#[test]
fn unset_review_fields_are_not_written_to_the_document() {
    let env = changed_branch();
    json(&pass_start(&env, &[]));
    edit_document(&env, |document| {
        let text = document.to_string();
        for key in ["task_type", "implementer", "risk", "round"] {
            assert!(!text.contains(&format!("\"{key}\"")), "{key} was written");
        }
    });
}

#[test]
fn qa_fields_are_stored_and_shown_where_qa_runs_print() {
    let env = changed_branch();
    let started = qa(
        &env,
        &[
            "run",
            "start",
            "--implementer",
            "claude-sonnet-5-5",
            "--round",
            "2",
        ],
    );
    let run = started["run"].as_str().unwrap().to_owned();
    assert_eq!(started["implementer"], "claude-sonnet-5-5");
    assert_eq!(started["round"], 2);
    qa(
        &env,
        &[
            "check",
            "--run",
            &run,
            "--name",
            "login",
            "--outcome",
            "pass",
        ],
    );

    let shown = qa(&env, &["show", &run]);
    assert_eq!(shown["run"]["implementer"], "claude-sonnet-5-5");
    assert_eq!(shown["run"]["round"], 2);

    let list = qa(&env, &["list"]);
    assert_eq!(list["runs"][0]["id"], run.as_str());
    assert_eq!(list["runs"][0]["implementer"], "claude-sonnet-5-5");
    assert_eq!(list["runs"][0]["round"], 2);

    let ended = qa(&env, &["run", "end", "--run", &run]);
    let listed = &ended["status"]["qa"]["runs"][0];
    assert_eq!(listed["round"], 2);
    assert_eq!(listed["implementer"], "claude-sonnet-5-5");
}

#[test]
fn absent_qa_fields_print_nothing() {
    let env = changed_branch();
    let started = qa(&env, &["run", "start"]);
    let run = started["run"].as_str().unwrap().to_owned();
    for field in ["implementer", "round"] {
        assert!(started.get(field).is_none(), "{field}");
    }
    let shown = qa(&env, &["show", &run]);
    let list = qa(&env, &["list"]);
    for field in ["implementer", "round"] {
        assert!(shown["run"].get(field).is_none(), "{field}");
        assert!(list["runs"][0].get(field).is_none(), "{field}");
    }
}

#[test]
fn invalid_qa_values_are_rejected() {
    let env = changed_branch();
    for round in ["0", "-1", "two", "1.5", ""] {
        let output = qa_exec(&env, &["run", "start", "--round", round]);
        assert_eq!(output.status.code(), Some(2), "round {round:?}");
    }
    for implementer in ["", "   ", "a\nb"] {
        let output = qa_exec(&env, &["run", "start", "--implementer", implementer]);
        assert_eq!(output.status.code(), Some(2), "{implementer:?}");
        assert!(
            output.stderr_text().contains("--implementer"),
            "{implementer:?}"
        );
    }
    assert!(qa(&env, &["list"])["runs"].as_array().unwrap().is_empty());
}

#[test]
fn a_qa_document_without_the_fields_still_loads() {
    let env = changed_branch();
    let started = qa(
        &env,
        &["run", "start", "--implementer", "m", "--round", "1"],
    );
    let run = started["run"].as_str().unwrap().to_owned();
    edit_document(&env, |document| {
        let run = document["qa_runs"][0].as_object_mut().unwrap();
        run.remove("implementer");
        run.remove("round");
    });
    let shown = qa(&env, &["show", &run]);
    assert!(shown["run"].get("round").is_none());
    qa(
        &env,
        &[
            "check",
            "--run",
            &run,
            "--name",
            "login",
            "--outcome",
            "pass",
        ],
    );
    let list = qa(&env, &["list"]);
    assert_eq!(list["runs"][0]["id"], run.as_str());
    assert!(list["runs"][0].get("implementer").is_none());
}

#[test]
fn help_describes_the_fields() {
    let env = changed_branch();
    let review = env.text(&["pass", "start", "--help"]);
    for text in ["--task-type", "--risk", "--implementer", "design", "high"] {
        assert!(review.contains(text), "{text}");
    }
    let output = qa_exec(&env, &["run", "start", "--help"]);
    let help = output.stdout_text();
    for text in ["--implementer", "--round"] {
        assert!(help.contains(text), "{text}");
    }
}

/// A target written without `issue` (any run, QA run or check started without the flag) loads,
/// takes more writes, and never gains the key.
#[test]
fn a_target_without_issue_fields_loads_and_stays_without_them() {
    let env = changed_branch();
    let started = json(&pass_start(&env, &[]));
    let run = started["run"].as_str().unwrap().to_owned();
    let qa_run = qa(&env, &["run", "start"])["run"]
        .as_str()
        .unwrap()
        .to_owned();
    qa(
        &env,
        &[
            "check",
            "--run",
            &qa_run,
            "--name",
            "one",
            "--outcome",
            "pass",
        ],
    );
    // Written by this build and read back by it, as a store from before the field would be.
    edit_document(&env, |document| {
        assert!(document["runs"][0].get("issue").is_none(), "{document}");
        assert!(document["qa_runs"][0].get("issue").is_none(), "{document}");
        assert!(
            document["qa_runs"][0]["checks"][0].get("issue").is_none(),
            "{document}"
        );
    });
    qa(
        &env,
        &[
            "check",
            "--run",
            &qa_run,
            "--name",
            "two",
            "--outcome",
            "fail",
        ],
    );
    end_pass(&env, &run, "c1p0");
    assert!(env.run(&["show", &run])["run"].get("issue").is_none());
    assert!(qa(&env, &["list"])["runs"][0].get("issue").is_none());
    edit_document(&env, |document| {
        assert!(document["runs"][0].get("issue").is_none(), "{document}");
        assert!(
            document["qa_runs"][0]["checks"][1].get("issue").is_none(),
            "{document}"
        );
    });
}

#[test]
fn a_simple_reviewer_id_is_accepted_and_numbering_continues_from_r_n() {
    let env = changed_branch();
    let started = env.run_stdin(
        &["pass", "start", "--kind", "full", "--reviewers", "-"],
        r#"[{"id":"w1","model":"m1","harness":"codex"},{"id":"r2","model":"m1","harness":"codex"},{"id":"fix-up","model":"m1","harness":"codex"},{"model":"m1","harness":"codex"}]"#,
    );
    let ids: Vec<&str> = started["pass"]["reviewers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|reviewer| reviewer["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["w1", "r2", "fix-up", "r3"]);
    let run = started["run"].as_str().unwrap();
    let found = env.run_stdin(
        &[
            "pass",
            "end",
            "--run",
            run,
            "--pass",
            "c1p0",
            "--findings",
            "-",
            "--reviewer",
            "w1",
        ],
        r#"{"type":"nit","path":"a.txt","line":3,"scenario":"Rename it."}"#,
    );
    assert_eq!(found["added"][0], format!("{run}.c1p0.w1.f1"));
}

#[test]
fn a_bad_reviewer_id_says_what_an_id_looks_like() {
    let env = changed_branch();
    for id in ["W1", "a.b", "1x", "w_1", ""] {
        let error = env.usage_fail_with(
            &["pass", "start", "--kind", "full", "--reviewers", "-"],
            Some(&format!(
                r#"[{{"id":"{id}","model":"m1","harness":"codex"}}]"#
            )),
        );
        assert!(
            error.contains("reviewer id must be lowercase letters, digits and hyphens"),
            "{id}: {error}"
        );
    }
}

#[test]
fn an_agent_author_error_lists_the_open_pass_reviewers() {
    let env = changed_branch();
    let no_model = ["comment", "--body", "x", "--effort", "high"];
    let no_harness = ["comment", "--body", "x", "--model", "m1"];
    for (flags, flag) in [(no_model, "--model"), (no_harness, "--harness")] {
        let error = env.usage_fail_with(&flags, None);
        assert!(
            error.contains(&format!(
                "an agent author needs {flag} (or AGT_{}), or a stored --reviewer",
                flag.trim_start_matches("--").to_uppercase()
            )),
            "{error}"
        );
        assert!(!error.contains("candidates"), "no pass is open: {error}");
    }
    let started = env.run_stdin(
        &["pass", "start", "--kind", "full", "--reviewers", "-"],
        r#"[{"model":"m1","harness":"codex"},{"model":"m2","harness":"codex"}]"#,
    );
    let run = started["run"].as_str().unwrap();
    let pass = started["pass"]["id"].as_str().unwrap();
    let listed = format!("candidates: {run}.{pass}.r1, {run}.{pass}.r2");
    for (flags, flag) in [(no_model, "--model"), (no_harness, "--harness")] {
        let error = env.usage_fail_with(&flags, None);
        assert!(
            error.contains(&format!(
                "an agent author needs {flag} (or AGT_{}), or a stored --reviewer; {listed}",
                flag.trim_start_matches("--").to_uppercase()
            )),
            "{error}"
        );
    }
    env.run(&["pass", "end", "--run", run, "--pass", pass]);
    let error = env.usage_fail_with(&no_model, None);
    assert!(!error.contains("candidates"), "the pass ended: {error}");
}

#[test]
fn a_qa_agent_author_error_names_model_and_harness_not_reviewer() {
    let env = changed_branch();
    env.run_stdin(
        &["pass", "start", "--kind", "full", "--reviewers", "-"],
        r#"[{"model":"m1","harness":"codex"}]"#,
    );
    let output = qa_exec(&env, &["run", "start", "--harness", "codex"]);
    assert_eq!(output.status.code(), Some(2));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        error.contains(
            "an agent author needs --model (or AGT_MODEL); QA takes --model and --harness"
        ),
        "{error}"
    );
    assert!(!error.contains("--reviewer"), "{error}");
    assert!(!error.contains("candidates"), "{error}");
}

#[test]
fn no_author_names_the_human_and_the_agent_route() {
    let env = changed_branch();
    env.run(&["comment", "--body", "t", "--author", "bob"]);
    env.git(&["config", "user.name", ""]);
    let review = "no author: a human passes --author or sets git user.name; \
                  an agent author needs --model (or AGT_MODEL), or a stored --reviewer";
    let commands = [
        vec!["comment", "--body", "x"],
        vec!["reply", "h1", "--body", "x"],
        vec!["resolve", "h1"],
    ];
    for args in &commands {
        let error = env.usage_fail_with(args, None);
        assert!(error.contains(review), "{args:?}: {error}");
        assert!(!error.contains("candidates"), "{args:?}: {error}");
    }
    let qa_message = "no author: a human passes --author or sets git user.name; \
                      an agent author needs --model (or AGT_MODEL); QA takes --model and --harness";
    for args in [vec!["run", "start"], vec!["comment", "--body", "x"]] {
        let output = qa_exec(&env, &args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(
            output.stderr_text().contains(qa_message),
            "{args:?}: {}",
            output.stderr_text()
        );
    }
    let (run, pass) = started_pass(&env);
    let error = env.usage_fail_with(&commands[0], None);
    assert!(
        error.contains(&format!("{review}; candidates: {run}.{pass}.r1")),
        "{error}"
    );
    let (other, other_pass) = started_pass(&env);
    let error = env.usage_fail_with(&commands[0], None);
    assert!(
        error.contains(&format!(
            "{review}; candidates: {run}.{pass}.r1, {other}.{other_pass}.r1"
        )),
        "{error}"
    );
}

#[test]
fn an_open_pass_without_reviewers_leaves_no_dangling_list() {
    let env = changed_branch();
    env.run(&["pass", "start", "--kind", "full"]);
    let error = env.usage_fail_with(&["comment", "--body", "x", "--model", "m1"], None);
    assert!(error.contains("an agent author needs --harness"), "{error}");
    assert!(
        error_message(&error).ends_with("or a stored --reviewer"),
        "{error}"
    );
}

#[test]
fn an_empty_author_or_fixed_says_it_is_empty() {
    let env = changed_branch();
    env.run(&["comment", "--body", "t", "--author", "bob"]);
    let cases: [(&[&str], &str); 4] = [
        (
            &["comment", "--body", "x", "--author", ""],
            "--author must not be empty",
        ),
        (
            &["comment", "--body", "x", "--author", "", "--model", "m1"],
            "--author must not be empty",
        ),
        (
            &["resolve", "h1", "--fixed", ""],
            "--fixed must not be empty",
        ),
        (
            &["comment", "--body", "x", "--reviewer", ""],
            "--reviewer must not be empty",
        ),
    ];
    for (args, expected) in cases {
        let error = env.usage_fail_with(args, None);
        assert!(error.contains(expected), "{args:?}: {error}");
    }
}

#[test]
fn a_bare_reviewer_id_expands_to_the_only_open_pass_that_has_it() {
    let env = changed_branch();
    let error = env.usage_fail_with(&["comment", "--body", "x", "--reviewer", "fix"], None);
    assert!(
        error_message(&error).ends_with(
            "--reviewer fix: no open pass has that reviewer; name one as <run>.<pass>.<reviewer>"
        ),
        "{error}"
    );
    let first = env.run_stdin(
        &["pass", "start", "--kind", "full", "--reviewers", "-"],
        r#"[{"model":"m1","harness":"codex"},{"model":"m2","harness":"codex"}]"#,
    );
    let (run, pass) = (
        first["run"].as_str().unwrap().to_owned(),
        first["pass"]["id"].as_str().unwrap().to_owned(),
    );
    let author = |args: &[&str]| env.run(args)["thread"]["comments"][0]["author"].clone();
    let named = author(&["comment", "--body", "x", "--reviewer", "r2"]);
    assert_eq!(named["model"], "m2");
    assert_eq!(named["reviewer"], "r2");
    assert_eq!(named["run"], run.as_str());
    assert_eq!(named["pass"], pass.as_str());
    let full = format!("{run}.{pass}.r1");
    assert_eq!(
        author(&["comment", "--body", "x", "--reviewer", &full])["model"],
        "m1"
    );

    let error = env.usage_fail_with(&["comment", "--body", "x", "--reviewer", "fix"], None);
    assert!(
        error.contains("--reviewer fix: no open pass has that reviewer")
            && error.contains(&format!("{run}.{pass}.r1, {run}.{pass}.r2")),
        "{error}"
    );

    let second = env.run_stdin(
        &["pass", "start", "--kind", "full", "--reviewers", "-"],
        r#"[{"id":"fix","model":"m3","harness":"codex"},{"id":"r1","model":"m4","harness":"codex"}]"#,
    );
    let other = second["run"].as_str().unwrap();
    assert_eq!(
        author(&["comment", "--body", "x", "--reviewer", "fix"])["model"],
        "m3"
    );
    let error = env.usage_fail_with(&["comment", "--body", "x", "--reviewer", "r1"], None);
    assert!(
        error.contains("several open passes have that reviewer")
            && error.contains(&format!("{run}.{pass}.r1, {other}."))
            && error.contains(".r1"),
        "{error}"
    );
    let short = format!("{run}.{pass}");
    let error = env.usage_fail_with(&["comment", "--body", "x", "--reviewer", &short], None);
    assert!(
        error.contains(&format!(
            "--reviewer {short}: must be <run>.<pass>.<reviewer>"
        )),
        "{error}"
    );
    let missing = format!("{run}.{pass}.r9");
    let args = ["comment", "--body", "x", "--reviewer", &missing];
    let error = env.fail(&args, None);
    assert!(
        error.contains(&format!(
            "--reviewer {missing}: pass {run}.{pass} has no reviewer r9 (it has r1, r2); an agent author needs --model"
        )),
        "{error}"
    );
    let named = env.run(&[&args[..], &["--model", "m9", "--harness", "codex"]].concat());
    assert_eq!(named["thread"]["comments"][0]["author"]["reviewer"], "r9");
    let long = "x".repeat(60);
    let error = env.usage_fail_with(&["comment", "--body", "x", "--reviewer", &long], None);
    assert!(
        error.contains(&format!("--reviewer {}…", "x".repeat(37))),
        "{error}"
    );
    assert!(!error.contains(&long), "{error}");
}

fn started_pass(env: &Env) -> (String, String) {
    let started = env.run_stdin(
        &["pass", "start", "--kind", "full", "--reviewers", "-"],
        r#"[{"model":"m1","harness":"codex"}]"#,
    );
    (
        started["run"].as_str().unwrap().to_owned(),
        started["pass"]["id"].as_str().unwrap().to_owned(),
    )
}

#[test]
fn review_run_is_optional_when_the_target_has_one_open_run() {
    let env = changed_branch();
    let (run, pass) = started_pass(&env);
    let ended = env.run(&["pass", "end", "--pass", &pass]);
    assert_eq!(ended["id"], pass.as_str());
    assert_eq!(ended["run"], run.as_str());
    let second = env.run(&["pass", "start", "--run", &run, "--kind", "fix-check"]);
    let aborted = env.run(&["pass", "abort", "--yes"]);
    assert_eq!(aborted["aborted"], second["pass"]["id"]);
    let end = env.run(&["run", "end"]);
    assert_eq!(end["id"], run.as_str());
    assert_eq!(end["run"], run.as_str());

    let (first, _) = started_pass(&env);
    let (other, _) = started_pass(&env);
    for args in [
        vec!["run", "end"],
        vec!["pass", "end", "--pass", "c1p0"],
        vec!["pass", "abort", "--yes"],
    ] {
        let error = env.usage_fail(&args);
        assert!(error.contains("--run is needed"), "{error}");
        assert!(error.contains("2 open runs"), "{error}");
        assert!(error.contains(&first) && error.contains(&other), "{error}");
    }
}

#[test]
fn a_finding_takes_body_for_scenario_and_a_parse_error_lists_the_fields() {
    let env = changed_branch();
    let (run, pass) = started_pass(&env);
    let args = [
        "pass",
        "end",
        "--run",
        &run,
        "--pass",
        &pass,
        "--findings",
        "-",
    ];
    let error = env.usage_fail_with(&args, Some(r#"{"type":"nit","path":"a.txt","line":3}"#));
    assert!(error.contains("finding 0: "), "{error}");
    assert!(error.contains("missing field `scenario`"), "{error}");
    assert!(error.contains("scenario (or body) are required"), "{error}");
    assert!(error.contains("severity, path, line"), "{error}");
    let ended = env.run_stdin(
        &args,
        r#"[{"type":"nit","path":"a.txt","line":3,"body":"Rename it.","reviewer":"r1"}]"#,
    );
    assert_eq!(ended["added"][0], format!("{run}.{pass}.r1.f1"));
}

#[test]
fn usage_takes_reviewer_or_role_as_one_field() {
    let env = changed_branch();
    let (run, pass) = started_pass(&env);
    let ended = env.run_stdin(
        &[
            "pass",
            "end",
            "--run",
            &run,
            "--pass",
            &pass,
            "--findings",
            "-",
        ],
        r#"{"findings":[],"usage":[{"role":"r1","tokens":10}]}"#,
    );
    assert_eq!(ended["pass"]["reviewers"][0]["usage"]["tokens"], 10);
    let (other, _) = started_pass(&env);
    let error = env.usage_fail_with(
        &[
            "pass",
            "end",
            "--run",
            &other,
            "--pass",
            "c1p0",
            "--findings",
            "-",
        ],
        Some(r#"{"findings":[],"usage":[{"tokens":10}]}"#),
    );
    assert!(error.contains("missing field `reviewer`"), "{error}");
    assert!(!error.contains("`who`"), "{error}");
    assert!(
        error.contains("each entry takes reviewer or role"),
        "{error}"
    );
    let usage = env.path("usage.json");
    std::fs::write(
        &usage,
        r#"[{"reviewer":"main","tokens":5},{"role":"fix","tokens":6}]"#,
    )
    .unwrap();
    let ended = env.run(&[
        "run",
        "end",
        "--run",
        &run,
        "--usage",
        usage.to_str().unwrap(),
    ]);
    assert_eq!(ended["spent"]["main_tokens"], 11, "{ended}");
}

#[test]
fn an_empty_value_error_names_the_flag() {
    let env = changed_branch();
    started_pass(&env);
    for (args, flag) in [
        (vec!["comment", "--author", "al", "--body", " "], "--body"),
        (vec!["resolve", "x", "--rejected", " "], "--rejected"),
        (vec!["resolve", "x", "--not-fixed", " "], "--not-fixed"),
    ] {
        let error = env.usage_fail_with(&args, None);
        assert!(
            error.contains(&format!("{flag} must not be empty")),
            "{flag}: {error}"
        );
    }
    let run = qa(&env, &["run", "start"])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let output = qa_exec(
        &env,
        &[
            "check",
            "--run",
            &run,
            "--name",
            "n",
            "--outcome",
            "pass",
            "--note",
            " ",
        ],
    );
    assert!(
        output.stderr_text().contains("--note must not be empty"),
        "{}",
        output.stderr_text()
    );
}

#[test]
fn head_on_a_branch_target_is_accepted_by_pass_start_and_run_end_only_at_the_branch_head() {
    let env = changed_branch();
    let (run, pass) = started_pass(&env);
    env.run(&["pass", "end", "--run", &run, "--pass", &pass]);
    let head = env.git(&["rev-parse", "HEAD"]);
    let ended = env.run(&["run", "end", "--run", &run, "--head", "HEAD"]);
    assert_eq!(ended["repaired_head"], head.as_str());
    let (run, _) = started_pass(&env);
    let parent = env.git(&["rev-parse", "HEAD~1"]);
    let error = env.fail(&["run", "end", "--run", &run, "--head", &parent], None);
    assert!(
        error.contains("is not the head of branch target"),
        "{error}"
    );
    assert!(error.contains(&head), "{error}");
    let error = env.fail(
        &[
            "pass",
            "start",
            "--run",
            &run,
            "--kind",
            "fix-check",
            "--head",
            &parent,
        ],
        None,
    );
    assert!(
        error.contains("is not the head of branch target"),
        "{error}"
    );
    // `status` only evaluates the commit, so any commit is accepted.
    assert_eq!(
        env.run(&["status", "--head", &parent])["head"],
        parent.as_str()
    );
}

/// What Claude Code 2.1.333 sets for every command of its main session and its sub-agents.
const CLAUDE_ENV: [(&str, &str); 5] = [
    ("AI_AGENT", "claude-code_2-1-333_agent"),
    ("CLAUDECODE", "1"),
    ("CLAUDE_CODE_EXECPATH", "/opt/claude/versions/2.1.9"),
    ("CLAUDE_CODE_SESSION_ID", "11111111-aaaa"),
    ("CLAUDE_EFFORT", "high"),
];

fn qa_with(env: &Env, args: &[&str], vars: &[(&str, &str)]) -> Output {
    env.bin(&env.repo)
        .arg("qa")
        .args(args)
        .envs(vars.iter().copied())
        .output()
        .unwrap()
}

fn tester(env: &Env, args: &[&str], vars: &[(&str, &str)]) -> Value {
    let mut all = vec!["run", "start"];
    all.extend(args);
    let output = qa_with(env, &all, vars);
    assert!(output.status.success(), "{}", output.stderr_text());
    json(&output)["tester"].clone()
}

#[test]
fn the_agent_identity_env_fills_what_flags_leave() {
    let env = changed_branch();
    let vars = [
        ("AGT_MODEL", "m-env"),
        ("AGT_EFFORT", "low"),
        ("AGT_HARNESS", "h-env"),
        ("AGT_HARNESS_VERSION", "9.9"),
        ("AGT_SESSION", "s-env"),
    ];
    // A flag is the agent's intent; the environment fills the rest.
    let who = tester(&env, &["--effort", "max"], &vars);
    assert_eq!(who["model"], "m-env");
    assert_eq!(who["effort"], "max");
    assert_eq!(who["harness"], "h-env");
    assert_eq!(who["harness_version"], "9.9");
    assert_eq!(who["session"], "s-env");
    // Flags win over the environment.
    let who = tester(&env, &["--model", "m1", "--harness", "codex"], &vars);
    assert_eq!(who["model"], "m1");
    assert_eq!(who["harness"], "codex");
    // The environment alone is no intent: the human default stays, and `--author` never conflicts.
    let who = tester(&env, &[], &vars);
    assert!(who["login"].is_string(), "{who}");
    assert!(who.get("model").is_none(), "{who}");
    let commented = env.run_with(&["comment", "--author", "al", "--body", "x"], None, &vars);
    assert_eq!(commented["thread"]["comments"][0]["author"]["login"], "al");
    // No flag and no git user.name: the environment names the agent.
    let who = tester(
        &env,
        &[],
        &[vars[0], vars[2], ("GIT_CONFIG_GLOBAL", "/dev/null")],
    );
    assert_eq!(who["model"], "m-env", "{who}");
}

/// Stores reviewer r1 for a run's second pass, after the first pass stored `first`.
fn second_pass_reviewer(env: &Env, first: &str, second: &str) -> Value {
    let started = env.run_stdin(
        &["pass", "start", "--kind", "full", "--reviewers", "-"],
        first,
    );
    let run = started["run"].as_str().unwrap().to_owned();
    let pass = started["pass"]["id"].as_str().unwrap().to_owned();
    env.run(&["pass", "end", "--run", &run, "--pass", &pass]);
    let next = env.run_stdin(
        &[
            "pass",
            "start",
            "--run",
            &run,
            "--kind",
            "fix-check",
            "--reviewers",
            "-",
        ],
        second,
    );
    next["pass"]["reviewers"][0].clone()
}

const CLAUDE_R1: &str = r#"[{"id":"r1","model":"m1","harness":"claude-code","effort":"high","harness_version":"2.1.0","session":"S1"}]"#;

#[test]
fn a_reviewer_of_another_harness_does_not_inherit_the_stored_identity_fields() {
    let env = changed_branch();
    let reviewer = second_pass_reviewer(
        &env,
        CLAUDE_R1,
        r#"[{"id":"r1","model":"m2","harness":"codex"}]"#,
    );
    assert_eq!(reviewer["harness"], "codex", "{reviewer}");
    assert_eq!(reviewer["model"], "m2", "{reviewer}");
    assert_eq!(reviewer["effort"], "default", "{reviewer}");
    assert!(reviewer["harness_version"].is_null(), "{reviewer}");
    assert!(reviewer["session"].is_null(), "{reviewer}");
}

#[test]
fn a_reviewer_of_the_same_harness_still_inherits_the_stored_identity_fields() {
    let env = changed_branch();
    let reviewer = second_pass_reviewer(
        &env,
        CLAUDE_R1,
        r#"[{"id":"r1","model":"m2","harness":"claude-code"}]"#,
    );
    assert_eq!(reviewer["effort"], "high", "{reviewer}");
    assert_eq!(reviewer["harness_version"], "2.1.0", "{reviewer}");
    assert_eq!(reviewer["session"], "S1", "{reviewer}");
}

#[test]
fn a_comment_signed_with_a_reviewer_of_another_harness_inherits_none_of_its_fields() {
    let env = changed_branch();
    let first = env.run_stdin(
        &["pass", "start", "--kind", "full", "--reviewers", "-"],
        CLAUDE_R1,
    );
    let run = first["run"].as_str().unwrap().to_owned();
    let pass = first["pass"]["id"].as_str().unwrap().to_owned();
    let reviewer = format!("{run}.{pass}.r1");
    let commented = env.run(&[
        "comment",
        "--body",
        "x",
        "--reviewer",
        &reviewer,
        "--model",
        "m2",
        "--harness",
        "codex",
    ]);
    let author = &commented["thread"]["comments"][0]["author"];
    assert_eq!(author["harness"], "codex", "{author}");
    assert_eq!(author["model"], "m2", "{author}");
    assert_eq!(author["effort"], "default", "{author}");
    assert!(author["harness_version"].is_null(), "{author}");
    assert!(author["session"].is_null(), "{author}");
}

#[test]
fn a_stored_reviewer_beats_the_env_for_the_agent_identity() {
    let env = changed_branch();
    let (run, pass) = started_pass(&env);
    let reviewer = format!("{run}.{pass}.r1");
    let vars = [
        ("AGT_MODEL", "m-env"),
        ("AGT_HARNESS", "h-env"),
        ("AGT_SESSION", "s-env"),
    ];
    let comment = |vars: &[(&str, &str)]| {
        let commented = env.run_with(
            &["comment", "--body", "x", "--reviewer", &reviewer],
            None,
            vars,
        );
        commented["thread"]["comments"][0]["author"].clone()
    };
    let author = comment(&vars);
    assert_eq!(author["model"], "m1", "{author}");
    assert_eq!(author["harness"], "codex", "{author}");
    assert!(author["session"].is_null(), "{author}");
    // The stored harness is the detected one, so the environment fills the gap it leaves.
    let author = comment(&[
        ("AGT_MODEL", "m-env"),
        ("AGT_HARNESS", "codex"),
        ("AGT_SESSION", "s-env"),
    ]);
    assert_eq!(author["model"], "m1", "{author}");
    assert_eq!(author["session"], "s-env", "{author}");
    let author = comment(&CLAUDE_ENV);
    assert_eq!(author["harness"], "codex", "{author}");
    assert!(author["session"].is_null(), "{author}");
    assert!(author["harness_version"].is_null(), "{author}");
}

#[test]
fn claude_code_gives_harness_version_session_and_effort_only_to_its_own_harness() {
    let env = changed_branch();
    let who = tester(&env, &["--model", "m1"], &CLAUDE_ENV);
    assert_eq!(who["harness"], "claude-code");
    assert_eq!(who["harness_version"], "2.1.9");
    assert_eq!(who["session"], "11111111-aaaa");
    assert_eq!(who["effort"], "high");
    // The model comes from a flag or AGT_MODEL, never from Claude Code's session.
    let output = qa_with(&env, &["run", "start", "--effort", "max"], &CLAUDE_ENV);
    assert_eq!(output.status.code(), Some(2));
    let error = output.stderr_text();
    assert!(
        error.contains("an agent author needs --model (or AGT_MODEL)"),
        "{error}"
    );
    // Another harness takes none of Claude Code's version, session or effort.
    let who = tester(
        &env,
        &["--model", "gpt-5", "--harness", "codex"],
        &CLAUDE_ENV,
    );
    assert_eq!(who["harness"], "codex");
    assert_eq!(who["effort"], "default");
    assert!(who["harness_version"].is_null(), "{who}");
    assert!(who["session"].is_null(), "{who}");
    // So does an AGT_HARNESS that names another harness.
    let mut vars = CLAUDE_ENV.to_vec();
    vars.push(("AGT_HARNESS", "mine"));
    let who = tester(&env, &["--model", "m1"], &vars);
    assert_eq!(who["harness"], "mine");
    assert_eq!(who["effort"], "default");
    assert!(who["harness_version"].is_null(), "{who}");
    assert!(who["session"].is_null(), "{who}");
}

#[test]
fn a_claude_code_path_that_is_no_version_gives_no_harness_version() {
    let env = changed_branch();
    let mut vars = CLAUDE_ENV.to_vec();
    vars.retain(|(name, _)| *name != "CLAUDE_CODE_EXECPATH");
    vars.push(("CLAUDE_CODE_EXECPATH", "/usr/local/bin/claude"));
    let who = tester(&env, &["--model", "m1"], &vars);
    assert_eq!(who["harness"], "claude-code", "{who}");
    assert_eq!(who["session"], "11111111-aaaa", "{who}");
    assert!(who["harness_version"].is_null(), "{who}");
}

#[test]
fn agt_variables_fill_for_a_flag_harness_unless_agt_harness_names_another() {
    let env = changed_branch();
    let flags = ["--model", "gpt-5", "--harness", "codex"];
    let filled = |extra: &[(&str, &str)]| {
        let mut vars = vec![
            ("AGT_EFFORT", "xhigh"),
            ("AGT_HARNESS_VERSION", "9.9"),
            ("AGT_SESSION", "s1"),
        ];
        vars.extend_from_slice(extra);
        tester(&env, &flags, &vars)
    };
    // No AGT_HARNESS: the variables fill what the flags leave.
    let who = filled(&[]);
    assert_eq!(who["effort"], "xhigh", "{who}");
    assert_eq!(who["harness_version"], "9.9", "{who}");
    assert_eq!(who["session"], "s1", "{who}");
    // The same harness fills too.
    let who = filled(&[("AGT_HARNESS", "codex")]);
    assert_eq!(who["session"], "s1", "{who}");
    // Another harness: the variables describe it, not the flag's.
    let who = filled(&[("AGT_HARNESS", "mine")]);
    assert_eq!(who["harness"], "codex", "{who}");
    assert_eq!(who["effort"], "default", "{who}");
    assert!(who["harness_version"].is_null(), "{who}");
    assert!(who["session"].is_null(), "{who}");
    // Under Claude Code the flag's harness takes the AGT_ variables but none of Claude Code's.
    let mut vars = CLAUDE_ENV.to_vec();
    vars.extend([("AGT_EFFORT", "xhigh"), ("AGT_SESSION", "s1")]);
    let who = tester(&env, &flags, &vars);
    assert_eq!(who["effort"], "xhigh", "{who}");
    assert_eq!(who["session"], "s1", "{who}");
    assert!(who["harness_version"].is_null(), "{who}");
}
