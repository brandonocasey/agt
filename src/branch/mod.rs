//! `agt branch check`: read-only checks that replace hand-built git calls. `pushed` compares a branch
//! with its pinned remote tip and its PR/MR; `landable` compares it with the newest default base.

mod landable;
mod pushed;

use clap::{Args, Subcommand, ValueEnum};
use serde_json::{Value, json};

use crate::core::error::{Error, Result, usage};
use crate::core::output::{Output, RUNTIME_ERROR};
use crate::forge::auto::Offline;
use crate::git::Repo;
use crate::git::base::Candidate;

/// Exit status of `pushed` when the remote branch is not equal to the local one, or its PR/MR
/// head differs.
const NOT_PUSHED: u8 = 4;
/// Exit status of `landable` when merging the branch into the target conflicts.
const CONFLICTS: u8 = 5;

/// Pushed and landable checks for a branch.
#[derive(Args)]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check push state and merge conflicts, retaining each report and exit status.
    ///
    /// Prints `checks` keyed by check name, each with `status` and `report` (or `error`).
    /// Exit priority: 6 for errors, 5 for conflicts, 4 for not pushed, 0 otherwise.
    Check {
        /// Branch to check; default: the current branch.
        branch: Option<String>,
        /// Which checks to run: pushed, landable; comma separated or repeated.
        #[arg(
            long,
            value_enum,
            value_delimiter = ',',
            default_value = "pushed,landable"
        )]
        checks: Vec<Check>,
        /// Remote used by the pushed check, as a git remote name or `host/repo`; default: the
        /// tracker `agt pr` would pick (origin's, else the only one), else `origin`.
        #[arg(long, value_name = "NAME|HOST/REPO")]
        remote: Option<String>,
        /// Base branch used by the landable check; default: the newest default base.
        #[arg(long)]
        base: Option<String>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Check {
    Pushed,
    Landable,
}

impl Check {
    fn name(self) -> &'static str {
        match self {
            Self::Pushed => "pushed",
            Self::Landable => "landable",
        }
    }

    fn run(self, request: &mut Request) -> Result<(Value, u8)> {
        match self {
            Self::Pushed => pushed::run(request),
            Self::Landable => landable::run(request),
        }
    }
}

/// What the checks of one `agt branch check` run share.
struct Request<'a> {
    repo: &'a Repo,
    branch: &'a str,
    remote: Option<&'a str>,
    base: Option<&'a str>,
    /// Set when `landable` needs remotes' default branches. `pushed` then reads its own remote
    /// for them in the same round trips.
    wants_default: bool,
    /// The default branch `pushed` fetched from its remote.
    fetched_default: Option<Candidate>,
}

pub fn run(cli: Cli) -> Result<Output> {
    let current =
        std::env::current_dir().map_err(crate::core::error::ctx("read the current directory"))?;
    let repo = Repo::at(&current);
    let Command::Check {
        branch,
        checks,
        remote,
        base,
    } = cli.command;
    if checks.contains(&Check::Pushed) {
        // The answer is the remote's tip and the forge's PR/MR; no local copy stands in.
        Offline::current().forbid("agt branch check --checks pushed")?;
    }
    let branch = branch_of(&repo, branch)?;
    let mut reports = serde_json::Map::new();
    let mut status = 0;
    let mut request = Request {
        repo: &repo,
        branch: &branch,
        remote: remote.as_deref(),
        base: base.as_deref(),
        wants_default: checks.contains(&Check::Landable) && base.is_none(),
        fetched_default: None,
    };
    for check in [Check::Pushed, Check::Landable] {
        if !checks.contains(&check) {
            continue;
        }
        let result = check.run(&mut request);
        let (report, code) = match result {
            Ok((value, code)) => (json!({"status": code, "report": value}), code),
            Err(error) => (
                json!({"status": RUNTIME_ERROR, "error": error.to_string()}),
                RUNTIME_ERROR,
            ),
        };
        reports.insert(check.name().to_owned(), report);
        status = status.max(code);
    }
    Ok(Output::Json(json!({"checks": reports, "status": status})).exiting(status))
}

/// The branch named, or the current one, and its tip.
fn branch_of(repo: &Repo, branch: Option<String>) -> Result<String> {
    match branch.or(repo.current_branch()?) {
        Some(branch) => Ok(branch),
        None => usage("HEAD is detached; name a branch"),
    }
}

/// The commit of local branch `branch`.
fn tip(repo: &Repo, branch: &str) -> Result<String> {
    match repo.branch_tip(branch)? {
        Some(commit) => Ok(commit),
        None => Err(Error::not_found(format!("local branch {branch}"))),
    }
}
