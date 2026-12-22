use serde_json::Value;

use crate::core::error::Result;
use crate::forge::forgejo;
use crate::forge::service::Request;
use crate::forge::transport::Transport;

use super::{Lookup, Pull, pull};

pub(super) struct Forgejo;

impl Lookup for Forgejo {
    /// The branch is matched on what the host lists by state, open pull requests first; fork pull requests of the same name are listed too, so every state is listed as well
    /// when none of the open ones is the repository's own.
    fn list(
        &self,
        transport: &dyn Transport,
        repo: &str,
        branch: Option<&str>,
    ) -> Result<Vec<Pull>> {
        let Some(branch) = branch else {
            let open = forgejo::pulls(transport, repo, "open")?;
            return open.iter().map(forgejo_pull).collect();
        };
        let on_branch = |state: &str| -> Result<Vec<Value>> {
            let mut nodes = forgejo::pulls(transport, repo, state)?;
            nodes.retain(|node| node["head"]["ref"] == branch);
            Ok(nodes)
        };
        let is_own = |node: &Value| forgejo::pull_node(node).same_repo == Some(true);
        let mut nodes = on_branch("open")?;
        if !nodes.iter().any(is_own) {
            let all = on_branch("all")?;
            if nodes.is_empty() {
                nodes = all;
            } else {
                nodes.extend(all.into_iter().filter(is_own));
            }
        }
        nodes.iter().map(forgejo_pull).collect()
    }

    fn one(&self, transport: &dyn Transport, repo: &str, number: u64) -> Result<Option<Pull>> {
        let path = format!("repos/{repo}/pulls/{number}");
        forgejo_pull(&transport.json(&Request::get(path))?).map(Some)
    }

    fn counts(&self, pull: &Pull) -> bool {
        pull.same_repo
    }
}

fn forgejo_pull(node: &Value) -> Result<Pull> {
    pull(
        forgejo::pull_node(node),
        "a Forgejo pull request has no number",
    )
}
