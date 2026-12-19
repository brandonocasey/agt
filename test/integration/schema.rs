//! `agt schema`: the table must describe what the commands print.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::support::{Env, OutputText};

fn agt(env: &Env, args: &[&str]) -> Value {
    let output = env.bin(&env.repo).args(args).output().unwrap();
    assert!(
        output.status.code().is_some_and(|code| code <= 1),
        "agt {args:?}: {}",
        output.stderr_text()
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{}", output.stdout_text()))
}

fn type_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Every value `path` reaches in `value`; `None` when a plain key is missing.
fn reach<'a>(value: &'a Value, path: &[&str]) -> Option<Vec<&'a Value>> {
    let Some((head, rest)) = path.split_first() else {
        return Some(vec![value]);
    };
    if *head == "*" {
        let mut all = Vec::new();
        for item in value.as_array()? {
            all.extend(reach(item, rest)?);
        }
        return Some(all);
    }
    reach(value.get(head)?, rest)
}

/// The table's paths for `command`, checked against `actual`: same top-level keys, every path
/// there with a listed type.
#[track_caller]
fn conforms(command: &str, actual: &Value) {
    let shape = describe(command);
    let listed: BTreeSet<&str> = shape
        .iter()
        .map(|(path, _)| path.split('.').next().unwrap().trim_end_matches('?'))
        .collect();
    let real: BTreeSet<&str> = actual
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(listed, real, "top-level keys of `{command}`: {actual}");
    for (path, kinds) in &shape {
        let parts: Vec<&str> = path.split('.').collect();
        let found =
            reach(actual, &parts).unwrap_or_else(|| panic!("`{command}` lacks {path}: {actual}"));
        for value in found {
            assert!(
                kinds.split('|').any(|kind| kind == type_of(value)),
                "`{command}` {path} is {} not {kinds}",
                type_of(value)
            );
        }
    }
}

fn describe(command: &str) -> Vec<(String, String)> {
    let env = Env::new().offline();
    let mut args = vec!["schema"];
    args.extend(command.split(' '));
    let value = agt(&env, &args);
    value["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|field| {
            (
                field["path"].as_str().unwrap().to_owned(),
                field["type"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn repo() -> Env {
    let env = Env::new().offline();
    env.write("a.txt", "a\n");
    env.commit_all("first");
    env.git(&["checkout", "-q", "-b", "feat/x"]);
    env.write("b.txt", "b\n");
    env.commit_all("second");
    env
}

#[test]
fn the_table_matches_the_local_commands() {
    let env = repo();
    let created = agt(&env, &["issue", "create", "--title", "T", "--body", "B"]);
    conforms("issue create", &created);
    let key = created["key"].as_str().unwrap().to_owned();
    conforms("issue list", &agt(&env, &["issue", "list"]));
    conforms("issue show", &agt(&env, &["issue", "show", &key]));
    conforms("issue status", &agt(&env, &["issue", "status"]));

    conforms("pr list", &agt(&env, &["pr", "--local", "list"]));
    conforms("pr show", &agt(&env, &["pr", "--local", "show", "feat/x"]));

    conforms(
        "task create",
        &agt(&env, &["task", "create", "t1", "--objective", "o"]),
    );
    conforms("task show", &agt(&env, &["task", "show", "t1"]));
    conforms("task list", &agt(&env, &["task", "list"]));

    conforms("review run start", &agt(&env, &["review", "run", "start"]));
    let comment = agt(&env, &["review", "comment", "--body", "hi"]);
    conforms("review comment", &comment);
    conforms("review show", &agt(&env, &["review", "show", "h1"]));
    conforms("review list", &agt(&env, &["review", "list"]));
    conforms("review status", &agt(&env, &["review", "status"]));
    conforms("status", &agt(&env, &["status"]));

    conforms("worktree list", &agt(&env, &["worktree", "list"]));
    conforms("worktree port", &agt(&env, &["worktree", "port"]));
    conforms(
        "worktree trust list",
        &agt(&env, &["worktree", "trust", "list"]),
    );
    conforms(
        "check run",
        &agt(&env, &["check", "run", "--name", "t", "--", "true"]),
    );
    conforms(
        "branch check",
        &agt(&env, &["branch", "check", "--checks", "landable"]),
    );
    conforms("secrets", &agt(&env, &["secrets"]));
    conforms("config show", &agt(&env, &["config", "show"]));
    conforms("config check", &agt(&env, &["config", "check"]));
    conforms("schema", &agt(&env, &["schema", "pr", "list"]));
}

#[test]
fn rows_are_described_by_their_list() {
    let env = repo();
    let planted = format!(
        "token: {}{}\n",
        "ghp_", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8"
    );
    env.write("c.txt", &planted);
    env.git(&["add", "."]);
    let found = agt(&env, &["secrets"]);
    assert_eq!(found["count"], 1);
    conforms("secrets", &found);
}

#[test]
fn the_table_matches_the_check_commands() {
    let env = repo();
    let ran = env
        .bin(&env.repo)
        .args(["check", "run", "--name", "t", "--", "true"])
        .output()
        .unwrap();
    assert_eq!(ran.status.code(), Some(0));
    let listed = agt(&env, &["check", "list"]);
    assert_eq!(listed["count"], 1);
    conforms("check list", &listed);
    conforms("check status", &agt(&env, &["check", "status"]));
}

#[test]
fn an_unknown_command_is_a_usage_error() {
    let env = Env::new().offline();
    let output = env
        .bin(&env.repo)
        .args(["schema", "nope"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn no_argument_lists_every_command() {
    let env = Env::new().offline();
    let listed = agt(&env, &["schema"]);
    let names: Vec<&str> = listed["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["command"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"pr list") && names.contains(&"schema"));
    assert_eq!(listed["count"], names.len());
}
