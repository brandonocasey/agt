//! `agt completions <shell>` prints a script for each shell, from anywhere. An unknown shell gets
//! clap's error.

use std::process::Command;

use crate::support::{Env, OutputText};

#[test]
fn every_shell_prints_a_script_that_names_the_commands() {
    // Outside any repository: the command reads no repository.
    let env = Env::new();
    let outside = env.path("not-a-repository");
    std::fs::create_dir_all(&outside).unwrap();
    for shell in ["bash", "zsh", "fish", "elvish", "powershell"] {
        let output = env
            .bin(&outside)
            .args(["completions", shell])
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(0),
            "{shell}: {}",
            output.stderr_text()
        );
        let script = String::from_utf8(output.stdout).unwrap();
        assert!(!script.is_empty(), "{shell}");
        for command in ["review", "worktree"] {
            assert!(script.contains(command), "{shell} lacks {command}");
        }
    }
}

#[test]
fn an_unknown_shell_exits_2_with_the_choices() {
    let env = Env::new();
    let output = env
        .bin(&env.repo)
        .args(["completions", "tcsh"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let error = output.stderr_text();
    assert!(error.contains("invalid value 'tcsh'"), "{error}");
    assert!(error.contains("bash"), "{error}");
}

fn list(env: &Env, kind: &str) -> Vec<String> {
    let output = env
        .bin(&env.repo)
        .args(["completions", "--list", kind])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", output.stderr_text());
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn list_prints_the_live_values_of_each_kind() {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("init");
    env.git(&["branch", "feat/x"]);
    assert_eq!(list(&env, "branches"), ["feat/x", "main"]);

    let linked = env.path("trees/wt");
    env.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "feat/wt",
        &linked.to_string_lossy(),
    ]);
    assert_eq!(list(&env, "worktrees"), ["feat/wt"]);

    let created = env
        .bin(&env.repo)
        .args(["issue", "create", "--title", "T"])
        .output()
        .unwrap();
    let issue: serde_json::Value = serde_json::from_slice(&created.stdout).unwrap();
    assert_eq!(list(&env, "issues"), [issue["key"].as_str().unwrap()]);

    let task = env
        .bin(&env.repo)
        .args(["task", "create", "t1", "--objective", "o"])
        .output()
        .unwrap();
    assert!(task.status.success(), "{}", task.stderr_text());
    assert_eq!(list(&env, "tasks"), ["t1"]);
    assert!(list(&env, "backups").is_empty());
    assert!(list(&env, "targets").is_empty());
}

#[test]
fn the_bash_script_completes_live_values_where_the_hooks_say() {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("init");
    env.git(&["branch", "feat/x"]);
    env.bin(&env.repo)
        .args(["task", "create", "t1", "--objective", "o"])
        .output()
        .unwrap();
    let script = r#"
agt() { "$AGT_TEST_BIN" "$@"; }
eval "$(agt completions bash)"
complete_words() {
    COMP_WORDS=("$@"); COMP_CWORD=$(($# - 1)); COMPREPLY=()
    _agt_live agt
    echo "${COMPREPLY[*]}"
}
complete_words agt branch check fe
complete_words agt task show ""
complete_words agt task show t1 ""
complete_words agt branch check --
"#;
    let output = env
        .command("bash", &env.repo)
        .env("AGT_TEST_BIN", crate::support::BIN)
        .args(["-c", script])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", output.stderr_text());
    let lines: Vec<String> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(&lines[..2], ["feat/x", "t1"]);
    // Past the first value, and on a flag, the clap script answers.
    assert!(!lines[2].contains("t1"), "{lines:?}");
    assert!(lines[3].contains("--checks"), "{lines:?}");
}

/// What the bash script offers for `words` (the last is the word being completed), one per line,
/// run by `bash` in the repository of `env`.
fn bash_offers(env: &Env, bash: &str, words: &[&str]) -> Vec<String> {
    let script = r#"
agt() { "$AGT_TEST_BIN" "$@"; }
eval "$(agt completions bash)" || exit 9
COMP_WORDS=("$@"); COMP_CWORD=$(($# - 1)); COMPREPLY=()
_agt_live agt
printf '%s\n' "${COMPREPLY[@]}"
"#;
    let output = env
        .command(bash, &env.repo)
        .env("AGT_TEST_BIN", crate::support::BIN)
        .args(["-c", script, "agt-complete"])
        .args(words)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", output.stderr_text());
    assert_eq!(output.stderr_text(), "");
    output.stdout_text().lines().map(str::to_owned).collect()
}

#[test]
fn bash_completion_never_runs_a_branch_name() {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("init");
    let hostile = "a$(touch${IFS}PWNED)b";
    env.git(&["branch", hostile]);
    let offered = bash_offers(&env, "bash", &["agt", "branch", "check", "a"]);
    assert_eq!(offered, [r"a\$\(touch\$\{IFS\}PWNED\)b"]);
    assert!(!env.repo.join("PWNED").exists(), "TAB ran the branch name");
    let evaluated = env
        .command("bash", &env.repo)
        .args(["-c", &format!("printf '%s\\n' {}", offered[0])])
        .output()
        .unwrap();
    assert_eq!(evaluated.stdout_text(), format!("{hostile}\n"));
    assert!(
        !env.repo.join("PWNED").exists(),
        "Enter ran the branch name"
    );

    let separator = "x;touch${IFS}PWNED";
    env.git(&["branch", separator]);
    let offered = bash_offers(&env, "bash", &["agt", "branch", "check", "x"]);
    assert_eq!(offered.len(), 1, "{offered:?}");
    let evaluated = env
        .command("bash", &env.repo)
        .args(["-c", &format!("printf '%s\\n' {}", offered[0])])
        .output()
        .unwrap();
    assert_eq!(evaluated.stdout_text(), format!("{separator}\n"));
    assert!(
        !env.repo.join("PWNED").exists(),
        "Enter ran a second command"
    );
}

#[test]
fn bash_completion_matches_a_partly_typed_quoted_name() {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("init");
    env.git(&["branch", "a'b"]);
    env.git(&["branch", "feat/x-1"]);
    let offered = bash_offers(&env, "bash", &["agt", "branch", "check", r"a\'"]);
    assert_eq!(offered, [r"a\'b"]);
    let offered = bash_offers(&env, "bash", &["agt", "branch", "check", "feat/"]);
    assert_eq!(offered, ["feat/x-1"]);
}

#[test]
fn bash_completion_finds_review_targets_for_review_qa_and_status() {
    let env = Env::with_branch();
    env.write("a.txt", "changed\n");
    env.commit_all("change");
    let started = env.run_stdin(
        &["pass", "start", "--kind", "full", "--reviewers", "-"],
        r#"[{"model":"m","harness":"codex"}]"#,
    );
    assert!(started["run"].is_string(), "{started}");
    let targets = list(&env, "targets");
    assert!(!targets.is_empty());
    for command in ["review", "qa", "status"] {
        let offered = bash_offers(&env, "bash", &["agt", command, "--target", ""]);
        assert_eq!(offered, targets, "{command}");
    }
}

#[test]
fn bash_completion_of_worktree_trust_offers_subcommands_and_branches() {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("init");
    env.git(&["branch", "lister"]);
    let linked = env.path("trees/wt");
    env.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "wt",
        &linked.to_string_lossy(),
    ]);
    let offered = bash_offers(&env, "bash", &["agt", "worktree", "trust", ""]);
    assert_eq!(offered, ["list", "remove", "wt"]);
    let offered = bash_offers(&env, "bash", &["agt", "worktree", "trust", "l"]);
    assert_eq!(offered, ["list"]);
}

#[test]
fn the_bash_script_loads_under_the_system_bash() {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("init");
    // /bin/bash is 3.2 on macOS, where `complete -o nosort` is an invalid option.
    let offered = bash_offers(&env, "/bin/bash", &["agt", "branch", "check", "m"]);
    assert_eq!(offered, ["main"]);
}

#[test]
fn the_zsh_script_finds_live_values() {
    if Command::new("zsh").arg("--version").output().is_err() {
        // CI installs zsh, so a missing shell there must fail rather than hide the test.
        assert!(
            std::env::var_os("CI").is_none(),
            "zsh is not installed, and CI must run this test"
        );
        eprintln!("skipped: zsh is not installed");
        return;
    }
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("init");
    env.git(&["branch", "feat/x"]);
    let linked = env.path("trees/wt");
    env.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "wt",
        &linked.to_string_lossy(),
    ]);
    // `compadd` and `_agt` are stubs: the function runs outside zle, with `agt` found on PATH.
    let script = r#"
compdef() { :; }
compadd() { shift; print -rl -- "${(P)1[@]}"; }
_agt() { print "clap"; }
eval "$(agt completions zsh)"
words=("$@"); CURRENT=$#
_agt_live
"#;
    for (words, expected) in [
        (vec!["agt", "branch", "check", "fe"], "feat/x"),
        (vec!["agt", "worktree", "trust", ""], "list"),
        (vec!["agt", "worktree", "trust", ""], "wt"),
    ] {
        let bin = std::path::Path::new(crate::support::BIN).parent().unwrap();
        let output = env
            .command("zsh", &env.repo)
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .args(["-f", "-c", script, "zsh-complete"])
            .args(&words)
            .output()
            .unwrap();
        let offered = output.stdout_text();
        assert!(
            offered.lines().any(|line| line == expected),
            "{words:?}: {offered} {}",
            output.stderr_text()
        );
    }
}

#[test]
fn completions_needs_a_shell_or_list() {
    let env = Env::new();
    for args in [
        &["completions"][..],
        &["completions", "bash", "--list", "tasks"],
    ] {
        let output = env.bin(&env.repo).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
    }
}
