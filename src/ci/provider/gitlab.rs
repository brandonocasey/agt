use serde_json::{Value, json};

use super::Provider;
use crate::ci::classify::{
    Head, State, classify_commit_pipelines, classify_gitlab, classify_pipeline, latest_pipelines,
    present, status, with,
};
use crate::ci::job::{Located, NO_LOG, Scope, Subject, explain, run_job_elsewhere};
use crate::ci::poll::{Found, Progress, pin};
use crate::ci::target::Resolved;
use crate::core::error::{Result, usage};
use crate::forge::PullNode;
use crate::forge::checks::{Check, PullView};
use crate::forge::gitlab::{self, project_path};
use crate::forge::transport::TransportError;

pub(super) struct Gitlab;

impl Provider for Gitlab {
    fn poll(
        &self,
        target: &Resolved,
        head: Option<String>,
        progress: Progress,
    ) -> std::result::Result<Found, TransportError> {
        let Progress {
            awaiting,
            waited_secs,
            ..
        } = progress;
        if target.target.pipeline {
            pipeline(target).map(|state| Found::new(state, head))
        } else if target.target.commit {
            gitlab_commit(target, head, waited_secs).map(|(state, head)| Found::new(state, head))
        } else {
            gitlab(target, head, awaiting, waited_secs).map(|(state, head, pull)| Found {
                pull,
                ..Found::new(state, head)
            })
        }
    }

    /// The jobs and trigger jobs of the MR's head pipeline, when that pipeline ran its head.
    fn pull_checks(&self, target: &Resolved) -> Result<(PullView, Vec<Check>)> {
        let gitlab = gitlab::connect(&target.host);
        let base = project_path(&target.repo);
        let mr = gitlab.merge_request(&base, target.target.number)?;
        let head = mr["sha"].as_str().unwrap_or_default();
        let pipeline = &mr["head_pipeline"];
        let mut jobs = Vec::new();
        if !pipeline.is_null() && gitlab.pipeline_runs(&base, pipeline, head)? {
            // A fork MR pipeline runs in the source project.
            let project = pipeline["project_id"]
                .as_i64()
                .map_or(base, crate::forge::gitlab::ci::base_of_id);
            let id = pipeline["id"].as_u64().unwrap_or_default();
            jobs = gitlab.pipeline_jobs(&project, id, false)?;
            jobs.extend(gitlab.trigger_jobs(&project, id)?);
        }
        let view = PullView {
            head_ref_oid: Some(head.to_owned()),
            ..PullView::default()
        };
        Ok((view, jobs.iter().map(job_check).collect()))
    }

    fn run_noun(&self) -> &'static str {
        "pipeline"
    }

    fn log(&self, at: &Located) -> Result<String> {
        match at.subject {
            Subject::Job(job) => Ok(gitlab::connect(&at.host)
                .job_trace(&project_path(&at.repo), job)
                .map_err(|error| explain(error, at, NO_LOG))?),
            _ => run_job_elsewhere(),
        }
    }

    fn retry(&self, at: &Located, scope: Scope, done: &mut Value) -> Result<()> {
        match at.subject {
            Subject::Job(job) => {
                let started = gitlab::connect(&at.host)
                    .retry_job(&project_path(&at.repo), job)
                    .map_err(|error| explain(error, at, ""))?;
                done["retried"] = json!("job");
                done["id"] = json!(job);
                done["new_job"] = json!({"id": started["id"], "url": started["web_url"], "status": started["status"]});
            }
            Subject::Run(pipeline) => {
                if scope == Scope::All {
                    return usage(
                        "GitLab can only retry the failed jobs of a pipeline; drop --all-jobs, or retry jobs one by one",
                    );
                }
                gitlab::connect(&at.host)
                    .retry_pipeline(&project_path(&at.repo), pipeline)
                    .map_err(|error| explain(error, at, ""))?;
                done["retried"] = json!("failed_jobs");
                done["pipeline"] = json!(pipeline);
            }
            Subject::RunJob { .. } => return run_job_elsewhere(),
        }
        Ok(())
    }
}

type Polled = std::result::Result<(State, Option<String>), TransportError>;

fn pipeline(target: &Resolved) -> std::result::Result<State, TransportError> {
    let gitlab = gitlab::connect(&target.host);
    let base = project_path(&target.repo);
    let pipeline = gitlab.pipeline(&base, target.target.number)?;
    let jobs = gitlab.pipeline_jobs(&base, target.target.number, false)?;
    Ok(classify_pipeline(&pipeline, &jobs, &target.jobs))
}

