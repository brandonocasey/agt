pub mod ci;
mod issue_hierarchy;
mod issues;

use std::collections::HashSet;

use serde_json::Value;

use crate::core::clock;
use crate::core::error::{Error, Result, fail};
use crate::forge::anchors;
use crate::forge::service::{
    ApproveCap, BatchPoster, Capabilities, Inline, Kind, Method, Pagination, Placement, Position,
    Posted, ReplyCap, Request, ReviewService, ReviewSubject, Service, Var, Wanted,
};
use crate::forge::transport::{Cli, CliTransport, GraphqlPager, Transport};
use crate::forge::{self, CommentData, Fetched, PrInfo, PullNode, Reviews, ThreadData};
use crate::git::Repo;
use crate::store::model::{
    Anchor, Forge, RemoteComment, RemoteKind, RemoteThread, Review, ReviewState, Side,
};
use serde_json::json;

const COMMENT_FIELDS: &str = "databaseId url body createdAt author{login} editor{login} originalCommit{oid} pullRequestReview{databaseId}";

/// The GraphQL field a PR is read through; an issue would use `issue`, with the same comment
/// connections.
const PULL: &str = "pullRequest";

fn subject_query(root: &str, name: &str, selection: &str) -> String {
    format!(
        "query {name}($owner:String!,$name:String!,$number:Int!,$cursor:String){{repository(owner:$owner,name:$name){{{root}(number:$number){{{selection}}}}}}}"
    )
}

const FORCE_PUSHES: &str = "query ForcePushes($owner:String!,$name:String!,$number:Int!){repository(owner:$owner,name:$name){pullRequest(number:$number){timelineItems(last:50,itemTypes:[HEAD_REF_FORCE_PUSHED_EVENT]){nodes{... on HeadRefForcePushedEvent{beforeCommit{oid} afterCommit{oid}}}}}}}";

const REPLY_MUTATION: &str = "mutation AddReply($threadId:ID!,$body:String!){addPullRequestReviewThreadReply(input:{pullRequestReviewThreadId:$threadId,body:$body}){comment{databaseId url}}}";
const RESOLVE_MUTATION: &str = "mutation ResolveThread($threadId:ID!){resolveReviewThread(input:{threadId:$threadId}){thread{isResolved}}}";
const UNRESOLVE_MUTATION: &str = "mutation UnresolveThread($threadId:ID!){unresolveReviewThread(input:{threadId:$threadId}){thread{isResolved}}}";

/// The host `gh` uses when nothing names another.
const DEFAULT_HOST: &str = "github.com";

/// The GitHub host a bare reference means: `GH_HOST`, else github.com.
pub fn default_host() -> String {
    std::env::var("GH_HOST")
        .ok()
        .filter(|host| !host.is_empty())
        .unwrap_or_else(|| DEFAULT_HOST.to_owned())
}

pub const KIND: Kind = Kind {
    forge: Forge::Github,
    name: "GitHub",
    head_ref_prefix: "refs/pull/",
    key_prefix: "gh",
    tool: "gh",
    install: "https://cli.github.com",
    login: "auth login",
    login_host: "--hostname ",
    url_marker: "/pull/",
    pipeline_marker: None,
    commit_marker: "/commit/",
    well_known: |host| host == DEFAULT_HOST,
    configured: |_| false,
    probe: |host| {
        Cli::gh(host)
            .text(&["auth", "status", "--hostname", host])
            .is_some()
    },
    connect: |host| Box::new(connect(host)),
    issue_caps: &issues::ISSUE_CAPS,
    connect_issue: |host| Box::new(connect(host)),
};

pub fn connect(host: &str) -> Github {
    Github::new(Box::new(CliTransport::gh(host)))
}

