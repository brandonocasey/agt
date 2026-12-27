//! The `agt` binary itself: its top-level contract and the 0.4.0 store.

use std::fs;
use std::path::Path;

use crate::support::help::subcommand_names;
use crate::support::{Env, OutputText};

const COMMANDS: [&str; 16] = [
    "run", "pass", "finding", "comment", "reply", "edit", "delete", "resolve", "packet", "setup",
    "list", "show", "status", "sync", "approve", "publish",
];

fn agt(args: &[&str]) -> std::process::Output {
    let env = Env::new();
    env.bin(&env.repo).args(args).output().unwrap()
}

#[test]
fn review_help_lists_the_v0_4_0_commands() {
    let output = agt(&["review", "--help"]);
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let listed = subcommand_names(&text);
    assert_eq!(listed, COMMANDS, "{text}");
}

#[test]
fn unknown_top_level_command_is_a_usage_error() {
    let output = agt(&["frobnicate"]);
    assert_eq!(output.status.code(), Some(2));
    // The bare 0.4.0 forms are gone: the commands live under `review`. `status` is back as the
    // combined review and QA report.
    assert_eq!(agt(&["show"]).status.code(), Some(2));
}

#[test]
fn errors_carry_the_agt_prefix_at_a_terminal_and_are_json_when_piped() {
    let env = Env::with_branch();
    let error = env.fail(&["show", "h99"], None);
    assert!(
        error.starts_with(r#"{"error":{"kind":"not_found""#),
        "{error}"
    );
    let table = env.exec(&["--format", "table", "show", "h99"], None, &[]);
    assert!(
        table.stderr_text().starts_with("agt: error: "),
        "{}",
        table.stderr_text()
    );
}

#[test]
fn a_0_4_0_store_reads_and_updates_unchanged() {
    const KEY: &str =
        "branch-feature-6e69e245c346ba398dad5c99913ffd9111403ece-1767225600-6e69e245c346";
    // The commits are pinned by date, so their ids match the ones the fixture was written for.
    let env = Env::new();
    let dated = [
        ("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z"),
        ("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z"),
    ];
    env.git(&["remote", "add", "origin", "git@github.com:Owner/Repo.git"]);
    env.write("a.txt", "one\ntwo\nthree\n");
    env.git(&["add", "-A"]);
    env.git_env(&["commit", "-q", "-m", "base"], &dated);
    env.git_env(&["switch", "-q", "-c", "feature"], &dated);
    env.write("a.txt", "one\nTWO\nthree\nfour\n");
    env.git_env(&["commit", "-q", "-am", "change"], &dated);

    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("test/fixtures/store-0.4.0/github.com/Owner/Repo");
    let dir = env.state();
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{KEY}.json"));
    fs::copy(source.join(format!("{KEY}.json")), &file).unwrap();

    let listed = env.run(&["--target", KEY, "show", "h2"]);
    let text = listed.to_string();
    assert!(text.contains("fix this"), "{text}");

    env.run(&["--target", KEY, "reply", "h2", "--body", "agreed"]);
    let document: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(document["version"], 2);
    assert_eq!(document["revision"], 5);
    assert!(document.to_string().contains("agreed"));

    let edited = env.run(&["--target", KEY, "edit", "h2/c2", "--body", "agreed, thanks"]);
    assert_eq!(edited["thread"]["comments"][1]["body"], "agreed, thanks");
    env.run(&["--target", KEY, "delete", "--force", "h2/c2"]);
    let document: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert!(!document.to_string().contains("agreed"));
}

#[test]
fn integration_commands_isolate_inherited_git_configuration() {
    let env = Env::new();
    if std::env::var_os("AGT_TEST_GIT_ENV_CHILD").is_some() {
        assert_eq!(env.git(&["config", "user.name"]), "Tester");
        assert_eq!(env.git(&["config", "user.email"]), "tester@example.com");
        assert!(
            env.git(&["var", "GIT_AUTHOR_IDENT"])
                .starts_with("Tester <tester@example.com>")
        );
        return;
    }
    let test = std::env::current_exe().unwrap();
    let output = env
        .command(test.to_str().unwrap(), &env.repo)
        .args([
            "--exact",
            "agt::integration_commands_isolate_inherited_git_configuration",
            "--nocapture",
        ])
        .env("AGT_TEST_GIT_ENV_CHILD", "1")
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "user.name")
        .env("GIT_CONFIG_VALUE_0", "inherited name")
        .env(
            "GIT_CONFIG_PARAMETERS",
            "'user.email=inherited@example.com'",
        )
        .env("GIT_AUTHOR_NAME", "inherited author")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        output.stdout_text(),
        output.stderr_text()
    );
}
