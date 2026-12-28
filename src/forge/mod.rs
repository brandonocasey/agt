pub mod anchors;
pub mod auto;
pub mod checks;
#[cfg(test)]
mod contract;
pub mod forgejo;
pub mod github;
pub mod gitlab;
pub mod hosts;
pub mod issue;
pub mod landed;
pub mod markers;
mod rest_issue;
pub mod select;
pub mod service;
pub mod transport;

use serde_json::Value;

use crate::core::error::{Error, Result};
use crate::forge::service::SERVICES;
use crate::forge::transport::TransportError;
use crate::store::model::{
    Author, Comment, Forge, PostState, RemoteComment, RemoteKind, RemoteThread, Review, ReviewState,
};

/// A `--pr` argument: a number, or a PR/MR URL that also names the host and repository.
pub struct PrRef {
    pub number: u64,
    pub location: Option<(String, String)>,
    /// The service whose URL it is; `None` for a bare number.
    pub forge: Option<Forge>,
    /// The URL names a pipeline, not a PR/MR; only when pipeline URLs are accepted.
    pub pipeline: bool,
}

pub fn parse_pr(arg: &str) -> Result<PrRef> {
    parse_ref(arg, false)
}

/// Like [`parse_pr`]; `pipelines` also accepts a pipeline URL.
pub fn parse_ref(arg: &str, pipelines: bool) -> Result<PrRef> {
    if let Ok(number) = arg.trim_start_matches(['#', '!']).parse() {
        return Ok(PrRef {
            number,
            location: None,
            forge: None,
            pipeline: false,
        });
    }
    let invalid = || Error::usage(format!("--pr must be a number or a PR/MR URL: {arg}"));
    let (_, rest) = arg.split_once("://").ok_or_else(invalid)?;
    let (host, path) = rest.split_once('/').ok_or_else(invalid)?;
    let host = host
        .rsplit_once('@')
        .map_or(host, |(_, host)| host)
        .to_ascii_lowercase();
    // A host known to be one service has no pipelines of another: GitHub's Actions run URL is not
    // a Forgejo pipeline.
    let known = if pipelines {
        hosts::named(&host)
            .ok()
            .flatten()
            .or_else(|| service::well_known(&host))
    } else {
        None
    };
    let mut candidates: Vec<_> = SERVICES
        .iter()
        .flat_map(|kind| {
            let pipeline = kind
                .pipeline_marker
                .filter(|_| pipelines && known.is_none_or(|known| known == kind.forge));
            [(kind, kind.url_marker, false)]
                .into_iter()
                .chain(pipeline.map(|marker| (kind, marker, true)))
        })
        .filter(|(_, marker, _)| path.contains(marker))
        .collect();
    // The longest marker is the most specific, so a project named `pull` on GitLab is not
    // mistaken for a GitHub PR path. One that no number follows is a project named like it
    // (`pulls` on GitHub holds Forgejo's marker), so the next one is tried.
    candidates.sort_by_key(|(_, marker, _)| std::cmp::Reverse(marker.len()));
    let (kind, repo, number, pipeline) = candidates
        .into_iter()
        .find_map(|(kind, marker, pipeline)| {
            // The last marker: the repository's own name may contain one (`o/pulls/pulls/5`).
            let (repo, number) = path.rsplit_once(marker)?;
            let number = number
                .split(['/', '#', '?'])
                .next()
                .and_then(|number| number.parse().ok())?;
            Some((kind, repo, number, pipeline))
        })
        .ok_or_else(invalid)?;
    Ok(PrRef {
        number,
        location: Some((host, repo.trim_matches('/').to_owned())),
        forge: Some(kind.forge),
        pipeline,
    })
}

/// The state a GitHub `state` (`OPEN`, `CLOSED`, `MERGED`) names; `None` for any other.
pub fn github_state(text: &str) -> Option<ReviewState> {
    match text {
        "OPEN" => Some(ReviewState::Open),
        "CLOSED" => Some(ReviewState::Closed),
        "MERGED" => Some(ReviewState::Merged),
        _ => None,
    }
}