/// The shared fields of a GraphQL `PullRequest` node.
pub fn pull_node(node: &Value) -> PullNode {
    let text = |pointer: &str| forge::text(node, pointer).unwrap_or_default();
    PullNode {
        number: node["number"].as_u64(),
        url: text("/url"),
        title: text("/title"),
        state: node["state"].as_str().and_then(forge::github_state),
        merged: node["mergedAt"].as_str().is_some(),
        closed_at: forge::text(node, "/closedAt"),
        base: text("/baseRefName"),
        head_branch: text("/headRefName"),
        head_sha: text("/headRefOid"),
        same_repo: node["isCrossRepository"].as_bool().map(|cross| !cross),
        created_at: forge::text(node, "/createdAt"),
        author: forge::text(node, "/author/login"),
        draft: node["isDraft"].as_bool() == Some(true),
        body: forge::text_or_empty(node, "/body"),
        labels: forge::names(node, "/labels/nodes", "/name"),
        mergeable: match node["mergeable"].as_str() {
            Some("MERGEABLE") => Some(true),
            Some("CONFLICTING") => Some(false),
            _ => None,
        },
        base_sha: forge::text(node, "/baseRefOid"),
        reviewers: requested_reviewers(node),
    }
}

/// The users (by login) and teams (by name) a review is requested from. The PullChecks query asks
/// for a user's `resourcePath` (`/login`), not the login field: a failed call echoes the query, and
/// the word `login` there would make `ci wait` read it as an authentication error.
fn requested_reviewers(node: &Value) -> Vec<String> {
    node.pointer("/reviewRequests/nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|request| {
            let reviewer = &request["requestedReviewer"];
            reviewer["resourcePath"]
                .as_str()
                .map(|path| path.trim_start_matches('/'))
                .or(reviewer["name"].as_str())
        })
        .map(str::to_owned)
        .collect()
}

const CAPS: Capabilities = Capabilities {
    pagination: Pagination::GraphqlCursor,
    ranges: true,
    reply: ReplyCap::ReviewThreads,
    resolve: true,
    unresolve: true,
    general_kind: RemoteKind::General,
    general_resolvable: false,
    approve: ApproveCap::Review {
        self_allowed: false,
    },
    edits_attributed: true,
    notes_become_discussions: false,
};

pub struct Github {
    transport: Box<dyn Transport>,
}

impl Github {
    pub fn new(transport: Box<dyn Transport>) -> Self {
        Self { transport }
    }
}

fn base(subject: ReviewSubject) -> String {
    format!("repos/{}", subject.repo)
}

fn comments_path(subject: ReviewSubject) -> String {
    format!("{}/issues/{}/comments", base(subject), subject.number)
}

fn reviews_path(subject: ReviewSubject) -> String {
    format!("{}/pulls/{}/reviews", base(subject), subject.number)
}

fn issue_comment_path(subject: ReviewSubject, id: &str) -> String {
    format!("{}/issues/comments/{}", base(subject), forge::encode(id))
}

fn review_comment_path(subject: ReviewSubject, id: &str) -> String {
    format!("{}/pulls/comments/{}", base(subject), forge::encode(id))
}

impl Service for Github {
    fn forge(&self) -> Forge {
        Forge::Github
    }

    fn caps(&self) -> &Capabilities {
        &CAPS
    }

    fn transport(&self) -> &dyn Transport {
        self.transport.as_ref()
    }

    fn login(&self) -> Result<String> {
        login(self.transport())
    }
}

impl ReviewService for Github {
    fn find_review(&self, origin: &str, branch: &str) -> Result<Option<(String, u64)>> {
        find_pr(self.transport(), origin, branch)
    }

    fn fetch(&self, subject: ReviewSubject) -> Result<Fetched> {
        fetch(self.transport(), subject.repo, subject.number)
    }

    fn push_forced(&self, subject: ReviewSubject, from: &str, to: &str) -> Result<Option<bool>> {
        let Some((owner, name)) = forge::split_repo_strict(subject.repo) else {
            return fail(format!(
                "GitHub repository must be owner/name: {}",
                subject.repo
            ));
        };
        let reply = self.transport().json(&Request::graphql(vec![
            Var::text("owner", owner),
            Var::text("name", name),
            Var::typed("number", subject.number.to_string()),
            Var::text("query", FORCE_PUSHES),
        ]))?;
        Ok(forced_by_events(&reply, from, to))
    }

    fn conversation(&self, subject: ReviewSubject) -> Result<Vec<ThreadData>> {
        let pager = pager(self.transport(), subject.repo, subject.number)?;
        let mut threads = review_threads(&pager)?.1;
        let reviews = review_bodies(&pager, Reviews::All)?;
        // The threads are read first, so a review submitted between the two reads is still
        // listed here. A comment of a review that is not listed is a draft only its author sees.
        let submitted: HashSet<String> = reviews
            .iter()
            .flat_map(|review| &review.comments)
            .map(|comment| comment.id.clone())
            .collect();
        for thread in &mut threads {
            thread.comments.retain(|comment| {
                comment
                    .review_id
                    .as_ref()
                    .is_none_or(|review| submitted.contains(review))
            });
        }
        threads.retain(|thread| !thread.comments.is_empty());
        threads.extend(reviews);
        threads.extend(issue_comments(&pager)?);
        Ok(threads)
    }

