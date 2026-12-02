//! `agt ci failures` for a GitHub or Forgejo PR. It has no verdicts, which need GitLab's
//! default-branch pipelines.

use indexmap::IndexMap;

use crate::core::error::{Error, Result};
use crate::core::text::prefix;
use crate::forge::github::ci::Check;
use crate::forge::transport::TransportError;
use crate::forge::{forgejo, github};
use crate::store::model::Forge;

use super::api::parallel;
use super::specs::parse_github_specs;
use super::table::{Out, table};
use super::target::{Resolved, actions_url, forgejo_job_path};

/// Jobs whose logs are read at once.
const LOG_THREADS: usize = 8;

pub fn run(target: &Resolved, out: &Out) -> Result<()> {
    let (view, checks) = match target.target.platform {
        Forge::Github => {
            let pull =
                github::connect(&target.host).pull_checks(&target.repo, target.target.number)?;
            (pull.view, pull.all_checks)
        }
        Forge::Forgejo => {
            let pull =
                forgejo::connect(&target.host).pull_checks(&target.repo, target.target.number)?;
            (pull.view, pull.checks)
        }
        Forge::Gitlab => return Err(Error("a GitLab MR is read by its own path".to_owned())),
    };
    let blocking: Vec<&Check> = checks
        .iter()
        .filter(|check| matches!(check.bucket.as_str(), "fail" | "cancel"))
        .collect();
    let cancelled = blocking
        .iter()
        .filter(|check| check.bucket == "cancel")
        .count();
    let pending = checks
        .iter()
        .filter(|check| check.bucket == "pending")
        .count();
    let cancelled_note = if cancelled > 0 {
        format!(", {cancelled} cancelled")
    } else {
        String::new()
    };
    out.line(&format!(
        "{} {}\nhead {}: {} failed{cancelled_note} of {} checks, {pending} still running\n",
        target.key,
        view.url.as_deref().unwrap_or_default(),
        prefix(view.head_ref_oid.as_deref().unwrap_or_default(), 8),
        blocking.len() - cancelled,
        checks.len(),
    ));
    if blocking.is_empty() {
        out.line("No failed or cancelled checks.");
        return Ok(());
    }
    let rows: Vec<Vec<String>> = blocking
        .iter()
        .map(|check| {
            vec![
                check.id.map_or_else(|| "-".to_owned(), |id| id.to_string()),
                check.name.clone().unwrap_or_default(),
                check.state.clone().unwrap_or_default(),
                check.link.clone().unwrap_or_default(),
            ]
        })
        .collect();
    table(out, &["id", "job", "state", "log"], &rows);
    if !out.is_open() {
        return Ok(());
    }
    match target.target.platform {
        Forge::Github => specs(target, &blocking, out),
        Forge::Forgejo => forgejo_steps(target, &blocking, out),
        Forge::Gitlab => {}
    }
    Ok(())
}

/// Prints the failing specs of the failed Actions jobs. A cancelled job's log is not read.
fn specs(target: &Resolved, blocking: &[&Check], out: &Out) {
    let jobs: Vec<(&str, u64)> = blocking
        .iter()
        .filter(|check| check.bucket == "fail")
        .filter(|check| link(check).contains("/actions/runs/"))
        .filter_map(|check| Some((name(check), check.id?)))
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

fn name(check: &Check) -> &str {
    check.name.as_deref().unwrap_or_default()
}

fn link(check: &Check) -> &str {
    check.link.as_deref().unwrap_or_default()
}

fn failing_specs(log: &str, repo: &str) -> Vec<String> {
    parse_github_specs(log, repo)
        .into_iter()
        .filter(|(_, state)| *state == "failed")
        .map(|(spec, _)| spec)
        .collect()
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
            let (run, index) = forgejo_run_job(link(check))?;
            Some((name(check), run, index))
        })
        .collect();
    if jobs.is_empty() {
        return;
    }
    let results: Vec<std::result::Result<Vec<String>, TransportError>> =
        parallel(&jobs, LOG_THREADS, |(_, run, index)| {
            let client = forgejo::connect(&target.host);
            let Some(job_id) = client.resolve_job_id(&target.repo, *run, *index)? else {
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
