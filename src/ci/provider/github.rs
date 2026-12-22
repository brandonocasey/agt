use std::collections::HashSet;

use indexmap::IndexMap;
use serde_json::{Value, json};

use super::Provider;
use crate::ci::classify::{Head, State, classify, select_named, status, with};
use crate::ci::job::{Located, NO_LOG, Scope, Subject, explain, run_job_elsewhere};
use crate::ci::poll::{Found, Missing, Progress, hold_missing, pin};
use crate::ci::pull_failures::LOG_THREADS;
use crate::ci::specs::parse_github_specs;
use crate::ci::table::{Out, table};
use crate::ci::target::Resolved;
use crate::core::error::Result;
use crate::core::parallel::parallel;
use crate::forge::checks::{Check, PullView};
use crate::forge::github;
use crate::forge::transport::TransportError;

pub(super) struct Github;

impl Provider for Github {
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
        let github = github::connect(&target.host);
        let subject = &target.target;
        let pull = if subject.commit {
            github.commit_checks(&target.repo, subject.sha.as_deref().unwrap_or_default())?
        } else if subject.pipeline {
            github.run_checks(&target.repo, subject.number)?
        } else {
            github.pull_checks(&target.repo, subject.number)?
        };
        // A commit or run is read by its own id. Its head is what the host names, not a pin.
        let head = if subject.commit || subject.pipeline {
            pull.view.head_ref_oid.clone()
        } else {
            pin(head, pull.view.head_ref_oid.as_deref())
        };
        let expected = head.as_deref().unwrap_or("");
        let head_state = Head {
            expected,
            awaiting,
            waited_secs,
        };
        if !target.jobs.is_empty() {
            let (state, idle_since) =
                watch_jobs(target, &pull, &head_state, (waited_secs, idle_since));
            return Ok(Found {
                state: hold_open_run(state, subject.pipeline && pull.running),
                head,
                idle_since,
                pull: pull.node,
            });
        }
        let checks = if pull.checks.is_empty() {
            &pull.all_checks
        } else {
            &pull.checks
        };
        let state = classify(&head_state, &pull.view, pull.rollup, checks);
        let (state, idle_since) = require_reported(
            &github,
            target,
            &pull,
            &head_state,
            state,
            (waited_secs, idle_since),
        )?;
        Ok(Found {
            state: hold_open_run(state, subject.pipeline && pull.running),
            head,
            idle_since,
            pull: pull.node,
        })
    }

    fn pull_checks(&self, target: &Resolved) -> Result<(PullView, Vec<Check>)> {
        let pull = github::connect(&target.host).pull_checks(&target.repo, target.target.number)?;
        Ok((pull.view, pull.all_checks))
    }

    fn failure_details(&self, target: &Resolved, blocking: &[&Check], out: &Out) {
        specs(target, blocking, out);
    }

    fn log(&self, at: &Located) -> Result<String> {
        match at.subject {
            Subject::Job(job) => Ok(github::connect(&at.host)
                .job_log(&at.repo, job)
                .map_err(|error| explain(error, at, NO_LOG))?),
            _ => run_job_elsewhere(),
        }
    }

    fn retry(&self, at: &Located, scope: Scope, done: &mut Value) -> Result<()> {
        match at.subject {
            Subject::Job(job) => {
                github::connect(&at.host)
                    .rerun_job(&at.repo, job)
                    .map_err(|error| explain(error, at, ""))?;
                done["retried"] = json!("job");
                done["id"] = json!(job);
            }
            Subject::Run(run) => {
                let client = github::connect(&at.host);
                let (sent, retried) = if scope == Scope::All {
                    (client.rerun_run(&at.repo, run), "all_jobs")
                } else {
                    (client.rerun_failed_jobs(&at.repo, run), "failed_jobs")
                };
                sent.map_err(|error| explain(error, at, ""))?;
                done["retried"] = json!(retried);
                done["run"] = json!(run);
            }
            Subject::RunJob { .. } => return run_job_elsewhere(),
        }
        Ok(())
    }
}

/// An unfinished run is pending even when its jobs so far passed.
fn hold_open_run(state: State, open_run: bool) -> State {
    if open_run && status(&state) == "complete" {
        return with(
            "pending",
            "checks_pending",
            json!({"checks": state["checks"]}),
        );
    }
    state
}

/// The state of the checks `--job` names, among every check of the head, required or not.
/// A passed state is held back while a named check has not reported, as [`require_reported`] does.
fn watch_jobs(
    target: &Resolved,
    pull: &github::ci::Pull,
    head: &Head,
    clock: (i64, Option<i64>),
) -> (State, Option<i64>) {
    let (selected, names) = select_named(&pull.all_checks, &target.jobs);
    let state = classify(head, &pull.view, pull.rollup, &selected);
    let missing = Missing {
        names,
        reason: "job_not_found",
    };
    hold_missing(state, missing, !pull.running, clock)
}

