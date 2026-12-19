//! `agt cleanup`: one pass over what agents leave behind. Store documents follow each domain's
//! own rule for what is expired and are deleted only under that item's lock, skipping what is
//! busy. Cache files go by age, orphan processes by their gone session, and the rest is only
//! listed.

mod apply;
mod files;
mod manual;
mod plan;
mod procs;
mod saved;

use clap::{Args, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::core::clock;
use crate::core::error::{Result, usage};
use crate::core::output::Output;
use crate::store::prune::PRUNE_AFTER_SECS;
use crate::worktree;

#[derive(Args)]
#[command(
    args_conflicts_with_subcommands = true,
    after_help = "\
Examples:
  agt cleanup                         # prints the plan and its id, deletes nothing
  agt cleanup --yes --plan cp-k3x9a2bq  # deletes only what that plan listed
  agt cleanup --yes                   # deletes what a fresh scan finds, listed or not
  agt cleanup --kind reviews,issues --yes
  agt cleanup --kind worktrees --worktree feat/login --yes
  agt cleanup count                   # how many leftovers await a manual removal"
)]
pub struct Cli {
    /// Deletes what a fresh scan finds, not only what an earlier plan listed. Without `--yes`,
    /// nothing is deleted; the plan is printed and saved.
    #[arg(long)]
    yes: bool,
    /// With `--yes`, act only on the items the plan with this id listed. The plan is valid for a
    /// day; anything else the scan finds is skipped. The plan fixes the kinds and worktree
    /// flags, so `--kind` and those flags are refused. `--worktree` may still narrow it.
    #[arg(
        long,
        value_name = "ID",
        requires = "yes",
        conflicts_with_all = ["only", "count", "all", "dirty", "recent", "stop_daemons"]
    )]
    plan: Option<String>,
    /// Limit the pass to these kinds of thing; comma separated or repeated. Default: all but
    /// `worktrees` and `worktree-backups`. `--yes` signals processes only when `processes` is
    /// named here.
    #[arg(
        long = "kind",
        alias = "only",
        value_enum,
        value_name = "KIND",
        value_delimiter = ','
    )]
    only: Vec<Only>,
    /// Same as `cleanup count`.
    #[arg(long, hide = true, conflicts_with_all = ["yes", "only"])]
    count: bool,
    #[command(flatten)]
    worktrees: worktree::cleanup::Options,
    #[command(subcommand)]
    command: Option<Sub>,
}

