//! `agt config`: the settings agt reads, and whether the files that hold them are valid.

use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use serde_json::{Value, json};

use crate::core::config::{self, Config};
use crate::core::error::Result;
use crate::core::output::{self, Output};
use crate::core::shape;
use crate::git::Repo;

/// The global file is `$XDG_CONFIG_HOME/agt/config.toml`; the main checkout's `.config/agt.toml`
/// overrides it.
#[derive(Args)]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Every value set in either file, as the commands see it, with the file it came from.
    ///
    /// A key that neither file sets has its default and is left out. Prints
    /// `{count, settings, files}`; a setting has `key`, `value` and `file`.
    Show,
    /// Validate the global and the repository file; exit 1 on a problem, naming the file and key.
    ///
    /// Checks each file alone, then the two together. Prints `{ok, files}`; a file has `name`,
    /// `path`, `exists`, `ok` and `error`.
    Check,
}

pub fn run(cli: Cli) -> Result<Output> {
    let global = config::path()?;
    let repo = Repo::try_discover().ok().flatten();
    let local = match &repo {
        Some(repo) => Some(config::repo_file(&repo.main_checkout_root()?)),
        None => None,
    };
    match cli.command {
        Command::Show => show(&global, local),
        Command::Check => check(&global, local, repo.as_ref()),
    }
}

fn show(global: &Path, local: Option<PathBuf>) -> Result<Output> {
    let local = local.filter(|path| path.is_file());
    let settings = config::settings(local.as_deref())?;
    if !output::json_mode() {
        let lines: String = settings
            .iter()
            .map(|setting| {
                format!(
                    "{} = {}  ({})\n",
                    setting.key,
                    setting.value,
                    setting.file.display()
                )
            })
            .collect();
        return Ok(Output::Text(lines));
    }
    let rows = settings
        .iter()
        .map(|setting| json!({"key": setting.key, "value": setting.value, "file": setting.file}))
        .collect();
    let mut view = shape::list("settings", rows);
    view["files"] = json!({"global": global, "repo": local});
    Ok(Output::Json(view))
}

fn check(global: &Path, local: Option<PathBuf>, repo: Option<&Repo>) -> Result<Output> {
    let mut files = vec![file_row("global", global)];
    if let Some(local) = &local {
        files.push(file_row("repo", local));
    }
    let separate_ok = files.iter().all(|row| row["ok"] == true);
    if separate_ok && let Some(repo) = repo {
        let together = Config::load_for_repo(repo).map(|_| ());
        files.push(json!({
            "name": "merged",
            "path": null,
            "exists": true,
            "ok": together.is_ok(),
            "error": together.err().map(|error| error.message),
        }));
    }
    let ok = files.iter().all(|row| row["ok"] == true);
    Ok(Output::Json(json!({"ok": ok, "files": files})).exiting(u8::from(!ok)))
}

fn file_row(name: &str, path: &Path) -> Value {
    let checked = config::check_file(path);
    json!({
        "name": name,
        "path": path,
        "exists": path.is_file(),
        "ok": checked.is_ok(),
        "error": checked.err().map(|error| error.message),
    })
}
