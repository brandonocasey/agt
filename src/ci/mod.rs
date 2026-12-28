//! `agt ci` triages failed jobs, waits for checks, prints job logs and retries jobs.

mod api;
mod classify;
mod events;
mod failures;
mod job;
mod poll;
mod poller;
mod provider;
mod pull_failures;
mod snapshot;
mod specs;
mod table;
mod target;
mod wait;
mod watch;

use std::collections::HashSet;
use std::time::Duration;

use clap::{Args, Subcommand};
use regex::Regex;

use crate::core::duration;
use crate::core::error::{Error, Result, usage};
use crate::core::output::Output;
use crate::core::parallel::join;
use crate::core::waiting::{Options, Wait};
use crate::forge::auto::Offline;
use crate::forge::transport::preview;
use crate::store::model::Forge;

use api::Project;
use table::Out;

/// GitHub, GitLab and Forgejo CI: wait for checks, triage failures, read job logs, retry jobs.
#[derive(Args)]
#[command(after_help = "\
Examples:
  agt ci wait '#123'                  # until the checks of PR 123 finish; exit 1 on a failure
  agt ci wait '#123' --merged         # until the PR merges, whatever the checks do
  agt ci watch '#123'                 # an event for each change of PR 123, until it merges
  agt ci watch '#123' --on comment,review --until checks_done
  agt ci failures '#123'              # failed jobs and failing specs
  agt ci log 456 --tail 50            # the last 50 lines of job 456
  agt ci log 456 --match 'error|panicked' --context 3   # search the whole log of job 456")]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

/// How long `wait` and `watch` poll and how far apart.
#[derive(Args)]
struct Polling {
    /// With `--interval`, the time before the second poll; each wait doubles up to --max-interval.
    #[command(flatten)]
    waiting: Options,
    /// The longest wait between polls.
    #[arg(long, value_name = "TIME", default_value = "120s", value_parser = duration::parse_positive)]
    max_interval: Duration,
}