/// The state a GitLab `state` names; `None` for any other. `locked` is an MR being merged, so
/// still open.
pub fn gitlab_state(text: &str) -> Option<ReviewState> {
    match text {
        "opened" | "locked" => Some(ReviewState::Open),
        "closed" => Some(ReviewState::Closed),
        "merged" => Some(ReviewState::Merged),
        _ => None,
    }
}

/// Whether a check run, status or pipeline exists for `head_sha`, the head of PR/MR `number` of
/// `repo` on `host`.
pub fn head_has_pipeline(
    forge: Forge,
    host: &str,
    repo: &str,
    number: u64,
    head_sha: &str,
) -> std::result::Result<bool, TransportError> {
    match forge {
        Forge::Github => {
            let github = github::connect(host);
            Ok(github.pull_checks(repo, number)?.rollup > 0)
        }
        Forge::Gitlab => {
            let gitlab = gitlab::connect(host);
            gitlab.head_pipeline_runs(&gitlab::project_path(repo), number, head_sha)
        }
        Forge::Forgejo => forgejo::connect(host).has_statuses(repo, head_sha),
    }
}

/// The owner and name of `owner/name`; `None` without a slash.
pub fn split_repo_strict(repo: &str) -> Option<(&str, &str)> {
    repo.split_once('/')
}

/// The owner and name of `owner/name`; both empty without a slash.
pub fn split_repo(repo: &str) -> (&str, &str) {
    split_repo_strict(repo).unwrap_or_default()
}

/// The web page of `sha` in the repository of the PR/MR `review`.
pub fn commit_url(review: &Review, sha: &str) -> Option<String> {
    let kind = service::kind(review.forge);
    let (repo, _) = review.url.rsplit_once(kind.url_marker)?;
    Some(format!("{repo}{}{sha}", kind.commit_marker))
}

/// Percent-encodes `text` for a URL path segment, keeping `~` as RFC 3986 does.
pub fn encode(text: &str) -> String {
    percent_encode(text, b"~")
}

