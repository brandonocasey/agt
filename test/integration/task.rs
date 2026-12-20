//! `agt task` records and the session index.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::{Value, json};

use crate::support::{Env, OutputText};

pub(crate) struct Task {
    env: Env,
    /// The `agt` command the helpers run: `task` or `sessions`.
    domain: &'static str,
}

impl Task {
    pub(crate) fn new() -> Self {
        Self {
            env: Env::new(),
            domain: "task",
        }
    }

    pub(crate) fn sessions() -> Self {
        Self {
            env: Env::new(),
            domain: "sessions",
        }
    }

    pub(crate) fn root(&self) -> PathBuf {
        self.env.path("state")
    }

    pub(crate) fn home(&self) -> PathBuf {
        self.env.path("home")
    }

    pub(crate) fn tasks(&self) -> PathBuf {
        self.root().join("agents").join("tasks")
    }

    pub(crate) fn command(&self, args: &[&str]) -> std::process::Command {
        let mut command = self.env.bin(&self.env.repo);
        command.arg(self.domain).args(args);
        command
    }

    pub(crate) fn raw(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    pub(crate) fn run(&self, args: &[&str]) -> Value {
        let output = self.raw(args);
        assert!(
            output.status.success(),
            "agt task {args:?}: {}",
            output.stderr_text()
        );
        rows_of(serde_json::from_slice(&output.stdout).unwrap())
    }

    pub(crate) fn fail(&self, args: &[&str]) -> String {
        let output = self.raw(args);
        assert!(!output.status.success(), "agt task {args:?} succeeded");
        String::from_utf8(output.stderr).unwrap()
    }

    pub(crate) fn write(&self, path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    pub(crate) fn file(&self, name: &str) -> PathBuf {
        self.root().join(name)
    }
}

pub(crate) fn lines(entries: &[Value]) -> String {
    let mut text: String = entries.iter().map(|entry| format!("{entry}\n")).collect();
    if text.is_empty() {
        text.push('\n');
    }
    text
}

pub(crate) fn user(session: &str, text: &str) -> Value {
    json!({"type": "user", "sessionId": session, "message": {"role": "user", "content": text}})
}

/// A list prints `{count, tasks|results: [...]}`: check the count, then hand back the rows.
fn rows_of(value: Value) -> Value {
    for key in ["tasks", "results"] {
        if let Some(rows) = value.get(key).and_then(Value::as_array) {
            assert_eq!(value["count"], rows.len(), "{value}");
            return value[key].clone();
        }
    }
    value
}

pub(crate) fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

pub(crate) fn texts(results: &Value) -> Vec<&str> {
    results
        .as_array()
        .unwrap()
        .iter()
        .map(|result| result["text"].as_str().unwrap())
        .collect()
}

pub(crate) fn sources(result: &Value) -> Vec<&str> {
    let mut sources: Vec<&str> = result["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|source| source.as_str().unwrap())
        .collect();
    sources.sort_unstable();
    sources
}

#[test]
fn creates_checks_updates_and_lists_a_private_task() {
    let task = Task::new();
    let created = task.run(&[
        "create",
        "demo",
        "--objective",
        "Finish work",
        "--authorization",
        "user request",
        "--scope",
        "local edits",
        "--parent-pr",
        "42",
        "--target-branch",
        "main",
        "--task-boundary",
        "session lookup",
    ]);
    assert_eq!(created["revision"], 1);
    assert_eq!(created["parent_pr"], "42");
    assert_eq!(created["target_branch"], "main");
    assert_eq!(created["task_boundary"], "session lookup");
    assert_eq!(mode(&task.tasks()), 0o700);
    assert_eq!(mode(&task.tasks().join("demo.json")), 0o600);
    let checked = task.run(&[
        "update",
        "demo",
        "--revision",
        "1",
        "--check-name",
        "unit",
        "--check-result",
        "pass",
        "--check-inputs",
        "fixture",
        "--full",
    ]);
    assert_eq!(checked["revision"], 2);
    assert_eq!(checked["checks"][0]["inputs"], "fixture");
    let updated = task.run(&[
        "update",
        "demo",
        "--revision",
        "2",
        "--correction",
        "Use B",
        "--next-step",
        "Ship",
        "--status",
        "paused",
        "--parent-pr",
        "43",
        "--target-branch",
        "release",
        "--task-boundary",
        "follow-up",
    ]);
    assert_eq!(updated["revision"], 3);
    assert_eq!(updated["corrections"][0]["text"], "Use B");
    assert_eq!(updated["parent_pr"], "43");
    assert_eq!(updated["target_branch"], "release");
    assert_eq!(updated["task_boundary"], "follow-up");
    assert_eq!(updated["status"], "paused");
    assert_eq!(task.run(&["list"])[0]["id"], "demo");
}

/// Every object key at every depth is snake_case.
pub(crate) fn assert_snake_case_keys(value: &Value) {
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                assert!(
                    key.chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
                    "key {key} is not snake_case"
                );
                assert_snake_case_keys(item);
            }
        }
        Value::Array(items) => items.iter().for_each(assert_snake_case_keys),
        _ => {}
    }
}

