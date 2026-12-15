//! How many `git` processes the everyday read commands start, counted by a `git` in front of the
//! real one. Run from a linked worktree, where discovery costs the most.

use std::collections::HashSet;
use std::fs;

use crate::support::Env;

/// The arguments of every `git` call that `agt <args>` made in a linked worktree on a branch.
fn git_calls(args: &[&str]) -> Vec<String> {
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
    env.git(&["worktree", "add", "-q", &linked.to_string_lossy(), "topic"]);
    let log = env.path("git-calls.log");
    let path = env.git_wrapper(
        "counting-bin",
        &format!("echo \"$*\" >> '{}'\n", log.display()),
    );
    let output = env
        .bin(&linked)
        .env("PATH", path)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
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
