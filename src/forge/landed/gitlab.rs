use serde_json::Value;

use crate::core::error::Result;
use crate::forge::encode;
use crate::forge::gitlab::{self, project_path};
use crate::forge::service::{Pagination, Request};
use crate::forge::transport::Transport;

use super::{Lookup, Pull, pull};

pub(super) struct Gitlab;

impl Lookup for Gitlab {
    fn list(
        &self,
        transport: &dyn Transport,
        repo: &str,
        branch: Option<&str>,
    ) -> Result<Vec<Pull>> {
        let project = project_path(repo);
        let path = match branch {
            Some(branch) => format!(
                "{project}/merge_requests?source_branch={}&state=all&per_page=100",
                encode(branch)
            ),
            None => format!("{project}/merge_requests?state=opened&per_page=100"),
        };
        transport
            .items(&Request::get(path), &Pagination::CliPaginate)?
            .iter()
            .map(gitlab_pull)
            .collect()
    }

    fn one(&self, transport: &dyn Transport, repo: &str, number: u64) -> Result<Option<Pull>> {
        let path = format!("{}/merge_requests/{number}", project_path(repo));
        gitlab_pull(&transport.json(&Request::get(path))?).map(Some)
    }
}

fn gitlab_pull(node: &Value) -> Result<Pull> {
    pull(gitlab::pull_node(node), "a GitLab merge request has no iid")
}
