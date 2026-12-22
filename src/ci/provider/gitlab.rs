use serde_json::json;

use super::Provider;
use crate::ci::classify::{
    Head, State, classify_commit_pipelines, classify_gitlab, classify_pipeline, latest_pipelines,
    present, status, with,
};
use crate::ci::poll::{Found, Progress, pin};
use crate::ci::target::Resolved;
use crate::core::error::{Error, Result};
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

    fn pull_checks(&self, _target: &Resolved) -> Result<(PullView, Vec<Check>)> {
        Err(Error::new("a GitLab MR is read by its own path"))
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
