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
