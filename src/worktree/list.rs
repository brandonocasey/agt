use clap::Args;
use serde_json::{Value, json};

use super::info::{agents_in, describe};
use super::roots;
use crate::core::agents;
use crate::core::error::Result;
use crate::core::output::Output;
use crate::core::parallel::{parallel, workers};
use crate::core::shape;
use crate::git::Repo;

#[derive(Args)]
pub struct Cli {
    /// List the worktrees of every repository under the configured roots
    /// (`[worktree] roots` in the agt config), not only the current one.
    #[arg(long)]
    all_repos: bool,
    /// Only worktrees whose HEAD is already in the default branch.
    #[arg(long)]
    merged: bool,
    /// Only worktrees with modified or untracked files.
    #[arg(long)]
    dirty: bool,
    /// Show at most this many worktrees.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    limit: Option<u32>,
}

pub fn run(cli: Cli) -> Result<Output> {
    let repos = if cli.all_repos {
        roots::repositories()?.into_iter().map(Repo::at).collect()
    } else {
        vec![Repo::discover()?]
    };
    let live = agents::live();
    let mut rows: Vec<Value> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    for repo in repos {
        match rows_of(&repo, &live) {
            Ok(found) => rows.extend(found),
            Err(error) if cli.all_repos => {
                warnings.push(format!("{}: {error}", repo.root().display()));
            }
            Err(error) => return Err(error),
        }
    }
    rows.retain(|row| (!cli.merged || row["merged"] == true) && (!cli.dirty || is_dirty(row)));
    rows.truncate(shape::row_limit(cli.limit));
    let mut listed = shape::list("worktrees", rows);
    listed["warnings"] = json!(warnings);
    Ok(Output::Json(listed))
}

/// Whether a listed worktree has modified or untracked files; a missing one has no counts.
fn is_dirty(row: &Value) -> bool {
    ["modified", "untracked"]
        .iter()
        .any(|key| row[key].as_u64().is_some_and(|count| count > 0))
}

fn rows_of(repo: &Repo, live: &[agents::Live]) -> Result<Vec<Value>> {
    let entries = repo.worktrees()?;
    let default = repo.default_branch_ref()?;
    // Each row costs several git calls, so the worktrees are read on several threads.
    let linked = &entries[1.min(entries.len())..];
    let described = parallel(linked, workers(), |entry| {
        describe(repo, entry, default.as_ref())
    });
    let mut rows = Vec::new();
    for (entry, row) in linked.iter().zip(described) {
        let mut row = row?;
        row["repository"] = json!(entries[0].path);
        row["agents"] = agents_in(live, &entry.path);
        rows.push(row);
    }
    Ok(rows)
}