    fn imported_id(&self, kind: RemoteKind, first: &str) -> String {
        match kind {
            RemoteKind::ReviewThread => format!("gh-t{first}"),
            RemoteKind::Review => format!("gh-r{first}"),
            _ => format!("gh-c{first}"),
        }
    }

    fn place(&self, repo: &Repo, review: &Review, wanted: Wanted) -> Option<Placement> {
        place(repo, review, wanted.anchor, wanted.commit, wanted.line)
    }

    fn inline(&self) -> Inline<'_> {
        Inline::ReviewBatch(self)
    }

    fn thread(&self, subject: ReviewSubject, text: &str) -> Request {
        self.note(subject, text)
    }

    fn file_thread(
        &self,
        subject: ReviewSubject,
        review: &Review,
        _old_path: &str,
        path: &str,
        text: &str,
    ) -> Option<Request> {
        Some(Request::rest(
            Method::Post,
            format!("{}/pulls/{}/comments", base(subject), subject.number),
            Some(json!({
                "body": text,
                "commit_id": review.head_sha,
                "path": path,
                "subject_type": "file",
            })),
        ))
    }

    fn note(&self, subject: ReviewSubject, text: &str) -> Request {
        Request::rest(
            Method::Post,
            comments_path(subject),
            Some(json!({ "body": text })),
        )
    }

    fn edit_note(&self, subject: ReviewSubject, id: &str, text: &str) -> Request {
        Request::rest(
            Method::Patch,
            issue_comment_path(subject, id),
            Some(json!({ "body": text })),
        )
    }

    fn edit_comment(
        &self,
        subject: ReviewSubject,
        kind: RemoteKind,
        comment: &RemoteComment,
        text: &str,
    ) -> Option<Request> {
        let path = match kind {
            RemoteKind::Review => return None,
            RemoteKind::ReviewThread => review_comment_path(subject, &comment.id),
            RemoteKind::General | RemoteKind::Discussion => {
                issue_comment_path(subject, &comment.id)
            }
        };
        Some(Request::rest(
            Method::Patch,
            path,
            Some(json!({ "body": text })),
        ))
    }

    fn delete_comment(
        &self,
        subject: ReviewSubject,
        kind: RemoteKind,
        comment: &RemoteComment,
    ) -> Option<Request> {
        let path = match kind {
            RemoteKind::Review => return None,
            RemoteKind::ReviewThread => review_comment_path(subject, &comment.id),
            RemoteKind::General | RemoteKind::Discussion => {
                issue_comment_path(subject, &comment.id)
            }
        };
        Some(Request::rest(Method::Delete, path, None))
    }

    fn reply(&self, _subject: ReviewSubject, remote: &RemoteThread, text: &str) -> Request {
        Request::graphql(vec![
            Var::text("threadId", remote.id.clone()),
            Var::text("body", text),
            Var::text("query", REPLY_MUTATION),
        ])
    }

    fn resolve(&self, _subject: ReviewSubject, remote: &RemoteThread, resolved: bool) -> Request {
        let mutation = if resolved {
            RESOLVE_MUTATION
        } else {
            UNRESOLVE_MUTATION
        };
        Request::graphql(vec![
            Var::text("threadId", remote.id.clone()),
            Var::text("query", mutation),
        ])
    }

    fn approve(&self, subject: ReviewSubject, head: &str, comment: Option<&str>) -> Request {
        let mut body = json!({ "commit_id": head, "event": "APPROVE" });
        if let Some(comment) = comment {
            body["body"] = json!(comment);
        }
        Request::rest(Method::Post, reviews_path(subject), Some(body))
    }

    fn comment_created(
        &self,
        _review_url: Option<&str>,
        response: &Value,
    ) -> Option<(String, Option<String>)> {
        const REPLY: &str = "/data/addPullRequestReviewThreadReply/comment";
        match forge::id(response, &format!("{REPLY}/databaseId")) {
            Some(id) => Some((id, forge::text(response, &format!("{REPLY}/url")))),
            None => Some((
                forge::id(response, "/id")?,
                forge::text(response, "/html_url"),
            )),
        }
    }

    fn draft_created(&self, _response: &Value) -> Option<String> {
        None
    }

    fn review_posted(
        &self,
        subject: ReviewSubject,
        response: &Value,
    ) -> Result<(String, Vec<Posted>)> {
        let review = forge::id(response, "/id")
            .ok_or_else(|| Error("GitHub returned no review id".into()))?;
        let path = format!("{}/{review}/comments", reviews_path(subject));
        let listed = self.transport().json(&Request::get(path))?;
        let posted = listed
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| {
                Some(Posted {
                    id: forge::id(item, "/id")?,
                    url: forge::text(item, "/html_url"),
                    body: item["body"].as_str()?.to_owned(),
                })
            })
            .collect();
        Ok((review, posted))
    }
}