#[derive(Subcommand)]
enum Sub {
    /// Print how many leftovers the last `--yes` run listed for you to remove, from its saved
    /// report. Prints nothing when there are none.
    Count,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Only {
    /// Review targets, `local/` repositories whose targets have all expired, and review lock
    /// files whose document is gone.
    Reviews,
    /// Closed issues, and issue lock files whose document is gone.
    Issues,
    Tasks,
    /// `agt check run` passes older than the 7-day output logs they point at.
    Checks,
    /// agt's own pre-migration backups and unfinished backup copies.
    Backups,
    /// Long-output copies in `agents/output` untouched for 7 days. `agents/scratch`, each
    /// checkout's `.cache/agents/scratch` and Claude Code session scratchpads untouched for 30
    /// days. `agents/transcript-calls` entries untouched for 30 days. Browser temp profiles in
    /// `/tmp` untouched for a day (Playwright artifacts and traces: 7 days).
    Files,
    /// Processes a gone Claude Code session started, a day or more old; browser servers and
    /// pipe-mode browsers after 5 minutes once their parent is gone (adopted by init), with or
    /// without a session marker, and what they started.
    Processes,
    /// Merged branches, other backups, old Codex releases and Playwright builds, once 30 days
    /// old: listed, never deleted. `--yes` saves the list to a report.
    Manual,
    /// Worktrees and local branches whose work landed in the default branch, in the current
    /// repository. Only when named: `--yes` then removes each worktree after a snapshot
    /// backup and deletes its branch.
    Worktrees,
    /// Worktree backups, archives and older directory backups, 30 days old or more. Each must
    /// have a recorded head in the default branch or a remote branch. It must also hold nothing
    /// beyond that head. That means no changed, extra, copied or deleted file. It also means no
    /// sparse-checkout or per-worktree config. Only when named: `--yes` then deletes them. An
    /// older backup that fails a test stays, listed with its reason. A younger one is not listed.
    WorktreeBackups,
}

impl Cli {
    /// Whether the call asks for the count of leftovers: `cleanup count` or its old flag.
    fn counts(&self) -> bool {
        self.count || self.command.is_some()
    }
}

/// The text of `cleanup count`.
fn saved_count_output() -> Result<Output> {
    Ok(Output::Text(match manual::saved_count()? {
        Some((count, path)) if count > 0 => {
            format!("agt: {count} cleanup candidates in {}\n", path.display())
        }
        _ => String::new(),
    }))
}

pub fn run(cli: Cli) -> Result<Output> {
    let counts = cli.counts();
    let saved = match &cli.plan {
        Some(id) => Some(saved::Saved::load(id, clock::now_secs()?)?),
        None => None,
    };
    let mut worktrees = cli.worktrees;
    let kinds = match &saved {
        Some(saved) => {
            worktrees.replay(saved.scope(), saved.rows());
            saved.kinds().to_vec()
        }
        None => cli.only,
    };
    let sweep = kinds.contains(&Only::Worktrees);
    if !sweep && let Some(flag) = worktrees.flag_given() {
        return usage(format!("{flag} needs --kind worktrees"));
    }
    if counts {
        return saved_count_output();
    }
    // The sweep runs first: its error (such as no repository here) then stops the pass before
    // anything is deleted, and the manual list below no longer shows what it removed.
    worktrees.yes = cli.yes;
    let mut listed = Vec::new();
    let mut worktrees_report = if sweep {
        let (report, rows) = worktree::cleanup::run(&worktrees)?;
        listed.extend(rows);
        Some(report)
    } else {
        None
    };
    let now = clock::now_secs()?;
    let backups = if kinds.contains(&Only::WorktreeBackups) {
        let (report, rows) = worktree::prune::expire_backups(now, cli.yes, worktrees.plan())?;
        listed.extend(rows);
        Some(report)
    } else {
        None
    };
    let (mut plan, candidates) = build_plan(&kinds, now)?;
    let signal = kinds.contains(&Only::Processes);
    let outcome = cli
        .yes
        .then(|| apply::run(&plan, now, signal, saved.as_ref()));
    let plan_id = match &saved {
        Some(saved) => Some(saved.id().to_owned()),
        None if cli.yes => None,
        None => save_preview(&kinds, worktrees.scope(), &mut plan, listed),
    };
    let mut report = json!({
        "dry_run": !cli.yes,
        "now": clock::format(now),
        "retention_days": PRUNE_AFTER_SECS / clock::SECS_PER_DAY,
        "plan": plan.json(),
        "totals": plan.totals(),
        "warnings": plan.warnings,
    });
    if let Some(map) = report.as_object_mut() {
        if let Some(outcome) = outcome {
            map.extend(outcome.json());
        }
        if let Some(id) = &plan_id {
            add_plan_id(map, worktrees_report.as_mut(), id, cli.yes);
        }
        if let Some(worktrees) = worktrees_report {
            map.insert("worktrees".into(), worktrees);
        }
        if let Some(backups) = backups {
            map.insert("worktree_backups".into(), backups);
        }
        if let Some(candidates) = &candidates {
            add_manual(map, candidates, now, cli.yes);
        }
    }
    Ok(Output::Json(report))
}

/// Scans what `kinds` selects into a plan. Empty `kinds` selects everything but worktrees and
/// their backups, manual candidates included.
fn build_plan(kinds: &[Only], now: i64) -> Result<(plan::Plan, Option<Vec<manual::Candidate>>)> {
    // Removing worktrees, or deleting branches or backups, is never in the default pass.
    let only = |kind: Only| {
        kinds.contains(&kind)
            || (kinds.is_empty() && !matches!(kind, Only::Worktrees | Only::WorktreeBackups))
    };
    let mut plan = plan::Plan::default();
    if only(Only::Reviews) {
        plan.reviews(now)?;
    }
    if only(Only::Issues) {
        plan.issues(now)?;
    }
    if only(Only::Checks) {
        plan.checks(now)?;
    }
    if only(Only::Tasks) {
        plan.tasks(now)?;
    }
    if only(Only::Backups) {
        plan.backups(now)?;
    }
    if only(Only::Files) {
        plan.output(now)?;
        plan.scratch(now)?;
        plan.transcript_costs(now)?;
        plan.browser_profiles(now)?;
    }
    if only(Only::Processes) {
        plan.processes(now)?;
    }
    let candidates = if only(Only::Manual) {
        Some(plan.manual(now)?)
    } else {
        None
    };
    Ok((plan, candidates))
}

/// Adds the plan id to the report. A preview also adds the confirming command to the report
/// and the worktree sweep's section.
fn add_plan_id(
    map: &mut serde_json::Map<String, Value>,
    worktrees: Option<&mut Value>,
    id: &str,
    yes: bool,
) {
    map.insert("plan_id".into(), json!(id));
    if yes {
        return;
    }
    let next = format!("agt cleanup --yes --plan {id}");
    if let Some(worktrees) = worktrees.and_then(Value::as_object_mut) {
        worktrees.insert("next".into(), json!(next));
    }
    map.insert("next".into(), json!(next));
}

/// Saves what the preview listed and returns its plan id. If the save fails, it only warns;
/// the preview is still the main result.
fn save_preview(
    kinds: &[Only],
    scope: worktree::cleanup::Scope,
    plan: &mut plan::Plan,
    listed: Vec<worktree::cleanup::Row>,
) -> Option<String> {
    let saved = saved::Saved::new(kinds, scope, plan, listed)
        .and_then(|saved| saved.save(&mut plan.warnings).map(|()| saved));
    match saved {
        Ok(saved) => Some(saved.id().to_owned()),
        Err(error) => {
            plan.warnings.push(format!("plan not saved: {error}"));
            None
        }
    }
}

/// Adds the manual list to the report; with `--yes` it also saves the list. What was already
/// deleted must still be reported, so a failed save only warns.
fn add_manual(
    map: &mut serde_json::Map<String, Value>,
    candidates: &[manual::Candidate],
    now: i64,
    yes: bool,
) {
    map.insert("manual".into(), manual::json(candidates));
    if !yes {
        return;
    }
    match manual::save(candidates, now) {
        Ok(path) => {
            map.insert("manual_report".into(), json!(path));
        }
        Err(error) => {
            if let Some(Value::Array(warnings)) = map.get_mut("warnings") {
                warnings.push(json!(format!("manual report not saved: {error}")));
            }
        }
    }
}