#[derive(Subcommand)]
enum Command {
    /// Failed jobs and specs of a PR or MR (an MR versus the default branch).
    ///
    /// <PR> is 123, !123, group/project!123 or an MR URL. Without a group/project!N or a URL,
    /// the project is the current directory's repository. It lists the failed and retried jobs
    /// of the MR's head pipeline. It also lists the failing specs in their logs (Playwright,
    /// WebdriverIO, Karma, Jest). Each spec gets a verdict. It counts how often the spec failed
    /// in the last --limit finished default-branch pipelines. Retried attempts count too.
    ///
    /// A GitHub PR is OWNER/REPO#PR, #PR or a PR URL. It lists its failed checks with id, name
    /// and url. So does a Forgejo PR (a PR URL, or #PR in a Forgejo repository). On GitHub it
    /// also lists the failing specs in the logs of failed Actions jobs. On Forgejo it lists
    /// failing steps when the server exposes the Actions jobs API. A PR
    /// has no verdicts and ignores --limit.
    /// `agt ci log` and `agt ci retry` take the id of a GitHub check.
    ///
    /// GitLab verdicts:
    ///   new           never failed on the default branch
    ///   pre-existing  also fails in the latest default-branch pipeline that ran the job
    ///   flaky         passed on retry in the MR, or failed only in older or retried
    ///                 default-branch attempts (it may also have been fixed there)
    ///   pending       its job's retry is still running
    ///   unclear       its job's retry was canceled or skipped
    #[command(verbatim_doc_comment)]
    Failures {
        /// The PR or MR to read: a number, `!id`, `#id`, `group/project!id` or a URL.
        #[arg(value_name = "PR")]
        target: String,
        /// Default-branch pipelines to compare.
        #[arg(long, default_value_t = 10, value_parser = at_least_one)]
        limit: usize,
        /// Tracker for a PR or MR given as a bare number or !id: a git remote name or `host/repo`;
        /// default: origin's tracker, else the only one.
        #[arg(long, value_name = "NAME|HOST/REPO")]
        remote: Option<String>,
    },
    /// Poll PRs, MRs and pipelines until their checks finish, fail or change, or PRs merge.
    ///
    /// Each TARGET is GitHub OWNER/REPO#PR[@SHA], GitLab GROUP/PROJECT!IID[@SHA], a PR or MR URL,
    /// a bare number, #PR or !IID in the current repository, or `pipeline:ID`, or a GitLab pipeline URL.
    /// `pipeline:ID` is GitLab only; on GitHub and Forgejo it is a usage error.
    /// A bare number is a PR or MR, never a pipeline. Without @SHA, the
    /// head read at the start is pinned. Right after a push, pass `<target>@HEAD` to
    /// wait for that commit on a PR or MR. `@HEAD` is the commit checked out in the current
    /// repository. On a pipeline it only pins the commit.
    ///
    /// A commit is a target, so a push can be followed without a PR. OWNER/REPO@SHA is the
    /// checks and statuses of the commit on GitHub. GROUP/PROJECT@SHA is its pipelines on
    /// GitLab. @SHA is the commit in the current repository's tracker (GitHub, GitLab or
    /// Forgejo). SHA is a full or abbreviated commit id, or HEAD.
    /// A path of three or more parts is GitLab. A two-part path uses the forge of the current
    /// repository's tracker for it, else GitHub.
    /// A commit with no checks is pending for the first 120 seconds, then blocked. On GitLab
    /// the newest pipeline of each ref and source for the commit counts. Older superseded
    /// pipelines do not.
    /// A GitHub Actions run URL (https://github.com/OWNER/REPO/actions/runs/N) waits on that
    /// run's jobs.
    ///
    /// Stdout gets one JSON event per line: `initial` and `change` per target, then `final` with
    /// each target's state and failed jobs or checks. Exit codes: 0 all targets passed or
    /// merged, 1 a target needs action (failed, canceled, skipped or manual, head changed,
    /// closed), 2 usage, 3 timeout, 6 query or runtime error, 130 or 143 after SIGINT or SIGTERM.
    ///
    /// With --job, only the jobs (on GitHub and Forgejo, the checks or commit statuses of the
    /// head, by exact context name) with those exact names count, whatever else the pipeline
    /// runs. A named job that is absent while checks still run is pending; once they are idle
    /// (GitLab: the pipeline stopped running) it is `job_not_found` (exit 1).
    ///
    /// With --merged: exit 0 once every PR or MR merged, exit 1 when one closes.
    /// Failed checks and new heads do not end the wait. They show as `pending` events.
    /// On GitLab only the pipeline's status is read, not its jobs.
    /// It takes only PRs and MRs, with no @SHA, and no --job.
    #[command(verbatim_doc_comment)]
    Wait {
        /// What to wait for: a PR or MR (number, `#id`, `!id` or URL), `pipeline:ID`, a commit
        /// (`@SHA`) or a URL. `pipeline:ID` is GitLab only.
        #[arg(value_name = "TARGET", required = true)]
        targets: Vec<String>,
        #[command(flatten)]
        polling: Polling,
        /// Tracker for a target that names no repository (a bare number, #PR, !IID, `pipeline:ID` on GitLab): a git
        /// remote name or `host/repo`; default: origin's tracker, else the only one.
        #[arg(long, value_name = "NAME|HOST/REPO")]
        remote: Option<String>,
        /// Wait only for the job or check with this exact name; repeat for several.
        /// A comma stays in the name.
        #[arg(long = "job", value_name = "NAME")]
        jobs: Vec<String>,
        /// Wait until every PR or MR merged, or one closed, whatever the checks do.
        #[arg(long, conflicts_with = "jobs")]
        merged: bool,
    },
    /// Print an event for each change of a PR or MR, until it merges or another condition holds.
    ///
    /// Each PR is GitHub OWNER/REPO#PR, GitLab GROUP/PROJECT!IID, a PR or MR URL, or a bare number,
    /// #PR or !IID in the current repository. It takes no @SHA, commit, pipeline or Actions run.
    ///
    /// Each poll reads the PR or MR and its checks. It reads comments and reviews only when a
    /// kind that prints or ends the watch needs them. It compares what it read with the poll
    /// before. Nothing that happened before the first poll is replayed.
    ///
    /// Stdout gets one JSON event per line. `initial` is where each target stands, with
    /// `kind` snapshot. Each `change` has a `kind` and its own fields:
    ///   comment    a new or edited comment: id, thread, url, author, body, path, edited
    ///   review     a review submitted, changed or removed, or an approval: id, author, state, body
    ///              (a removed review has only id, author and state)
    ///   checks     the checks changed or finished: the state `agt ci wait` prints
    ///   push       the head moved: from, to, forced (true, false, or null when the host does not say)
    ///   base       the base branch or its commit changed: from, to (each with branch and sha)
    ///   state      change is closed, reopened, merged, draft or ready
    ///   conflict   the PR gained or lost a merge conflict: conflicting
    ///   labels     added, removed
    ///   title      from, to
    ///   body       from, to (the description)
    ///   reviewers  added, removed (review requests)
    /// A value the host does not report is null and never an event. `final` ends the output with
    /// its reason and where each target ended.
    ///
    /// --on limits which kinds are printed (default: all). --until says when the watch ends.
    /// The default is merged. closed is a close or a merge. checks_done is every check finished.
    /// A kind ends it at the first event of that kind. With several targets, each must meet it.
    /// --until looks at every event, printed or not.
    ///
    /// Exit codes: 0 every target met --until (or the reader closed stdout), 1 a PR or MR closed
    /// or merged before it met --until, 2 usage, 3 timeout, 6 query or runtime error, 130 or 143
    /// after SIGINT or SIGTERM.
    #[command(verbatim_doc_comment)]
    Watch {
        /// The PRs or MRs to watch: a number, `#id`, `!id` or a URL.
        #[arg(value_name = "PR", required = true)]
        targets: Vec<String>,
        /// Print only events of these kinds, comma separated or repeated.
        #[arg(long, value_name = "KIND", value_delimiter = ',', value_parser = watch::parse_kind)]
        on: Vec<events::Kind>,
        /// End when this holds: merged, closed, checks_done or a kind. Comma separated or repeated.
        #[arg(long, value_name = "WHEN", value_delimiter = ',', value_parser = watch::Until::parse, default_value = "merged")]
        until: Vec<watch::Until>,
        #[command(flatten)]
        polling: Polling,
        /// Tracker for a target that names no repository (#PR, !IID): a git remote name or
        /// `host/repo`; default: origin's tracker, else the only one.
        #[arg(long, value_name = "NAME|HOST/REPO")]
        remote: Option<String>,
    },
    /// Print the end of one job's log, or search the log.
    ///
    /// <JOB> is one of:
    ///   a GitLab job URL (https://HOST/GROUP/PROJECT/-/jobs/N)
    ///   a GitHub Actions job URL (https://github.com/OWNER/REPO/actions/runs/N/job/M)
    ///   a GitHub Actions job URL (https://github.com/OWNER/REPO/actions/runs/N/jobs/M)
    ///   a Forgejo/Gitea Actions job URL (https://HOST/OWNER/REPO/actions/runs/N/jobs/M)
    ///   a relative Forgejo/Gitea job link (/OWNER/REPO/actions/runs/N/jobs/M)
    ///   a Forgejo/Gitea run number and 0-based job index (RUN/JOB_INDEX or RUN JOB_INDEX)
    ///   a job id in the current repository's tracker (GitLab, GitHub or Forgejo; see --remote)
    ///
    /// Unlike other commands, a bare number here is a job, not a PR or MR: this command only
    /// reads jobs. `job:N` is the same job.
    /// On GitHub the id is that of an Actions check run in `agt ci failures`.
    /// An unknown job exits 6.
    #[command(verbatim_doc_comment)]
    Log {
        /// The job: an id or a job URL.
        #[arg(value_name = "JOB")]
        job: String,
        /// Optional 0-based job index when <JOB> is a Forgejo/Gitea run number.
        #[arg(value_name = "JOB_INDEX")]
        job_index: Option<u64>,
        /// How many of the last lines to print. With --match, of the found lines.
        #[arg(long, value_name = "N", default_value_t = 200, value_parser = at_least_one)]
        tail: usize,
        /// Print only the lines of the whole log that match this regular expression, with
        /// their line numbers. `(?i)` at its start ignores case. `^` can miss: GitHub starts each
        /// line with a timestamp, and GitLab can too.
        #[arg(long = "match", value_name = "REGEX")]
        pattern: Option<Regex>,
        /// With --match, how many lines to print before and after each match.
        #[arg(long, value_name = "N", default_value_t = 0, requires = "pattern")]
        context: usize,
        /// Tracker for a job id, run/index, or relative link: a git remote name or `host/repo`.
        /// Default: origin's tracker, else the only one.
        #[arg(long, value_name = "NAME|HOST/REPO")]
        remote: Option<String>,
    },
    /// Retry a job, the failed jobs of a GitHub run or GitLab pipeline, every job of a GitHub run, or a Forgejo run.
    ///
    /// <TARGET> is one of:
    ///   a GitLab job URL or a job id (GitLab retries it)
    ///   a GitHub Actions job URL or a job id (GitHub reruns it)
    ///   a GitHub Actions run URL (GitHub reruns its failed jobs; --all-jobs reruns every job)
    ///   a GitLab pipeline URL or `pipeline:ID` (GitLab retries its failed or canceled jobs; --all-jobs is refused)
    ///   a Forgejo/Gitea job URL, relative link or RUN/JOB_INDEX (reruns that job and its dependents)
    ///   a Forgejo/Gitea run URL (reruns the whole run; --failed is refused)
    ///
    /// Unlike other commands, a bare number here is a job, not a PR or MR; `job:N` is the same
    /// job. `pipeline:N` retries a GitLab pipeline in the current tracker (see --remote). Prints JSON that
    /// names what was retried. It writes to the host. It is refused offline, and when the
    /// tracker's `push` is explicitly "off". `agt pr` writes follow the same rule.
    #[command(verbatim_doc_comment)]
    Retry {
        /// What to retry: a job id or URL, or a run or pipeline URL (see above).
        #[arg(value_name = "TARGET")]
        target: String,
        /// Rerun every job of a GitHub run, not only the failed ones.
        #[arg(long = "all-jobs", alias = "all", conflicts_with = "failed")]
        all: bool,
        /// Rerun only the failed jobs of a run or pipeline (the default). Refused for Forgejo/Gitea.
        #[arg(long)]
        failed: bool,
        /// Tracker for a job id: a git remote name or `host/repo`.
        /// Default: origin's tracker, else the only one.
        #[arg(long, value_name = "NAME|HOST/REPO")]
        remote: Option<String>,
        /// Print the requests it would send and send nothing.
        #[arg(long)]
        dry_run: bool,
    },
}

