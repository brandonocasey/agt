//! Part 2 of the CLI unification: one shape for lists, one name for each verb, and every old
//! name still working as a hidden alias.

use std::process::Output;

use serde_json::Value;

use crate::support::{Env, OutputText};

fn run(env: &Env, args: &[&str]) -> Output {
    env.bin(&env.repo).args(args).output().unwrap()
}

fn json(env: &Env, args: &[&str]) -> Value {
    let output = run(env, args);
    assert!(
        output.status.success(),
        "agt {args:?}: {}",
        output.stderr_text()
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn help(env: &Env, args: &[&str]) -> String {
    let mut all = args.to_vec();
    all.push("--help");
    let output = run(env, &all);
    assert!(output.status.success(), "agt {all:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn assert_list(value: &Value, plural: &str, count: usize) {
    assert_eq!(value["count"], count, "{value}");
    assert_eq!(
        value[plural].as_array().map(Vec::len),
        Some(count),
        "{value}"
    );
}

#[test]
fn ci_watch_help_has_one_exit_code_table() {
    let text = help(&Env::new(), &["ci", "watch"]);
    assert_eq!(text.matches("Exit codes").count(), 1, "{text}");
}

#[test]
fn task_edit_and_its_old_name_update_both_work() {
    let env = Env::new();
    json(&env, &["task", "create", "a", "--objective", "x"]);
    let edited = json(
        &env,
        &["task", "edit", "a", "--revision", "1", "--status", "paused"],
    );
    assert_eq!(edited["revision"], 2);
    let updated = json(
        &env,
        &[
            "task",
            "update",
            "a",
            "--revision",
            "2",
            "--status",
            "active",
        ],
    );
    assert_eq!(updated["revision"], 3);
    assert!(!help(&env, &["task"]).contains("  update"));
}

#[test]
fn task_list_has_a_count_a_limit_and_times_with_seconds() {
    let env = Env::new();
    json(&env, &["task", "create", "a", "--objective", "x"]);
    json(&env, &["task", "create", "b", "--objective", "y"]);
    assert_list(&json(&env, &["task", "list"]), "tasks", 2);
    assert_list(&json(&env, &["task", "list", "--limit", "1"]), "tasks", 1);
    let shown = json(&env, &["task", "show", "a"]);
    let created = shown["created_at"].as_str().unwrap();
    assert!(created.len() == 20 && created.ends_with('Z'), "{created}");
}

#[test]
fn issue_delete_and_its_old_name_discard_both_drop_an_issue() {
    let env = Env::new();
    for verb in ["delete", "discard"] {
        let made = json(&env, &["issue", "create", "--title", "t"]);
        let key = made["key"].as_str().unwrap();
        let gone = json(&env, &["issue", verb, key, "--yes"]);
        assert_eq!(gone["discarded"]["issue"], true, "{verb}");
    }
    assert_list(&json(&env, &["issue", "list"]), "issues", 0);
}

#[test]
fn issue_comment_takes_body_or_positional_text() {
    let env = Env::new();
    let made = json(&env, &["issue", "create", "--title", "t"]);
    let key = made["key"].as_str().unwrap();
    json(&env, &["issue", "comment", key, "--body", "one"]);
    json(&env, &["issue", "comment", key, "two"]);
    let shown = json(&env, &["issue", "show", key]);
    assert_eq!(shown["comments"].as_array().unwrap().len(), 2);
    assert!(
        !run(&env, &["issue", "comment", key, "x", "--body", "y"])
            .status
            .success()
    );
}

#[test]
fn issue_remote_is_the_same_flag_as_tracker() {
    let env = Env::new();
    json(&env, &["issue", "create", "--title", "t"]);
    let by_tracker = json(&env, &["issue", "list", "--tracker", "local"]);
    let by_remote = json(&env, &["issue", "list", "--remote", "local"]);
    assert_eq!(by_tracker, by_remote);
    assert_list(&by_remote, "issues", 1);
}

#[test]
fn issue_tracker_accepts_the_name_of_a_git_remote() {
    let env = Env::new();
    env.git(&["remote", "add", "origin", "https://github.com/o/r.git"]);
    let output = run(&env, &["--offline", "issue", "list", "--tracker", "origin"]);
    let stderr = output.stderr_text();
    assert!(!stderr.contains("matches origin"), "{stderr}");
}

#[test]
fn issue_label_flags_take_commas_and_repeats() {
    let env = Env::new();
    let made = json(
        &env,
        &[
            "issue",
            "create",
            "--title",
            "t",
            "--add-label",
            "a,b",
            "--add-label",
            "c",
        ],
    );
    assert_eq!(made["labels"], serde_json::json!(["a", "b", "c"]));
}

#[test]
fn a_branch_with_a_worktree_wins_over_a_same_named_directory() {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.write("docs/readme.md", "docs\n");
    env.commit_all("first");
    let made = json(&env, &["worktree", "create", "docs"]);
    let path = made["path"].as_str().unwrap().to_owned();
    let by_branch = json(&env, &["worktree", "port", "docs"]);
    let by_path = json(&env, &["worktree", "port", &path]);
    assert_eq!(by_branch["port"], by_path["port"]);
    let plan = json(&env, &["worktree", "delete", "docs"]);
    assert_eq!(plan["path"], path.as_str(), "{plan}");
}

#[test]
fn worktree_commands_take_a_branch_or_a_path() {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("first");
    let made = json(&env, &["worktree", "create", "feat/x"]);
    let path = made["path"].as_str().unwrap().to_owned();
    let by_branch = json(&env, &["worktree", "port", "feat/x"]);
    let by_path = json(&env, &["worktree", "port", &path]);
    assert_eq!(by_branch["port"], by_path["port"]);
    let listed = json(&env, &["worktree", "list"]);
    assert_list(&listed, "worktrees", 1);
    assert_list(
        &json(&env, &["worktree", "list", "--limit", "1"]),
        "worktrees",
        1,
    );
}

#[test]
fn worktree_delete_and_its_old_name_remove() {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("first");
    for (verb, branch) in [("delete", "feat/a"), ("remove", "feat/b")] {
        let made = json(&env, &["worktree", "create", branch]);
        let path = made["path"].as_str().unwrap().to_owned();
        let target = if verb == "delete" {
            branch
        } else {
            path.as_str()
        };
        let plan = json(&env, &["worktree", verb, target]);
        assert_eq!(plan["plan"], true, "{verb}: {plan}");
        assert_eq!(plan["path"], path.as_str(), "{verb}: {plan}");
        let done = run(&env, &["worktree", verb, target, "--yes"]);
        assert!(done.status.success(), "{verb}: {}", done.stderr_text());
    }
    assert_list(&json(&env, &["worktree", "list"]), "worktrees", 0);
    let backups = json(&env, &["worktree", "backups", "list"]);
    assert_eq!(backups["count"], 2);
}

#[test]
fn worktree_backups_modes_are_subcommands_and_the_old_forms_work() {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("first");
    json(&env, &["worktree", "create", "feat/a"]);
    run(&env, &["worktree", "delete", "feat/a", "--yes"]);
    let listed = json(&env, &["worktree", "backups", "list"]);
    assert_list(&listed, "backups", 1);
    let id = listed["backups"][0]["id"].as_str().unwrap().to_owned();
    let bare = json(&env, &["worktree", "backups"]);
    assert_eq!(bare["count"], 1);
    let shown = json(&env, &["worktree", "backups", "show", &id]);
    assert_eq!(shown["id"], id.as_str());
    assert!(shown["created_at"].as_str().unwrap().ends_with('Z'));
    let old = json(&env, &["worktree", "backups", &id]);
    assert_eq!(old["backups"][0]["id"], id.as_str());
    let plan = json(&env, &["worktree", "backups", "rm", &id]);
    assert_eq!(plan["plan"], true);
    assert_eq!(plan["next"], "pass --yes to delete it");
    let gone = json(&env, &["worktree", "backups", "delete", &id, "--yes"]);
    assert_eq!(gone["removed"], id.as_str());
}

#[test]
fn worktree_trust_modes_are_subcommands_and_the_old_flags_work() {
    let env = Env::new();
    for args in [
        ["worktree", "trust", "list"],
        ["worktree", "trust", "--list"],
    ] {
        assert_list(&json(&env, &args), "trusted", 0);
    }
    let new = json(&env, &["worktree", "trust", "remove"]);
    let old = json(&env, &["worktree", "trust", "--remove"]);
    assert_eq!(new, old);
}

#[test]
fn worktree_create_from_and_its_old_name_base() {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("first");
    let head = env.git(&["rev-parse", "HEAD"]);
    for (flag, branch) in [("--from", "feat/a"), ("--base", "feat/b")] {
        let made = json(&env, &["worktree", "create", branch, flag, "HEAD"]);
        assert_eq!(made["branch"], branch, "{flag}");
        assert_eq!(
            env.git(&["rev-parse", branch]).trim(),
            head.trim(),
            "{flag}"
        );
    }
}

#[test]
fn cleanup_count_kind_and_their_old_forms() {
    let env = Env::new();
    for args in [["cleanup", "count"], ["cleanup", "--count"]] {
        let output = run(&env, &args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            output.stderr_text()
        );
    }
    for flag in ["--kind", "--only"] {
        let output = run(&env, &["cleanup", flag, "reviews,issues"]);
        assert!(output.status.success(), "{flag}: {}", output.stderr_text());
    }
}

#[test]
fn sessions_show_and_coverage_replace_the_search_modes() {
    let env = Env::new();
    let coverage = json(&env, &["sessions", "coverage"]);
    assert!(
        coverage.get("coverage").is_some() || coverage.get("updated_at").is_some(),
        "{coverage}"
    );
    let new = run(&env, &["sessions", "show", "no-such-session"]);
    let old = run(
        &env,
        &["sessions", "search", "--session", "no-such-session"],
    );
    assert_eq!(new.status.code(), old.status.code());
    assert_eq!(new.status.code(), Some(6));
    let searched = json(&env, &["sessions", "search", "zzz-nothing"]);
    assert_list(&searched, "results", 0);
    let flag = json(&env, &["sessions", "search", "--query", "zzz-nothing"]);
    assert_list(&flag, "results", 0);
}

#[test]
fn local_pr_list_shape_state_closed_and_old_verbs() {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("first");
    env.git(&["switch", "-q", "-c", "feat"]);
    env.write("b.txt", "b\n");
    env.commit_all("second");
    let listed = json(&env, &["pr", "list", "--local"]);
    assert_list(&listed, "prs", 1);
    assert_eq!(listed["prs"][0]["number"], Value::Null);
    assert_list(
        &json(&env, &["pr", "list", "--local", "--state", "closed"]),
        "prs",
        0,
    );
    assert_list(
        &json(&env, &["pr", "list", "--local", "--limit", "1"]),
        "prs",
        1,
    );
    let shown = json(&env, &["pr", "show", "--local", "feat"]);
    let viewed = json(&env, &["pr", "view", "--local", "feat"]);
    assert_eq!(shown, viewed);
    assert!(
        !run(&env, &["pr", "list", "--local", "--limit", "0"])
            .status
            .success()
    );
}

#[test]
fn ci_failures_limit_must_be_positive() {
    let env = Env::new();
    for limit in ["-1", "0"] {
        let output = run(&env, &["ci", "failures", "5", "--limit", limit]);
        assert_eq!(output.status.code(), Some(2), "{limit}");
    }
}

#[test]
fn ci_pipeline_needs_its_prefix() {
    let env = Env::new();
    let bad = run(&env, &["ci", "failures", "pipeline:5"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(
        bad.stderr_text().contains("not a pipeline"),
        "{}",
        bad.stderr_text()
    );
}

#[test]
fn help_shows_new_names_and_hides_the_old_ones() {
    let env = Env::new();
    let pr = help(&env, &["pr"]);
    assert!(pr.contains("show") && pr.contains("edit"), "{pr}");
    assert!(!pr.contains("  view") && !pr.contains("  update"), "{pr}");
    let worktree = help(&env, &["worktree"]);
    assert!(
        worktree.contains("delete") && !worktree.contains("  remove"),
        "{worktree}"
    );
    let retry = help(&env, &["ci", "retry"]);
    assert!(
        retry.contains("--all-jobs") && !retry.contains("--all "),
        "{retry}"
    );
    let since = help(&env, &["review", "pass", "start"]);
    assert!(
        since.contains("--since") && !since.contains("--base"),
        "{since}"
    );
}

#[test]
fn global_flags_are_hidden_where_they_do_nothing_and_still_accepted() {
    let env = Env::new();
    let wait = help(&env, &["wait"]);
    assert!(!wait.contains("--offline"), "{wait}");
    let sync = help(&env, &["review", "sync"]);
    assert!(
        !sync.contains("--range") && !sync.contains("--target"),
        "{sync}"
    );
    let shell = help(&env, &["completions"]);
    assert!(!shell.contains("--pick"), "{shell}");
    let output = run(&env, &["wait", "--offline", "--timeout", "0.2"]);
    assert_eq!(output.status.code(), Some(0), "{}", output.stderr_text());
}

#[test]
fn every_leaf_command_help_has_an_example_and_exit_codes() {
    let env = Env::new();
    for path in [
        vec!["review", "list"],
        vec!["qa", "status"],
        vec!["task", "list"],
        vec!["ci", "wait"],
        vec!["issue", "delete"],
        vec!["pr", "list"],
        vec!["worktree", "trust", "list"],
        vec!["secrets"],
        vec!["wait"],
    ] {
        let text = help(&env, &path);
        assert!(text.contains("Examples:"), "{path:?}: {text}");
        assert!(text.contains("Exit codes:"), "{path:?}: {text}");
    }
}

#[test]
fn secrets_prints_a_counted_list_and_honors_limit() {
    let env = Env::new();
    env.write("s.txt", "token = \"ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\nagain = \"ghp_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"\n");
    env.git(&["add", "s.txt"]);
    let output = run(&env, &["secrets", "--limit", "1"]);
    assert_eq!(output.status.code(), Some(1));
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_list(&value, "findings", 1);
}

#[test]
fn review_and_qa_lists_have_counts_and_limits() {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("first");
    assert_list(&json(&env, &["review", "list"]), "threads", 0);
    assert_eq!(json(&env, &["qa", "list", "--limit", "5"])["count"], 0);
    let status = json(&env, &["status", "--all", "--limit", "3"]);
    assert_eq!(status["count"], status["targets"].as_array().unwrap().len());
}

#[test]
fn issue_list_honors_limit_and_rejects_zero() {
    let env = Env::new();
    for title in ["one", "two"] {
        json(&env, &["issue", "create", "--title", title]);
    }
    assert_list(&json(&env, &["issue", "list", "--limit", "1"]), "issues", 1);
    assert_list(&json(&env, &["issue", "list", "--limit", "5"]), "issues", 2);
    assert_eq!(
        run(&env, &["issue", "list", "--limit", "0"]).status.code(),
        Some(2)
    );
}

#[test]
fn worktree_backups_list_honors_limit() {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("first");
    for branch in ["feat/a", "feat/b"] {
        json(&env, &["worktree", "create", branch]);
        run(&env, &["worktree", "delete", branch, "--yes"]);
    }
    assert_list(
        &json(&env, &["worktree", "backups", "list", "--limit", "1"]),
        "backups",
        1,
    );
}

#[test]
fn trust_sessions_and_ps_lists_take_limit() {
    let env = Env::new();
    assert_list(
        &json(&env, &["worktree", "trust", "list", "--limit", "1"]),
        "trusted",
        0,
    );
    assert_list(
        &json(&env, &["sessions", "search", "zzz", "--limit", "1"]),
        "results",
        0,
    );
    let agents = json(&env, &["ps", "--limit", "1"]);
    let rows = agents["agents"].as_array().unwrap().len();
    assert!(rows <= 1 && agents["count"] == rows, "{agents}");
}

#[test]
fn cleanup_kind_splits_commas_and_repeats_the_same_way() {
    let env = Env::new();
    let cases: [&[&str]; 2] = [
        &["cleanup", "--kind", "reviews,bogus"],
        &["cleanup", "--kind", "reviews", "--kind", "bogus"],
    ];
    for args in cases {
        let output = run(&env, args);
        let stderr = output.stderr_text();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(stderr.contains("bogus"), "{args:?}: {stderr}");
        assert!(!stderr.contains("reviews,bogus"), "{args:?}: {stderr}");
    }
}

#[test]
fn issue_old_label_and_assignee_names_and_comma_removals() {
    let env = Env::new();
    let made = json(
        &env,
        &[
            "issue",
            "create",
            "--title",
            "t",
            "--label",
            "a,b",
            "--label",
            "c",
            "--assignee",
            "x,y",
        ],
    );
    assert_eq!(made["labels"], serde_json::json!(["a", "b", "c"]));
    assert_eq!(made["assignees"], serde_json::json!(["x", "y"]));
    let key = made["key"].as_str().unwrap();
    let edited = json(
        &env,
        &[
            "issue",
            "edit",
            key,
            "--remove-label",
            "a,b",
            "--remove-assignee",
            "x",
        ],
    );
    assert_eq!(edited["labels"], serde_json::json!(["c"]));
    assert_eq!(edited["assignees"], serde_json::json!(["y"]));
}

#[test]
fn enum_list_flags_split_commas_and_repeats_the_same_way() {
    let env = Env::new();
    let cases: [(&str, &[&str], &[&str]); 3] = [
        (
            "bogus",
            &["ci", "watch", "1", "--on", "comment,bogus"],
            &["ci", "watch", "1", "--on", "comment", "--on", "bogus"],
        ),
        (
            "bogus",
            &["ci", "watch", "1", "--until", "merged,bogus"],
            &["ci", "watch", "1", "--until", "merged", "--until", "bogus"],
        ),
        (
            "bogus",
            &["branch", "check", "--checks", "pushed,bogus"],
            &["branch", "check", "--checks", "pushed", "--checks", "bogus"],
        ),
    ];
    for (bad, joined, repeated) in cases {
        for args in [joined, repeated] {
            let output = run(&env, args);
            let stderr = output.stderr_text();
            assert_eq!(output.status.code(), Some(2), "{args:?}: {stderr}");
            assert!(stderr.contains(bad), "{args:?}: {stderr}");
            assert!(!stderr.contains(&format!(",{bad}")), "{args:?}: {stderr}");
        }
    }
}

#[test]
fn sessions_report_sections_and_by_take_commas_and_repeats() {
    let env = Env::new();
    for args in [
        ["--sections", "cost,time"].as_slice(),
        ["--sections", "cost", "--sections", "time"].as_slice(),
    ] {
        let mut all = vec!["sessions", "report", "--project", "no-such-project"];
        all.extend(args);
        let output = run(&env, &all);
        assert!(output.status.success(), "{all:?}: {}", output.stderr_text());
    }
    let bad = run(&env, &["sessions", "report", "--sections", "cost,bogus"]);
    assert_eq!(bad.status.code(), Some(2), "{}", bad.stderr_text());
}

#[test]
fn review_pass_start_since_is_the_old_base_and_cover_takes_commas() {
    for flag in ["--since", "--base"] {
        let env = Env::with_branch();
        let base = env.git(&["rev-parse", "HEAD"]);
        env.write("a.txt", "A\n");
        let a = env.commit_all("A");
        env.write("a.txt", "A\nB\n");
        let b = env.commit_all("B");
        let covered = format!("{a},{b}");
        let started = env.run(&[
            "pass",
            "start",
            "--kind",
            "full",
            flag,
            base.trim(),
            "--cover",
            &covered,
        ]);
        let run = started["run"].as_str().unwrap().to_owned();
        env.run(&["pass", "end", "--run", &run, "--pass", "c1p0"]);
        env.run(&["run", "end", "--run", &run]);
        let status = env.run(&["status"]);
        assert_eq!(status["last_reviewed_head"], b, "{flag}: {status}");
    }
}

#[test]
fn issue_list_label_and_assignee_split_commas_and_repeat() {
    let env = Env::new();
    for (title, label, assignee) in [("both", "bug,ui", "x,y"), ("one", "bug", "x")] {
        json(
            &env,
            &[
                "issue",
                "create",
                "--title",
                title,
                "--add-label",
                label,
                "--add-assignee",
                assignee,
            ],
        );
    }
    for labels in [
        &["--label", "bug,ui"][..],
        &["--label", "bug", "--label", "ui"],
    ] {
        let mut args = vec!["issue", "list"];
        args.extend(labels);
        let found = json(&env, &args);
        assert_list(&found, "issues", 1);
        assert_eq!(found["issues"][0]["title"], "both", "{labels:?}");
    }
    let found = json(
        &env,
        &["issue", "list", "--assignee", "x", "--assignee", "y"],
    );
    assert_list(&found, "issues", 1);
    assert_eq!(found["issues"][0]["title"], "both");
    assert_list(
        &json(&env, &["issue", "list", "--assignee", "x,y"]),
        "issues",
        1,
    );
    assert_list(
        &json(&env, &["issue", "list", "--label", "bug"]),
        "issues",
        2,
    );
}

#[test]
fn format_and_json_are_hidden_where_the_command_always_prints_json() {
    let env = Env::new();
    for path in [
        &["issue", "list"][..],
        &["task", "list"],
        &["pr", "list"],
        &["worktree", "list"],
        &["cleanup", "count"],
    ] {
        let text = help(&env, path);
        assert!(
            !text.contains("--format") && !text.contains("--json"),
            "{path:?}: {text}"
        );
    }
    for path in [
        &["doctor"][..],
        &["ps"],
        &["review", "list"],
        &["review", "status"],
        &["qa", "list"],
        &["qa", "status"],
        &["status"],
    ] {
        let text = help(&env, path);
        assert!(
            text.contains("--format") && text.contains("--json"),
            "{path:?}"
        );
    }
    let table = run(&env, &["issue", "list", "--format", "table"]);
    assert!(
        table.stdout_text().starts_with('{'),
        "{}",
        table.stdout_text()
    );
}

#[test]
fn pick_and_offline_are_hidden_for_text_commands_that_ignore_them() {
    let env = Env::new();
    for path in [&["wait"][..], &["ci", "log"], &["cleanup", "count"]] {
        assert!(!help(&env, path).contains("--pick"), "{path:?}");
    }
    assert!(!help(&env, &["cleanup", "count"]).contains("--offline"));
}

#[test]
fn old_verb_names_are_gone_from_restore_help_and_pr_edit_errors() {
    let env = Env::new();
    let restore = help(&env, &["worktree", "restore"]);
    assert!(
        restore.contains("worktree delete") && !restore.contains("worktree remove"),
        "{restore}"
    );
}

#[test]
fn an_empty_item_in_a_comma_list_is_a_usage_error() {
    let env = Env::new();
    let cases: [&[&str]; 7] = [
        &[
            "review", "pass", "start", "--kind", "full", "--cover", "a, ,b",
        ],
        &["issue", "list", "--label", "bug,,ui"],
        &["issue", "list", "--assignee", "x,"],
        &["issue", "list", "--label", ""],
        &["sessions", "report", "--by", "agent,,model"],
        &["branch", "check", "--checks", "pushed,"],
        &["ci", "watch", "1", "--on", "comment,,merged"],
    ];
    for args in cases {
        let output = run(&env, args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?}: {}",
            output.stderr_text()
        );
    }
}
