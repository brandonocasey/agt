//! `agt completions <shell>` prints a script for each shell, from anywhere. An unknown shell gets
//! clap's error.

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
source <(agt completions bash) 2>/dev/null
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
