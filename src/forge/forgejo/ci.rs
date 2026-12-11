//! The state of a PR and the commit statuses of its head, for `agt ci wait`. Forgejo Actions
//! and external CI both report as commit statuses, so the combined status holds all of them.

use serde::Deserialize;
use serde_json::Value;

use super::{Forgejo, PAGE_SIZE, pull_node, state_of};
use crate::forge::PullNode;
use crate::forge::checks::{Check, PullView};
use crate::forge::service::{Method, Request};
use crate::forge::transport::{TransportError, parse, with_page};
use crate::store::model::ReviewState;

/// A PR and the statuses of its head commit.
pub struct Pull {
    pub view: PullView,
    /// The status of each context of the head, as checks. `bucket` is `pass`, `fail`, `pending`
    /// or `skipping`.
    pub checks: Vec<Check>,
    /// The PR itself; `None` for a commit.
    pub node: Option<PullNode>,
}

/// A commit status of Forgejo's combined status.
#[derive(Deserialize)]
struct Status {
    id: Option<u64>,
    context: Option<String>,
    status: Option<String>,
    description: Option<String>,
    target_url: Option<String>,
}

#[derive(Deserialize)]
struct StatusPage {
    statuses: Option<Vec<Status>>,
}

#[derive(Deserialize)]
struct PullRequest {
    number: Option<u64>,
    html_url: Option<String>,
    merged_at: Option<String>,
    state: Option<String>,
    head: Option<Head>,
}

#[derive(Deserialize)]
struct Head {
    sha: Option<String>,
}

fn bucket(state: &str) -> String {
    match state {
        "success" => "pass",
        "error" | "failure" => "fail",
        "pending" => "pending",
        "warning" | "skipped" => "skipping",
        other => return other.to_owned(),
    }
    .to_owned()
}

impl From<Status> for Check {
    fn from(status: Status) -> Self {
        Self {
            id: status.id,
            name: status.context,
            bucket: bucket(status.status.as_deref().unwrap_or_default()),
            state: status.status,
            description: status.description,
            link: status.target_url,
            workflow: Some(String::new()),
            event: Some(String::new()),
        }
    }
}

/// The view of the PR reply `pull`, or an error when a field has the wrong type.
fn view(pull: &Value) -> Result<PullView, TransportError> {
    let parsed: PullRequest = parse(pull, "pull request")?;
    let state = match state_of(pull) {
        Some(ReviewState::Merged) => "MERGED",
        Some(ReviewState::Closed) => "CLOSED",
        _ => "OPEN",
    };
    Ok(PullView {
        number: parsed.number,
        url: parsed.html_url,
        state: Some(state.to_owned()),
        merged_at: parsed.merged_at,
        closed: Some(parsed.state.as_deref() == Some("closed")),
        head_ref_oid: parsed.head.and_then(|head| head.sha),
    })
}

impl Forgejo {
    /// The PR `number` of `repo` (`owner/name`) and the statuses of its head, in two reads.
    pub fn pull_checks(&self, repo: &str, number: u64) -> Result<Pull, TransportError> {
        let pull = self
            .transport
            .json(&Request::get(format!("repos/{repo}/pulls/{number}")))?;
        let view = view(&pull)?;
        let head = view
            .head_ref_oid
            .as_deref()
            .ok_or_else(|| TransportError::new(format!("{repo}#{number} has no head commit")))?;
        let checks = self.statuses(repo, head)?;
        Ok(Pull {
            view,
            checks,
            node: Some(pull_node(&pull)),
        })
    }

    /// The statuses of commit `sha` of `repo`, with `sha` as the head.
    pub fn commit_checks(&self, repo: &str, sha: &str) -> Result<Pull, TransportError> {
        Ok(Pull {
            view: PullView {
                number: None,
                url: None,
                state: Some("OPEN".to_owned()),
                merged_at: None,
                closed: Some(false),
                head_ref_oid: Some(sha.to_owned()),
            },
            checks: self.statuses(repo, sha)?,
            node: None,
        })
    }

    /// Whether any status exists for `sha` of `repo`.
    pub fn has_statuses(&self, repo: &str, sha: &str) -> Result<bool, TransportError> {
        Ok(!self.statuses(repo, sha)?.is_empty())
    }

