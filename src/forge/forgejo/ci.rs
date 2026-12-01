//! The state of a PR and the commit statuses of its head, for `agt ci wait`. Forgejo Actions
//! and external CI both report as commit statuses, so the combined status holds all of them.

use serde_json::{Value, json};

use super::{Forgejo, PAGE_SIZE, state_of};
use crate::forge::service::Request;
use crate::forge::transport::{TransportError, with_page};
use crate::store::model::ReviewState;

/// A PR and the statuses of its head commit.
pub struct Pull {
    /// `number`, `url`, `state` (`OPEN`, `CLOSED` or `MERGED`), `mergedAt`, `closed` and
    /// `headRefOid`, as the GitHub view names them.
    pub view: Value,
    /// `id`, `name`, `state`, `bucket` (`pass`, `fail`, `pending` or `skipping`), `description`,
    /// `link`, `workflow` and `event` of each status.
    pub checks: Vec<Value>,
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

fn check(status: &Value) -> Value {
    let state = status["status"].as_str().unwrap_or_default();
    json!({
        "id": status["id"],
        "name": status["context"],
        "state": status["status"],
        "bucket": bucket(state),
        "description": status["description"],
        "link": status["target_url"],
        "workflow": "",
        "event": "",
    })
}

fn view(pull: &Value) -> Value {
    let state = match state_of(pull) {
        Some(ReviewState::Merged) => "MERGED",
        Some(ReviewState::Closed) => "CLOSED",
        _ => "OPEN",
    };
    json!({
        "number": pull["number"],
        "url": pull["html_url"],
        "state": state,
        "mergedAt": pull["merged_at"],
        "closed": pull["state"] == "closed",
        "headRefOid": pull["head"]["sha"],
    })
}

impl Forgejo {
    /// The PR `number` of `repo` (`owner/name`) and the statuses of its head, in two reads.
    pub fn pull_checks(&self, repo: &str, number: u64) -> Result<Pull, TransportError> {
        let pull = self
            .transport
            .json(&Request::get(format!("repos/{repo}/pulls/{number}")))?;
        let head = pull["head"]["sha"]
            .as_str()
            .ok_or_else(|| TransportError::new(format!("{repo}#{number} has no head commit")))?;
        let checks = self.statuses(repo, head)?.iter().map(check).collect();
        Ok(Pull {
            view: view(&pull),
            checks,
        })
    }

    /// The statuses of commit `sha` of `repo`, with `sha` as the head.
    pub fn commit_checks(&self, repo: &str, sha: &str) -> Result<Pull, TransportError> {
        Ok(Pull {
            view: json!({
                "number": null,
                "url": null,
                "state": "OPEN",
                "mergedAt": null,
                "closed": false,
                "headRefOid": sha,
            }),
            checks: self.statuses(repo, sha)?.iter().map(check).collect(),
        })
    }

    /// Whether any status exists for `sha` of `repo`.
    pub fn has_statuses(&self, repo: &str, sha: &str) -> Result<bool, TransportError> {
        Ok(!self.statuses(repo, sha)?.is_empty())
    }

    /// The database id of the Actions run with `index_in_repo == run_number`.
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
            if let Some(found) = runs
                .iter()
                .find(|run| run["index_in_repo"].as_u64() == Some(run_number))
            {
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

    /// The database id of job `job_index` (0-based) in Actions run `run_number` (`index_in_repo`).
    pub fn resolve_job_id(
        &self,
        repo: &str,
        run_number: u64,
        job_index: u64,
    ) -> Result<Option<u64>, TransportError> {
        let Some(run_id) = self.run_id(repo, run_number)? else {
            return Ok(None);
        };
        let jobs = self.run_jobs(repo, run_id)?;
        Ok(job_at_index(&jobs, job_index))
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

    /// The latest status of each context of `sha`, every page: the combined status is one
    /// object, so its `statuses` are paged by hand.
    fn statuses(&self, repo: &str, sha: &str) -> Result<Vec<Value>, TransportError> {
        let path = format!("repos/{repo}/commits/{sha}/status");
        let mut all = Vec::new();
        for page in 1.. {
            let reply = self
                .transport
                .json(&Request::get(with_page(&path, page, PAGE_SIZE)))?;
            let statuses = reply["statuses"].as_array().cloned().unwrap_or_default();
            let last = statuses.len() < PAGE_SIZE;
            all.extend(statuses);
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
    use super::*;

    #[test]
    fn statuses_become_checks_with_a_bucket() {
        let status = |state: &str| {
            check(
                &json!({"context": "ci/build", "status": state, "description": "d",
                "target_url": "https://h/o/r/actions/runs/4/jobs/0"}),
            )
        };
        let buckets: Vec<_> = ["success", "failure", "error", "pending", "warning", "odd"]
            .iter()
            .map(|state| status(state)["bucket"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            buckets,
            ["pass", "fail", "fail", "pending", "skipping", "odd"]
        );
        let one = status("success");
        assert_eq!(one["name"], "ci/build");
        assert_eq!(one["link"], "https://h/o/r/actions/runs/4/jobs/0");
    }

    #[test]
    fn the_view_names_the_head_and_the_state_as_github_does() {
        let merged = view(&json!({"number": 3, "html_url": "u", "state": "closed",
            "merged": true, "merged_at": "t", "head": {"sha": "abc"}}));
        assert_eq!(merged["state"], "MERGED");
        assert_eq!(merged["headRefOid"], "abc");
        let closed = view(&json!({"state": "closed", "merged": false, "head": {"sha": "abc"}}));
        assert_eq!(
            (closed["state"].clone(), closed["closed"].clone()),
            ("CLOSED".into(), true.into())
        );
        let open = view(&json!({"state": "open", "head": {"sha": "abc"}}));
        assert_eq!(
            (open["state"].clone(), open["closed"].clone()),
            ("OPEN".into(), false.into())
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