/// Percent-encodes every byte except letters, digits, `-`, `_`, `.` and those in `keep`.
pub fn percent_encode(text: &str, keep: &[u8]) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'_' | b'.')
            || keep.contains(&byte)
        {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Whether a PR merges cleanly into its base, as one read of the forge tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mergeability {
    Clean,
    Conflict,
    /// The forge has not worked it out yet; a later read tells.
    Checking,
    /// The PR conflicts, or its check is still running: the forge does not say which.
    ConflictOrChecking {
        /// The commit the base branch is at.
        base_tip: Option<String>,
    },
    /// The node does not say, and a later read will not either.
    Unknown,
}

impl Mergeability {
    /// Whether the PR conflicts with its base; `None` while that is not known.
    pub fn conflicting(&self) -> Option<bool> {
        match self {
            Self::Clean => Some(false),
            Self::Conflict => Some(true),
            Self::Checking | Self::ConflictOrChecking { .. } | Self::Unknown => None,
        }
    }

    /// Whether a later read may tell what this one could not.
    pub fn is_unsettled(&self) -> bool {
        matches!(self, Self::Checking | Self::ConflictOrChecking { .. })
    }
}

/// The fields of a PR/MR node that every read of one shares, as the forge wrote them. Each reader
/// decides what a missing number, state or fork flag means.
#[derive(Clone, Debug, PartialEq)]
pub struct PullNode {
    pub number: Option<u64>,
    pub url: String,
    pub title: String,
    /// `None` for a state this build does not know.
    pub state: Option<ReviewState>,
    /// The node has a merge timestamp.
    pub merged: bool,
    /// When it was closed, as the forge wrote it.
    pub closed_at: Option<String>,
    pub base: String,
    pub head_branch: String,
    pub head_sha: String,
    /// Whether the head branch lives in the repository itself; `None` when the node does not say.
    pub same_repo: Option<bool>,
    pub created_at: Option<String>,
    pub author: Option<String>,
    pub draft: bool,
    /// The description; `None` when the node carries none, so a read that omits it is not an edit.
    pub body: Option<String>,
    pub labels: Vec<String>,
    pub mergeability: Mergeability,
    /// The commit the base branch was at, as the forge names it.
    pub base_sha: Option<String>,
    /// Who or what a review is requested from.
    pub reviewers: Vec<String>,
}

pub struct PrInfo {
    pub repo: String,
    pub url: String,
    pub state: ReviewState,
    pub closed_at: Option<String>,
    pub head_branch: String,
    pub head_sha: String,
    pub base_sha: Option<String>,
    pub start_sha: Option<String>,
    pub author: Option<String>,
    pub created_at: Option<String>,
}

pub struct CommentData {
    pub id: String,
    pub url: Option<String>,
    pub body: String,
    pub created_at: String,
    pub login: Option<String>,
    pub editor: Option<String>,
    pub review_id: Option<String>,
}

impl CommentData {
    /// The host's side of the comment; `me` is the login agt posts as.
    pub fn remote(&self, me: &str) -> RemoteComment {
        RemoteComment {
            id: self.id.clone(),
            url: self.url.clone(),
            login: self.login.clone(),
            is_me: self.login.as_deref() == Some(me),
            editor: self.editor.clone(),
            review_id: self.review_id.clone(),
        }
    }

    /// The comment as a local one with the host's `body`; `missing_login` names an author the
    /// host no longer knows.
    pub fn imported(&self, me: &str, body: String, missing_login: &str) -> Comment {
        let author = Author::Human {
            login: self
                .login
                .clone()
                .unwrap_or_else(|| missing_login.to_owned()),
            git_name: false,
        };
        Comment::new(
            Comment::imported_id(&self.id),
            author,
            body,
            self.created_at.clone(),
            PostState::Posted,
            Some(self.remote(me)),
        )
    }
}

pub struct ThreadData {
    pub info: RemoteThread,
    pub resolved: bool,
    pub comments: Vec<CommentData>,
    /// GitLab position head, used to decide whether the line still maps to the latest diff.
    pub position_head: Option<String>,
}

/// A thread of one comment that has nothing to resolve: a general comment or a review body.
pub fn general(kind: RemoteKind, comment: CommentData, review_state: Option<String>) -> ThreadData {
    ThreadData {
        info: RemoteThread {
            url: comment.url.clone(),
            review_state,
            ..RemoteThread::new(kind, comment.id.clone(), false)
        },
        resolved: false,
        comments: vec![comment],
        position_head: None,
    }
}

/// Which submitted reviews a read lists as threads of their own.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Reviews {
    /// Those with a body: what review sync imports.
    WithBody,
    /// Every one, an approval with no words included.
    All,
}

pub struct Draft {
    pub id: String,
    pub body: String,
}

pub struct Fetched {
    pub pr: PrInfo,
    pub threads: Vec<ThreadData>,
    pub drafts: Vec<Draft>,
}

/// The review `search` finds in `origin` or, failing that, in the repository it was forked from;
/// returns that repository and the number.
pub fn in_origin_or_parent(
    origin: &str,
    search: impl Fn(&str) -> Result<Option<u64>>,
    parent: impl FnOnce() -> Result<Option<String>>,
) -> Result<Option<(String, u64)>> {
    if let Some(number) = search(origin)? {
        return Ok(Some((origin.to_owned(), number)));
    }
    let Some(parent) = parent()? else {
        return Ok(None);
    };
    Ok(search(&parent)?.map(|number| (parent, number)))
}

pub fn text(value: &Value, pointer: &str) -> Option<String> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// The string at `pointer`, empty when the field is null; `None` when the node has no such field.
pub fn text_or_empty(value: &Value, pointer: &str) -> Option<String> {
    value
        .pointer(pointer)
        .map(|field| field.as_str().unwrap_or_default().to_owned())
}

/// The strings at `key` of each element of the array at `pointer`; elements without one are
/// skipped.
pub fn names(value: &Value, pointer: &str, key: &str) -> Vec<String> {
    value
        .pointer(pointer)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.pointer(key).and_then(Value::as_str))
        .map(str::to_owned)
        .collect()
}

