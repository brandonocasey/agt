//! `agt doctor`: a report of whether this host and repository are set up for agt. It writes only
//! with `--fix --yes` (see [`fixes`]), never reads credentials (forge logins are only `auth status` exit codes and
//! the account name they print), and bounds every subprocess with one overall deadline.

mod checks;
mod completion;
mod fixes;

use std::path::PathBuf;
use std::time::Duration;

use clap::Args;
use clap_complete::Shell;
use serde_json::json;

use self::fixes::Fix;
use crate::core::error::Result;
use crate::core::output::{self, Output, RUNTIME_ERROR};
use crate::forge::transport::{clear_deadline, set_deadline};

/// All checks together may take this long; later subprocesses then report as unavailable.
const BUDGET: Duration = Duration::from_secs(30);

/// Check that this host and repository are set up for agt-driven work.
///
/// Checks tools (git >= 2.38, gh, glab, tea, mise), forge logins, the agt version pinned in mise,
/// the global git ignore for `.worktrees/`, `/.agt/` and `/.cache/agents/scratch/`, agt state and config,
/// and, inside a repository, origin, the default branch. Each failed check
/// prints a fix hint. Exit status: 0 all ok, only warnings or a `--fix` plan, 1 any check failed,
/// 6 a fix that could not write.
#[derive(Args)]
pub struct Cli {
    /// Make the changes the checks can: add the missing git ignore lines to the global git ignore
    /// and write the bash or fish completion script where the shell loads it. Without `--yes`,
    /// print what it would do and change nothing.
    #[arg(long)]
    fix: bool,
    /// Make the changes `--fix` lists.
    #[arg(long, requires = "fix")]
    yes: bool,
    /// Needs `--fix`; the same as leaving out `--yes`: print the plan.
    #[arg(long, requires = "fix", conflicts_with = "yes")]
    dry_run: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Ok,
    Warn,
    Fail,
}

impl Status {
    fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Fail => "fail",
        }
    }
}

pub struct Row {
    pub name: String,
    pub status: Status,
    pub detail: String,
    pub fix: Option<String>,
    /// What `--fix` does for this row, when it can.
    action: Option<Fix>,
}

impl Row {
    pub fn ok(name: &str, detail: impl Into<String>) -> Self {
        Self::new(name, Status::Ok, detail, None)
    }

    pub fn warn(name: &str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self::new(name, Status::Warn, detail, Some(fix.into()))
    }

    pub fn fail(name: &str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self::new(name, Status::Fail, detail, Some(fix.into()))
    }

    fn new(name: &str, status: Status, detail: impl Into<String>, fix: Option<String>) -> Self {
        Self {
            name: name.to_owned(),
            status,
            detail: detail.into(),
            fix,
            action: None,
        }
    }

    fn with_action(mut self, action: Fix) -> Self {
        self.action = Some(action);
        self
    }
}

fn table(rows: &[Row]) -> String {
    let width = rows.iter().map(|row| row.name.len()).max().unwrap_or(0);
    let mut text = String::new();
    for row in rows {
        text.push_str(&format!(
            "{:<4}  {:<width$}  {}\n",
            row.status.name(),
            row.name,
            row.detail
        ));
        if let Some(fix) = &row.fix {
            text.push_str(&format!("      {:<width$}  fix: {fix}\n", ""));
        }
    }
    text
}

fn worst(rows: &[Row]) -> Status {
    rows.iter()
        .map(|row| row.status)
        .max()
        .unwrap_or(Status::Ok)
}

/// The exit status of the checks: 1 when one fails.
fn check_exit(rows: &[Row]) -> u8 {
    match worst(rows) {
        Status::Ok | Status::Warn => 0,
        Status::Fail => 1,
    }
}

/// The exit status once fixes were tried: 6 when a write failed, else the checks' status.
fn applied_exit(rows: &[Row], fixes: &[FixReport]) -> u8 {
    if fixes.iter().any(|fix| matches!(fix.done, Some(Err(_)))) {
        RUNTIME_ERROR
    } else {
        check_exit(rows)
    }
}

/// The report of the checks, and of the fixes when `--fix` was given, ending with `exit`.
fn report(rows: &[Row], fixes: Option<&[FixReport]>, exit: u8) -> Output {
    let worst = worst(rows);
    let output = if output::json_mode() {
        let rows: Vec<_> = rows
            .iter()
            .map(|row| {
                json!({
                    "name": row.name,
                    "status": row.status.name(),
                    "detail": row.detail,
                    "fix": row.fix,
                })
            })
            .collect();
        let mut report = json!({ "status": worst.name(), "checks": rows });
        if let Some(fixes) = fixes {
            report["fixes"] = json!(fixes.iter().map(FixReport::json).collect::<Vec<_>>());
        }
        Output::Json(report)
    } else {
        let mut text = table(rows);
        for fix in fixes.unwrap_or_default() {
            text.push_str(&fix.line());
        }
        Output::Text(text)
    };
    output.exiting(exit)
}

/// One fix, planned or applied.
struct FixReport {
    check: String,
    action: String,
    path: PathBuf,
    /// `None` for a plan, else whether the change was made.
    done: Option<std::result::Result<(), String>>,
}

impl FixReport {
    fn json(&self) -> serde_json::Value {
        let mut found = json!({ "check": self.check, "action": self.action, "path": self.path });
        match &self.done {
            Some(Ok(())) => found["done"] = json!(true),
            Some(Err(error)) => {
                found["done"] = json!(false);
                found["error"] = json!(error);
            }
            None => {}
        }
        found
    }

    fn line(&self) -> String {
        match &self.done {
            None => format!("would: {}\n", self.action),
            Some(Ok(())) => format!("fixed: {}\n", self.action),
            Some(Err(error)) => format!("failed: {}: {error}\n", self.action),
        }
    }
}

fn checked() -> Vec<Row> {
    set_deadline(BUDGET);
    let rows = checks::all();
    clear_deadline();
    rows
}

/// `script` makes the completion script of a shell for the fix that writes one.
pub fn run(cli: Cli, script: &dyn Fn(Shell) -> Result<String>) -> Result<Output> {
    let mut rows = checked();
    if !cli.fix {
        return Ok(report(&rows, None, check_exit(&rows)));
    }
    let mut fixes: Vec<FixReport> = rows
        .iter()
        .filter_map(|row| {
            let action = row.action.as_ref()?;
            Some(FixReport {
                check: row.name.clone(),
                action: action.describe(),
                path: action.path().to_path_buf(),
                done: None,
            })
        })
        .collect();
    if cli.yes {
        // Each fix is tried even when an earlier one failed; the checks then run again.
        let planned: Vec<&Fix> = rows.iter().filter_map(|row| row.action.as_ref()).collect();
        for (fix, done) in planned.iter().zip(&mut fixes) {
            done.done = Some(fix.apply(script).map_err(|error| error.message));
        }
        rows = checked();
        let exit = applied_exit(&rows, &fixes);
        return Ok(report(&rows, Some(&fixes), exit));
    }
    Ok(plan_of(report(&rows, Some(&fixes), 0)))
}

/// Marks a doctor report as a plan: nothing was changed, and `--yes` would apply the fixes.
fn plan_of(output: Output) -> Output {
    match output {
        Output::Json(report) => Output::Json(output::plan(report, "apply these fixes")),
        Output::Report(inner, code) => Output::Report(Box::new(plan_of(*inner)), code),
        Output::Text(mut text) => {
            text.push_str("pass --yes to apply these fixes\n");
            Output::Text(text)
        }
        other => other,
    }
}
