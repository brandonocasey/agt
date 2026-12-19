//! `agt worktree`: create a worktree on the newest default base, install its dependencies, give
//! it a stable dev-server port, list linked worktrees, remove one after a snapshot backup, and
//! restore a backup.

mod archive;
mod backup;
pub use backup::ids as backup_ids;
pub mod cleanup;
mod copy;
mod create;
mod disposable;
mod extras;
mod fast_forward;
mod gate;
mod hooks;
mod idle;
mod info;
mod landed;
mod list;
mod nested;
mod port;
mod prepare;
pub mod prune;
mod remove;
mod restore;
pub(crate) mod roots;
mod setup;
mod snapshot;
mod steps;
mod trust;

use clap::{Args, Subcommand};
use serde_json::Value;

use crate::core::error::Result;
use crate::core::output::{Output, RUNTIME_ERROR};

#[derive(Args)]
#[command(after_help = "\
Examples:
  agt worktree create feat/login --prepare   # new branch under .worktrees/, dependencies installed
  agt worktree list                          # dirty counts, ahead/behind, merged state
  agt worktree delete feat/login            # prints the plan; add --yes to back up and remove
  agt worktree backups list                  # backup ids for `agt worktree restore ID`")]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a worktree for a branch under `.worktrees/`, on the newest default base.
    Create(create::Cli),
    /// Install a worktree's dependencies from its lockfiles.
    Prepare(prepare::Cli),
    /// A stable dev-server TCP port for a worktree.
    Port(port::Cli),
    /// Linked worktrees with their dirty counts, ahead/behind and merged state.
    List(list::Cli),
    /// Back up a worktree, then remove it; the branch stays. Without `--yes` only a plan.
    #[command(alias = "remove")]
    Delete(remove::Cli),
    /// Recreate a removed worktree and its uncommitted files from a backup.
    Restore(restore::Cli),
    /// Trust, or stop trusting, a repository's `[worktree.hooks]`; `trust list` shows what is trusted.
    Trust(trust::Cli),
    /// List worktree backups, show one by id, or delete one.
    Backups(backup::Cli),
    /// Internal: the detached background setup that `create --background` starts.
    #[command(hide = true)]
    Setup(setup::Cli),
}

pub fn run(cli: Cli) -> Result<Output> {
    match cli.command {
        Command::Create(args) => create::run(args),
        Command::Prepare(args) => prepare::run(args),
        Command::Port(args) => port::run(args),
        Command::List(args) => list::run(args),
        Command::Delete(args) => remove::run(args),
        Command::Restore(args) => restore::run(args),
        Command::Trust(args) => trust::run(args),
        Command::Backups(args) => backup::run(args),
        Command::Setup(args) => setup::run(args),
    }
}

/// Prints `value`; a failed step still prints its report but exits 6.
fn emit(value: Value, ok: bool) -> Result<Output> {
    Ok(Output::Json(value).exiting(if ok { 0 } else { RUNTIME_ERROR }))
}
