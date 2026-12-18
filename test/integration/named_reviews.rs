//! Named reviews: a pass belongs to a review (`code` by default). Every top-level status field
//! counts `code` passes only; `reviews` holds the others by name.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::support::{Env, OutputText};

/// `feat` with one commit above `main`.
fn setup() -> Env {
    let env = Env::with_branch();
    env.write("x.txt", "x\n");
    env.commit_all("feature");
    env
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.push(path);
        }
    }
    found.sort();
    found
}

/// The stored files' paths and contents.
fn stored(env: &Env) -> Vec<(PathBuf, Vec<u8>)> {
    files(&env.state())
        .into_iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .map(|path| {
            let bytes = std::fs::read(&path).unwrap();
            (path, bytes)
        })
        .collect()
}

fn target_file(env: &Env) -> PathBuf {
    let key = env.run(&["status"])["target"].as_str().unwrap().to_owned();
    files(&env.state())
        .into_iter()
        .find(|path| path.file_name().unwrap() == format!("{key}.json").as_str())
        .unwrap()
}

#[test]
fn a_pass_without_a_name_is_code_and_stores_no_review_key() {
    let env = setup();
    env.review("full");
    let text = std::fs::read_to_string(target_file(&env)).unwrap();
    let target: Value = serde_json::from_str(&text).unwrap();
    let pass = &target["runs"][0]["passes"][0];
    assert!(pass.get("review").is_none(), "{pass}");
    assert_eq!(env.run(&["status"])["reviewed"], true);
    assert_eq!(env.run(&["status"])["reviews"], serde_json::json!({}));
}

#[test]
fn a_named_pass_counts_for_its_name_only_and_the_code_pass_for_the_top_level() {
    let env = setup();
    env.review_named("full", &["--review", "writing"]);
    let status = env.run(&["status"]);
    assert_eq!(status["reviewed"], false);
    assert_eq!(status["reviews_at_head"], 0);
    assert_eq!(status["covered_by"], serde_json::json!([]));
    assert_eq!(status["last_reviewed_head"], Value::Null);
    assert_eq!(status["already_reviewed"], 0);
    assert_eq!(status["reviews"]["writing"]["reviewed"], true);
    assert_eq!(status["reviews"]["writing"]["reviews_at_head"], 1);

    env.review("full");
    let status = env.run(&["status"]);
    assert_eq!(status["reviewed"], true);
    assert_eq!(status["reviews_at_head"], 1);
    assert_eq!(status["reviews"]["writing"]["reviewed"], true);
    assert_eq!(status["reviews"]["writing"]["reviews_at_head"], 1);
}

#[test]
fn a_new_commit_is_unreviewed_for_every_name_until_that_name_reviews_it() {
    let env = setup();
    env.review("full");
    env.review_named("full", &["--review", "writing"]);
    env.write("y.txt", "y\n");
    let newest = env.commit_all("newer");

    let status = env.run(&["status"]);
    assert_eq!(status["unreviewed_commits"], serde_json::json!([newest]));
    assert_eq!(
        status["reviews"]["writing"]["unreviewed_commits"],
        serde_json::json!([newest])
    );

    env.review_named("full", &["--review", "writing"]);
    let status = env.run(&["status"]);
    assert_eq!(
        status["reviews"]["writing"]["unreviewed_commits"],
        serde_json::json!([])
    );
    assert_eq!(status["reviews"]["writing"]["reviewed"], true);
    assert_eq!(status["unreviewed_commits"], serde_json::json!([newest]));
}

#[test]
fn status_review_prints_one_entry_also_without_a_pass_of_that_name() {
    let env = setup();
    let head = env.git(&["rev-parse", "HEAD"]);
    let entry = env.run(&["status", "--review", "writing"]);
    assert_eq!(entry["reviewed"], false);
    assert_eq!(entry["reviews_at_head"], 0);
    assert_eq!(entry["unreviewed_commits"], serde_json::json!([head]));
    // No entry is stored for it.
    assert_eq!(env.run(&["status"])["reviews"], serde_json::json!({}));

    env.review("full");
    let status = env.run(&["status"]);
    let code = env.run(&["status", "--review", "code"]);
    for field in [
        "reviewed",
        "reviews_at_head",
        "last_reviewed_head",
        "review_from",
        "unreviewed_commits",
    ] {
        assert_eq!(code[field], status[field], "{field}");
    }
}