/// Configured contexts MUST be reported by checks GitHub marks required for this PR.
/// A passed state is held back while a context the base branch requires has not reported: the
/// rollup lists only checks that exist, so a required job that starts late is absent from it.
/// Each source of required contexts (rulesets, classic branch protection) is read on its own, so
/// one source refusing the token never hides what the other lists. A context still missing holds
/// the state back. When a source cannot be read for want of permission and nothing known is
/// missing, the state stands, marked `requiredContexts`; any other failure of a read fails the
/// poll, which is retried.
///
/// A missing context is held only while something can still produce it: while any check in the
/// rollup is not completed the hold stands with `idle: false`. Once none is, the rollup is idle,
/// and a context that stays missing for `rollup_grace_secs` of continuous idleness (a required job
/// that starts late gets that grace) ends the wait as `required_checks_missing`. `clock` is the
/// seconds into the wait and when the idleness began; the returned value is the idleness start to
/// carry to the next poll, `None` when the rollup is not idle with a context missing.
fn require_reported(
    github: &github::Github,
    target: &Resolved,
    pull: &github::ci::Pull,
    head: &Head,
    state: State,
    clock: (i64, Option<i64>),
) -> std::result::Result<(State, Option<i64>), TransportError> {
    let (waited_secs, idle_since) = clock;
    let base = pull.base.as_str();
    let fallback = pull.checks.is_empty();
    if base.is_empty()
        || (!fallback && state["reason"] != "required_checks_passed")
        || (fallback && !state["checks"].is_array())
    {
        return Ok((state, None));
    }
    let mut contexts = Vec::new();
    let mut unreadable_source = false;
    for read in [
        github.rule_contexts(&target.repo, base),
        github.protection_contexts(&target.repo, base),
    ] {
        match read {
            Ok(found) => contexts.extend(found),
            Err(error) if unreadable(&error) => unreadable_source = true,
            Err(error) => return Err(error),
        }
    }
    contexts.sort();
    contexts.dedup();
    let mut state = state;
    if fallback && !contexts.is_empty() {
        // An optional namesake may come from another app; GitHub alone marks required checks.
        state = classify(head, &pull.view, pull.rollup, &pull.checks);
    }
    let reported: HashSet<&str> = pull
        .checks
        .iter()
        .filter_map(|check| check.name.as_deref())
        .collect();
    let names: Vec<String> = contexts
        .into_iter()
        .filter(|context| !reported.contains(context.as_str()))
        .collect();
    if names.is_empty() {
        if unreadable_source {
            state["requiredContexts"] = json!("unreadable");
        }
        return Ok((state, None));
    }
    let missing = Missing {
        names,
        reason: "required_checks_missing",
    };
    Ok(hold_missing(
        state,
        missing,
        !pull.running,
        (waited_secs, idle_since),
    ))
}

/// Whether a read failed because the token may not see it (or it does not exist), as opposed
/// to a failure that repeating the poll can cure.
fn unreadable(error: &TransportError) -> bool {
    matches!(error.status, Some(403 | 404))
        || error
            .message
            .to_lowercase()
            .contains("resource not accessible")
}

/// Prints the failing specs of the failed Actions jobs. A cancelled job's log is not read.
fn specs(target: &Resolved, blocking: &[&Check], out: &Out) {
    let jobs: Vec<(&str, u64)> = blocking
        .iter()
        .filter(|check| check.bucket == "fail")
        .filter(|check| check.link().contains("/actions/runs/"))
        .filter_map(|check| Some((check.name(), check.id?)))
        .collect();
    let logs = parallel(&jobs, LOG_THREADS, |(_, id)| {
        github::connect(&target.host).job_log(&target.repo, *id)
    });
    let mut found: IndexMap<String, Vec<&str>> = IndexMap::new();
    for ((name, id), log) in jobs.iter().zip(logs) {
        match log {
            Ok(log) => {
                for spec in failing_specs(&log, &target.repo) {
                    found.entry(spec).or_default().push(name);
                }
            }
            Err(error) => eprintln!("agt: could not read the log of job {id} ({name}): {error}"),
        }
    }
    if found.is_empty() {
        return;
    }
    out.line("");
    let rows: Vec<Vec<String>> = found
        .into_iter()
        .map(|(spec, jobs)| vec![spec, jobs.join(", ")])
        .collect();
    table(out, &["spec", "jobs"], &rows);
}

fn failing_specs(log: &str, repo: &str) -> Vec<String> {
    parse_github_specs(log, repo)
        .into_iter()
        .filter(|(_, state)| *state == "failed")
        .map(|(spec, _)| spec)
        .collect()
}