impl BatchPoster for Github {
    fn review_batch(
        &self,
        subject: ReviewSubject,
        commit: &str,
        summary: &str,
        comments: &[(Position, String)],
    ) -> Request {
        let comments: Vec<Value> = comments
            .iter()
            .map(|(position, body)| {
                let mut comment = position.data.clone();
                comment["body"] = json!(body);
                comment
            })
            .collect();
        Request::rest(
            Method::Post,
            reviews_path(subject),
            Some(json!({
                "commit_id": commit,
                "event": "COMMENT",
                "body": summary,
                "comments": comments,
            })),
        )
    }
}

/// The place of a comment in the PR diff: both ends on one hunk for a range, as GitHub
/// requires, and the commit it reviewed.
fn place(
    repo: &Repo,
    review: &Review,
    anchor: &Anchor,
    commit: &str,
    line: u32,
) -> Option<Placement> {
    let base = review.base_sha.as_deref()?;
    if !repo.is_ancestor(commit, &review.head_sha).ok()? {
        return None;
    }
    let merge_base = repo.merge_base(base, commit).ok()??;
    let diff = repo.diff_context(&merge_base, commit).ok()?;
    let found = anchors::diff_line(&diff, &anchor.path, anchor.side, line)?;
    let (line, side) = match found.new_line {
        Some(new) => (new, "RIGHT"),
        None => (found.old_line?, "LEFT"),
    };
    let start_line = match anchor.start_line.filter(|start| *start < line) {
        Some(start) => {
            let first = anchors::diff_line(&diff, &anchor.path, Side::New, start)?;
            if side != "RIGHT" || first.hunk != found.hunk {
                return None;
            }
            first.new_line
        }
        None => None,
    };
    let path = if side == "LEFT" {
        found.old_path
    } else {
        found.new_path
    };
    let mut data = json!({ "path": path, "line": line, "side": side });
    if let Some(start) = start_line {
        data["start_line"] = json!(start);
        data["start_side"] = json!(side);
    }
    Some(Placement::InDiff(Position {
        commit: commit.to_owned(),
        data,
    }))
}

fn login(gh: &dyn Transport) -> Result<String> {
    forge::required(&gh.json(&Request::get("user"))?, "/login", "gh api user")
}

/// Finds the PR whose head is `<origin owner>:<branch>`, in `origin` or, for a fork, its parent.
fn find_pr(gh: &dyn Transport, origin: &str, branch: &str) -> Result<Option<(String, u64)>> {
    let owner = origin.split('/').next().unwrap_or_default();
    let head = forge::encode(&format!("{owner}:{branch}"));
    let search = |repo: &str| -> Result<Option<u64>> {
        let path = format!("repos/{repo}/pulls?head={head}&state=all&per_page=20");
        let pulls = gh.json(&Request::get(path))?;
        let pulls = pulls.as_array().cloned().unwrap_or_default();
        let open = pulls
            .iter()
            .find(|pull| pull["state"] == "open")
            .or(pulls.first());
        Ok(open.and_then(|pull| pull["number"].as_u64()))
    };
    forge::in_origin_or_parent(origin, search, || {
        let repo = gh.json(&Request::get(format!("repos/{origin}")))?;
        Ok(forge::text(&repo, "/parent/full_name"))
    })
}

struct Pager<'a> {
    gh: &'a dyn Transport,
    /// The GraphQL field of the subject, such as [`PULL`].
    root: &'static str,
    owner: String,
    name: String,
    number: String,
}

