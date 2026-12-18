//! One argument that holds several flags, as an unquoted `$VAR` passes it under zsh.

use std::fs;

use crate::support::{Env, OutputText, error_message, numbered};

#[test]
fn a_joined_flag_is_split_and_the_command_runs() {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("base");
    let elsewhere = env.path("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    let joined = format!("--directory {}", env.repo.display());

    let expected = env
        .bin(&env.repo)
        .args(["worktree", "list"])
        .output()
        .unwrap();
    let output = env
        .bin(&elsewhere)
        .args(["worktree", "list", &joined])
        .output()
        .unwrap();

    assert!(output.status.success(), "{}", output.stderr_text());
    assert_eq!(output.stdout_text(), expected.stdout_text());
    assert_eq!(
        output.stderr_text(),
        format!("agt: note: split {joined:?} into separate arguments (zsh does not split $VAR)\n")
    );
}

#[test]
fn a_joined_flag_that_still_fails_shows_the_hint() {
    let env = Env::new();
    let output = env
        .bin(&env.repo)
        .args(["worktree", "list", "--bogus value"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    let text = error_message(&output.stderr_text());
    assert!(text.contains("unexpected argument"), "{text}");
    assert!(
        text.contains("hint: \"--bogus value\" looks like several arguments passed as one"),
        "{text}"
    );
    assert!(!text.contains("note:"), "{text}");
}

#[test]
fn an_unknown_flag_without_whitespace_has_no_hint() {
    let env = Env::new();
    let output = env
        .bin(&env.repo)
        .args(["worktree", "list", "--bogus"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    assert!(
        !output.stderr_text().contains("hint:"),
        "{}",
        output.stderr_text()
    );
}

#[test]
fn a_quoted_value_with_spaces_is_untouched() {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("base");
    let spaced = env.path("with space");
    fs::create_dir_all(&spaced).unwrap();
    env.git(&["init", "-q", spaced.to_str().unwrap()]);
    let attached = format!("--directory={}", spaced.display());

    let separate = env
        .bin(&env.repo)
        .args(["worktree", "list", "--directory"])
        .arg(&env.repo)
        .output()
        .unwrap();
    assert!(separate.status.success(), "{}", separate.stderr_text());
    assert_eq!(separate.stderr_text(), "");

    // A value with spaces after `=` is one valid argument; it is never split.
    let output = env
        .bin(&env.repo)
        .args(["worktree", "list", &attached])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", output.stderr_text());
    assert_eq!(output.stderr_text(), "");
}

#[test]
fn a_joined_help_flag_prints_help() {
    let env = Env::new();
    let output = env
        .bin(&env.repo)
        .args(["worktree", "list", "--help extra"])
        .output()
        .unwrap();

    assert!(output.status.success(), "{}", output.stderr_text());
    assert!(
        output.stdout_text().contains("Usage:"),
        "{}",
        output.stdout_text()
    );
    assert!(
        output.stderr_text().contains("agt: note: split"),
        "{}",
        output.stderr_text()
    );
}

#[test]
fn a_value_that_starts_with_a_dash_gets_no_hint() {
    let env = Env::new();
    let output = env
        .bin(&env.repo)
        .args(["worktree", "list", "-x y"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    assert!(
        !output.stderr_text().contains("hint:"),
        "{}",
        output.stderr_text()
    );
}

#[test]
fn a_valid_quoted_equals_flag_gets_no_hint() {
    let env = Env::new();
    let attached = format!("--directory={}", env.path("some dir").display());
    let output = env
        .bin(&env.repo)
        .args(["worktree", "list", &attached, "--bogus"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    let text = output.stderr_text();
    assert!(text.contains("unexpected argument"), "{text}");
    assert!(!text.contains("hint:"), "{text}");
}

#[test]
fn an_equals_value_with_spaces_stays_whole_beside_a_joined_flag() {
    let env = Env::with_branch();
    env.write("a.txt", &numbered(10, &[(3, "three")]));
    env.commit_all("change");
    env.run(&[
        "comment",
        "--body",
        "Why three?",
        "--path",
        "a.txt",
        "--line",
        "3",
    ]);

    let joined = "--fixed HEAD";
    let output = env.exec(&["resolve", "h1", "--reply=Fixed now", joined], None, &[]);

    let text = output.stderr_text();
    assert!(output.status.success(), "{text}");
    assert_eq!(
        text,
        format!("agt: note: split {joined:?} into separate arguments (zsh does not split $VAR)\n")
    );
    let shown = env.run(&["show", "h1"]);
    assert_eq!(
        shown["thread"]["comments"][1]["body"], "Fixed now",
        "{shown}"
    );
}

#[test]
fn a_joined_looking_argument_after_the_separator_reaches_the_command_intact() {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("base");
    let record = env.path("args");
    let script = format!("printf '%s' \"$1\" > {}", record.display());

    let output = env
        .bin(&env.repo)
        .args(["check", "run", "--name test"])
        .args(["--", "sh", "-c", &script, "sh", "--flag a b"])
        .output()
        .unwrap();

    let text = output.stderr_text();
    assert!(output.status.success(), "{text}");
    assert_eq!(fs::read_to_string(&record).unwrap(), "--flag a b");
    assert!(text.contains("note: split \"--name test\""), "{text}");
    assert!(!text.contains("note: split \"--flag a b\""), "{text}");
}