    /// The database id of the Actions run numbered `run_number`: Forgejo reports the number as
    /// `index_in_repo`, Gitea as `run_number`.
    pub fn run_id(&self, repo: &str, run_number: u64) -> Result<Option<u64>, TransportError> {
        let path = format!("repos/{repo}/actions/runs");
        for page in 1.. {
            let reply = self
                .transport
                .json(&Request::get(with_page(&path, page, PAGE_SIZE)))?;
            let runs = reply["workflow_runs"]
                .as_array()
                .or_else(|| reply.as_array())
                .map_or(&[][..], Vec::as_slice);
            if let Some(found) = runs.iter().find(|run| {
                let number = run["index_in_repo"]
                    .as_u64()
                    .or_else(|| run["run_number"].as_u64());
                number == Some(run_number)
            }) {
                return Ok(found["id"].as_u64());
            }
            if runs.len() < PAGE_SIZE {
                return Ok(None);
            }
        }
        Ok(None)
    }

    /// The jobs of Actions run `run_id` of `repo`.
    pub fn run_jobs(&self, repo: &str, run_id: u64) -> Result<Vec<Value>, TransportError> {
        let reply = self.transport.json(&Request::get(format!(
            "repos/{repo}/actions/runs/{run_id}/jobs"
        )))?;
        Ok(reply
            .as_array()
            .or_else(|| reply["jobs"].as_array())
            .cloned()
            .unwrap_or_default())
    }

    /// The API id of the run and the database id of job `job_index` (0-based) in Actions run
    /// `run_number` (`index_in_repo` or `run_number`).
    pub fn resolve_job_id(
        &self,
        repo: &str,
        run_number: u64,
        job_index: u64,
    ) -> Result<Option<(u64, u64)>, TransportError> {
        let Some(run_id) = self.run_id(repo, run_number)? else {
            return Ok(None);
        };
        let jobs = self.run_jobs(repo, run_id)?;
        Ok(job_at_index(&jobs, job_index).map(|job_id| (run_id, job_id)))
    }

    /// Details of Actions job `job_id`, including its `steps`.
    pub fn job(&self, repo: &str, job_id: u64) -> Result<Value, TransportError> {
        self.transport
            .json(&Request::get(format!("repos/{repo}/actions/jobs/{job_id}")))
    }

    /// The log of Actions job `job_id` of `repo`, as plain text.
    pub fn job_log(&self, repo: &str, job_id: u64) -> Result<String, TransportError> {
        let request = Request {
            raw: true,
            ..Request::get(format!("repos/{repo}/actions/jobs/{job_id}/logs"))
        };
        match self.transport.send(&request)?.body {
            Value::String(text) => Ok(text),
            _ => Ok(String::new()),
        }
    }

    /// Reruns the completed Actions job `job_id` of `repo` and the jobs that depend on it.
    /// Forgejo has `actions/jobs/{job_id}/rerun`; Gitea has only
    /// `actions/runs/{run}/jobs/{job_id}/rerun`, so a 404 on the first falls back to the second,
    /// with `run_id` (the API id of the run) or else the one the job reports. `Ok(false)`: the job
    /// exists but every route answered 404, so the host has no rerun API.
    pub fn rerun_job(
        &self,
        repo: &str,
        job_id: u64,
        run_id: Option<u64>,
    ) -> Result<bool, TransportError> {
        if self.post(format!("repos/{repo}/actions/jobs/{job_id}/rerun"))? {
            return Ok(true);
        }
        let run_id = match run_id {
            Some(run_id) => run_id,
            None => match self.job(repo, job_id)?["run_id"].as_u64() {
                Some(run_id) => run_id,
                None => return Ok(false),
            },
        };
        self.post(format!(
            "repos/{repo}/actions/runs/{run_id}/jobs/{job_id}/rerun"
        ))
    }

    /// Reruns the finished Actions run `run_id` of `repo`. `Ok(false)`: the host answered 404, so
    /// (the run being known) it has no rerun API.
    pub fn rerun_run(&self, repo: &str, run_id: u64) -> Result<bool, TransportError> {
        self.post(format!("repos/{repo}/actions/runs/{run_id}/rerun"))
    }

