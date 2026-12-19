//! `agt ci log` prints one job's log. `agt ci retry` retries a job or the failed jobs of a run or
//! pipeline. It also retries every job of a GitHub run or a Forgejo job or run.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use super::target::{self, actions_url, forgejo_job_path};
use crate::core::config::{Config, Kind};
use crate::core::error::{Error, Result, usage};
use crate::forge::auto::pr_write_allowed;
use crate::forge::select::at_location;
use crate::forge::transport::{TransportError, preview};
use crate::forge::{forgejo, github, gitlab};
use crate::git::Repo;
use crate::store::model::Forge;

const ACCEPTED_JOBS: &str = "https://github.com/OWNER/REPO/actions/runs/N/job/ID, https://github.com/OWNER/REPO/actions/runs/N/jobs/ID, https://HOST/GROUP/PROJECT/-/jobs/ID, https://HOST/OWNER/REPO/actions/runs/N/jobs/INDEX (Forgejo), /OWNER/REPO/actions/runs/N/jobs/INDEX (Forgejo), RUN/INDEX (Forgejo), ID";

const NO_LOG: &str = " (or has no log)";

static GITLAB_JOB: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^https?://([^/\s]+)/([^\s?#]+?)/-/jobs/(\d+)(?:[/?#]\S*)?$")
        .expect("valid pattern")
});

static GITLAB_PIPELINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^https?://([^/\s]+)/([^\s?#]+?)/-/pipelines/(\d+)(?:[/?#]\S*)?$")
        .expect("valid pattern")
});

/// Which jobs of a run or pipeline `agt ci retry` reruns.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    /// Neither flag: the failed jobs.
    Default,
    Failed,
    All,
}

/// What a target names on a forge.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Subject {
    Job(u64),
    /// A GitHub Actions run (or Forgejo Actions run), or a GitLab pipeline.
    Run(u64),
    /// A Forgejo Actions job by run number (`index_in_repo` or Gitea's `run_number`) and 0-based job index.
    RunJob {
        run: u64,
        job_index: u64,
    },
}

/// A job or run with the host and repository it is in.
#[derive(Debug)]
pub struct Located {
    pub forge: Forge,
    pub host: String,
    pub repo: String,
    pub subject: Subject,
}

/// The job or run `arg` names. A bare job id, `RUN/JOB_INDEX`, or relative Forgejo job path is
/// read in the tracker `agt pr` picks.
pub fn locate(arg: &str, remote: Option<&str>) -> Result<Located> {
    locate_with_index(arg, None, remote)
}

/// Like [`locate`], with an optional separate 0-based `job_index` for Forgejo (`RUN JOB_INDEX`).
pub fn locate_with_index(
    arg: &str,
    job_index: Option<u64>,
    remote: Option<&str>,
) -> Result<Located> {
    if let Some(index) = job_index {
        let run = id(arg)?;
        let (host, repo, forge) = target::tracker(None, remote)?;
        if forge != Forge::Forgejo {
            return usage("run number and job index are only used on Forgejo");
        }
        return Ok(Located {
            forge,
            host,
            repo,
            subject: Subject::RunJob {
                run,
                job_index: index,
            },
        });
    }
    if let Some(run) = actions_url(arg) {
        let subject = match (run.job, run.job_index) {
            (Some(job), _) => Subject::Job(job),
            (_, Some(job_index)) => Subject::RunJob {
                run: run.run,
                job_index,
            },
            (None, None) => Subject::Run(run.run),
        };
        return Ok(Located {
            forge: run.forge,
            host: run.host,
            repo: run.repo,
            subject,
        });
    }
    if let Some(found) = GITLAB_PIPELINE.captures(arg) {
        return Ok(Located {
            forge: Forge::Gitlab,
            host: found[1].to_ascii_lowercase(),
            repo: found[2].to_owned(),
            subject: Subject::Run(id(&found[3])?),
        });
    }
    if let Some((repo, run, job_index)) = forgejo_job_path(arg) {
        let (host, _, forge) = target::tracker(None, remote)?;
        if forge != Forge::Forgejo {
            return unexpected_job(arg);
        }
        return Ok(Located {
            forge: Forge::Forgejo,
            host,
            repo,
            subject: Subject::RunJob { run, job_index },
        });
    }
    if let Some(found) = GITLAB_JOB.captures(arg) {
        return Ok(Located {
            forge: Forge::Gitlab,
            host: found[1].to_ascii_lowercase(),
            repo: found[2].to_owned(),
            subject: Subject::Job(id(&found[3])?),
        });
    }
    if let Some((run_str, idx_str)) = arg.split_once('/')
        && !run_str.is_empty()
        && !idx_str.is_empty()
        && run_str.bytes().all(|b| b.is_ascii_digit())
        && idx_str.bytes().all(|b| b.is_ascii_digit())
    {
        let run = id(run_str)?;
        let job_index: u64 = idx_str
            .parse()
            .map_err(|_| Error::usage(format!("invalid job index: {idx_str}")))?;
        let (host, repo, forge) = target::tracker(None, remote)?;
        if forge != Forge::Forgejo {
            return usage("run/job_index is only used on Forgejo");
        }
        return Ok(Located {
            forge,
            host,
            repo,
            subject: Subject::RunJob { run, job_index },
        });
    }
    locate_number(arg, remote)
}