#[test]
fn task_commands_print_compact_snake_case_and_store_camel_case() {
    let task = Task::new();
    let stored = task.tasks().join("stored.json");
    fs::create_dir_all(task.tasks()).unwrap();
    fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/test/fixtures/task/stored-task.json"
        ),
        &stored,
    )
    .unwrap();
    let created = task.run(&[
        "create",
        "fresh",
        "--objective",
        "New",
        "--authorization",
        "user",
        "--next-step",
        "go",
    ]);
    let shown = task.run(&["show", "stored"]);
    let updated = task.run(&[
        "update",
        "stored",
        "--revision",
        "4",
        "--next-step",
        "Done",
        "--check-name",
        "lint",
        "--check-result",
        "pass",
    ]);
    let listed = task.run(&["list"]);
    for value in [&created, &shown, &updated, &listed] {
        assert_snake_case_keys(value);
    }
    assert_eq!(shown["parent_pr"], "42");
    assert_eq!(shown["next_step"], "Ship");
    assert_eq!(shown["updated_at"], "2026-01-02T00:00:00Z");
    assert_eq!(shown["corrections"][0]["text"], "Use B");
    assert_eq!(updated["next_step"], "Done");
    assert_eq!(updated["checks"][1]["name"], "lint");
    assert_eq!(listed[0]["id"], "stored");
    assert!(listed[0]["updated_at"].is_string());
    for args in [&["show", "stored"][..], &["list"][..]] {
        let output = task.raw(args);
        let text = String::from_utf8(output.stdout).unwrap();
        assert_eq!(text.trim_end().lines().count(), 1, "{args:?}: {text}");
    }
    let on_disk: Value = serde_json::from_str(&fs::read_to_string(&stored).unwrap()).unwrap();
    assert_eq!(on_disk["nextStep"], "Done");
    assert!(on_disk.get("next_step").is_none());
    assert!(on_disk["updatedAt"].is_string());
    let fresh: Value =
        serde_json::from_str(&fs::read_to_string(task.tasks().join("fresh.json")).unwrap())
            .unwrap();
    assert_eq!(fresh["parentPr"], Value::Null);
}

#[test]
fn rejects_traversal_and_stale_revisions() {
    let task = Task::new();
    task.run(&["create", "demo", "--objective", "Finish work"]);
    let stale = task.fail(&["update", "demo", "--revision", "2", "--next-step", "No"]);
    assert!(stale.contains("stale revision"), "{stale}");
    assert_eq!(
        task.run(&["update", "demo", "--revision", "1", "--next-step", "Yes"])["revision"],
        2
    );
    let duplicate = task.fail(&["create", "demo", "--objective", "Again"]);
    assert!(duplicate.contains("already exists"), "{duplicate}");
    let after = task.run(&[
        "update",
        "demo",
        "--revision",
        "2",
        "--next-step",
        "Still works",
    ]);
    assert_eq!(after["revision"], 3);
    let traversal = task.fail(&["show", "../demo"]);
    assert!(traversal.contains("id must match"), "{traversal}");
}