pub fn number(value: &Value, pointer: &str) -> Option<u32> {
    value
        .pointer(pointer)
        .and_then(Value::as_u64)
        .and_then(|number| u32::try_from(number).ok())
}

/// A JSON id that may be a number or a string.
pub fn id(value: &Value, pointer: &str) -> Option<String> {
    match value.pointer(pointer)? {
        Value::Number(number) => Some(number.to_string()),
        Value::String(text) => Some(text.clone()),
        _ => None,
    }
}

pub fn required(value: &Value, pointer: &str, what: &str) -> Result<String> {
    text(value, pointer).ok_or_else(|| missing(pointer, what))
}

/// The error for a field `what` lacks at `pointer`.
pub fn missing(pointer: &str, what: &str) -> Error {
    Error::new(format!("{what} is missing {pointer}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pr_arguments() {
        assert_eq!(parse_pr("42").unwrap().number, 42);
        let github = parse_pr("https://github.com/o/r/pull/1235/files").unwrap();
        assert_eq!(github.number, 1235);
        assert_eq!(github.location, Some(("github.com".into(), "o/r".into())));
        let gitlab =
            parse_pr("https://gitlab.example.com/g/s/p/-/merge_requests/3#note_1").unwrap();
        assert_eq!(gitlab.number, 3);
        assert_eq!(
            gitlab.location,
            Some(("gitlab.example.com".into(), "g/s/p".into()))
        );
        assert!(parse_pr("nope").is_err());
    }

    #[test]
    fn a_forgejo_url_names_its_forge_and_pipelines_are_opt_in() {
        let pr = parse_pr("https://codeberg.org/o/r/pulls/12/files").unwrap();
        assert_eq!(pr.number, 12);
        assert_eq!(pr.location, Some(("codeberg.org".into(), "o/r".into())));
        assert!(pr.forge == Some(Forge::Forgejo));
        assert!(parse_pr("https://codeberg.org/o/r/actions/runs/4").is_err());
        let run = parse_ref("https://codeberg.org/o/r/actions/runs/4", true).unwrap();
        assert!(run.pipeline && run.number == 4);
    }

    #[test]
    fn a_github_repository_named_pulls_is_still_a_pull_request() {
        let pr = parse_pr("https://github.com/o/pulls/pull/3").unwrap();
        assert_eq!(pr.number, 3);
        assert_eq!(pr.location, Some(("github.com".into(), "o/pulls".into())));
        assert!(pr.forge == Some(Forge::Github));
        let forgejo = parse_pr("https://git.example.com/o/pull/pulls/5").unwrap();
        assert_eq!(forgejo.number, 5);
        assert!(forgejo.forge == Some(Forge::Forgejo));
    }

    #[test]
    fn a_forgejo_repository_named_pulls_is_still_a_pull_request() {
        let pr = parse_pr("https://codeberg.org/o/pulls/pulls/5/files").unwrap();
        assert_eq!(pr.number, 5);
        assert_eq!(pr.location, Some(("codeberg.org".into(), "o/pulls".into())));
        assert!(pr.forge == Some(Forge::Forgejo));
    }

    #[test]
    fn a_pipeline_url_names_a_service_that_has_pipelines_on_that_host() {
        assert!(parse_ref("https://github.com/o/r/actions/runs/1", true).is_err());
        for url in [
            "https://gitlab.com/g/p/-/pipelines/9",
            "https://gitlab.example.com/g/p/-/pipelines/9",
        ] {
            let run = parse_ref(url, true).unwrap();
            assert!(run.pipeline && run.number == 9 && run.forge == Some(Forge::Gitlab));
        }
    }

    #[test]
    fn a_gitlab_project_named_pull_is_still_a_merge_request() {
        let pr = parse_pr("https://gitlab.com/acme/pull/-/merge_requests/7").unwrap();
        assert_eq!(pr.number, 7);
        assert_eq!(
            pr.location,
            Some(("gitlab.com".to_owned(), "acme/pull".to_owned()))
        );
        assert_eq!(encode("feat/a b"), "feat%2Fa%20b");
    }
}
