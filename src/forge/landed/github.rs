use serde_json::Value;

use crate::core::error::{Error, Result};
use crate::forge::service::{Request, Var};
use crate::forge::transport::{GraphqlPager, Transport, TransportError};
use crate::forge::{self, github};
use crate::store::model::Forge;

use super::{Lookup, Pull, pull};

const GITHUB_QUERY: &str = "query LandedPulls($owner:String!,$name:String!,$branch:String!,$cursor:String){repository(owner:$owner,name:$name){pullRequests(headRefName:$branch,states:[OPEN,CLOSED,MERGED],first:100,after:$cursor){pageInfo{hasNextPage endCursor} nodes{number url title state mergedAt closedAt baseRefName headRefName headRefOid isCrossRepository createdAt author{login} isDraft}}}}";

const GITHUB_OPEN_QUERY: &str = "query OpenPulls($owner:String!,$name:String!,$cursor:String){repository(owner:$owner,name:$name){pullRequests(states:[OPEN],first:100,after:$cursor){pageInfo{hasNextPage endCursor} nodes{number url title state mergedAt closedAt baseRefName headRefName headRefOid isCrossRepository createdAt author{login} isDraft}}}}";

const GITHUB_ONE_QUERY: &str = "query OnePull($owner:String!,$name:String!,$number:Int!){repository(owner:$owner,name:$name){pullRequest(number:$number){number url title state mergedAt closedAt baseRefName headRefName headRefOid isCrossRepository createdAt author{login} isDraft}}}";

pub(super) struct Github;

impl Lookup for Github {
    /// `branch` limits the list to one source branch in every state; `None` lists the open ones.
    fn list(
        &self,
        transport: &dyn Transport,
        repo: &str,
        branch: Option<&str>,
    ) -> Result<Vec<Pull>> {
        let (owner, name) = forge::split_repo(repo);
        let mut vars = vec![Var::text("owner", owner), Var::text("name", name)];
        match branch {
            Some(branch) => {
                vars.push(Var::text("branch", branch));
                vars.push(Var::text("query", GITHUB_QUERY));
            }
            None => vars.push(Var::text("query", GITHUB_OPEN_QUERY)),
        }
        let mut pager = GraphqlPager::new(transport, Forge::Github, "cursor", vars);
        let mut pulls = Vec::new();
        loop {
            let response = pager.read()?;
            let page = response
                .pointer("/data/repository/pullRequests")
                .ok_or_else(|| Error::new("GitHub returned no pull requests"))?;
            for node in page["nodes"].as_array().into_iter().flatten() {
                pulls.push(github_pull(node)?);
            }
            if !pager.advance(page)? {
                return Ok(pulls);
            }
        }
    }

    fn one(&self, transport: &dyn Transport, repo: &str, number: u64) -> Result<Option<Pull>> {
        // Only GitHub says which object is missing; a GitLab or Forgejo 404 may be the project
        // itself, so it stays an error the caller can report.
        let missing =
            |error: &TransportError| error.message.contains("Could not resolve to a PullRequest");
        let (owner, name) = forge::split_repo(repo);
        let vars = vec![
            Var::text("owner", owner),
            Var::text("name", name),
            Var::typed("number", number.to_string()),
            Var::text("query", GITHUB_ONE_QUERY),
        ];
        match transport.json(&Request::graphql(vars)) {
            Ok(response) => response
                .pointer("/data/repository/pullRequest")
                .filter(|node| !node.is_null())
                .map(github_pull)
                .transpose(),
            Err(error) if missing(&error) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

fn github_pull(node: &Value) -> Result<Pull> {
    pull(
        github::pull_node(node),
        "a GitHub pull request has no number",
    )
}
