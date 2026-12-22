use indexmap::IndexMap;
use serde_json::{Value, json};

use super::Provider;
use crate::ci::classify::{Head, classify, select_named};
use crate::ci::job::{
    Located, NO_LOG, Scope, Subject, explain, explain_missing, run_job_elsewhere, subject_name,
};
use crate::ci::poll::{Found, Missing, Progress, hold_missing, pin};
use crate::ci::pull_failures::LOG_THREADS;
use crate::ci::table::{Out, table};
use crate::ci::target::{Resolved, actions_url, forgejo_job_path};
use crate::core::error::{Error, Result, usage};
use crate::core::parallel::parallel;
use crate::forge::checks::{Check, PullView};
use crate::forge::forgejo;
use crate::forge::transport::TransportError;

pub(super) struct Forgejo;

impl Provider for Forgejo {
    /// The PR's statuses are all the evidence: Forgejo marks none of them required. With `--job`
    /// only the statuses of those names count, and a name no status has is held as on GitHub.
    fn poll(
        &self,
        target: &Resolved,
        head: Option<String>,
        progress: Progress,
    ) -> std::result::Result<Found, TransportError> {
        let Progress {
            awaiting,
            waited_secs,
            idle_since,
        } = progress;
        let clock = (waited_secs, idle_since);
        let forgejo = forgejo::connect(&target.host);
        let (pull, head) = match target
            .target
            .sha
            .as_deref()
            .filter(|_| target.target.commit)
        {
            Some(sha) => (
                forgejo.commit_checks(&target.repo, sha)?,
                Some(sha.to_owned()),
            ),
            None => {
                let pull = forgejo.pull_checks(&target.repo, target.target.number)?;
                let head = pin(head, pull.view.head_ref_oid.as_deref());
                (pull, head)
            }
        };
        let expected = head.as_deref().unwrap_or("");
        let head_state = Head {
            expected,
            awaiting,
            waited_secs: clock.0,
        };
        let rollup = pull.checks.len();
        if target.jobs.is_empty() {
            let state = classify(&head_state, &pull.view, rollup, &pull.checks);
            return Ok(Found {
                state,
                head,
                idle_since: None,
                pull: pull.node,
            });
        }
        let (selected, names) = select_named(&pull.checks, &target.jobs);
        let state = classify(&head_state, &pull.view, rollup, &selected);
        let missing = Missing {
            names,
            reason: "job_not_found",
        };
        let idle = !pull.checks.iter().any(|check| check.bucket == "pending");
        let (state, idle_since) = hold_missing(state, missing, idle, clock);
        Ok(Found {
            state,
            head,
            idle_since,
            pull: pull.node,
        })
    }

    fn pull_checks(&self, target: &Resolved) -> Result<(PullView, Vec<Check>)> {
        let pull =
            forgejo::connect(&target.host).pull_checks(&target.repo, target.target.number)?;
        Ok((pull.view, pull.checks))
    }

    fn failure_details(&self, target: &Resolved, blocking: &[&Check], out: &Out) {
        forgejo_steps(target, blocking, out);
    }

    fn log(&self, at: &Located) -> Result<String> {
        match at.subject {
            Subject::Job(job) => Ok(forgejo::connect(&at.host)
                .job_log(&at.repo, job)
                .map_err(|error| explain(error, at, NO_LOG))?),
            Subject::RunJob { run, job_index } => {
                let client = forgejo::connect(&at.host);
                let (_, job_id) = client
                    .resolve_job_id(&at.repo, run, job_index)
                    .map_err(|error| explain(error, at, NO_LOG))?
                    .ok_or_else(|| explain_missing(at, NO_LOG))?;
                Ok(client
                    .job_log(&at.repo, job_id)
                    .map_err(|error| explain(error, at, NO_LOG))?)
            }
            // `job::log` refuses a run before it asks the forge.
            Subject::Run(_) => run_job_elsewhere(),
        }
    }

    fn check_scope(&self, scope: Scope) -> Result<()> {
        if scope == Scope::Failed {
            return usage(
                "Forgejo reruns a whole run, not only its failed jobs; drop --failed, or retry one job",
            );
        }
        Ok(())
    }

