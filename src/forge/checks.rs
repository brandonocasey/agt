//! The checks and pull view `agt ci` reads from a forge, as GitHub's view names them.

use serde::{Deserialize, Serialize};

/// A check or status of a PR, commit or Actions run. `id` is null for a status. `bucket` is
/// `pass`, `fail`, `pending`, `skipping` or `cancel`.
#[derive(Clone)]
pub struct Check {
    pub id: Option<u64>,
    pub name: Option<String>,
    pub state: Option<String>,
    pub bucket: String,
    pub description: Option<String>,
    pub link: Option<String>,
    pub workflow: Option<String>,
    pub event: Option<String>,
}

impl Check {
    /// The name, or empty when the forge sent none.
    pub fn name(&self) -> &str {
        self.name.as_deref().unwrap_or_default()
    }

    /// The link to the check's page or logs, or empty when the forge sent none.
    pub fn link(&self) -> &str {
        self.link.as_deref().unwrap_or_default()
    }
}

/// What a read found of the PR, commit or Actions run it targeted, as GitHub's `gh pr view`
/// names the fields: `state` is `OPEN`, `CLOSED` or `MERGED`. A commit or an Actions run is
/// always `OPEN` and has no `merged_at`.
#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullView {
    pub number: Option<u64>,
    pub url: Option<String>,
    pub state: Option<String>,
    pub merged_at: Option<String>,
    pub closed: Option<bool>,
    pub head_ref_oid: Option<String>,
}
