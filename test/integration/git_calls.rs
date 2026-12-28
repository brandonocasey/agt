//! How many `git` processes the everyday read commands start. A wrapper named `git` in front of
//! the real one counts them. Run from a linked worktree, where discovery costs the most.

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::process::Output;

use serde_json::{Value, json};

use crate::support::scenario::{end_first_pass, start_pass};
use crate::support::{Env, numbered};

/// The `git` calls that `agt <args>` made from a linked worktree on a branch.
fn git_calls(args: &[&str]) -> Vec<String> {
    let (output, calls) = run_counted(args, false);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    calls
}

/// Runs `agt <args>` in a linked worktree. The worktree is on a detached HEAD when `detached`.
/// Returns its output and the arguments of each `git` call it made.
fn run_counted(args: &[&str], detached: bool) -> (Output, Vec<String>) {
    let env = Env::new();
    env.bare_origin("git@github.com:acme/app.git");
    env.git(&["checkout", "-q", "-b", "topic"]);
    env.write("topic.txt", "topic\n");
    env.commit_all("topic");
    env.git(&["checkout", "-q", "main"]);
    // A parsable URL names the repository; one without it costs a `hash-object` call.
    env.git(&[
        "remote",
        "set-url",
        "origin",
        "https://github.com/acme/app.git",
    ]);
    let linked = env.path("linked");
    let linked_path = linked.to_string_lossy();
    let mut add = vec!["worktree", "add", "-q"];
    if detached {
        add.push("--detach");
    }
    add.extend([&*linked_path, "topic"]);
    env.git(&add);
    run_counted_in(&env, &linked, args)
}

/// Runs `agt <args>` in `dir`. Returns its output and the arguments of each `git` call it made.
fn run_counted_in(env: &Env, dir: &Path, args: &[&str]) -> (Output, Vec<String>) {
    let log = env.path("git-calls.log");
    let path = env.git_wrapper(
        "counting-bin",
        &format!("echo \"$*\" >> '{}'\n", log.display()),
    );
    let output = env.bin(dir).env("PATH", path).args(args).output().unwrap();
    let calls = fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    (output, calls)
}

fn assert_each_fact_once(calls: &[String]) {
    let distinct: HashSet<&String> = calls.iter().collect();
    assert_eq!(
        distinct.len(),
        calls.len(),
        "repeated git call in {calls:#?}"
    );
}

#[test]
fn review_list_starts_at_most_seven_git_processes() {
    let calls = git_calls(&["review", "list"]);
    assert!(calls.len() <= 7, "{calls:#?}");
    assert_each_fact_once(&calls);
}

#[test]
fn qa_list_starts_at_most_ten_git_processes() {
    let calls = git_calls(&["qa", "list"]);
    assert!(calls.len() <= 10, "{calls:#?}");
    assert_each_fact_once(&calls);
}

#[test]
fn review_setup_reads_the_review_status_once() {
    // Only the review status lists the commits of the range with their trees and parents.
    let listings = |args: &[&str]| {
        let calls = git_calls(args);
        calls
            .iter()
            .filter(|call| call.contains("%H%x00%T%x00%P"))
            .count()
    };
    let once = listings(&["review", "status"]);
    assert!(once > 0);
    assert_eq!(listings(&["--offline", "review", "setup"]), once);
}

#[test]
fn a_detached_head_is_read_in_one_git_call() {
    // `qa list` refuses a detached HEAD after asking for the branch.
    let (_, calls) = run_counted(&["qa", "list"], true);
    let head_reads = calls
        .iter()
        .filter(|call| {
            call.ends_with("symbolic-ref --quiet HEAD")
                || call.contains("HEAD --symbolic-full-name")
        })
        .count();
    assert_eq!(head_reads, 1, "{calls:#?}");
}

/// The `git` calls of `agt review status` on a branch with `reviews` ended reviews, each with a
/// fixed finding, and then a merge that nobody reviewed.
fn status_calls_after(reviews: u32) -> Vec<String> {
    let env = Env::with_branch().offline();
    for review in 1..=reviews {
        env.write("a.txt", &numbered(10, &[(3, &format!("three {review}"))]));
        env.commit_all("change");
        let run = start_pass(&env, r#"[{"model":"m","harness":"codex"}]"#, &[]);
        let findings =
            r#"[{"type":"bug","severity":"high","path":"a.txt","line":3,"scenario":"broken"}]"#;
        let ended = end_first_pass(&env, &run, findings);
        env.write("fix.txt", &format!("{review}\n"));
        let fix = env.commit_all("fix");
        env.run(&[
            "resolve",
            ended["added"][0].as_str().unwrap(),
            "--fixed",
            &fix,
        ]);
        env.run(&["run", "end", "--run", &run]);
    }
    env.git(&["switch", "-q", "main"]);
    env.write("a.txt", &numbered(10, &[(3, "main")]));
    env.commit_all("main change");
    env.git(&["switch", "-q", "feat"]);
    assert!(
        !env.git_status(&["merge", "-q", "main"]),
        "the merge conflicts"
    );
    env.write("a.txt", &numbered(10, &[(3, "both")]));
    let merge = env.commit_all("merge main");

    let (output, calls) = run_counted_in(&env, &env.repo, &["review", "status"]);
    let status: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(status["unreviewed_commits"], json!([merge]), "{status}");
    let fixed = status["fixed"]["threads"].as_array().unwrap();
    assert_eq!(fixed.len(), reviews as usize, "{status}");
    assert!(
        fixed.iter().all(|thread| thread["subject"] == "fix"),
        "{status}"
    );
    calls
}

#[test]
fn review_status_starts_no_git_process_per_past_review() {
    // Each repaired head and each commit with a thread still costs one call of its own.
    let batched = |reviews| {
        status_calls_after(reviews)
            .into_iter()
            .filter(|call| !call.contains("--is-ancestor") && !call.contains("diff -U0"))
            .collect::<Vec<_>>()
    };
    let (one, two) = (batched(1), batched(2));
    assert_eq!(one.len(), two.len(), "{one:#?}\n{two:#?}");
}
