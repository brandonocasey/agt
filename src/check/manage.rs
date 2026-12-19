//! `agt check list|status|clear`: see and drop the recorded passes.

use serde_json::{Value, json};

use super::Entry;
use crate::core::error::Result;
use crate::core::output::{Confirm, Output};
use crate::core::shape;
use crate::git::Repo;
use crate::store::prune::Removal;
use crate::store::{Namespace, Store};

/// Which passes a command looks at.
pub(super) struct Filter {
    pub name: Option<String>,
    /// Only the passes recorded for this tree.
    pub tree: Option<String>,
}

impl Filter {
    fn matches(&self, entry: &Entry) -> bool {
        self.name.as_ref().is_none_or(|name| *name == entry.name)
            && self.tree.as_ref().is_none_or(|tree| *tree == entry.tree)
    }
}

/// The passes that match `filter`, newest first, and a warning for each file left out.
fn matching(repo: &Repo, filter: &Filter) -> Result<(Store, Vec<Entry>, Vec<String>)> {
    let store = Store::inspect_repo(Namespace::Checks, repo)?;
    let (mut entries, warnings) = store.docs_intact::<Entry>(store.root(), &[])?;
    entries.retain(|entry| filter.matches(entry));
    entries.sort_by(|a, b| b.ran_at.cmp(&a.ran_at).then_with(|| a.key.cmp(&b.key)));
    Ok((store, entries, warnings))
}

fn row(entry: &Entry) -> Value {
    json!({
        "key": entry.key,
        "name": entry.name,
        "tree": entry.tree,
        "dir": entry.dir,
        "command": entry.command,
        "ran_at": shape::time(&entry.ran_at),
        "duration_ms": entry.duration_ms,
        "log": entry.log,
        "log_exists": entry.log.exists(),
    })
}

pub(super) fn list(name: Option<String>, limit: Option<u32>) -> Result<Output> {
    let repo = Repo::discover()?;
    let (_, entries, warnings) = matching(&repo, &Filter { name, tree: None })?;
    let rows = entries
        .iter()
        .take(shape::row_limit(limit))
        .map(row)
        .collect();
    let mut listed = shape::list("checks", rows);
    listed["warnings"] = json!(warnings);
    Ok(Output::Json(listed))
}

/// Whether the current code has passes: the `HEAD` tree, whether the work tree is clean enough
/// for `check run` to use it, and the passes recorded for that tree.
pub(super) fn status(name: Option<String>) -> Result<Output> {
    let repo = Repo::discover()?;
    let tree = repo.tree_of("HEAD")?;
    let dirty = repo.strict_uncommitted_count()? != 0;
    let filter = Filter {
        name,
        tree: Some(tree.clone()),
    };
    let (_, entries, warnings) = matching(&repo, &filter)?;
    Ok(Output::Json(json!({
        "tree": tree,
        "dirty": dirty,
        "passed": entries.iter().any(|entry| entry.log.exists()),
        "count": entries.len(),
        "checks": entries.iter().map(row).collect::<Vec<_>>(),
        "warnings": warnings,
    })))
}

pub(super) fn clear(name: Option<String>, head: bool, yes: bool) -> Result<Output> {
    let repo = Repo::discover()?;
    let tree = if head {
        Some(repo.tree_of("HEAD")?)
    } else {
        None
    };
    let filter = Filter { name, tree };
    let (store, entries, warnings) = matching(&repo, &filter)?;
    let result = json!({
        "count": entries.len(),
        "checks": entries.iter().map(row).collect::<Vec<_>>(),
        "warnings": warnings,
    });
    let mut done = json!({});
    if yes {
        let (mut removed, mut busy) = (0, Vec::new());
        for entry in &entries {
            // The entry is read again under its lock, so one a run just replaced is judged afresh.
            let outcome = store
                .try_remove_doc_if::<Entry>(store.root(), &entry.key, |now| filter.matches(now))?;
            match outcome {
                Removal::Removed(_) => removed += 1,
                Removal::Busy => busy.push(entry.key.clone()),
                Removal::Kept => {}
            }
        }
        done = json!({ "removed": removed, "busy": busy });
    }
    Ok(Output::Json(Confirm::new(yes).report(
        result,
        done,
        "drop these passes",
    )))
}