/// The newest pipeline of each ref and source of one commit. The full commit id, once known, is
/// the head pin.
fn gitlab_commit(target: &Resolved, head: Option<String>, waited_secs: i64) -> Polled {
    let gitlab = gitlab::connect(&target.host);
    let base = project_path(&target.repo);
    let sha = head
        .as_deref()
        .or(target.target.sha.as_deref())
        .unwrap_or_default();
    let (full, pipelines) = gitlab.commit_pipelines(&base, sha)?;
    let pipelines = latest_pipelines(&pipelines);
    let mut jobs = Vec::new();
    if !target.jobs.is_empty() {
        for pipeline in &pipelines {
            let id = pipeline["id"].as_u64().unwrap_or_default();
            jobs.extend(gitlab.pipeline_jobs(&base, id, false)?);
        }
    }
    let state = classify_commit_pipelines(&pipelines, &jobs, &target.jobs, waited_secs);
    Ok((state, Some(full)))
}

type GitlabRead = std::result::Result<(State, Option<String>, Option<PullNode>), TransportError>;

fn gitlab(target: &Resolved, head: Option<String>, awaiting: bool, waited_secs: i64) -> GitlabRead {
    let gitlab = gitlab::connect(&target.host);
    let base = project_path(&target.repo);
    let mr = gitlab.merge_request(&base, target.target.number)?;
    let node = Some(gitlab::pull_node(&mr));
    let head = pin(head, mr["sha"].as_str());
    let expected = head.as_deref().unwrap_or("");
    let pending = Head {
        expected,
        awaiting,
        waited_secs,
    };
    let id = &mr["head_pipeline"]["id"];
    if awaiting && mr["state"] == "opened" {
        let caught_up =
            mr["sha"] == expected && gitlab.pipeline_runs(&base, &mr["head_pipeline"], expected)?;
        if !caught_up {
            let state = with(
                "pending",
                "waiting_for_pipeline",
                json!({
                    "expectedHead": expected,
                    "observedHead": mr["sha"],
                    "mergeStatus": mr["detailed_merge_status"],
                }),
            );
            return Ok((state, head, node));
        }
    }
    if mr["sha"] != expected || mr["state"] != "opened" || !present(id) {
        return Ok((
            classify_gitlab(&pending, &mr, None, &target.jobs),
            head,
            node,
        ));
    }
    // GitLab can hide an MR's jobs from a user who sees the MR. A merge wait, or a watch that
    // reports no checks, needs only the pipeline status, so a refused job read cannot end it.
    if target.pipeline_status_only {
        return Ok((
            classify_gitlab(&pending, &mr, Some(&[]), &target.jobs),
            head,
            node,
        ));
    }
    // A fork MR pipeline runs in the source project, so its jobs are not under the target project.
    let pipeline_base = mr["head_pipeline"]["project_id"]
        .as_i64()
        .map_or_else(|| base.clone(), crate::forge::gitlab::ci::base_of_id);
    let jobs = gitlab.pipeline_jobs(&pipeline_base, id.as_u64().unwrap_or(0), false)?;
    let state = classify_gitlab(&pending, &mr, Some(&jobs), &target.jobs);
    if status(&state) != "complete" {
        return Ok((state, head, node));
    }
    let latest = gitlab.merge_request(&base, target.target.number)?;
    let latest_id = &latest["head_pipeline"]["id"];
    if latest["state"] == "opened" && latest["sha"] == expected && latest_id != id {
        let state = with(
            "pending",
            "pipeline_changed",
            json!({
                "expectedPipeline": id,
                "observedPipeline": latest_id,
                "mergeStatus": latest["detailed_merge_status"],
            }),
        );
        return Ok((state, head, node));
    }
    Ok((
        classify_gitlab(&pending, &latest, Some(&jobs), &target.jobs),
        head,
        Some(gitlab::pull_node(&latest)),
    ))
}

fn job_check(job: &Value) -> Check {
    let status = job["status"].as_str().unwrap_or_default();
    let bucket = match status {
        "success" => "pass",
        "failed" => "fail",
        "canceled" => "cancel",
        "skipped" | "manual" => "skipping",
        _ => "pending",
    };
    let text = |key: &str| job[key].as_str().map(str::to_owned);
    // A trigger job has its own page only through the pipeline it started.
    let link = text("web_url").or_else(|| {
        job["downstream_pipeline"]["web_url"]
            .as_str()
            .map(str::to_owned)
    });
    Check {
        id: job["id"].as_u64(),
        name: text("name"),
        state: Some(status.to_owned()),
        bucket: bucket.to_owned(),
        description: None,
        link,
        workflow: text("stage"),
        event: None,
    }
}
