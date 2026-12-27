//! `agt schema`: the table MUST describe what the commands print.

use std::collections::BTreeSet;
use std::io::Write;
use std::process::Stdio;

use serde_json::{Value, json};

use crate::support::steps::{Step, step};
use crate::support::{Env, OutputText};
use crate::{ci_wait, ci_watch};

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

/// Every value `path` reaches in `value`. A key missing below one that is there gives `None`, and
/// one missing higher up gives nothing to check, as under a `null`.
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
    match value.get(head) {
        Some(next) => reach(next, rest),
        None if value.is_object() && rest.is_empty() => None,
        None => Some(Vec::new()),
    }
}

/// Every key path `value` prints, `*` standing for the items of an array.
fn printed_paths(value: &Value, prefix: &str, found: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                found.insert(path.clone());
                printed_paths(item, &path, found);
            }
        }
        Value::Array(items) => {
            for item in items {
                printed_paths(item, &format!("{prefix}.*"), found);
            }
        }
        _ => {}
    }
}

/// The table's paths for `command`, checked against `actual`: every key path the command printed
/// is listed (or lies below a `.**` record), and every listed path is there with a listed type.
/// A path the table marks `dropped` may be missing from trimmed short output.
#[track_caller]
fn conforms(command: &str, actual: &Value) {
    let shape = describe(command);
    let dropped: Vec<String> = if actual["trimmed"] == true {
        marked(command)
            .into_iter()
            .filter(|(_, form)| form == "dropped")
            .map(|(path, _)| path)
            .collect()
    } else {
        Vec::new()
    };
    let mut printed = BTreeSet::new();
    printed_paths(actual, "", &mut printed);
    let table: BTreeSet<&str> = shape
        .iter()
        .map(|(path, _)| path.trim_end_matches('?'))
        .collect();
    let records: Vec<&str> = table
        .iter()
        .filter_map(|path| path.strip_suffix(".**"))
        .collect();
    let unlisted: Vec<&String> = printed
        .iter()
        .filter(|path| {
            !table.contains(path.as_str())
                && path.as_str() != "trimmed"
                && !path.ends_with("_chars")
                && !records
                    .iter()
                    .any(|record| path.starts_with(&format!("{record}.")))
        })
        .collect();
    assert!(
        unlisted.is_empty(),
        "`{command}` prints {unlisted:?} that the table lacks: {actual}"
    );
    for (path, kinds) in &shape {
        let optional = path.ends_with('?');
        let path = path.trim_end_matches('?');
        if path.ends_with(".**") {
            continue;
        }
        let parts: Vec<&str> = path.split('.').collect();
        let Some(found) = reach(actual, &parts) else {
            let is_dropped = dropped.iter().any(|at| at == path);
            assert!(optional || is_dropped, "`{command}` lacks {path}: {actual}");
            continue;
        };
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
    conforms("review status", &agt(&env, &["review", "status", "--full"]));
    conforms("qa status", &agt(&env, &["qa", "status"]));
    conforms("qa status", &agt(&env, &["qa", "status", "--full"]));
    conforms("status", &agt(&env, &["status"]));
    let packets = env.path("packets").to_string_lossy().into_owned();
    conforms(
        "review setup",
        &agt(&env, &["review", "setup", "--packet-dir", &packets]),
    );

    let linked = env.path("linked");
    env.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "other",
        &linked.to_string_lossy(),
    ]);
    let listed = agt(&env, &["worktree", "list"]);
    assert_eq!(listed["count"], 1, "{listed}");
    conforms("worktree list", &listed);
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
fn the_table_matches_run_end() {
    let env = repo();
    let started = agt(&env, &["review", "run", "start"]);
    let run = started["run"].as_str().unwrap().to_owned();
    let mut pass_end = env
        .bin(&env.repo)
        .args(["review", "pass", "end", "--run", &run, "--pass", "c1p0"])
        .args(["--findings", "-", "--reviewer", "r1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    pass_end.stdin.take().unwrap().write_all(b"[]").unwrap();
    let output = pass_end.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", output.stderr_text());
    let ended = agt(&env, &["review", "run", "end", "--run", &run]);
    conforms("review run end", &ended);
    let started = agt(
        &env,
        &[
            "qa",
            "run",
            "start",
            "--model",
            "m1",
            "--harness",
            "claude-code",
        ],
    );
    let run = started["run"].as_str().unwrap().to_owned();
    agt(
        &env,
        &[
            "qa",
            "check",
            "--run",
            &run,
            "--name",
            "login",
            "--outcome",
            "fail",
        ],
    );
    let ended = agt(&env, &["qa", "run", "end", "--run", &run]);
    conforms("qa run end", &ended);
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

#[test]
fn the_table_matches_check_clear_and_doctor_fix() {
    let env = repo();
    let ran = env
        .bin(&env.repo)
        .args(["check", "run", "--name", "t", "--", "true"])
        .output()
        .unwrap();
    assert_eq!(ran.status.code(), Some(0));
    let plan = agt(&env, &["check", "clear"]);
    assert_eq!(plan["plan"], true, "{plan}");
    assert_eq!(plan["count"], 1);
    conforms("check clear", &plan);
    let cleared = agt(&env, &["check", "clear", "--yes"]);
    assert_eq!(cleared["removed"], 1, "{cleared}");
    conforms("check clear", &cleared);

    let fixes = agt(&env, &["doctor", "--fix"]);
    assert_eq!(fixes["plan"], true, "{fixes}");
    assert!(!fixes["fixes"].as_array().unwrap().is_empty(), "{fixes}");
    conforms("doctor", &fixes);
}

#[test]
fn the_table_matches_ci_wait_lines() {
    let mut lines = Vec::new();
    lines.extend(
        ci_wait::run(&[
            step(
                "PullChecks",
                &ci_wait::open(&[ci_wait::run_node("test", "IN_PROGRESS", None)]),
            ),
            step(
                "PullChecks",
                &ci_wait::open(&[ci_wait::run_node("test", "COMPLETED", Some("SUCCESS"))]),
            ),
        ])
        .events,
    );
    lines.extend(
        ci_wait::run(&[
            step(
                "PullChecks",
                &ci_wait::open(&[ci_wait::run_node("t", "IN_PROGRESS", None)]),
            ),
            step(
                "PullChecks",
                &ci_wait::pull(json!({"headRefOid": "def456"}), &[]),
            ),
        ])
        .events,
    );
    lines.extend(
        ci_wait::gitlab_job_wait("running", &[("build", "success")], &["build", "e2e"]).events,
    );
    for line in &lines {
        conforms("ci wait", line);
    }
    let printed: BTreeSet<String> = lines.iter().fold(BTreeSet::new(), |mut all, line| {
        printed_paths(line, "", &mut all);
        all
    });
    for path in [
        "expectedHead",
        "observedHead",
        "checks.*.workflow",
        "pipeline.id",
        "missingChecks",
    ] {
        assert!(
            printed.contains(path),
            "no line printed {path}: {printed:?}"
        );
    }
}

#[test]
fn the_table_matches_ci_watch_lines() {
    let steps: Vec<Step> = ci_watch::github_before()
        .into_iter()
        .chain(ci_watch::github_after())
        .collect();
    let outcome = ci_watch::watch(&steps, ci_watch::GITHUB_TARGET, &[], &[]);
    assert_eq!(outcome.events.len(), 15, "{:?}", outcome.events);
    for line in &outcome.events {
        conforms("ci watch", line);
    }
    let printed: BTreeSet<String> = outcome
        .events
        .iter()
        .fold(BTreeSet::new(), |mut all, line| {
            printed_paths(line, "", &mut all);
            all
        });
    for path in [
        "checks", "from", "to", "forced", "change", "added", "removed", "id", "thread", "url",
        "author", "body", "path", "edited",
    ] {
        assert!(
            printed.contains(path),
            "no line printed {path}: {printed:?}"
        );
    }
}

/// The fields of `command` that the table marks `needs_full`, with how short output treats them.
fn marked(command: &str) -> Vec<(String, String)> {
    let env = Env::new().offline();
    let mut args = vec!["schema"];
    args.extend(command.split(' '));
    agt(&env, &args)["fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|field| {
            Some((
                field["path"].as_str()?.trim_end_matches('?').to_owned(),
                field["needs_full"].as_str()?.to_owned(),
            ))
        })
        .collect()
}

#[test]
fn the_table_marks_the_fields_that_need_full() {
    let status_marks = |command| -> BTreeSet<String> {
        marked(command)
            .into_iter()
            .filter(|(_, form)| form == "dropped")
            .map(|(path, _)| path)
            .collect()
    };
    assert!(
        ["commits", "runs", "head_tree", "worktree.tree"]
            .iter()
            .all(|path| status_marks("review status").contains(*path))
    );
    assert!(
        ["commits", "qa_runs"]
            .iter()
            .all(|path| status_marks("qa status").contains(*path))
    );
    let marks = marked("review comment");
    assert!(marks.contains(&("thread.comments.*.body".to_owned(), "cut".to_owned())));
    assert!(marks.contains(&("thread.finding.tests_run".to_owned(), "dropped".to_owned())));
    assert!(marked("issue show").is_empty());
    let dropped = |path: &str| (path.to_owned(), "dropped".to_owned());
    assert!(marked("issue push").contains(&dropped("trackers.*.writes.*.args")));
    assert!(marked("issue sync").contains(&dropped("push.trackers.*.writes.*.body")));
}

/// Short output keeps every listed field the table does not mark `dropped`.
/// It adds only `trimmed` and the `_chars` lengths of cut fields.
#[test]
fn short_output_keeps_the_unmarked_fields_of_the_table() {
    let env = repo();
    let short = |args: &[&str]| -> Value {
        let output = env.bin(&env.repo).args(args).output().unwrap();
        assert!(output.status.success(), "{}", output.stderr_text());
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let commented = short(&[
        "review",
        "comment",
        "--body",
        &"b\n".repeat(80),
        "--author",
        "me",
        "--path",
        "b.txt",
        "--line",
        "1",
    ]);
    assert_eq!(commented["trimmed"], true, "{commented}");
    let table = describe("review comment");
    let dropped: Vec<String> = marked("review comment")
        .into_iter()
        .filter(|(_, form)| form == "dropped")
        .map(|(path, _)| path)
        .collect();
    let mut printed = BTreeSet::new();
    printed_paths(&commented, "", &mut printed);
    for (path, _) in &table {
        if path.ends_with(".**") || path.ends_with('?') {
            continue;
        }
        let under_null = path.match_indices('.').any(|(end, _)| {
            commented.pointer(&format!("/{}", path[..end].replace('.', "/"))) == Some(&Value::Null)
        });
        if under_null {
            continue;
        }
        let gone = dropped
            .iter()
            .any(|at| path == at || path.starts_with(&format!("{at}.")));
        assert_eq!(printed.contains(path), !gone, "{path}: {commented}");
    }
    let known: BTreeSet<&str> = table
        .iter()
        .map(|(path, _)| path.trim_end_matches('?'))
        .collect();
    for path in &printed {
        let extra = path == "trimmed" || path.ends_with("_chars");
        let listed = known.contains(path.as_str())
            || known
                .iter()
                .any(|at| at.ends_with(".**") && path.starts_with(&at[..at.len() - 2]));
        assert!(extra || listed, "{path} is not in the table: {commented}");
    }
}
