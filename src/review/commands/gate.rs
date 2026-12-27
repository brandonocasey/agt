use serde_json::Value;

use crate::core::error::Result;

use super::approve::blocking_threads;
use super::status::status_of;
use super::{Ctx, Selection};

/// The URL of the PR/MR stored with the current branch, read without writing.
pub fn stored_pull_url(selection: Selection) -> Result<Option<String>> {
    let ctx = Ctx::new(selection, true, true, false)?;
    let target = ctx.scope_for_branch()?.existing;
    Ok(target
        .and_then(|target| target.review)
        .map(|review| review.url))
}

/// Imports the PR/MR at `url` as `review sync --pr` does, without the publish of `review sync`,
/// and returns what that sync reports.
pub fn import_pull(url: &str) -> Result<Value> {
    let ctx = Ctx::new(Selection::default(), false, false, false)?;
    super::sync::sync(&ctx, Some(url), None)
}

/// The base that the target `key` stores. Commands measure from it without `--default-branch`.
pub fn stored_base(key: &str) -> Result<Option<String>> {
    let ctx = Ctx::new(Selection::default(), true, true, false)?;
    let target = ctx.store.load(&ctx.dir, key)?;
    Ok(target.and_then(|target| target.default_branch))
}

/// The stored target `review setup` reads, and the commits it judges.
pub struct SetupScope {
    pub selection: Selection,
    /// The branch whose target is read, when `selection` names none.
    pub branch: Option<String>,
    /// The two ends of the change; `None` for the work tree of the current checkout.
    pub ends: Option<(Option<String>, String)>,
}

/// `status` of `wanted`, read only, and whether the store has a record of its target. The ends
/// replace those `status` would take from the local branch.
pub fn setup_status(wanted: SetupScope) -> Result<(Value, bool)> {
    let ctx = Ctx::new(wanted.selection, true, true, false)?;
    let mut scope = match (wanted.branch, &wanted.ends) {
        (Some(branch), Some((_, head))) => ctx.scope_of_branch(branch, head.clone())?,
        _ => ctx.scope()?,
    };
    let head_given = wanted.ends.is_some();
    if let Some((base, head)) = wanted.ends {
        scope.base = base;
        scope.head = head;
        scope.head_known = true;
    }
    let recorded = scope.existing.is_some();
    Ok((status_of(&ctx, &scope, head_given)?, recorded))
}

/// The stored review of one branch at one head.
pub struct BranchReview {
    pub reviewed: bool,
    pub unreviewed: usize,
    /// Ids of the open findings that block an approval.
    pub blocking: Vec<String>,
    /// An approval is recorded at exactly the head.
    pub approved: bool,
}

/// The review of local `branch` at `head` against `target`, as `status` reports it. It reads
/// the stored review only. Nothing is synced, and the current checkout does not count.
pub fn branch_review(branch: &str, head: &str, target: &str) -> Result<BranchReview> {
    let ctx = Ctx::new(
        Selection {
            target: None,
            range: None,
            default_branch: Some(target.to_owned()),
        },
        true,
        true,
        false,
    )?;
    let head = ctx.repo.commit(head)?;
    let scope = ctx.scope_of_branch(branch.to_owned(), head.clone())?;
    let status = status_of(&ctx, &scope, true)?;
    let threads = scope.existing.iter().flat_map(|target| &target.threads);
    Ok(BranchReview {
        reviewed: status["reviewed"] == true,
        unreviewed: status["unreviewed_commits"].as_array().map_or(0, Vec::len),
        blocking: scope
            .existing
            .iter()
            .flat_map(blocking_threads)
            .map(str::to_owned)
            .collect(),
        approved: threads
            .into_iter()
            .any(|thread| thread.approval.as_ref().is_some_and(|a| a.head == head)),
    })
}