    fn retry(&self, at: &Located, _scope: Scope, done: &mut Value) -> Result<()> {
        match at.subject {
            Subject::Job(job) => {
                let sent = forgejo::connect(&at.host)
                    .rerun_job(&at.repo, job, None)
                    .map_err(|error| explain(error, at, ""))?;
                ensure_rerun_sent(sent, at)?;
                done["retried"] = json!("job");
                done["id"] = json!(job);
            }
            Subject::RunJob { run, job_index } => {
                let client = forgejo::connect(&at.host);
                let (run_id, job) = client
                    .resolve_job_id(&at.repo, run, job_index)
                    .map_err(|error| explain(error, at, ""))?
                    .ok_or_else(|| explain_missing(at, ""))?;
                let sent = client
                    .rerun_job(&at.repo, job, Some(run_id))
                    .map_err(|error| explain(error, at, ""))?;
                ensure_rerun_sent(sent, at)?;
                done["retried"] = json!("job");
                done["id"] = json!(job);
                done["run"] = json!(run);
                done["job_index"] = json!(job_index);
            }
            Subject::Run(run) => {
                let client = forgejo::connect(&at.host);
                let id = client
                    .run_id(&at.repo, run)
                    .map_err(|error| explain(error, at, ""))?
                    .ok_or_else(|| explain_missing(at, ""))?;
                let sent = client
                    .rerun_run(&at.repo, id)
                    .map_err(|error| explain(error, at, ""))?;
                ensure_rerun_sent(sent, at)?;
                done["retried"] = json!("run");
                done["run"] = json!(run);
                done["id"] = json!(id);
            }
        }
        Ok(())
    }
}

fn forgejo_run_job(link: &str) -> Option<(u64, u64)> {
    if let Some(url) = actions_url(link)
        && let Some(job_index) = url.job_index
    {
        return Some((url.run, job_index));
    }
    let (_, run, job_index) = forgejo_job_path(link)?;
    Some((run, job_index))
}

/// Lists the failing steps of failed Forgejo Actions jobs. Prints a note only when the server
/// does not expose the Actions jobs route (404) or refuses access (401/403).
fn forgejo_steps(target: &Resolved, blocking: &[&Check], out: &Out) {
    let jobs: Vec<(&str, u64, u64)> = blocking
        .iter()
        .filter(|check| check.bucket == "fail")
        .filter_map(|check| {
            let (run, index) = forgejo_run_job(check.link())?;
            Some((check.name(), run, index))
        })
        .collect();
    if jobs.is_empty() {
        return;
    }
    let results: Vec<std::result::Result<Vec<String>, TransportError>> =
        parallel(&jobs, LOG_THREADS, |(_, run, index)| {
            let client = forgejo::connect(&target.host);
            let Some((_, job_id)) = client.resolve_job_id(&target.repo, *run, *index)? else {
                return Ok(Vec::new());
            };
            let details = client.job(&target.repo, job_id)?;
            Ok(forgejo::ci::failing_steps(&details))
        });
    let mut found: IndexMap<String, Vec<&str>> = IndexMap::new();
    let mut unavailable: Option<u16> = None;
    for ((name, _, _), result) in jobs.iter().zip(results) {
        match result {
            Ok(steps) => {
                for step in steps {
                    found.entry(step).or_default().push(name);
                }
            }
            Err(error) if matches!(error.status, Some(401 | 403 | 404)) => {
                unavailable = unavailable.or(error.status);
            }
            Err(error) => {
                eprintln!("agt: could not read the job details of {name}: {error}");
            }
        }
    }
    if !found.is_empty() {
        out.line("");
        let rows: Vec<Vec<String>> = found
            .into_iter()
            .map(|(step, jobs)| vec![step, jobs.join(", ")])
            .collect();
        table(out, &["step", "jobs"], &rows);
        return;
    }
    if let Some(status) = unavailable {
        let reason = match status {
            404 => "the Actions jobs API route is unavailable on this server (HTTP 404)",
            401 => "authentication failed (HTTP 401)",
            _ => "permission denied (HTTP 403)",
        };
        out.line(&format!("\ncannot read job logs on Forgejo: {reason}."));
    }
}

/// Fails when every rerun route answers 404, so the host has no rerun API.
fn ensure_rerun_sent(sent: bool, at: &Located) -> Result<()> {
    if sent {
        return Ok(());
    }
    Err(Error::new(format!(
        "{}/{} has no API to rerun {} (Forgejo and Gitea releases before the rerun API lack it)",
        at.host,
        at.repo,
        subject_name(at)
    )))
}