fn at_least_one(text: &str) -> std::result::Result<usize, String> {
    match text.parse::<usize>() {
        Ok(count) if count > 0 => Ok(count),
        _ => Err("expected a whole number of at least 1".to_owned()),
    }
}

/// An MR or PR in any form `agt ci wait` takes. A bare number is a PR or MR.
fn parse_target(value: &str) -> Result<target::Target> {
    let parsed = target::parse(value)
        .map_err(|_| {
            Error::usage(format!(
                "expected an MR or PR (an id, !id, GROUP/PROJECT!IID, OWNER/REPO#PR, #PR or a PR or MR URL), got '{value}'"
            ))
        })?;
    if parsed.sha.is_some() {
        return usage("failures takes no @SHA");
    }
    Ok(parsed)
}

fn connect(target: &target::Target) -> Result<Project> {
    Project::connect(target.repo.as_deref(), target.host.as_deref())
}

pub fn run(cli: Cli) -> Result<Output> {
    Offline::current().forbid("agt ci")?;
    let code = match cli.command {
        Command::Failures {
            target,
            limit,
            remote,
        } => {
            failures_of(&parse_target(&target)?, limit, remote.as_deref())?;
            0
        }
        Command::Wait {
            targets,
            polling: Polling {
                waiting,
                max_interval,
            },
            remote,
            jobs,
            merged,
        } => {
            let Wait { timeout, interval } = waiting.or(Wait::CI);
            if interval > max_interval {
                return usage("--interval cannot exceed --max-interval");
            }
            wait::run(&wait::Options {
                targets: wait_targets(&targets, &jobs, merged, remote.as_deref())?,
                timeout,
                interval,
                max_interval,
                merged,
            })
        }
        Command::Watch {
            targets,
            on,
            until,
            polling: Polling {
                waiting,
                max_interval,
            },
            remote,
        } => {
            let Wait { timeout, interval } = waiting.or(Wait::CI);
            if interval > max_interval {
                return usage("--interval cannot exceed --max-interval");
            }
            watch::run(&watch::Options {
                targets: watch_targets(&targets, &until, remote.as_deref())?,
                on,
                until,
                timeout,
                interval,
                max_interval,
            })
        }
        Command::Log {
            job,
            job_index,
            tail,
            pattern,
            context,
            remote,
        } => {
            let at = job::locate_with_index(&job, job_index, remote.as_deref())?;
            return Ok(Output::Text(match pattern {
                Some(pattern) => job::search_log(&at, &pattern, context, tail)?,
                None => job::log(&at, tail)?,
            }));
        }
        Command::Retry {
            target,
            all,
            failed,
            remote,
            dry_run,
        } => {
            let at = job::locate(&target, remote.as_deref())?;
            if dry_run {
                preview::start();
            }
            let scope = match (all, failed) {
                (true, _) => job::Scope::All,
                (_, true) => job::Scope::Failed,
                _ => job::Scope::Default,
            };
            let retried = job::retry(&at, scope);
            return Ok(Output::Json(if dry_run {
                preview::report(retried)?
            } else {
                retried?
            }));
        }
    };
    Ok(Output::Exit(code))
}