impl Pager<'_> {
    /// Fetches every node of one connection; returns the first response and all nodes.
    fn pages(&self, query: &str, connection: &str) -> Result<(Value, Vec<Value>)> {
        let mut pager = GraphqlPager::new(
            self.gh,
            Forge::Github,
            "cursor",
            vec![
                Var::text("owner", self.owner.clone()),
                Var::text("name", self.name.clone()),
                Var::typed("number", self.number.clone()),
                Var::text("query", query),
            ],
        );
        let pointer = format!("/data/repository/{}/{connection}", self.root);
        let mut nodes = Vec::new();
        let mut first = None;
        loop {
            let response = pager.read()?;
            let page = response
                .pointer(&pointer)
                .ok_or_else(|| Error(format!("GitHub returned no {connection}")))?;
            nodes.extend(connection_nodes(page)?.iter().cloned());
            let more = pager.advance(page)?;
            if first.is_none() {
                first = Some(response);
            }
            if !more {
                return Ok((first.unwrap_or_default(), nodes));
            }
        }
    }

    /// The comments of `thread` after those in `inline`, its first page.
    fn thread_comments(&self, thread: &str, inline: &Value) -> Result<Vec<Value>> {
        let query = format!(
            "query ThreadComments($id:ID!,$cursor:String){{node(id:$id){{... on PullRequestReviewThread{{comments(first:100,after:$cursor){{pageInfo{{hasNextPage endCursor}} nodes{{{COMMENT_FIELDS}}}}}}}}}}}"
        );
        let mut pager = GraphqlPager::new(
            self.gh,
            Forge::Github,
            "cursor",
            vec![Var::text("id", thread), Var::text("query", query)],
        );
        let mut nodes = Vec::new();
        let mut more = pager.advance(inline)?;
        while more {
            let response = pager.read()?;
            let page = response
                .pointer("/data/node/comments")
                .ok_or_else(|| Error(format!("GitHub returned no comments for {thread}")))?;
            nodes.extend(connection_nodes(page)?.iter().cloned());
            more = pager.advance(page)?;
        }
        Ok(nodes)
    }
}

fn connection_nodes(page: &Value) -> Result<&Vec<Value>> {
    page["nodes"]
        .as_array()
        .ok_or_else(|| Error("GitHub connection nodes is not an array".into()))
}

fn comment(node: &Value) -> Result<CommentData> {
    let created = forge::required(node, "/createdAt", "GitHub comment")?;
    Ok(CommentData {
        id: forge::id(node, "/databaseId")
            .ok_or_else(|| Error("GitHub comment has no databaseId".into()))?,
        url: forge::text(node, "/url"),
        body: forge::text(node, "/body").unwrap_or_default(),
        created_at: clock::normalize(&created)?,
        login: forge::text(node, "/author/login"),
        editor: forge::text(node, "/editor/login"),
        review_id: forge::id(node, "/pullRequestReview/databaseId"),
    })
}

fn state(text: &str) -> ReviewState {
    forge::github_state(text).unwrap_or(ReviewState::Open)
}

fn review_thread(pager: &Pager, node: &Value) -> Result<ThreadData> {
    let id = forge::required(node, "/id", "GitHub review thread")?;
    let mut nodes = connection_nodes(&node["comments"])?.clone();
    nodes.extend(pager.thread_comments(&id, &node["comments"])?);
    let comments = nodes.iter().map(comment).collect::<Result<Vec<_>>>()?;
    let side = match node["diffSide"].as_str() {
        Some("LEFT") => Some(Side::Old),
        Some("RIGHT") => Some(Side::New),
        _ => None,
    };
    let line = forge::number(node, "/line");
    let file_level = node["subjectType"] == "FILE";
    let commit = nodes
        .first()
        .and_then(|first| forge::text(first, "/originalCommit/oid"));
    Ok(ThreadData {
        info: RemoteThread {
            kind: RemoteKind::ReviewThread,
            id,
            url: comments.first().and_then(|first| first.url.clone()),
            resolvable: true,
            outdated: node["isOutdated"].as_bool(),
            path: forge::text(node, "/path"),
            old_path: None,
            line: if side == Some(Side::Old) || file_level {
                None
            } else {
                line
            },
            old_line: if side == Some(Side::Old) { line } else { None },
            original_line: forge::number(node, "/originalLine"),
            start_line: forge::number(node, "/startLine"),
            original_start_line: forge::number(node, "/originalStartLine"),
            side,
            commit,
            review_state: None,
        },
        resolved: node["isResolved"].as_bool().unwrap_or(false),
        comments,
        position_head: None,
    })
}

