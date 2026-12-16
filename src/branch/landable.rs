//! The `landable` check of `agt branch check`.

use serde_json::{Value, json};

use super::{CONFLICTS, Request, tip};
use crate::core::error::Result;
use crate::git::Repo;
use crate::git::base::{candidates, choose};

pub fn run(request: &Request) -> Result<(Value, u8)> {
    let Request {
        repo, branch, base, ..
    } = *request;
    let tip = tip(repo, branch)?;
    let (name, base) = match base {
        Some(base) => (base.to_owned(), repo.commit(base)?),
        None => {
            let found = candidates(repo, "--base", request.fetched_default.as_ref())?;
            let (chosen, _) = choose(repo, &found)?;
            let chosen = &found[chosen];
            let name = match &chosen.remote {
                Some(remote) => format!("{remote}/{}", chosen.branch),
                None => chosen.branch.clone(),
            };
            (name, chosen.commit.clone())
        }
    };
    let (conflicts, already, behind, ahead) = if base == tip {
        (Vec::new(), Vec::new(), 0, 0)
    } else {
        compare(repo, &base, &tip)?
    };
    let value = json!({
        "branch": branch,
        "commit": tip,
        "target": name,
        "target_commit": base,
        "behind": behind,
        "ahead": ahead,
        "conflicts": conflicts,
        "already_in_target": already,
    });
    Ok((value, if conflicts.is_empty() { 0 } else { CONFLICTS }))
}

/// Returns the paths that conflict when `tip` merges into `base`. Also returns the `tip`
/// commits whose patch `base` already holds, and the behind and ahead counts.
fn compare(repo: &Repo, base: &str, tip: &str) -> Result<(Vec<String>, Vec<String>, u64, u64)> {
    let conflicts = Repo::at(repo.root())
        .read_only()?
        .merge_conflicts(base, tip)?;
    let already = repo
        .git(&["cherry", "--end-of-options", base, tip])?
        .lines()
        .filter_map(|line| line.strip_prefix("- "))
        .map(str::to_owned)
        .collect();
    Ok((
        conflicts,
        already,
        repo.distance(tip, base)?,
        repo.distance(base, tip)?,
    ))
}