/// Prints the failures of a GitLab MR, or of a GitHub or Forgejo PR.
fn failures_of(parsed: &target::Target, limit: usize, remote: Option<&str>) -> Result<()> {
    let out = Out::default();
    if parsed.pipeline {
        return if parsed.platform == Forge::Gitlab {
            usage("failures takes an MR, not a pipeline")
        } else {
            usage("failures takes a PR, not an Actions run")
        };
    }
    let mut parsed = parsed.clone();
    if parsed.bare || parsed.platform != Forge::Gitlab {
        let resolved = target::resolve(parsed.clone(), remote)?;
        if resolved.target.platform != Forge::Gitlab {
            return pull_failures::run(&resolved, &out);
        }
        parsed = resolved.target;
        parsed.host = Some(resolved.host);
        parsed.repo = Some(resolved.repo);
    } else if remote.is_some() && parsed.repo.is_none() {
        let located = target::resolve(parsed.clone(), remote)?;
        parsed.host = Some(located.host);
        parsed.repo = Some(located.repo);
    }
    let gitlab = connect(&parsed)?;
    failures::run(&gitlab, parsed.number, limit, &out)
}

/// Resolves the targets of `agt ci wait`; with `merged`, only PRs and MRs without `@SHA`.
fn wait_targets(
    targets: &[String],
    jobs: &[String],
    merged: bool,
    remote: Option<&str>,
) -> Result<Vec<target::Resolved>> {
    if jobs.iter().any(|job| job.trim().is_empty()) {
        return usage("--job needs a job name");
    }
    let resolved = targets
        .iter()
        .map(|arg| {
            let parsed = target::parse(arg)?;
            if merged && (parsed.pipeline || parsed.commit) {
                return usage(format!("--merged takes a PR or MR, not {arg}"));
            }
            if merged && parsed.sha.is_some() {
                return usage(format!("--merged takes a PR or MR without @SHA: {arg}"));
            }
            let mut resolved = target::resolve(parsed, remote)?;
            resolved.jobs = jobs.to_vec();
            resolved.pipeline_status_only = merged;
            Ok(resolved)
        })
        .collect::<Result<Vec<_>>>()?;
    reject_duplicates(resolved)
}

