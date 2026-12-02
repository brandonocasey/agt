//! The state of a PR and its checks, for `agt ci wait`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::Github;
use crate::forge::service::{Method, Pagination, Request, Var};
use crate::forge::split_repo_strict;
use crate::forge::transport::{GraphqlPager, TransportError};
use crate::store::model::Forge;

const QUERY: &str = "query PullChecks($owner:String!,$name:String!,$number:Int!,$cursor:String){repository(owner:$owner,name:$name){pullRequest(number:$number){number url baseRefName state mergedAt closed headRefOid commits(last:1){nodes{commit{statusCheckRollup{contexts(first:100,after:$cursor){pageInfo{hasNextPage endCursor} nodes{__typename ... on CheckRun{databaseId name status conclusion title detailsUrl isRequired(pullRequestNumber:$number) checkSuite{workflowRun{event workflow{name}}}} ... on StatusContext{context state description targetUrl isRequired(pullRequestNumber:$number)}}}}}}}}}}";

const COMMIT_QUERY: &str = "query CommitChecks($owner:String!,$name:String!,$sha:String!,$cursor:String){repository(owner:$owner,name:$name){object(expression:$sha){__typename ... on Commit{oid url statusCheckRollup{contexts(first:100,after:$cursor){pageInfo{hasNextPage endCursor} nodes{__typename ... on CheckRun{databaseId name status conclusion title detailsUrl checkSuite{workflowRun{event workflow{name}}}} ... on StatusContext{context state description targetUrl}}}}}}}}";

/// Jobs a REST list returns per page.
const JOBS_PER_PAGE: usize = 100;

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

/// The PR a poll read, as the GitHub view names its fields: `state` is `OPEN`, `CLOSED` or
/// `MERGED`.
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

/// A PR, commit or Actions run and its checks.
pub struct Pull {
    pub view: PullView,
    pub checks: Vec<Check>,
    /// Every check and status, used when no required contexts are configured.
    pub all_checks: Vec<Check>,
    /// How many checks and statuses the rollup holds, required or not.
    pub rollup: usize,
    /// Whether any check or status in the rollup, required or not, has not completed.
    pub running: bool,
    /// The branch the PR merges into.
    pub base: String,
}

/// `value` read as a `T`, or a transport error that names what could not be read.
pub fn parse<'a, T: Deserialize<'a>>(value: &'a Value, what: &str) -> Result<T, TransportError> {
    T::deserialize(value)
        .map_err(|error| TransportError::new(format!("unexpected {what} reply: {error}")))
}

fn bucket(status: &str, conclusion: &str) -> String {
    if status != "COMPLETED" {
        return "pending".to_owned();
    }
    match conclusion {
        "SUCCESS" => "pass",
        "NEUTRAL" | "SKIPPED" => "skipping",
        "CANCELLED" => "cancel",
        "FAILURE" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE" | "STALE" => "fail",
        other => return other.to_lowercase(),
    }
    .to_owned()
}

fn status_bucket(state: &str) -> String {
    match state {
        "SUCCESS" => "pass",
        "ERROR" | "FAILURE" => "fail",
        "PENDING" | "EXPECTED" => "pending",
        other => return other.to_lowercase(),
    }
    .to_owned()
}

