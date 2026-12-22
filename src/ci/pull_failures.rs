//! `agt ci failures` for a GitHub or Forgejo PR. It has no verdicts, which need GitLab's
//! default-branch pipelines.

use crate::core::error::Result;
use crate::core::text::prefix;
use crate::forge::checks::Check;

use super::provider::provider;
use super::table::{Out, table};
use super::target::Resolved;

/// Jobs whose logs are read at once.
pub(super) const LOG_THREADS: usize = 8;

pub fn run(target: &Resolved, out: &Out) -> Result<()> {
    let forge = provider(target.target.platform);
    let (view, checks) = forge.pull_checks(target)?;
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
                check.name().to_owned(),
                check.state.clone().unwrap_or_default(),
                check.link().to_owned(),
            ]
        })
        .collect();
    table(out, &["id", "job", "state", "log"], &rows);
    if !out.is_open() {
        return Ok(());
    }
    forge.failure_details(target, &blocking, out);
    Ok(())
}