/// Resolves the targets of `agt ci watch`: only PRs and MRs, without `@SHA`. A Forgejo PR cannot
/// report `conflict`, so waiting for one there is refused instead of running to the timeout.
fn watch_targets(
    targets: &[String],
    until: &[watch::Until],
    remote: Option<&str>,
) -> Result<Vec<target::Resolved>> {
    let until_conflict = until
        .iter()
        .any(|until| matches!(until, watch::Until::Kind(events::Kind::Conflict)));
    let resolved = targets
        .iter()
        .map(|arg| {
            let parsed = target::parse(arg)?;
            if parsed.pipeline || parsed.commit || parsed.sha.is_some() {
                return usage(format!("watch takes a PR or MR without @SHA, not {arg}"));
            }
            let resolved = target::resolve(parsed, remote)?;
            if until_conflict && resolved.target.platform == Forge::Forgejo {
                return usage(format!(
                    "--until conflict is not available on Forgejo, which does not report merge conflicts: {arg}"
                ));
            }
            Ok(resolved)
        })
        .collect::<Result<Vec<_>>>()?;
    reject_duplicates(resolved)
}

/// The checks of the PR/MR at `url`, read once: its `status` and `reason` as `ci wait` would
/// report them at this moment.
pub fn state_of(url: &str) -> Result<serde_json::Value> {
    Offline::current().forbid("agt ci")?;
    let resolved = target::resolve(target::parse(url)?, None)?;
    let state = poll::snapshot(&resolved, None, false, 0, None).state;
    Ok(serde_json::json!({"status": state["status"], "reason": state["reason"]}))
}