/// Whether a force-push event of the PR starts at `from` or ends at `to`; `None` when the reply
/// has no timeline. A force-push that is followed by a plain push before the next read is found
/// by its start; one in the middle of several pushes is not.
fn forced_by_events(reply: &Value, from: &str, to: &str) -> Option<bool> {
    let events = reply
        .pointer("/data/repository/pullRequest/timelineItems/nodes")?
        .as_array()?;
    let oid = |event: &Value, side: &str| forge::text(event, &format!("/{side}/oid"));
    Some(events.iter().any(|event| {
        oid(event, "beforeCommit").as_deref() == Some(from)
            || oid(event, "afterCommit").as_deref() == Some(to)
    }))
}

fn pager<'a>(gh: &'a dyn Transport, repo: &str, number: u64) -> Result<Pager<'a>> {
    let Some((owner, name)) = forge::split_repo_strict(repo) else {
        return fail(format!("GitHub repository must be owner/name: {repo}"));
    };
    Ok(Pager {
        gh,
        root: PULL,
        owner: owner.to_owned(),
        name: name.to_owned(),
        number: number.to_string(),
    })
}

/// The review threads, with the first response: it holds the fields of the PR itself.
fn review_threads(pager: &Pager) -> Result<(Value, Vec<ThreadData>)> {
    let query = subject_query(
        PULL,
        "PullRequest",
        &format!(
            "number url state closedAt createdAt author{{login}} headRefName headRefOid baseRefOid baseRepository{{nameWithOwner}} reviewThreads(first:50,after:$cursor){{pageInfo{{hasNextPage endCursor}} nodes{{id isResolved isOutdated path line originalLine startLine originalStartLine diffSide subjectType comments(first:50){{pageInfo{{hasNextPage endCursor}} nodes{{{COMMENT_FIELDS}}}}}}}}}"
        ),
    );
    let (first, nodes) = pager.pages(&query, "reviewThreads")?;
    let threads = nodes
        .iter()
        .map(|node| review_thread(pager, node))
        .collect::<Result<Vec<_>>>()?;
    Ok((first, threads))
}

/// The submitted reviews as threads of their own: a review with no body only when `reviews` is
/// [`Reviews::All`].
fn review_bodies(pager: &Pager, reviews: Reviews) -> Result<Vec<ThreadData>> {
    let query = subject_query(
        pager.root,
        "PullReviews",
        "reviews(first:100,after:$cursor){pageInfo{hasNextPage endCursor} nodes{databaseId url body state submittedAt author{login} editor{login}}}",
    );
    let mut threads = Vec::new();
    for node in pager.pages(&query, "reviews")?.1 {
        let body = forge::text(&node, "/body").unwrap_or_default();
        let Some(submitted) = forge::text(&node, "/submittedAt") else {
            continue;
        };
        if reviews == Reviews::WithBody && body.trim().is_empty() {
            continue;
        }
        let review = CommentData {
            id: forge::id(&node, "/databaseId")
                .ok_or_else(|| Error("GitHub review has no databaseId".into()))?,
            url: forge::text(&node, "/url"),
            body,
            created_at: clock::normalize(&submitted)?,
            login: forge::text(&node, "/author/login"),
            editor: forge::text(&node, "/editor/login"),
            review_id: None,
        };
        threads.push(forge::general(
            RemoteKind::Review,
            review,
            forge::text(&node, "/state"),
        ));
    }
    Ok(threads)
}

fn issue_comments(pager: &Pager) -> Result<Vec<ThreadData>> {
    let query = subject_query(
        pager.root,
        "PullComments",
        "comments(first:100,after:$cursor){pageInfo{hasNextPage endCursor} nodes{databaseId url body createdAt author{login} editor{login}}}",
    );
    pager
        .pages(&query, "comments")?
        .1
        .iter()
        .map(|node| Ok(forge::general(RemoteKind::General, comment(node)?, None)))
        .collect()
}