/// A bare job id, `job:ID`, or GitLab `pipeline:ID` in the tracker `agt pr` picks.
fn locate_number(arg: &str, remote: Option<&str>) -> Result<Located> {
    let (is_pipeline, digits) = match arg.strip_prefix("pipeline:") {
        Some(number) => (true, number),
        None => (false, arg.strip_prefix("job:").unwrap_or(arg)),
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return unexpected_job(arg);
    }
    let number = id(digits)?;
    let (host, repo, forge) = target::tracker(None, remote)?;
    if !is_pipeline {
        return Ok(Located {
            forge,
            host,
            repo,
            subject: Subject::Job(number),
        });
    }
    if forge != Forge::Gitlab {
        return usage("pipeline:ID is only used on GitLab");
    }
    Ok(Located {
        forge,
        host,
        repo,
        subject: Subject::Run(number),
    })
}

fn unexpected_job<T>(arg: &str) -> Result<T> {
    usage(format!(
        "expected a GitLab job URL, a GitHub Actions job URL, a Forgejo Actions job URL or a job id, got '{arg}'; accepted: {ACCEPTED_JOBS}"
    ))
}

fn id(text: &str) -> Result<u64> {
    match text.parse() {
        Ok(id) if id > 0 => Ok(id),
        _ => usage(format!("invalid job id: {text}")),
    }
}

/// What `at` names, for an error: `job 9`, `pipeline 5`, `run 4` or `run 4 job 1`.
fn subject_name(at: &Located) -> String {
    match at.subject {
        Subject::Job(id) => format!("job {id}"),
        Subject::Run(id) if at.forge == Forge::Gitlab => format!("pipeline {id}"),
        Subject::Run(id) => format!("run {id}"),
        Subject::RunJob { run, job_index } => format!("run {run} job {job_index}"),
    }
}

