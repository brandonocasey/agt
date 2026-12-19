//! The `shell completion` row: whether the login shell loads `agt completions`.

use std::fs;
use std::path::{Path, PathBuf};

use clap_complete::Shell;

use super::Row;
use super::fixes::Fix;
use crate::core::local;

/// Text in a shell startup file that loads the script from `agt completions`.
const LOADS: &str = "agt completions";

/// The shell named by `$SHELL`, when it is one `agt completions` has a wrapper for.
fn login_shell() -> Option<Shell> {
    let shell = std::env::var_os("SHELL")?;
    match Path::new(&shell).file_name()?.to_str()? {
        "bash" => Some(Shell::Bash),
        "zsh" => Some(Shell::Zsh),
        "fish" => Some(Shell::Fish),
        _ => None,
    }
}

/// The file the shell loads a completion script from on its own, for bash and fish.
fn script_path(shell: Shell) -> Option<PathBuf> {
    match shell {
        Shell::Bash => Some(
            local::data_home()
                .ok()?
                .join("bash-completion/completions/agt"),
        ),
        Shell::Fish => Some(local::config_home().ok()?.join("fish/completions/agt.fish")),
        _ => None,
    }
}

/// The startup files a user may load the script from.
fn startup_files(shell: Shell) -> Vec<PathBuf> {
    let Ok(home) = local::home() else {
        return Vec::new();
    };
    match shell {
        Shell::Bash => vec![home.join(".bashrc"), home.join(".bash_profile")],
        Shell::Zsh => {
            let dir = std::env::var_os("ZDOTDIR").map_or(home, PathBuf::from);
            vec![dir.join(".zshrc")]
        }
        _ => Vec::new(),
    }
}

pub fn row() -> Option<Row> {
    let shell = login_shell()?;
    let path = script_path(shell);
    if path.as_ref().is_some_and(|path| path.exists()) {
        return Some(Row::ok(
            "shell completion",
            format!("{shell} loads {}", path?.display()),
        ));
    }
    let loaded = startup_files(shell)
        .iter()
        .any(|file| fs::read_to_string(file).is_ok_and(|text| text.contains(LOADS)));
    if loaded {
        return Some(Row::ok(
            "shell completion",
            format!("{shell} startup file loads `{LOADS} {shell}`"),
        ));
    }
    let hint = format!("add `source <(agt completions {shell})` to your {shell} startup file");
    Some(match path {
        Some(path) => Row::warn(
            "shell completion",
            format!("{shell} has no agt completions"),
            format!(
                "agt doctor --fix --yes writes {}, or {hint}",
                path.display()
            ),
        )
        .with_action(Fix::Completions { path, shell }),
        None => Row::warn(
            "shell completion",
            format!("{shell} has no agt completions"),
            hint,
        ),
    })
}