/// Every failed and pending job of the PR/MR at `url`, required or not. It adds the head and the
/// state `agt ci wait` reports. The second value says why that state could not be read.
pub fn jobs_of(url: &str) -> Result<(serde_json::Value, Option<String>)> {
    Offline::current().forbid("agt ci")?;
    let resolved = target::resolve(target::parse(url)?, None)?;
    let forge = provider::provider(resolved.target.platform);
    let (checked, jobs) = std::thread::scope(|scope| {
        let checked = scope.spawn(|| poll::snapshot(&resolved, None, false, 0, None));
        let jobs = forge.pull_checks(&resolved);
        (join(checked), jobs)
    });
    let (view, checks) = jobs?;
    let named = |buckets: &[&str]| -> Vec<serde_json::Value> {
        checks
            .iter()
            .filter(|check| buckets.contains(&check.bucket.as_str()))
            .map(|check| serde_json::json!({"name": check.name(), "url": check.link()}))
            .collect()
    };
    let unread = classify::is_query_error(&checked.state).then(|| {
        let reason = classify::reason(&checked.state);
        let detail = checked.state["detail"].as_str().unwrap_or(reason);
        format!("{reason}: {detail}")
    });
    let jobs = serde_json::json!({
        "status": checked.state["status"],
        "reason": checked.state["reason"],
        "head": view.head_ref_oid,
        "failed": named(&["fail", "cancel"]),
        "pending": named(&["pending"]),
    });
    Ok((jobs, unread))
}

fn reject_duplicates(resolved: Vec<target::Resolved>) -> Result<Vec<target::Resolved>> {
    let mut seen = HashSet::new();
    if let Some(duplicate) = resolved.iter().find(|target| !seen.insert(&target.key)) {
        return usage(format!("duplicate target: {}", duplicate.key));
    }
    Ok(resolved)
}