/// The error for a run or job the host does not know. `detail` follows the name.
fn explain_missing(at: &Located, detail: &str) -> Error {
    let mut error = Error::not_found_in(subject_name(at), format!("{}/{}", at.host, at.repo));
    error.message.push_str(detail);
    error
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

/// Names a job or run a host does not know, not the tool's raw error. `detail` follows the name.
fn explain(error: TransportError, at: &Located, detail: &str) -> Error {
    if error.status == Some(404) {
        return explain_missing(at, detail);
    }
    error.into()
}

/// The last `tail` lines of the log of the job `at` names.
pub fn log(at: &Located, tail: usize) -> Result<String> {
    let text = match (at.forge, at.subject) {
        (_, Subject::Run(_)) => {
            return usage("agt ci log takes a job, not a run: give a job URL or id");
        }
        (Forge::Gitlab, Subject::Job(job)) => gitlab::connect(&at.host)
            .job_trace(&gitlab::project_path(&at.repo), job)
            .map_err(|error| explain(error, at, NO_LOG))?,
        (Forge::Github, Subject::Job(job)) => github::connect(&at.host)
            .job_log(&at.repo, job)
            .map_err(|error| explain(error, at, NO_LOG))?,
        (Forge::Forgejo, Subject::Job(job)) => forgejo::connect(&at.host)
            .job_log(&at.repo, job)
            .map_err(|error| explain(error, at, NO_LOG))?,
        (Forge::Forgejo, Subject::RunJob { run, job_index }) => {
            let client = forgejo::connect(&at.host);
            let (_, job_id) = client
                .resolve_job_id(&at.repo, run, job_index)
                .map_err(|error| explain(error, at, NO_LOG))?
                .ok_or_else(|| explain_missing(at, NO_LOG))?;
            client
                .job_log(&at.repo, job_id)
                .map_err(|error| explain(error, at, NO_LOG))?
        }
        (_, Subject::RunJob { .. }) => {
            return usage("run number and job index are only used on Forgejo");
        }
    };
    Ok(last_lines(&text, tail))
}

fn last_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = lines[lines.len().saturating_sub(count)..].join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Refuses a write to `host`/`repo` when its tracker's `push` was set to `off`. `agt pr` writes
/// are refused the same way.
fn allow_write(what: &str, at: &Located) -> Result<()> {
    let (target, push) = match Repo::discover() {
        Ok(checkout) => {
            let config = Config::load_for_repo(&checkout)?;
            let selected = at_location(&checkout, &config, Kind::PullRequests, &at.host, &at.repo)?;
            (selected.name(), selected.push)
        }
        Err(_) => (
            format!("{}/{}", at.host, at.repo),
            Config::load()?.push_for(Kind::PullRequests),
        ),
    };
    pr_write_allowed(what, &target, push)
}

/// Retries the job `at` names, or the jobs of the run or pipeline it names that `scope` picks.
pub fn retry(at: &Located, scope: Scope) -> Result<Value> {
    if at.forge == Forge::Forgejo && scope == Scope::Failed {
        return usage(
            "Forgejo reruns a whole run, not only its failed jobs; drop --failed, or retry one job",
        );
    }
    if scope != Scope::Default && !matches!(at.subject, Subject::Run(_)) {
        return usage("--all-jobs and --failed apply to a run or pipeline, not a job");
    }
    // A dry run writes nothing, so a tracker whose `push` is `off` may still preview.
    if !preview::active() {
        allow_write("agt ci retry", at)?;
    }
    let mut done = json!({"forge": at.forge, "host": at.host, "repo": at.repo});
    match (at.forge, at.subject) {
        (Forge::Gitlab, Subject::Job(job)) => {
            let started = gitlab::connect(&at.host)
                .retry_job(&gitlab::project_path(&at.repo), job)
                .map_err(|error| explain(error, at, ""))?;
            done["retried"] = json!("job");
            done["id"] = json!(job);
            done["new_job"] = json!({"id": started["id"], "url": started["web_url"], "status": started["status"]});
        }
        (Forge::Gitlab, Subject::Run(pipeline)) => {
            if scope == Scope::All {
                return usage(
                    "GitLab can only retry the failed jobs of a pipeline; drop --all-jobs, or retry jobs one by one",
                );
            }
            gitlab::connect(&at.host)
                .retry_pipeline(&gitlab::project_path(&at.repo), pipeline)
                .map_err(|error| explain(error, at, ""))?;
            done["retried"] = json!("failed_jobs");
            done["pipeline"] = json!(pipeline);
        }
        (Forge::Forgejo, Subject::Job(job)) => {
            let sent = forgejo::connect(&at.host)
                .rerun_job(&at.repo, job, None)
                .map_err(|error| explain(error, at, ""))?;
            ensure_rerun_sent(sent, at)?;
            done["retried"] = json!("job");
            done["id"] = json!(job);
        }
        (Forge::Forgejo, Subject::RunJob { run, job_index }) => {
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
        (Forge::Forgejo, Subject::Run(run)) => {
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
        (_, Subject::Job(job)) => {
            github::connect(&at.host)
                .rerun_job(&at.repo, job)
                .map_err(|error| explain(error, at, ""))?;
            done["retried"] = json!("job");
            done["id"] = json!(job);
        }
        (_, Subject::Run(run)) => {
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
        (_, Subject::RunJob { .. }) => {
            return usage("run number and job index are only used on Forgejo");
        }
    }
    Ok(done)
}
