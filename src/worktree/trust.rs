//! `agt worktree trust`: the gate on a repository's `[worktree.hooks]`. A main checkout's
//! `.config/agt.toml` runs its hooks only while its canonical main checkout path is recorded with the SHA-256
//! of its exact bytes in `$XDG_STATE_HOME/agents/worktrees/trust.json`; any edit untrusts it.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::hash::sha256_hex;
use clap::{Args, Subcommand};
use serde_json::json;

use super::info::{dir_or_cwd, main_checkout, toplevel};
use super::port;
use crate::core::config::{Config, repo_file};
use crate::core::error::{Error, ErrorKind, Result, fail};
use crate::core::local::{read_json, update_json};
use crate::core::output::{self, Output};
use crate::git::Repo;

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct Cli {
    /// Any checkout of the repository, or a worktree's branch; default: the current directory.
    #[arg(value_name = "BRANCH|PATH")]
    path: Option<PathBuf>,
    /// Same as `trust remove`.
    #[arg(long, hide = true, conflicts_with = "list")]
    remove: bool,
    /// Same as `trust remove --yes`.
    #[arg(long, hide = true, requires = "remove")]
    yes: bool,
    /// Same as `trust list`.
    #[arg(long, hide = true, conflicts_with = "path")]
    list: bool,
    #[command(subcommand)]
    command: Option<Sub>,
}

#[derive(Subcommand)]
enum Sub {
    /// List every trusted file and whether it still matches.
    List {
        /// Show at most this many files.
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
        limit: Option<u32>,
    },
    /// Forget the trust of the repository's config file.
    Remove {
        /// Any checkout of the repository, or a worktree's branch; default: the current directory.
        #[arg(value_name = "BRANCH|PATH")]
        path: Option<PathBuf>,
        /// Confirm. Without it, print the plan and change nothing.
        #[arg(long)]
        yes: bool,
    },
}

type Trusted = BTreeMap<String, String>;

pub fn run(cli: Cli) -> Result<Output> {
    let (path, remove, yes) = match cli.command {
        Some(Sub::List { limit }) => return list(limit),
        Some(Sub::Remove { path, yes }) => (path, true, yes),
        None if cli.list => return list(None),
        None => (cli.path, cli.remove, cli.yes),
    };
    let dir = dir_or_cwd(path)?;
    let main = main_checkout(&Repo::at(&toplevel(&dir)?))?.path;
    let file = repo_file(&main);
    if remove {
        let key = key(&main);
        if !yes {
            let trusted = load(&store()?)?.contains_key(&key);
            let plan = json!({"file": key, "trusted": trusted});
            return Ok(Output::Json(output::plan(plan, "forget the trust")));
        }
        let removed = update(|trusted| trusted.remove(&key).is_some())?;
        return Ok(Output::Json(json!({"file": key, "removed": removed})));
    }
    if let Some(reason) = symlink_reason(&main) {
        return Err(Error::of(
            ErrorKind::Refused,
            format!("refusing to trust: {reason}"),
        ));
    }
    let bytes = fs::read(&file).map_err(|_| {
        crate::core::error::Error::of(
            crate::core::error::ErrorKind::NotFound,
            format!("{} not found; nothing to trust", file.display()),
        )
    })?;
    if !has_hooks(&bytes) {
        return fail(format!("{} has no [worktree.hooks]", file.display()));
    }
    let hooks = Config::load_from(&file)?.worktree.hooks;
    let hash = sha256_hex(&bytes);
    let key = key(&main);
    update(|trusted| trusted.insert(key.clone(), hash.clone()).as_deref() != Some(&hash))?;
    Ok(Output::Json(json!({
        "file": key,
        "sha256": hash,
        "create": hooks.create,
        "remove": hooks.remove,
    })))
}

fn list(limit: Option<u32>) -> Result<Output> {
    let files: Vec<_> = load(&store()?)?
        .into_iter()
        .map(|(file, sha256)| {
            // Keys are `<main>/.config/agt.toml`; a symlink there is never trusted.
            let main = Path::new(&file).parent().and_then(Path::parent);
            if let Some(reason) = main.and_then(symlink_reason) {
                return json!({"file": file, "sha256": sha256, "current": false, "reason": reason});
            }
            let current = match fs::read(&file) {
                Ok(bytes) => json!(sha256_hex(&bytes) == sha256),
                Err(_) => json!("missing"),
            };
            json!({"file": file, "sha256": sha256, "current": current})
        })
        .take(crate::core::shape::row_limit(limit))
        .collect();
    Ok(Output::Json(crate::core::shape::list("trusted", files)))
}

/// The trust key of a repository: its canonical main checkout joined with the literal
/// `.config/agt.toml`, so a symlinked config cannot borrow another repository's trust.
fn key(main: &Path) -> String {
    let root = main.canonicalize().unwrap_or_else(|_| main.to_path_buf());
    repo_file(&root).to_string_lossy().into_owned()
}

/// Why the repository config cannot be trusted: `.config` or `.config/agt.toml` is a symlink.
pub(super) fn symlink_reason(main: &Path) -> Option<String> {
    let file = repo_file(main);
    [file.parent()?, file.as_path()]
        .into_iter()
        .find(|path| fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()))
        .map(|path| format!("{} is a symlink", path.display()))
}

/// Whether the file text has a `[worktree.hooks]` table.
pub(super) fn has_hooks(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|table| table.get("worktree")?.get("hooks").cloned())
        .is_some()
}

/// Whether the repository `main` is trusted with exactly the config content `bytes`.
pub(super) fn is_trusted(main: &Path, bytes: &[u8]) -> Result<bool> {
    Ok(load(&store()?)?.get(&key(main)) == Some(&sha256_hex(bytes)))
}

fn store() -> Result<PathBuf> {
    Ok(port::folder()?.join("trust.json"))
}

/// Applies `change` under the lock and saves when it reports a change; returns that flag.
fn update(change: impl FnOnce(&mut Trusted) -> bool) -> Result<bool> {
    update_json(&store()?, |trusted| Ok(change(trusted)))
}

fn load(file: &Path) -> Result<Trusted> {
    Ok(read_json(file)?.unwrap_or_default())
}