#[test]
fn any_valid_name_works_and_an_invalid_one_fails_before_anything_is_written() {
    let env = setup();
    env.review_named("full", &["--review", "security"]);
    assert_eq!(
        env.run(&["status"])["reviews"]["security"]["reviewed"],
        true
    );

    let before = stored(&env);
    for name in ["Writing", "a.b", "", "1a", "a_b"] {
        let message = env.fail(
            &[
                "pass",
                "start",
                "--kind",
                "full",
                "--review",
                name,
                "--reviewers",
                "-",
            ],
            Some(r#"[{"model":"m","harness":"h"}]"#),
        );
        assert!(message.contains("review name"), "{name:?}: {message}");
        assert_eq!(stored(&env), before, "{name:?}");
    }
    let message = env.fail(
        &[
            "pass",
            "start",
            "--kind",
            "full",
            "--review",
            "A",
            "--dry-run",
        ],
        None,
    );
    assert!(message.contains("review name"), "{message}");
    let message = env.fail(&["status", "--review", "A.b"], None);
    assert!(message.contains("review name"), "{message}");
}

#[test]
fn a_fix_check_of_a_name_needs_a_full_pass_of_that_name() {
    let env = setup();
    let run = env.run_stdin(
        &["pass", "start", "--kind", "full", "--reviewers", "-"],
        r#"[{"model":"m","harness":"h"}]"#,
    )["run"]
        .as_str()
        .unwrap()
        .to_owned();
    env.run(&["pass", "end", "--run", &run, "--pass", "c1p0"]);
    let message = env.fail(
        &[
            "pass",
            "start",
            "--kind",
            "fix-check",
            "--run",
            &run,
            "--review",
            "writing",
            "--reviewers",
            "-",
        ],
        Some(r#"[{"model":"m","harness":"h"}]"#),
    );
    assert!(
        message.contains("full pass of the writing review"),
        "{message}"
    );
}

#[test]
fn a_named_pass_after_the_last_code_pass_leaves_run_end_repairs_to_code() {
    let env = setup();
    let reviewers = r#"[{"model":"m","harness":"h"}]"#;
    let start = |extra: &[&str], kind: &str, run: Option<&str>| {
        let mut args = vec!["pass", "start", "--kind", kind, "--reviewers", "-"];
        if let Some(run) = run {
            args.extend(["--run", run]);
        }
        args.extend(extra);
        env.run_stdin(&args, reviewers)
    };
    let first = start(&[], "full", None);
    let run = first["run"].as_str().unwrap().to_owned();
    env.run(&["pass", "end", "--run", &run, "--pass", "c1p0"]);
    env.write("m.txt", "m\n");
    let mid = env.commit_all("mid");
    let named = start(&["--review", "writing"], "full", Some(&run));
    let id = named["pass"]["id"].as_str().unwrap().to_owned();
    env.run(&["pass", "end", "--run", &run, "--pass", &id]);
    env.write("y.txt", "y\n");
    let fix = env.commit_all("fix");
    env.run(&["run", "end", "--run", &run]);

    let status = env.run(&["status", "--full"]);
    for sha in [&mid, &fix] {
        let repaired = status["commits"]
            .as_array()
            .unwrap()
            .iter()
            .find(|commit| commit["sha"] == sha.as_str())
            .unwrap();
        assert_eq!(repaired["match"], "repair", "{repaired}");
    }
    assert_eq!(status["reviews_at_head"], 0);
}

#[test]
fn the_local_merge_review_gate_refuses_a_branch_with_only_a_writing_pass() {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("first");
    env.git(&["switch", "-q", "-c", "feat"]);
    env.write("b.txt", "b\n");
    let sha = env.commit_all("feature");
    env.git(&["switch", "-q", "main"]);

    let attempt = |env: &Env| {
        env.bin(&env.repo)
            .env("AGT_NOW", "1000000")
            .env("AGT_AUTO_MERGE_WAIT_SECS", "15")
            .args([
                "pr", "--local", "merge", "--sha", &sha, "--auto", "--", "feat",
            ])
            .output()
            .unwrap()
    };
    env.git(&["switch", "-q", "feat"]);
    env.review_named("full", &["--review", "writing"]);
    env.git(&["switch", "-q", "main"]);
    let output = attempt(&env);
    assert_eq!(output.status.code(), Some(3), "{}", output.stderr_text());
    assert!(
        output.stderr_text().contains("review:"),
        "{}",
        output.stderr_text()
    );
}

#[test]
fn a_repair_counts_only_for_the_name_of_a_pass_in_its_run() {
    let env = setup();
    env.review_named("full", &["--review", "writing"]);
    let started = env.run_stdin(
        &["pass", "start", "--kind", "full", "--reviewers", "-"],
        r#"[{"model":"m","harness":"h"}]"#,
    );
    let run = started["run"].as_str().unwrap().to_owned();
    env.run(&["pass", "end", "--run", &run, "--pass", "c1p0"]);
    env.write("y.txt", "y\n");
    let fix = env.commit_all("fix");
    env.run(&["run", "end", "--run", &run]);

    let status = env.run(&["status"]);
    assert_eq!(status["unreviewed_commits"], serde_json::json!([]));
    assert_eq!(
        status["reviews"]["writing"]["unreviewed_commits"],
        serde_json::json!([fix])
    );
}

#[test]
fn passes_of_other_names_do_not_move_a_names_cycle_or_overlap_report() {
    let env = setup();
    let reviewers = r#"[{"model":"m","harness":"h"}]"#;
    let started = env.run_stdin(
        &[
            "pass",
            "start",
            "--kind",
            "full",
            "--review",
            "writing",
            "--reviewers",
            "-",
        ],
        reviewers,
    );
    let run = started["run"].as_str().unwrap().to_owned();
    env.run(&["pass", "end", "--run", &run, "--pass", "c1p0"]);
    env.write("later.txt", "later\n");
    env.commit_all("later");
    let code = env.run_stdin(
        &[
            "pass",
            "start",
            "--kind",
            "full",
            "--run",
            &run,
            "--reviewers",
            "-",
        ],
        reviewers,
    );
    assert_eq!(code["pass"]["id"], "c2p0");
    // The writing pass is not an earlier review of the code pass starting.
    assert_eq!(
        code["already_reviewed"]["commits"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    env.run(&["pass", "end", "--run", &run, "--pass", "c2p0"]);

    // The fix check continues the writing pass, so it reads the commit after it.
    let dry = env.run_stdin(
        &[
            "pass",
            "start",
            "--kind",
            "fix-check",
            "--run",
            &run,
            "--review",
            "writing",
            "--reviewers",
            "-",
            "--dry-run",
        ],
        reviewers,
    );
    assert_eq!(dry["commit_count"], 1);
    let check = env.run_stdin(
        &[
            "pass",
            "start",
            "--kind",
            "fix-check",
            "--run",
            &run,
            "--review",
            "writing",
            "--reviewers",
            "-",
        ],
        reviewers,
    );
    assert_eq!(check["pass"]["id"], "c1p1");
    assert_eq!(check["pass"]["review"], "writing");
    env.run(&["pass", "end", "--run", &run, "--pass", "c1p1"]);

    let status = env.run(&["status", "--full"]);
    assert_eq!(
        status["runs"][0]["pass_reviews"],
        serde_json::json!({"c1p0": "writing", "c1p1": "writing"})
    );
}

#[test]
fn the_overlap_report_compares_against_passes_of_the_same_name() {
    let env = setup();
    env.review("full");
    let dry = |review: &str| {
        env.run(&[
            "pass",
            "start",
            "--kind",
            "full",
            "--review",
            review,
            "--dry-run",
        ])
    };
    assert_eq!(
        dry("code")["already_reviewed"]["commits"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        dry("writing")["already_reviewed"]["commits"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn a_full_pass_after_an_older_cycles_fix_check_opens_a_new_cycle() {
    let env = setup();
    let reviewers = r#"[{"model":"m","harness":"h"}]"#;
    let start = |kind: &str, review: &str, run: Option<&str>| {
        let mut args = vec![
            "pass",
            "start",
            "--kind",
            kind,
            "--review",
            review,
            "--reviewers",
            "-",
        ];
        if let Some(run) = run {
            args.extend(["--run", run]);
        }
        env.run_stdin(&args, reviewers)
    };
    let run = start("full", "writing", None)["run"]
        .as_str()
        .unwrap()
        .to_owned();
    let end = |id: &str| env.run(&["pass", "end", "--run", &run, "--pass", id]);
    end("c1p0");
    assert_eq!(start("full", "code", Some(&run))["pass"]["id"], "c2p0");
    end("c2p0");
    assert_eq!(
        start("fix-check", "writing", Some(&run))["pass"]["id"],
        "c1p1"
    );
    end("c1p1");
    let next = start("full", "code", Some(&run));
    assert_eq!(next["pass"]["id"], "c3p0");
    end("c3p0");
    env.run(&["run", "end", "--run", &run]);
}