/// A rollup entry: a check run, a commit status, or a kind this code does not read.
#[derive(Deserialize)]
#[serde(tag = "__typename")]
enum Context {
    CheckRun(CheckRun),
    StatusContext(StatusContext),
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckRun {
    database_id: Option<u64>,
    name: Option<String>,
    status: Option<String>,
    conclusion: Option<String>,
    title: Option<String>,
    details_url: Option<String>,
    is_required: Option<bool>,
    check_suite: Option<CheckSuite>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckSuite {
    workflow_run: Option<WorkflowRun>,
}

#[derive(Deserialize)]
struct WorkflowRun {
    event: Option<String>,
    workflow: Option<Workflow>,
}

#[derive(Deserialize)]
struct Workflow {
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusContext {
    context: Option<String>,
    state: Option<String>,
    description: Option<String>,
    target_url: Option<String>,
    is_required: Option<bool>,
}

impl Context {
    fn is_required(&self) -> bool {
        match self {
            Self::CheckRun(run) => run.is_required == Some(true),
            Self::StatusContext(status) => status.is_required == Some(true),
            Self::Other => false,
        }
    }

    /// Whether the entry is queued, in progress or otherwise not completed.
    fn unfinished(&self) -> bool {
        match self {
            Self::CheckRun(run) => run.status.as_deref() != Some("COMPLETED"),
            Self::StatusContext(status) => {
                matches!(status.state.as_deref(), Some("PENDING" | "EXPECTED"))
            }
            Self::Other => true,
        }
    }

    /// The check or status the entry describes.
    fn check(&self) -> Option<Check> {
        match self {
            Self::CheckRun(run) => {
                let status = run.status.as_deref().unwrap_or("");
                let conclusion = run.conclusion.as_deref().unwrap_or("");
                let state = [conclusion, status]
                    .into_iter()
                    .find(|state| !state.is_empty())
                    .unwrap_or("");
                let workflow_run = run
                    .check_suite
                    .as_ref()
                    .and_then(|suite| suite.workflow_run.as_ref());
                Some(Check {
                    id: run.database_id,
                    name: run.name.clone(),
                    state: Some(state.to_owned()),
                    bucket: bucket(status, conclusion),
                    description: run.title.clone(),
                    link: run.details_url.clone(),
                    workflow: workflow_run
                        .and_then(|run| run.workflow.as_ref())
                        .and_then(|workflow| workflow.name.clone()),
                    event: workflow_run.and_then(|run| run.event.clone()),
                })
            }
            Self::StatusContext(status) => Some(Check {
                id: None,
                name: status.context.clone(),
                state: status.state.clone(),
                bucket: status_bucket(status.state.as_deref().unwrap_or("")),
                description: status.description.clone(),
                link: status.target_url.clone(),
                workflow: Some(String::new()),
                event: Some(String::new()),
            }),
            Self::Other => None,
        }
    }
}

/// One page of a rollup's `contexts`. A `null` entry counts as one that is not completed.
#[derive(Deserialize)]
struct Contexts {
    nodes: Option<Vec<Option<Context>>>,
}

/// The PR or commit a rollup read found, with the fields of either.
#[derive(Default, Deserialize)]
struct Root {
    #[serde(rename = "__typename")]
    typename: Option<String>,
    oid: Option<String>,
    #[serde(rename = "baseRefName")]
    base_ref_name: Option<String>,
    #[serde(flatten)]
    view: PullView,
}

/// An Actions run or one of its jobs; a job has no `event` or `head_sha`.
#[derive(Deserialize)]
struct ActionsItem {
    id: Option<u64>,
    name: Option<String>,
    event: Option<String>,
    status: Option<String>,
    conclusion: Option<String>,
    html_url: Option<String>,
    head_sha: Option<String>,
}

#[derive(Deserialize)]
struct JobsPage {
    jobs: Option<Vec<ActionsItem>>,
}

impl ActionsItem {
    /// The check this job is, named after `run`'s workflow and event. A run is the check of
    /// itself when it has no job.
    fn check(&self, run: &Self) -> Check {
        let upper = |field: &Option<String>| field.as_deref().unwrap_or("").to_uppercase();
        Check {
            id: self.id,
            name: self.name.clone(),
            state: Some(
                self.conclusion
                    .clone()
                    .or_else(|| self.status.clone())
                    .unwrap_or_default(),
            ),
            bucket: bucket(&upper(&self.status), &upper(&self.conclusion)),
            description: Some(String::new()),
            link: self.html_url.clone(),
            workflow: run.name.clone(),
            event: run.event.clone(),
        }
    }
}

/// One read of a rollup: where its object and contexts are in the GraphQL reply.
struct RollupRead<'a> {
    query: &'a str,
    /// The variables that name the subject, after owner and name.
    subject: Vec<Var>,
    /// Pointer to the PR or commit in the reply.
    root: &'a str,
    /// Pointer to its `contexts` connection, below the root.
    contexts: &'a str,
    not_found: String,
}

/// The object a rollup read found and the contexts of every page.
struct Rollup {
    root: Root,
    /// The contexts GitHub marks required, as checks.
    required: Vec<Check>,
    all: Vec<Check>,
    /// How many contexts the rollup holds, of any kind.
    count: usize,
    running: bool,
}

impl Github {
    fn rollup(&self, repo: &str, read: &RollupRead) -> Result<Rollup, TransportError> {
        let (owner, name) = split_repo_strict(repo)
            .ok_or_else(|| TransportError::new(format!("not an owner/repo: {repo}")))?;
        let mut vars = vec![Var::text("owner", owner), Var::text("name", name)];
        vars.extend(read.subject.iter().cloned());
        vars.push(Var::text("query", read.query));
        let mut pager = GraphqlPager::new(&*self.transport, Forge::Github, "cursor", vars);
        let mut rollup = Rollup {
            root: Root::default(),
            required: Vec::new(),
            all: Vec::new(),
            count: 0,
            running: false,
        };
        loop {
            let reply = pager.read()?;
            let Some(root) = reply.pointer(read.root).filter(|root| root.is_object()) else {
                return Err(TransportError::new(read.not_found.clone()));
            };
            let contexts = root.pointer(read.contexts);
            let page: Contexts = match contexts {
                Some(contexts) => parse(contexts, "check rollup")?,
                None => Contexts { nodes: None },
            };
            let nodes = page.nodes.unwrap_or_default();
            rollup.count += nodes.len();
            let known = nodes.iter().flatten();
            rollup.required.extend(
                known
                    .clone()
                    .filter(|node| node.is_required())
                    .filter_map(Context::check),
            );
            rollup.all.extend(known.filter_map(Context::check));
            rollup.running |= nodes
                .iter()
                .any(|node| node.as_ref().is_none_or(Context::unfinished));
            let more = match contexts {
                Some(contexts) => pager.advance(contexts)?,
                None => false,
            };
            rollup.root = parse(root, "pull request")?;
            if !more {
                return Ok(rollup);
            }
        }
    }

    /// The PR `number` of `repo` (`owner/name`) and its checks, in one read.
    pub fn pull_checks(&self, repo: &str, number: u64) -> Result<Pull, TransportError> {
        let rollup = self.rollup(
            repo,
            &RollupRead {
                query: QUERY,
                subject: vec![Var::typed("number", number.to_string())],
                root: "/data/repository/pullRequest",
                contexts: "/commits/nodes/0/commit/statusCheckRollup/contexts",
                not_found: format!("{repo}#{number} was not found"),
            },
        )?;
        Ok(Pull {
            view: rollup.root.view,
            rollup: rollup.count,
            running: rollup.running,
            base: rollup.root.base_ref_name.unwrap_or_default(),
            checks: rollup.required,
            all_checks: rollup.all,
        })
    }

    /// The commit `sha` (full or abbreviated) of `repo` and every check and status of it. No
    /// context is required, so all of them count; `base` is empty.
    pub fn commit_checks(&self, repo: &str, sha: &str) -> Result<Pull, TransportError> {
        let rollup = self.rollup(
            repo,
            &RollupRead {
                query: COMMIT_QUERY,
                subject: vec![Var::text("sha", sha)],
                root: "/data/repository/object",
                contexts: "/statusCheckRollup/contexts",
                not_found: format!("{repo}@{sha} was not found"),
            },
        )?;
        if rollup.root.typename.as_deref() != Some("Commit") {
            return Err(TransportError::new(format!("{repo}@{sha} is not a commit")));
        }
        Ok(Pull {
            view: PullView {
                number: None,
                url: rollup.root.view.url,
                state: Some("OPEN".to_owned()),
                merged_at: None,
                closed: Some(false),
                head_ref_oid: rollup.root.oid,
            },
            rollup: rollup.count,
            running: rollup.running,
            base: String::new(),
            checks: rollup.all.clone(),
            all_checks: rollup.all,
        })
    }

    /// The Actions run `id` of `repo` and its latest-attempt jobs, as checks. With no job, the run
    /// is one check.
    pub fn run_checks(&self, repo: &str, id: u64) -> Result<Pull, TransportError> {
        let path = format!("repos/{repo}/actions/runs/{id}");
        let run = self.transport.json(&Request::get(path.clone()))?;
        let run: ActionsItem = parse(&run, "Actions run")?;
        let mut jobs: Vec<ActionsItem> = Vec::new();
        for page in 1.. {
            let reply = self.transport.json(&Request::get(format!(
                "{path}/jobs?per_page={JOBS_PER_PAGE}&page={page}"
            )))?;
            let listed = parse::<JobsPage>(&reply, "Actions jobs")?
                .jobs
                .unwrap_or_default();
            let last = listed.len() < JOBS_PER_PAGE;
            jobs.extend(listed);
            if last {
                break;
            }
        }
        let checks: Vec<Check> = if jobs.is_empty() {
            vec![run.check(&run)]
        } else {
            jobs.iter().map(|job| job.check(&run)).collect()
        };
        Ok(Pull {
            view: PullView {
                number: run.id,
                url: run.html_url.clone(),
                state: Some("OPEN".to_owned()),
                merged_at: None,
                closed: Some(false),
                head_ref_oid: run.head_sha.clone(),
            },
            rollup: checks.len(),
            running: run.status.as_deref() != Some("completed"),
            base: String::new(),
            checks: checks.clone(),
            all_checks: checks,
        })
    }

    /// The log of the Actions job `id` of `repo`, as text.
    pub fn job_log(&self, repo: &str, id: u64) -> Result<String, TransportError> {
        let request = Request {
            raw: true,
            ..Request::get(format!("repos/{repo}/actions/jobs/{id}/logs"))
        };
        match self.transport.send(&request)?.body {
            Value::String(text) => Ok(text),
            _ => Ok(String::new()),
        }
    }

    /// Reruns the Actions job `id` of `repo`.
    pub fn rerun_job(&self, repo: &str, id: u64) -> Result<(), TransportError> {
        self.post(format!("repos/{repo}/actions/jobs/{id}/rerun"))
    }

    /// Reruns the failed jobs of the Actions run `id` of `repo`.
    pub fn rerun_failed_jobs(&self, repo: &str, id: u64) -> Result<(), TransportError> {
        self.post(format!("repos/{repo}/actions/runs/{id}/rerun-failed-jobs"))
    }

    fn post(&self, path: String) -> Result<(), TransportError> {
        self.transport
            .send(&Request::rest(Method::Post, path, None))
            .map(drop)
    }
}

/// The contexts a `required_status_checks` rule or protection lists, in `list`.
fn contexts_of(list: &Value, out: &mut Vec<String>) {
    for entry in list.as_array().into_iter().flatten() {
        if let Some(context) = entry["context"].as_str().or_else(|| entry.as_str()) {
            out.push(context.to_owned());
        }
    }
}

impl Github {
    /// The status check contexts the active `required_status_checks` rules of the rulesets
    /// that apply to branch `branch` of `repo` require before a merge. An unreadable read is
    /// an error.
    pub fn rule_contexts(&self, repo: &str, branch: &str) -> Result<Vec<String>, TransportError> {
        let branch = crate::forge::encode(branch).replace("%2F", "/");
        let rules = self.transport.items(
            &Request::get(format!("repos/{repo}/rules/branches/{branch}?per_page=100")),
            &Pagination::CliPaginate,
        )?;
        let mut contexts = Vec::new();
        for rule in &rules {
            if rule["type"] == "required_status_checks" {
                contexts_of(&rule["parameters"]["required_status_checks"], &mut contexts);
            }
        }
        Ok(contexts)
    }

    /// The status check contexts the classic branch protection of branch `branch` of `repo`
    /// requires, as the branch itself reports them (readable with repository contents access,
    /// unlike the protection endpoints). An unreadable read is an error.
    pub fn protection_contexts(
        &self,
        repo: &str,
        branch: &str,
    ) -> Result<Vec<String>, TransportError> {
        let branch = crate::forge::encode(branch).replace("%2F", "/");
        let info = self
            .transport
            .send(&Request::get(format!("repos/{repo}/branches/{branch}")))?
            .body;
        let classic = &info["protection"]["required_status_checks"];
        let mut contexts = Vec::new();
        contexts_of(&classic["contexts"], &mut contexts);
        contexts_of(&classic["checks"], &mut contexts);
        Ok(contexts)
    }
}