    /// POSTs `path`: `Ok(false)` for a 404.
    fn post(&self, path: String) -> Result<bool, TransportError> {
        match self
            .transport
            .send(&Request::rest(Method::Post, path, None))
        {
            Ok(_) => Ok(true),
            Err(error) if error.status == Some(404) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// The latest status of each context of `sha`, every page: the combined status is one
    /// object, so its `statuses` are paged by hand.
    fn statuses(&self, repo: &str, sha: &str) -> Result<Vec<Check>, TransportError> {
        let path = format!("repos/{repo}/commits/{sha}/status");
        let mut all = Vec::new();
        for page in 1.. {
            let reply = self
                .transport
                .json(&Request::get(with_page(&path, page, PAGE_SIZE)))?;
            let statuses = parse::<StatusPage>(&reply, "commit status")?
                .statuses
                .unwrap_or_default();
            let last = statuses.len() < PAGE_SIZE;
            all.extend(statuses.into_iter().map(Check::from));
            if last {
                break;
            }
        }
        Ok(all)
    }
}

/// Picks the job id matching 0-based `job_index` by its `html_url` (`/jobs/<index>`), falling back
/// to the `job_index`-th element in `jobs`.
fn job_at_index(jobs: &[Value], job_index: u64) -> Option<u64> {
    let needle = format!("/jobs/{job_index}");
    let by_url = jobs.iter().find(|job| {
        let Some(url) = job["html_url"].as_str() else {
            return false;
        };
        url.split(&needle).nth(1).is_some_and(|rest| {
            rest.is_empty()
                || rest.starts_with('/')
                || rest.starts_with('?')
                || rest.starts_with('#')
        })
    });
    by_url
        .or_else(|| jobs.get(job_index as usize))
        .and_then(|job| job["id"].as_u64())
}

/// Names of the failing steps of a Forgejo Actions job response, excluding the synthetic
/// `"Complete job"` step when another step failed.
pub fn failing_steps(job: &Value) -> Vec<String> {
    let Some(steps) = job["steps"].as_array() else {
        return Vec::new();
    };
    let failed: Vec<&str> = steps
        .iter()
        .filter(|step| step["status"].as_str() == Some("failure"))
        .filter_map(|step| step["name"].as_str())
        .filter(|name| !name.is_empty())
        .collect();
    let real: Vec<String> = failed
        .iter()
        .copied()
        .filter(|name| *name != "Complete job")
        .map(str::to_owned)
        .collect();
    if !real.is_empty() {
        real
    } else {
        failed.into_iter().map(str::to_owned).collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn statuses_become_checks_with_a_bucket() {
        let status = |state: &str| {
            let status: Status = serde_json::from_value(
                json!({"context": "ci/build", "status": state, "description": "d",
                "target_url": "https://h/o/r/actions/runs/4/jobs/0"}),
            )
            .unwrap();
            Check::from(status)
        };
        let buckets: Vec<_> = ["success", "failure", "error", "pending", "warning", "odd"]
            .iter()
            .map(|state| status(state).bucket)
            .collect();
        assert_eq!(
            buckets,
            ["pass", "fail", "fail", "pending", "skipping", "odd"]
        );
        let one = status("success");
        assert_eq!(one.name.as_deref(), Some("ci/build"));
        assert_eq!(
            one.link.as_deref(),
            Some("https://h/o/r/actions/runs/4/jobs/0")
        );
    }

    #[test]
    fn the_view_names_the_head_and_the_state_as_github_does() {
        let view_of = |pull: Value| view(&pull).unwrap();
        let merged = view_of(json!({"number": 3, "html_url": "u", "state": "closed",
            "merged": true, "merged_at": "t", "head": {"sha": "abc"}}));
        assert_eq!(merged.state.as_deref(), Some("MERGED"));
        assert_eq!(merged.head_ref_oid.as_deref(), Some("abc"));
        let closed = view_of(json!({"state": "closed", "merged": false, "head": {"sha": "abc"}}));
        assert_eq!(
            (closed.state.as_deref(), closed.closed),
            (Some("CLOSED"), Some(true))
        );
        let open = view_of(json!({"state": "open", "head": {"sha": "abc"}}));
        assert_eq!(
            (open.state.as_deref(), open.closed),
            (Some("OPEN"), Some(false))
        );
    }

    #[test]
    fn picks_job_by_url_index_or_position() {
        let jobs = vec![
            json!({"id": 8071, "html_url": "https://h/o/r/actions/runs/308/jobs/0/attempt/1"}),
            json!({"id": 8072, "html_url": "https://h/o/r/actions/runs/308/jobs/1/attempt/1"}),
        ];
        assert_eq!(job_at_index(&jobs, 0), Some(8071));
        assert_eq!(job_at_index(&jobs, 1), Some(8072));
        assert_eq!(job_at_index(&jobs, 2), None);
    }

    #[test]
    fn failing_steps_skips_complete_job_when_a_real_step_failed() {
        let job = json!({
            "id": 8071,
            "steps": [
                {"number": 0, "name": "Set up job", "status": "success"},
                {"number": 7, "name": "Check and test Rust", "status": "failure"},
                {"number": 8, "name": "Run Python tests", "status": "skipped"},
                {"number": 12, "name": "Complete job", "status": "failure"}
            ]
        });
        assert_eq!(failing_steps(&job), vec!["Check and test Rust"]);
    }
}