fn fetch(gh: &dyn Transport, repo: &str, number: u64) -> Result<Fetched> {
    let pager = pager(gh, repo, number)?;
    let (first, mut threads) = review_threads(&pager)?;
    let pull = first
        .pointer(&format!("/data/repository/{}", pager.root))
        .ok_or_else(|| Error(format!("GitHub has no PR {repo}#{number}")))?;
    let pr = PrInfo {
        repo: forge::text(pull, "/baseRepository/nameWithOwner").unwrap_or_else(|| repo.to_owned()),
        url: forge::required(pull, "/url", "GitHub PR")?,
        state: state(pull["state"].as_str().unwrap_or_default()),
        closed_at: forge::text(pull, "/closedAt")
            .map(|time| clock::normalize(&time))
            .transpose()?,
        head_branch: forge::required(pull, "/headRefName", "GitHub PR")?,
        head_sha: forge::required(pull, "/headRefOid", "GitHub PR")?,
        base_sha: forge::text(pull, "/baseRefOid"),
        start_sha: None,
        author: forge::text(pull, "/author/login"),
        created_at: forge::text(pull, "/createdAt")
            .map(|time| clock::normalize(&time))
            .transpose()?,
    };
    threads.extend(review_bodies(&pager, Reviews::WithBody)?);
    threads.extend(issue_comments(&pager)?);
    Ok(Fetched {
        pr,
        threads,
        drafts: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::forge::contract::{self, Replay};
    use crate::forge::transport::gh_args;

    const VARS: [(&str, &str); 5] = [
        ("RUN", "rv-test"),
        ("HEAD", "1111111111111111111111111111111111111111"),
        ("BASE", "2222222222222222222222222222222222222222"),
        ("REPO", "me/repo"),
        ("NUMBER", "42"),
    ];

    fn query(name: &str, extra: &[&str]) -> Vec<String> {
        let mut args: Vec<String> = [
            "api",
            "graphql",
            "-f",
            "owner=me",
            "-f",
            "name=repo",
            "-F",
            "number=42",
            "-f",
        ]
        .map(str::to_owned)
        .to_vec();
        args.push(format!("query={name}"));
        args.extend(extra.iter().map(|arg| (*arg).to_owned()));
        args
    }

    fn answer(replay: Replay, args: Vec<String>, fixture: &str) -> Replay {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        replay.answer(&args, contract::fixture(fixture, &VARS))
    }

    fn github() -> Github {
        let replay = Replay::new(gh_args);
        let replay = answer(replay, query("PullRequest", &[]), "github/threads-1.json");
        let replay = answer(
            replay,
            query("PullRequest", &["-f", "cursor=t-2"]),
            "github/threads-2.json",
        );
        let replay = replay.answer(
            &[
                "api",
                "graphql",
                "-f",
                "id=PRRT_a",
                "-f",
                "query=ThreadComments",
                "-f",
                "cursor=c-a1",
            ],
            contract::fixture("github/thread-comments.json", &VARS),
        );
        let replay = answer(replay, query("PullReviews", &[]), "github/reviews.json");
        let replay = answer(replay, query("PullComments", &[]), "github/comments-1.json");
        let replay = answer(
            replay,
            query("PullComments", &["-f", "cursor=ic-2"]),
            "github/comments-2.json",
        );
        Github::new(Box::new(replay))
    }

    fn subject() -> ReviewSubject<'static> {
        ReviewSubject {
            repo: "me/repo",
            number: 42,
        }
    }

    #[test]
    fn a_service_without_native_replies_replies_to_nothing_natively() {
        let none = Capabilities {
            reply: ReplyCap::None,
            ..CAPS
        };
        for kind in [
            RemoteKind::ReviewThread,
            RemoteKind::Review,
            RemoteKind::General,
            RemoteKind::Discussion,
        ] {
            assert!(!none.replies_natively(kind));
        }
        assert!(CAPS.replies_natively(RemoteKind::ReviewThread));
        assert!(!CAPS.replies_natively(RemoteKind::General));
    }

    #[test]
    fn capabilities_match_the_contract() {
        contract::golden(
            "github/capabilities.json",
            &contract::capabilities(&github()),
        );
    }

    /// Two pages of threads, an inner page of comments, reviews (pending and empty ones
    /// dropped) and two pages of general comments, as the contract fixtures hold them.
    #[test]
    fn fetch_reads_the_contract_fixtures() {
        let fetched = github().fetch(subject()).unwrap();
        contract::golden("github/fetched.golden.json", &contract::dump(&fetched));
    }

    fn edit(github: &Github, kind: RemoteKind) -> Request {
        github
            .edit_comment(subject(), kind, &contract::posted("8000", None), "text")
            .unwrap()
    }

    fn delete(github: &Github, kind: RemoteKind) -> Request {
        github
            .delete_comment(subject(), kind, &contract::posted("8000", None))
            .unwrap()
    }

    #[test]
    fn a_comment_in_a_review_body_is_neither_edited_nor_deleted_alone() {
        let github = github();
        assert!(
            github
                .edit_comment(
                    subject(),
                    RemoteKind::Review,
                    &contract::posted("8000", None),
                    "text"
                )
                .is_none()
        );
        assert!(
            github
                .delete_comment(
                    subject(),
                    RemoteKind::Review,
                    &contract::posted("8000", None)
                )
                .is_none()
        );
    }

    #[test]
    fn requests_render_to_the_canonical_argv() {
        let github = github();
        let thread = RemoteThread::new(RemoteKind::ReviewThread, "PRRT_f1".to_owned(), true);
        let position = Position {
            commit: "c".to_owned(),
            data: json!({ "path": "a.txt", "line": 3, "side": "RIGHT" }),
        };
        let all = [
            (
                "review_batch",
                github.review_batch(subject(), "c", "summary", &[(position, "text".to_owned())]),
            ),
            ("thread", github.thread(subject(), "text")),
            ("note", github.note(subject(), "text")),
            ("reply", github.reply(subject(), &thread, "text")),
            ("resolve", github.resolve(subject(), &thread, true)),
            ("unresolve", github.resolve(subject(), &thread, false)),
            ("approve", github.approve(subject(), "c", Some("ok"))),
            ("edit_note", github.edit_note(subject(), "8000", "text")),
            ("edit_comment", edit(&github, RemoteKind::General)),
            (
                "edit_review_comment",
                edit(&github, RemoteKind::ReviewThread),
            ),
            ("delete_comment", delete(&github, RemoteKind::General)),
            (
                "delete_review_comment",
                delete(&github, RemoteKind::ReviewThread),
            ),
        ];
        contract::golden(
            "github/requests.golden.json",
            &contract::requests(gh_args, &all),
        );
    }

    #[test]
    fn responses_to_writes_name_the_comment_they_created() {
        let github = github();
        let created = |response: Value| github.comment_created(None, &response);
        assert_eq!(
            created(json!({ "id": 604, "html_url": "https://h/pull/42#c604" })),
            Some(("604".to_owned(), Some("https://h/pull/42#c604".to_owned())))
        );
        assert_eq!(
            created(
                json!({ "data": { "addPullRequestReviewThreadReply": { "comment": {
                "databaseId": 801,
                "url": "https://h/pull/42#discussion_r801",
            } } } })
            ),
            Some((
                "801".to_owned(),
                Some("https://h/pull/42#discussion_r801".to_owned())
            ))
        );
        assert_eq!(created(json!({})), None);
        assert_eq!(github.draft_created(&json!({ "id": 7 })), None);
    }

    #[test]
    fn a_pull_node_carries_what_a_watch_compares() {
        let node = pull_node(&json!({
            "body": "text", "mergeable": "CONFLICTING", "baseRefOid": "b1",
            "updatedAt": "2026-10-01T00:00:00Z",
            "labels": {"nodes": [{"name": "bug"}]},
            "reviewRequests": {"nodes": [
                {"requestedReviewer": {"resourcePath": "/ann"}},
                {"requestedReviewer": {"name": "core"}},
                {"requestedReviewer": {}},
            ]},
        }));
        assert_eq!(node.body.as_deref(), Some("text"));
        assert_eq!(node.mergeable, Some(false));
        assert_eq!(node.base_sha.as_deref(), Some("b1"));
        assert_eq!(node.labels, ["bug"]);
        assert_eq!(node.reviewers, ["ann", "core"]);
        let bare = pull_node(&json!({"mergeable": "UNKNOWN", "body": null}));
        assert_eq!((bare.mergeable, bare.body.as_deref()), (None, Some("")));
        assert_eq!(pull_node(&json!({})).body, None);
    }
}