#[test]
fn help_lists_the_task_commands_and_a_bare_run_is_a_usage_error() {
    let task = Task::new();
    for flag in ["--help", "help"] {
        let output = task.raw(&[flag]);
        assert!(output.status.success());
        let help = output.stdout_text();
        assert!(help.contains("create") && help.contains("update"), "{help}");
        assert!(
            !help.contains("resolve") && !help.contains("index"),
            "{help}"
        );
    }
    assert_eq!(task.raw(&[]).status.code(), Some(2));
}

#[test]
fn refuses_symbolic_link_task_records() {
    let task = Task::new();
    fs::create_dir_all(task.tasks()).unwrap();
    let target = task.file("target.json");
    fs::write(&target, r#"{"id":"linked","revision":1}"#).unwrap();
    symlink(&target, task.tasks().join("linked.json")).unwrap();
    let error = task.fail(&["show", "linked"]);
    assert!(error.contains("must not be a symbolic link"), "{error}");
}

#[test]
fn rejects_oversized_persisted_fields_without_changing_or_locking_the_task() {
    let task = Task::new();
    let oversized = "x".repeat(16_385);
    let error = task.fail(&[
        "create",
        "large-create",
        "--objective",
        "Work",
        "--next-step",
        &oversized,
    ]);
    assert!(error.contains("next-step exceeds"), "{error}");
    assert!(!task.tasks().join("large-create.json").exists());
    assert!(!task.tasks().join(".large-create.flock").exists());
    let error = task.fail(&["update", "nosuch", "--revision", "1", "--next-step", "x"]);
    assert!(error.contains("not found"), "{error}");
    assert!(!task.tasks().join(".nosuch.flock").exists());
    task.run(&["create", "dup", "--objective", "Work"]);
    task.fail(&["create", "dup", "--objective", "Again"]);
    assert!(task.tasks().join(".dup.flock").exists());
    task.run(&["create", "large-check", "--objective", "Work"]);
    for field in ["code-revision", "inputs", "environment"] {
        let flag = format!("--check-{field}");
        let error = task.fail(&[
            "update",
            "large-check",
            "--revision",
            "1",
            "--check-name",
            "check",
            "--check-result",
            "pass",
            &flag,
            &oversized,
        ]);
        assert!(error.contains(&format!("check-{field} exceeds")), "{error}");
        let unchanged = task.run(&["show", "large-check"]);
        assert_eq!(unchanged["revision"], 1);
        assert_eq!(unchanged["checks"], json!([]));
    }
}

#[test]
fn a_held_task_lock_fails_fast_and_dies_with_its_holder() {
    let task = Task::new();
    task.run(&["create", "busy", "--objective", "Work"]);
    let held = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(task.tasks().join(".busy.flock"))
        .unwrap();
    held.lock().unwrap();
    let busy = task.raw(&["update", "busy", "--revision", "1", "--next-step", "x"]);
    assert_eq!(busy.status.code(), Some(6));
    let error = busy.stderr_text();
    assert!(error.contains("is being updated; retry"), "{error}");
    let line: Value = serde_json::from_str(error.trim_end()).expect(&error);
    assert_eq!(line["error"]["kind"], "conflict", "{error}");
    drop(held);
    assert_eq!(
        task.run(&["update", "busy", "--revision", "1", "--next-step", "x"])["revision"],
        2
    );
}

#[test]
fn a_leftover_lock_directory_at_an_older_agt_path_does_not_block_the_lock() {
    let task = Task::new();
    task.run(&["create", "old", "--objective", "Work"]);
    fs::create_dir(task.tasks().join(".old.lock")).unwrap();
    assert_eq!(
        task.run(&["update", "old", "--revision", "1", "--next-step", "x"])["revision"],
        2
    );
}

#[test]
fn input_errors_fail_with_a_reason() {
    let task = Task::new();
    // Usage errors are clap's and exit with 2; the rest exit with 1.
    let usage = |args: &[&str], reason: &str| {
        let output = task.raw(args);
        let error = output.stderr_text();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {error}");
        assert!(error.contains(reason), "{args:?}: {error}");
    };
    usage(&["frobnicate"], "unrecognized subcommand 'frobnicate'");
    usage(&["create"], "<ID>");
    usage(
        &["create", "a", "--objective"],
        "a value is required for '--objective <OBJECTIVE>'",
    );
    usage(&["create", "a"], "--objective <OBJECTIVE>");
    usage(
        &["create", "--id", "a", "--objective", "x"],
        "unexpected argument '--id'",
    );
    usage(&["check", "a"], "unrecognized subcommand 'check'");
    usage(
        &["update", "a", "--revision", "1", "--check-name", "unit"],
        "--check-result <CHECK_RESULT>",
    );
    usage(
        &["update", "a", "--revision", "1", "--check-inputs", "x"],
        "--check-name <CHECK_NAME>",
    );
    usage(&["update", "a", "--revision", "0"], "--revision <REVISION>");
    usage(
        &["update", "a", "--revision", "1", "--status", "weird"],
        "invalid value 'weird' for '--status <STATUS>'",
    );
    assert!(
        task.fail(&["create", "Bad", "--objective", "x"])
            .contains("id must match")
    );
    assert!(
        task.fail(&["create", "a", "--objective", ""])
            .contains("objective must not be empty")
    );
    assert!(
        task.fail(&["show", "missing"])
            .contains("task missing not found")
    );
    task.run(&["create", "a", "--objective", "x"]);
    assert!(
        task.fail(&["update", "a", "--revision", "1", "--scope", "s"])
            .contains("authorization must not be empty")
    );
    assert!(
        task.fail(&["update", "a", "--revision", "1", "--next-step", ""])
            .contains("next-step must not be empty")
    );
    assert!(
        task.fail(&[
            "update",
            "a",
            "--revision",
            "1",
            "--check-name",
            "unit",
            "--check-result",
            ""
        ])
        .contains("check-result must not be empty")
    );
    // The index commands live under `agt sessions`.
    usage(&["search"], "unrecognized subcommand 'search'");
}

#[test]
fn list_filters_by_status_and_delete_plans_before_removing() {
    let task = Task::new();
    for id in ["a", "b", "c"] {
        task.run(&["create", id, "--objective", "o"]);
    }
    task.run(&["edit", "b", "--revision", "1", "--status", "blocked"]);
    task.run(&["edit", "c", "--revision", "1", "--status", "complete"]);
    let ids = |args: &[&str]| -> Vec<String> {
        let mut found: Vec<String> = task
            .run(args)
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .collect();
        found.sort();
        found
    };
    assert_eq!(ids(&["list", "--status", "active"]), ["a"]);
    assert_eq!(ids(&["list", "--status", "blocked,complete"]), ["b", "c"]);
    assert_eq!(ids(&["list", "--status", "paused"]), Vec::<String>::new());

    let plan = task.run(&["delete", "b"]);
    assert_eq!((&plan["plan"], &plan["id"]), (&json!(true), &json!("b")));
    assert_eq!(ids(&["list"]), ["a", "b", "c"]);
    let done = task.run(&["delete", "b", "--yes"]);
    assert_eq!(done["deleted"], "b");
    assert_eq!(ids(&["list"]), ["a", "c"]);
    assert!(task.fail(&["delete", "b", "--yes"]).contains("task b"));
    assert!(
        task.fail(&["delete", "../x", "--yes"])
            .contains("id must match")
    );
}
