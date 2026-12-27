//! GitHub pull requests through GraphQL reads and REST writes.

use std::time::Duration;

use serde_json::{Value, json};

use super::provider::{At, Filter, NewPr, Outcome, Provider};
use super::remote::{self, Remote};
use super::upload::{Image, Uploaded, Uploader};
use super::{Changes, How, Native, Pr, State};
use crate::core::clock;
use crate::core::error::{Error, ErrorKind, Result, fail};
use crate::forge::service::{Method, Request, Var};
use crate::forge::transport::{Transport, TransportError};
use crate::forge::{self, github};
use crate::store::model::ReviewState;

/// The only host whose upload endpoint is known; GitHub Enterprise Server's is not.
const UPLOAD_HOST: &str = "github.com";

const FIELDS: &str = "id number url title state isDraft headRefName headRefOid baseRefName author{login} labels(first:100){nodes{name}} autoMergeRequest{mergeMethod} mergeable mergeStateStatus mergeQueueEntry{state} isMergeQueueEnabled isCrossRepository";

fn pr(node: &Value) -> Pr {
    let text = |pointer: &str| {
        node.pointer(pointer)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let merge_state = text("/mergeStateStatus").to_lowercase();
    let mergeable = match (text("/mergeable").as_str(), merge_state.as_str()) {
        ("CONFLICTING", _) | (_, "dirty") => "conflicting",
        ("MERGEABLE", "blocked" | "behind" | "draft") => "blocked",
        ("MERGEABLE", _) => "mergeable",
        _ => "unknown",
    };
    let shared = github::pull_node(node);
    Pr {
        id: text("/id"),
        number: Some(shared.number.unwrap_or_default()),
        url: Some(shared.url),
        title: shared.title,
        body: text("/body"),
        state: shared.state.unwrap_or(ReviewState::Open),
        draft: node["isDraft"].as_bool().unwrap_or(false),
        head_branch: shared.head_branch,
        base_branch: shared.base,
        head_sha: shared.head_sha,
        author: text("/author/login"),
        labels: node
            .pointer("/labels/nodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|label| label["name"].as_str().map(str::to_owned))
            .collect(),
        auto_merge_known: true,
        auto_merge: node
            .pointer("/autoMergeRequest/mergeMethod")
            .and_then(Value::as_str)
            .map(str::to_lowercase),
        queue: node
            .pointer("/mergeQueueEntry/state")
            .and_then(Value::as_str)
            .map(str::to_lowercase),
        conflicts: mergeable == "conflicting",
        same_repo: shared.same_repo.unwrap_or(true),
        mergeable: mergeable.to_owned(),
        merge_state,
        native: Native::Github {
            merge_queue: node["isMergeQueueEnabled"].as_bool().unwrap_or(false),
        },
    }
}

fn graphql(t: &dyn Transport, query: &str, vars: Vec<Var>) -> Result<Value> {
    let mut all = vec![Var::text("query", query)];
    all.extend(vars);
    Ok(t.json(&Request::graphql(all))?)
}

pub fn view(t: &dyn Transport, repo: &str, number: u64) -> Result<Pr> {
    let (owner, name) = forge::split_repo(repo);
    let query = format!(
        "query PrView($owner:String!,$name:String!,$number:Int!){{repository(owner:$owner,name:$name){{pullRequest(number:$number){{{FIELDS} body}}}}}}"
    );
    let reply = graphql(
        t,
        &query,
        vec![
            Var::text("owner", owner),
            Var::text("name", name),
            Var::typed("number", number.to_string()),
        ],
    )?;
    match reply.pointer("/data/repository/pullRequest") {
        Some(node) if !node.is_null() => Ok(pr(node)),
        _ => fail(format!("no pull request #{number} in {repo}")),
    }
}

/// `yes` when squash is the only merge method, `no` when it is not one, else `unknown`.
fn repository_squash(t: &dyn Transport, repo: &str) -> Result<&'static str> {
    let (owner, name) = forge::split_repo(repo);
    let query = "query MergeMethods($owner:String!,$name:String!){repository(owner:$owner,name:$name){squashMergeAllowed mergeCommitAllowed rebaseMergeAllowed}}";
    let reply = graphql(
        t,
        query,
        vec![Var::text("owner", owner), Var::text("name", name)],
    )?;
    let allowed = |method: &str| {
        reply
            .pointer(&format!("/data/repository/{method}"))
            .and_then(Value::as_bool)
    };
    let others = [allowed("mergeCommitAllowed"), allowed("rebaseMergeAllowed")];
    Ok(match allowed("squashMergeAllowed") {
        Some(false) => "no",
        Some(true) if others == [Some(false), Some(false)] => "yes",
        _ => "unknown",
    })
}

/// Pull requests newest first; `branch` limits them to one head branch. An author, `mine` or
/// labels go to the host's search, so the newest 100 that match are found, not the newest 100.
pub fn list(t: &dyn Transport, repo: &str, filter: &Filter) -> Result<Vec<Pr>> {
    let Filter {
        branch,
        state,
        mine,
        author,
        labels,
    } = *filter;
    if mine || author.is_some() || !labels.is_empty() {
        let who = if mine { Some("@me") } else { author };
        return search(
            t,
            repo,
            &Search {
                branch,
                state,
                author: who,
                labels,
            },
        );
    }
    let (owner, name) = forge::split_repo(repo);
    let states = match state {
        State::Open => "OPEN",
        State::Merged => "MERGED",
        State::Closed => "CLOSED",
        State::All => "OPEN,CLOSED,MERGED",
    };
    let query = format!(
        "query PrList($owner:String!,$name:String!,$branch:String){{viewer{{login}} repository(owner:$owner,name:$name){{pullRequests(first:100,headRefName:$branch,states:[{states}],orderBy:{{field:CREATED_AT,direction:DESC}}){{nodes{{{FIELDS}}}}}}}}}"
    );
    let mut vars = vec![Var::text("owner", owner), Var::text("name", name)];
    if let Some(branch) = branch {
        vars.push(Var::text("branch", branch));
    }
    let reply = graphql(t, &query, vars)?;
    let nodes = reply
        .pointer("/data/repository/pullRequests/nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new(format!("GitHub returned no pull requests for {repo}")))?;
    Ok(nodes.iter().map(pr).collect())
}

/// What a search keeps; `author` is a login or `@me`.
struct Search<'a> {
    branch: Option<&'a str>,
    state: State,
    author: Option<&'a str>,
    labels: &'a [String],
}

/// Pull requests the server's search keeps, so older ones are found too.
fn search(t: &dyn Transport, repo: &str, wanted: &Search) -> Result<Vec<Pr>> {
    let Search {
        branch,
        state,
        author,
        labels,
    } = *wanted;
    // Search does not follow renames the way `repository(owner,name)` does, so a remote that
    // still names an old slug would match nothing.
    let (owner, name) = forge::split_repo(repo);
    let renamed = graphql(
        t,
        "query PrRepo($owner:String!,$name:String!){repository(owner:$owner,name:$name){nameWithOwner}}",
        vec![Var::text("owner", owner), Var::text("name", name)],
    )?;
    let current = renamed
        .pointer("/data/repository/nameWithOwner")
        .and_then(Value::as_str)
        .unwrap_or(repo);
    let mut terms = format!("is:pr repo:{current}");
    if let Some(author) = author {
        terms.push_str(&format!(" author:{author}"));
    }
    for label in labels {
        terms.push_str(&format!(" label:\"{}\"", label.replace('"', "\\\"")));
    }
    terms.push_str(" sort:created-desc");
    match state {
        State::Open => terms.push_str(" is:open"),
        State::Merged => terms.push_str(" is:merged"),
        State::Closed => terms.push_str(" is:closed is:unmerged"),
        State::All => {}
    }
    if let Some(branch) = branch {
        terms.push_str(&format!(" head:{branch}"));
    }
    let query = format!(
        "query PrSearch($q:String!){{search(query:$q,type:ISSUE,first:100){{nodes{{... on PullRequest{{{FIELDS}}}}}}}}}"
    );
    let reply = graphql(t, &query, vec![Var::text("q", terms)])?;
    let nodes = reply
        .pointer("/data/search/nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new(format!("GitHub returned no pull requests for {repo}")))?;
    Ok(nodes
        .iter()
        .filter(|node| node["number"].is_u64())
        .map(pr)
        // `head:` matches branch names that start with the text; keep exact heads only.
        .filter(|found| branch.is_none_or(|branch| found.head_branch == branch))
        .collect())
}

pub fn create(
    t: &dyn Transport,
    repo: &str,
    head: &str,
    base: &str,
    title: &str,
    body: &str,
    draft: bool,
) -> Result<u64> {
    let body = json!({"title": title, "body": body, "head": head, "base": base, "draft": draft});
    let created = t.json(&Request::rest(
        Method::Post,
        format!("repos/{repo}/pulls"),
        Some(body),
    ))?;
    created["number"]
        .as_u64()
        .ok_or_else(|| Error::new("GitHub did not return the new pull request's number"))
}

/// The repository's numeric id, which the upload endpoint asks for.
pub fn repository_id(t: &dyn Transport, repo: &str) -> Result<u64> {
    t.json(&Request::get(format!("repos/{repo}")))
        .map_err(refused)?["id"]
        .as_u64()
        .ok_or_else(|| Error::new(format!("GitHub returned no repository id for {repo}")))
}

/// Uploads through GitHub's undocumented `user-attachments` endpoint, which takes a user token
/// only.
pub fn upload(t: &dyn Transport, repository_id: u64, image: &Image) -> Result<Uploaded> {
    let path = format!(
        "https://uploads.github.com/user-attachments/assets?name={}&content_type={}&repository_id={repository_id}",
        forge::encode(&image.name),
        forge::encode(image.content_type)
    );
    let reply = t
        .json(&Request::upload(path, image.path.clone()))
        .map_err(refused)?;
    let url = reply["url"]
        .as_str()
        .filter(|url| !url.is_empty())
        .ok_or_else(|| Error::new("GitHub did not return the uploaded image's URL"))?;
    Ok(Uploaded {
        markdown: format!("![{}]({url})", image.alt()),
        url: url.to_owned(),
    })
}

fn refused(error: TransportError) -> Error {
    match error.status {
        Some(401 | 403) => Error::of(
            ErrorKind::Refused,
            format!(
                "{error}\nGitHub image uploads need a user token (a user's `gh` login or GH_TOKEN), not an app or installation token"
            ),
        ),
        _ => error.into(),
    }
}

pub fn update(t: &dyn Transport, repo: &str, current: &Pr, changes: &Changes) -> Result<()> {
    // The issue route below cannot change the base. The base goes first, so a refused base
    // leaves the other fields unchanged.
    if let Some(base) = &changes.base {
        remote::change_base(t, repo, current.forge_number(), base)?;
    }
    let mut body = serde_json::Map::new();
    if let Some(title) = &changes.title {
        body.insert("title".into(), json!(title));
    }
    if let Some(text) = &changes.body {
        body.insert("body".into(), json!(text));
    }
    if let Some(labels) = changes.merged_labels(&current.labels) {
        body.insert("labels".into(), json!(labels));
    }
    if !body.is_empty() {
        t.send(&Request::rest(
            Method::Patch,
            format!("repos/{repo}/issues/{}", current.forge_number()),
            Some(Value::Object(body)),
        ))?;
    }
    let mutation = match changes.draft {
        Some(false) => "markPullRequestReadyForReview",
        Some(true) => "convertPullRequestToDraft",
        None => return Ok(()),
    };
    let query = format!(
        "mutation PrDraft($id:ID!){{{mutation}(input:{{pullRequestId:$id}}){{pullRequest{{number}}}}}}"
    );
    graphql(t, &query, vec![Var::text("id", current.id.clone())]).map(|_| ())
}

fn method(how: How) -> &'static str {
    match how {
        How::Merge => "merge",
        How::Squash => "squash",
        How::Rebase => "rebase",
    }
}

/// Merges at once; GitHub refuses when the head is no longer `sha`.
pub fn merge(
    t: &dyn Transport,
    repo: &str,
    number: u64,
    sha: &str,
    how: Option<How>,
) -> Result<()> {
    let mut body = json!({"sha": sha});
    if let Some(how) = how {
        body["merge_method"] = json!(method(how));
    }
    t.send(&Request::rest(
        Method::Put,
        format!("repos/{repo}/pulls/{number}/merge"),
        Some(body),
    ))
    .map(|_| ())
    .map_err(Error::from)
}

pub fn enable_auto(t: &dyn Transport, current: &Pr, sha: &str, how: How) -> Result<()> {
    let query = "mutation PrAuto($id:ID!,$method:PullRequestMergeMethod!,$sha:GitObjectID){enablePullRequestAutoMerge(input:{pullRequestId:$id,mergeMethod:$method,expectedHeadOid:$sha}){pullRequest{number}}}";
    graphql(
        t,
        query,
        vec![
            Var::text("id", current.id.clone()),
            Var::text("method", method(how).to_uppercase()),
            Var::text("sha", sha),
        ],
    )
    .map(|_| ())
}

pub fn disable_auto(t: &dyn Transport, current: &Pr) -> Result<()> {
    let query = "mutation PrAutoOff($id:ID!){disablePullRequestAutoMerge(input:{pullRequestId:$id}){pullRequest{number}}}";
    graphql(t, query, vec![Var::text("id", current.id.clone())]).map(|_| ())
}

/// GitHub reports `unknown` until it computes the merge state, as right after checks finish.
const UNKNOWN_STATE: &str = "unknown";

/// Limits for [`await_merge_state`]: at most five reads, two seconds apart, 15 seconds in all.
const MERGE_STATE_READS: u32 = 5;
const MERGE_STATE_DELAY_SECS: u64 = 2;
const MERGE_STATE_MAX_SECS: i64 = 15;

/// Reads `pr` again until its merge state is computed, or the reads or time run out.
/// Returns the last read.
fn await_merge_state(t: &dyn Transport, repo: &str, pr: &Pr) -> Result<Pr> {
    let deadline = clock::now_secs()? + MERGE_STATE_MAX_SECS;
    let mut current = view(t, repo, pr.forge_number())?;
    for _ in 1..MERGE_STATE_READS {
        if current.merge_state != UNKNOWN_STATE || clock::now_secs()? >= deadline {
            break;
        }
        clock::sleep(Duration::from_secs(MERGE_STATE_DELAY_SECS));
        current = view(t, repo, pr.forge_number())?;
    }
    Ok(current)
}

/// Whether the base branch requires a merge queue, which takes a PR only through auto-merge.
fn queue_required(pr: &Pr) -> bool {
    matches!(pr.native, Native::Github { merge_queue: true })
}

pub struct Github(pub Remote);

impl Provider for Github {
    fn remote(&self) -> Option<&Remote> {
        Some(&self.0)
    }

    fn repository_squash(&self) -> Result<&'static str> {
        let (t, repo) = self.0.api();
        repository_squash(t, repo)
    }

    fn view(&self, at: &At) -> Result<Pr> {
        let (t, repo) = self.0.api();
        view(t, repo, remote::number(at)?)
    }

    fn list(&self, filter: &Filter) -> Result<Vec<Pr>> {
        let (t, repo) = self.0.api();
        list(t, repo, filter)
    }

    fn create(&self, new: &NewPr) -> Result<At> {
        let (t, repo) = self.0.api();
        let number = create(t, repo, new.head, new.base, new.title, new.body, new.draft)?;
        Ok(At::Number(number))
    }

    fn update(&self, current: &Pr, changes: &Changes) -> Result<()> {
        let (t, repo) = self.0.api();
        update(t, repo, current, changes)
    }

    fn set_open(&self, pr: &Pr, open: bool) -> Result<()> {
        let (t, repo) = self.0.api();
        remote::set_open(t, repo, pr.forge_number(), open)
    }

    fn comment(&self, pr: &Pr, body: &str) -> Result<()> {
        let (t, repo) = self.0.api();
        remote::comment(t, repo, pr.forge_number(), body)
    }

    fn upload_check(&self) -> Result<()> {
        if self.0.origin.host != UPLOAD_HOST {
            return fail(format!(
                "agt pr upload supports GitHub only on {UPLOAD_HOST}, not {}",
                self.0.origin.host
            ));
        }
        Ok(())
    }

    fn uploader(&self) -> Result<Uploader<'_>> {
        let (t, repo) = self.0.api();
        let id = repository_id(t, repo)?;
        Ok(Box::new(move |image| upload(t, id, image)))
    }

    /// A base that requires a merge queue takes a PR only through auto-merge.
    /// That queues it, as `gh pr merge` does.
    fn merge(&self, pr: &Pr, sha: &str, how: Option<How>) -> Result<Outcome> {
        if queue_required(pr) {
            return self.enable_auto(pr, sha, how);
        }
        let (t, repo) = self.0.api();
        merge(t, repo, pr.forge_number(), sha, how)?;
        Ok(Outcome::Done)
    }

    fn enable_auto(&self, pr: &Pr, sha: &str, how: Option<How>) -> Result<Outcome> {
        let how = how
            .or_else(|| pr.auto_merge.as_deref().and_then(How::named))
            .ok_or_else(|| Error::usage("GitHub auto-merge needs --method"))?;
        let (t, repo) = self.0.api();
        let reread;
        let pr = if pr.merge_state == UNKNOWN_STATE && !queue_required(pr) {
            reread = await_merge_state(t, repo, pr)?;
            &reread
        } else {
            pr
        };
        // GitHub offers auto-merge only while a PR cannot merge yet; like gh, merge a PR that
        // can merge now, unless the base requires a merge queue: auto-merge is what queues it.
        if !queue_required(pr)
            && matches!(pr.merge_state.as_str(), "clean" | "has_hooks" | "unstable")
        {
            merge(t, repo, pr.forge_number(), sha, Some(how))?;
            return Ok(Outcome::Done);
        }
        enable_auto(t, pr, sha, how).map_err(|error| {
            if pr.merge_state == UNKNOWN_STATE && !queue_required(pr) {
                Error::new(format!(
                    "{error}\nGitHub had not computed the merge state after waiting for it; it offers auto-merge only to a PR that cannot merge yet, so run the command again once it is computed"
                ))
            } else {
                error
            }
        })?;
        Ok(Outcome::Done)
    }

    fn disable_auto(&self, pr: &Pr) -> Result<bool> {
        let (t, _) = self.0.api();
        disable_auto(t, pr).map(|()| true)
    }

    fn auto_method(&self, pr: &Pr, _recorded: Option<&str>) -> Option<String> {
        pr.auto_merge.clone()
    }
}
