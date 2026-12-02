//! What GitHub and Forgejo share for issues: both speak the same REST routes and field names.

use serde_json::{Value, json};

use crate::core::clock;
use crate::core::config::Scope;
use crate::core::error::{Error, Result};
use crate::forge::issue::{ListQuery, NewIssue, field};
use crate::forge::service::{IssueSubject, Method, Request};
use crate::forge::transport::Transport;
use crate::forge::{self, CommentData};

/// The filter names of a host and the query of its issue listing.
pub struct Listing {
    pub created: &'static str,
    pub assigned: &'static str,
    pub mentioned: &'static str,
    /// The query string, with `{since}` where the start time goes.
    pub params: &'static str,
}

/// The listing reads of `query`: one per filter the scope needs, each from the first page.
pub fn list_paths(query: &ListQuery, listing: &Listing) -> Vec<String> {
    let login = forge::encode(query.login);
    let filters: Vec<String> = match query.scope {
        Scope::All => vec![String::new()],
        Scope::Assigned => vec![format!("&{}={login}", listing.assigned)],
        Scope::Involved => [listing.created, listing.assigned, listing.mentioned]
            .iter()
            .map(|filter| format!("&{filter}={login}"))
            .collect(),
    };
    let params = listing
        .params
        .replace("{since}", &forge::encode(query.since));
    filters
        .iter()
        .map(|filter| format!("repos/{}/issues?{params}{filter}", query.repo))
        .collect()
}

pub fn base(subject: IssueSubject) -> String {
    format!("repos/{}/issues/{}", subject.repo, subject.number)
}

/// A pull request: the issues routes return those too, marked by a non-null `pull_request`.
pub fn is_pull_request(item: &Value) -> bool {
    item.get("pull_request").is_some_and(|pull| !pull.is_null())
}

/// The issue as the host sent it; a pull request is an error.
pub fn read_issue(transport: &dyn Transport, subject: IssueSubject) -> Result<Value> {
    let issue = transport.json(&Request::get(base(subject)))?;
    if is_pull_request(&issue) {
        return Err(Error(format!(
            "{}#{} is a pull request, not an issue",
            subject.repo, subject.number
        )));
    }
    Ok(issue)
}

pub fn comment(subject: IssueSubject, text: &str) -> Request {
    Request::rest(
        Method::Post,
        format!("{}/comments", base(subject)),
        Some(json!({ "body": text })),
    )
}

/// `labels` is what the host takes for them: names or ids.
pub fn create(repo: &str, new: &NewIssue, labels: Value) -> Request {
    Request::rest(
        Method::Post,
        format!("repos/{repo}/issues"),
        Some(json!({
            "title": new.title,
            "body": new.body,
            "labels": labels,
            "assignees": new.assignees,
        })),
    )
}

pub fn comment_created(response: &Value) -> Option<(String, Option<String>)> {
    Some((
        forge::id(response, "/id")?,
        forge::text(response, "/html_url"),
    ))
}

/// `what` names the comment in errors.
pub fn parse_comment(item: &Value, what: &str) -> Result<CommentData> {
    Ok(CommentData {
        id: field(item, "/id", what)?,
        url: forge::text(item, "/html_url"),
        body: forge::text(item, "/body").unwrap_or_default(),
        created_at: clock::normalize(&field(item, "/created_at", what)?)?,
        login: forge::text(item, "/user/login"),
        editor: None,
        review_id: None,
    })
}
