//! `agt ci log` prints one job's log. `agt ci retry` retries a job or the failed jobs of a run or
//! pipeline. It also retries every job of a GitHub run or a Forgejo job or run.

use std::borrow::Borrow;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use super::provider::provider;
use super::target::{self, actions_url, forgejo_job_path};
use crate::core::config::{Config, Kind};
use crate::core::error::{Error, Result, usage};
use crate::forge::auto::pr_write_allowed;
use crate::forge::select::at_location;
use crate::forge::transport::{TransportError, preview};
use crate::git::Repo;
use crate::store::model::Forge;

const ACCEPTED_JOBS: &str = "https://github.com/OWNER/REPO/actions/runs/N/job/ID, https://github.com/OWNER/REPO/actions/runs/N/jobs/ID, https://HOST/GROUP/PROJECT/-/jobs/ID, https://HOST/OWNER/REPO/actions/runs/N/jobs/INDEX (Forgejo), /OWNER/REPO/actions/runs/N/jobs/INDEX (Forgejo), RUN/INDEX (Forgejo), ID";

pub(super) const NO_LOG: &str = " (or has no log)";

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
pub(super) fn subject_name(at: &Located) -> String {
    match at.subject {
        Subject::Job(id) => format!("job {id}"),
        Subject::Run(id) => format!("{} {id}", provider(at.forge).run_noun()),
        Subject::RunJob { run, job_index } => format!("run {run} job {job_index}"),
    }
}

/// The error for a run or job the host does not know. `detail` follows the name.
pub(super) fn explain_missing(at: &Located, detail: &str) -> Error {
    let mut error = Error::not_found_in(subject_name(at), format!("{}/{}", at.host, at.repo));
    error.message.push_str(detail);
    error
}

/// Names a job or run a host does not know, not the tool's raw error. `detail` follows the name.
pub(super) fn explain(error: TransportError, at: &Located, detail: &str) -> Error {
    if error.status == Some(404) {
        return explain_missing(at, detail);
    }
    error.into()
}

/// The last `tail` lines of the log of the job `at` names.
pub fn log(at: &Located, tail: usize) -> Result<String> {
    let text = read_log(at)?;
    Ok(last_lines(&text.lines().collect::<Vec<_>>(), tail))
}

/// Like [`log`], but only the lines `pattern` matches, with `context` lines around each.
/// Stderr says when no line matches or `tail` leaves some out.
pub fn search_log(at: &Located, pattern: &Regex, context: usize, tail: usize) -> Result<String> {
    let found = matching_lines(&read_log(at)?, pattern, context);
    if found.is_empty() {
        eprintln!("agt: no line of the log matches");
    } else if found.len() > tail {
        eprintln!(
            "agt: printing the last {tail} of {} found lines; raise --tail for more",
            found.len()
        );
    }
    Ok(last_lines(&found, tail))
}

fn read_log(at: &Located) -> Result<String> {
    if let Subject::Run(_) = at.subject {
        return usage("agt ci log takes a job, not a run: give a job URL or id");
    }
    provider(at.forge).log(at)
}

/// The matching lines and their context in the format of `grep -n`: `12:match`, `13-context`,
/// and `--` between groups that do not touch.
fn matching_lines(text: &str, pattern: &Regex, context: usize) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let matches: Vec<bool> = lines.iter().map(|line| pattern.is_match(line)).collect();
    let mut found = Vec::new();
    let mut printed_to = 0;
    for (index, _) in matches.iter().enumerate().filter(|(_, matched)| **matched) {
        let from = index.saturating_sub(context).max(printed_to);
        let to = index
            .saturating_add(context)
            .saturating_add(1)
            .min(lines.len());
        if context > 0 && printed_to > 0 && from > printed_to {
            found.push("--".to_owned());
        }
        for shown in from..to {
            let mark = if matches[shown] { ':' } else { '-' };
            found.push(format!("{}{mark}{}", shown + 1, lines[shown]));
        }
        printed_to = to;
    }
    found
}

fn last_lines<L: Borrow<str>>(lines: &[L], count: usize) -> String {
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

/// The error for a [`Subject::RunJob`] on a forge that has none.
pub(super) fn run_job_elsewhere<T>() -> Result<T> {
    usage("run number and job index are only used on Forgejo")
}

/// Retries the job `at` names, or the jobs of the run or pipeline it names that `scope` picks.
pub fn retry(at: &Located, scope: Scope) -> Result<Value> {
    let forge = provider(at.forge);
    forge.check_scope(scope)?;
    if scope != Scope::Default && !matches!(at.subject, Subject::Run(_)) {
        return usage("--all-jobs and --failed apply to a run or pipeline, not a job");
    }
    // A dry run writes nothing, so a tracker whose `push` is `off` may still preview.
    if !preview::active() {
        allow_write("agt ci retry", at)?;
    }
    let mut done = json!({"forge": at.forge, "host": at.host, "repo": at.repo});
    forge.retry(at, scope, &mut done)?;
    Ok(done)
}
