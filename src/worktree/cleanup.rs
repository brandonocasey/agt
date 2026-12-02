//! `agt cleanup --only worktrees`: remove worktrees and delete local branches whose work
//! already landed in the default branch. Never touches a remote or a PR. Tracked edits go to a
//! snapshot backup, untracked files go only with `--dirty`, and ignored files never keep a
//! worktree. A branch whose merge cannot be proven stays. It also clears ignored dependency and
//! build-cache directories (`node_modules/`, `target/`) from inactive kept worktrees. The
//! worktree and its branch stay.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use clap::Args;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::idle::{Allow, Cwds, blocker, note_listed};
use super::landed::{Finding, Scene, Verdict, recent};
use super::remove::{Untracked, refuse, removal};
use super::{info, nested, roots};
use crate::core::clock;
use crate::core::config::Config;
use crate::core::error::Result;
use crate::forge::auto::Offline;
use crate::forge::landed::Source;
use crate::git::{Repo, Worktree};
use crate::store::prune::backups::tree_size;

/// The `agt cleanup` flags of the `worktrees` kind; each needs `--only worktrees`.
#[derive(Args)]
#[command(next_help_heading = "Worktrees (with --only worktrees)")]
pub struct Options {
    /// Sweep every repository under the configured roots (`[worktree] roots` in the agt
    /// config), not only the current one.
    #[arg(long = "all-repos")]
    all: bool,
    /// Set from `agt cleanup --yes`.
    #[arg(skip)]
    pub yes: bool,
    /// Set from `agt cleanup --plan`: acts only on the rows that plan listed.
    #[arg(skip)]
    plan: Option<Rows>,
    /// Also remove worktrees with uncommitted work: tracked edits stay in the snapshot backup,
    /// but untracked files are lost. Ignored files never keep a worktree.
    #[arg(long)]
    dirty: bool,
    /// Also remove worktrees where something changed in the last 3 days.
    #[arg(long)]
    recent: bool,
    /// Stop the `eslint_d` and `prettierd` daemons running in a worktree before removing it.
    /// No other process is stopped.
    #[arg(long)]
    stop_daemons: bool,
    /// Act only on this branch or worktree path (repeatable). Each must still qualify as
    /// the plan said; a named row that does not is reported as skipped, and an unnamed
    /// row is never touched.
    #[arg(long = "worktree", id = "worktree", value_name = "BRANCH-OR-PATH")]
    only: Vec<String>,
}

/// The worktree flags a preview ran with, which `agt cleanup --plan` replays.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Scope {
    all: bool,
    dirty: bool,
    recent: bool,
    stop_daemons: bool,
}

/// One row of a worktree or backup preview, by its full identity.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Row {
    Worktree {
        repository: PathBuf,
        branch: Option<String>,
        path: PathBuf,
    },
    Branch {
        repository: PathBuf,
        branch: String,
    },
    Cache {
        path: PathBuf,
    },
    Backup {
        id: String,
        path: PathBuf,
    },
}

/// The rows the preview `id` listed.
pub struct Rows {
    id: String,
    rows: HashSet<Row>,
}

impl Rows {
    pub fn new(id: String, rows: HashSet<Row>) -> Self {
        Self { id, rows }
    }

    /// Why a confirmed run must leave `row` alone, `None` when the preview listed it.
    pub fn refusal(&self, row: &Row) -> Option<String> {
        (!self.rows.contains(row)).then(|| not_in_plan(&self.id))
    }
}

/// The reason for an item that a confirmed run found and the preview `id` did not list.
pub fn not_in_plan(id: &str) -> String {
    format!("not in plan {id}")
}

impl Options {
    pub fn scope(&self) -> Scope {
        Scope {
            all: self.all,
            dirty: self.dirty,
            recent: self.recent,
            stop_daemons: self.stop_daemons,
        }
    }

    /// Takes the flags of an earlier preview and acts only on the rows it listed.
    pub fn replay(&mut self, scope: Scope, plan: Rows) {
        self.all = scope.all;
        self.dirty = scope.dirty;
        self.recent = scope.recent;
        self.stop_daemons = scope.stop_daemons;
        self.plan = Some(plan);
    }

    pub fn plan(&self) -> Option<&Rows> {
        self.plan.as_ref()
    }

    fn refusal(&self, row: &Row) -> Option<String> {
        self.plan()?.refusal(row)
    }

    /// The first worktree flag given, for the error when `--only worktrees` is missing.
    pub fn flag_given(&self) -> Option<&'static str> {
        [
            (self.all, "--all-repos"),
            (self.dirty, "--dirty"),
            (self.recent, "--recent"),
            (self.stop_daemons, "--stop-daemons"),
            (!self.only.is_empty(), "--worktree"),
        ]
        .into_iter()
        .find_map(|(given, flag)| given.then_some(flag))
    }
}

/// The rows `--only` names.
struct Only {
    names: Vec<String>,
    /// Each name read as a path, resolved when it exists.
    paths: Vec<PathBuf>,
}

impl Only {
    fn new(names: &[String]) -> Self {
        let paths = names
            .iter()
            .map(|name| std::fs::canonicalize(name).unwrap_or_else(|_| PathBuf::from(name)))
            .collect();
        Self {
            names: names.to_vec(),
            paths,
        }
    }

    /// The indexes of the names that name a row with this `branch` or worktree `path`.
    fn hits(&self, branch: Option<&str>, path: Option<&Path>) -> Vec<usize> {
        let real = path.and_then(|path| info::real(path).ok());
        (0..self.names.len())
            .filter(|index| {
                branch == Some(self.names[*index].as_str())
                    || real.as_ref() == Some(&self.paths[*index])
            })
            .collect()
    }
}

/// What a sweep of one repository found.
#[derive(Default)]
struct Report {
    remove: Vec<Value>,
    delete: Vec<Value>,
    kept: Vec<Value>,
    /// Inactive worktrees whose cache directories are cleared (or would be).
    caches: Vec<Value>,
    warnings: Vec<String>,
    /// The indexes of the `--only` names that matched a row of this repository.
    hit: Vec<usize>,
    /// The rows a preview listed.
    planned: Vec<Row>,
}

/// The report, and the rows a preview listed.
pub fn run(cli: &Options) -> Result<(Value, Vec<Row>)> {
    let repos: Vec<Repo> = if cli.all {
        roots::repositories()?.into_iter().map(Repo::at).collect()
    } else {
        vec![Repo::discover()?]
    };
    let only = Only::new(&cli.only);
    let mut hit = vec![false; cli.only.len()];
    let mut cwds = Cwds::new(cli.stop_daemons);
    let mut rows = Vec::new();
    let mut planned = Vec::new();
    for repo in repos {
        let swept = info::main_checkout(&repo)
            .and_then(|main| sweep(&repo, cli, &only, &mut cwds).map(|report| (main.path, report)));
        let (main, mut report) = match swept {
            Ok(done) => done,
            Err(error) if cli.all => (
                repo.root().to_owned(),
                Report {
                    warnings: vec![error.to_string()],
                    ..Report::default()
                },
            ),
            Err(error) => return Err(error),
        };
        for index in &report.hit {
            hit[*index] = true;
        }
        planned.append(&mut report.planned);
        let (removed, deleted) = if cli.yes {
            ("removed", "deleted")
        } else {
            ("remove", "delete")
        };
        rows.push(json!({
            "repository": main,
            removed: report.remove,
            deleted: report.delete,
            // A named row that does not qualify is skipped; without `--only` it is kept.
            if cli.only.is_empty() { "kept" } else { "skipped" }: report.kept,
            "caches": report.caches,
            "warnings": report.warnings,
        }));
    }
    let mut out = json!({ "plan": !cli.yes, "repositories": rows });
    if !cli.only.is_empty() {
        let unmatched: Vec<Value> = cli
            .only
            .iter()
            .zip(&hit)
            .filter(|(_, hit)| !**hit)
            .map(|(name, _)| {
                json!({
                    "name": name,
                    "reason": "no candidate branch or worktree has this name or path (it may be protected, unknown or already gone)",
                })
            })
            .collect();
        out["skipped"] = json!(unmatched);
    }
    if !cli.yes {
        out["next"] = json!("pass --yes to remove and delete");
    }
    Ok((out, planned))
}

/// What one sweep of a repository reads once and every row needs.
struct Sweep<'a> {
    repo: &'a Repo,
    cli: &'a Options,
    only: &'a Only,
    scene: Scene,
    sources: Vec<Source>,
    /// The main checkout, resolved.
    main: PathBuf,
    /// The repository at the main checkout, which deletes branches.
    shared: Repo,
}

fn sweep(repo: &Repo, cli: &Options, only: &Only, cwds: &mut Cwds) -> Result<Report> {
    let mut report = Report::default();
    let Some(scene) = Scene::read(repo)? else {
        report.warnings.push("no default branch found".into());
        return Ok(report);
    };
    let sources = if Offline::current().is_set() {
        Vec::new()
    } else {
        match Config::load_for_repo(repo) {
            Ok(config) => Source::trackers(repo, &config)?,
            // A bad config is reported per row by the hooks; the plan goes on with local evidence only.
            Err(error) => {
                report
                    .warnings
                    .push(format!("no forge evidence checked: {error}"));
                Vec::new()
            }
        }
    };
    let main = info::real(&scene.main().path)?;
    // Read before the first row is acted on, so a failure here loses no row.
    let branches = scene.branches(repo)?;
    let sweep = Sweep {
        repo,
        cli,
        only,
        shared: Repo::at(&main),
        main,
        scene,
        sources,
    };
    // A failing row warns and the sweep goes on. Rows already acted on stay.
    for entry in sweep
        .scene
        .entries
        .iter()
        .skip(1)
        .filter(|e| e.branch.is_none())
    {
        if let Err(error) = sweep.sweep_detached(entry, cwds, &mut report) {
            report
                .warnings
                .push(format!("{}: {error}", entry.path.display()));
        }
    }
    for (branch, tip) in &branches {
        if let Err(error) = sweep.sweep_branch(branch, tip, cwds, &mut report) {
            report.warnings.push(format!("{branch}: {error}"));
        }
    }
    sweep.clear_caches(cwds, &mut report);
    Ok(report)
}

impl Sweep<'_> {
    /// Deletes, or plans to delete, ignored dependency and build-cache directories of each kept,
    /// inactive worktree. Tracked, untracked and other ignored files, the worktree and its branch
    /// are untouched.
    fn clear_caches(&self, cwds: &mut Cwds, report: &mut Report) {
        for entry in self.scene.entries.iter().skip(1) {
            if let Err(error) = self.clear_cache(entry, cwds, report) {
                let name = entry
                    .branch
                    .clone()
                    .unwrap_or_else(|| entry.path.display().to_string());
                let warning = format!("{name}: {error}");
                // The sweep of the same row may have reported the same failure.
                if !report.warnings.contains(&warning) {
                    report.warnings.push(warning);
                }
            }
        }
    }

    fn clear_cache(&self, entry: &Worktree, cwds: &mut Cwds, report: &mut Report) -> Result<()> {
        let named = self.only.hits(entry.branch.as_deref(), Some(&entry.path));
        if !self.cli.only.is_empty() && named.is_empty() {
            return Ok(());
        }
        if entry.unborn() || !entry.path.exists() || self.scene.holds_cwd(&entry.path) {
            return Ok(());
        }
        let real = info::real(&entry.path)?;
        let gone = report
            .remove
            .iter()
            .filter_map(|row| row["path"].as_str())
            .any(|path| real.starts_with(path));
        if gone
            || refuse(&self.scene.entries, &real, &self.main).is_err()
            || cwds.busy(&real).is_some()
            || !cwds.daemons(&real).is_empty()
            || recent(&real, clock::now_secs()?)?
        {
            return Ok(());
        }
        let mut caches = info::caches(&real)?;
        // Deleting a folder that holds a linked worktree would delete that worktree unbacked.
        for inner in nested::linked_inside(&self.main, &real)? {
            caches.retain(|cache| !inner.path.starts_with(real.join(cache)));
        }
        caches.retain(|cache| {
            let Some(reason) = self.cli.refusal(&Row::Cache {
                path: real.join(cache),
            }) else {
                return true;
            };
            report.kept.push(json!({
                "branch": entry.branch,
                "path": real.join(cache),
                "verdict": null,
                "reason": reason,
            }));
            false
        });
        if caches.is_empty() {
            return Ok(());
        }
        report.hit.extend(named);
        let sizes: Vec<u64> = caches
            .iter()
            .map(|cache| tree_size(&real.join(cache)))
            .collect();
        let bytes: u64 = sizes.iter().sum();
        let mut row = json!({
            "path": real,
            "branch": entry.branch,
            "caches": caches,
            "bytes": bytes,
        });
        if !self.cli.yes {
            row["action"] =
                json!("delete these ignored cache directories; the worktree and its branch stay");
            report.planned.extend(caches.iter().map(|cache| Row::Cache {
                path: real.join(cache),
            }));
            report.caches.push(row);
            return Ok(());
        }
        let (mut cleared, mut freed) = (Vec::new(), 0);
        for (cache, size) in caches.iter().zip(&sizes) {
            let dir = real.join(cache);
            eprintln!("agt: removing {}", dir.display());
            match fs::remove_dir_all(&dir) {
                Ok(()) => {
                    cleared.push(cache.clone());
                    freed += size;
                }
                Err(error) => report.warnings.push(format!("{}: {error}", dir.display())),
            }
        }
        row["caches"] = json!(cleared);
        row["bytes"] = json!(freed);
        report.caches.push(row);
        Ok(())
    }

    /// A linked worktree on a detached HEAD.
    fn sweep_detached(&self, entry: &Worktree, cwds: &mut Cwds, report: &mut Report) -> Result<()> {
        let named = self.only.hits(None, Some(&entry.path));
        if !self.cli.only.is_empty() && named.is_empty() {
            return Ok(());
        }
        report.hit.extend(named);
        if self.scene.holds_cwd(&entry.path) {
            if !self.cli.only.is_empty() {
                report.kept.push(json!({
                    "branch": null,
                    "path": entry.path,
                    "tip": entry.head,
                    "verdict": null,
                    "reason": "the current directory is inside it; run from elsewhere",
                }));
            }
            return Ok(());
        }
        let verdict = self.scene.detached(self.repo, &entry.head)?;
        let subject = Subject {
            branch: None,
            tip: &entry.head,
            finding: &verdict,
        };
        if verdict.verdict.landed() {
            remove_worktree(
                &self.scene,
                entry,
                &self.main,
                &subject,
                self.cli,
                cwds,
                report,
            )?;
        } else {
            report
                .kept
                .push(kept(&subject, Some(&entry.path), &verdict.evidence));
        }
        Ok(())
    }

    /// A local branch and the worktree that has it checked out, if any.
    fn sweep_branch(
        &self,
        branch: &str,
        tip: &str,
        cwds: &mut Cwds,
        report: &mut Report,
    ) -> Result<()> {
        let scene = &self.scene;
        let named = self.only.hits(
            Some(branch),
            scene.worktree_of(branch).map(|e| e.path.as_path()),
        );
        if !self.cli.only.is_empty() && named.is_empty() {
            return Ok(());
        }
        report.hit.extend(named);
        let judged = scene.judge(self.repo, &self.sources, branch, tip)?;
        let finding = match scene.with_matches(self.repo, tip, &judged) {
            Ok(matched) => matched.unwrap_or(judged),
            Err(error) => {
                report
                    .warnings
                    .push(format!("{branch}: commit facts: {error}"));
                judged
            }
        };
        let subject = Subject {
            branch: Some(branch),
            tip,
            finding: &finding,
        };
        if !finding.verdict.landed() {
            report.kept.push(kept(
                &subject,
                scene.worktree_of(branch).map(|e| &e.path),
                &finding.evidence,
            ));
            return Ok(());
        }
        if let Some(entry) = scene.worktree_of(branch)
            && !remove_worktree(scene, entry, &self.main, &subject, self.cli, cwds, report)?
        {
            return Ok(());
        }
        delete_branch(&self.shared, &subject, self.cli, report)
    }
}

/// The branch (or detached HEAD) under judgment.
struct Subject<'a> {
    branch: Option<&'a str>,
    tip: &'a str,
    finding: &'a Finding,
}

fn kept(subject: &Subject, path: Option<&PathBuf>, reason: &str) -> Value {
    kept_as(subject.finding.verdict.as_str(), subject, path, reason)
}

fn kept_as(verdict: &str, subject: &Subject, path: Option<&PathBuf>, reason: &str) -> Value {
    let mut row = json!({
        "branch": subject.branch,
        "path": path,
        "tip": subject.tip,
        "verdict": verdict,
        "reason": reason,
    });
    if let Some(details) = subject.finding.details.as_object() {
        row.as_object_mut()
            .expect("a row is an object")
            .extend(details.clone());
    }
    row
}

/// Removes (or plans to remove) the worktree of a landed subject. `false` when it is kept.
fn remove_worktree(
    scene: &Scene,
    entry: &Worktree,
    main: &Path,
    subject: &Subject,
    cli: &Options,
    cwds: &mut Cwds,
    report: &mut Report,
) -> Result<bool> {
    let path = &entry.path;
    // A worktree in an ignored folder of one removed earlier went with it, and git
    // deregistered it, so it needs no row of its own.
    if let Some(outer) = report
        .remove
        .iter()
        .filter_map(|row| row["path"].as_str())
        .find(|outer| path.starts_with(outer))
    {
        report
            .warnings
            .push(format!("{} goes with {outer}", path.display()));
        return Ok(true);
    }
    let allow = Allow {
        offline: Offline::current().is_set(),
        recent: cli.recent,
        dirty: cli.dirty,
    };
    if let Some(blocker) = blocker(scene, entry, main, allow, cwds)? {
        let verdict = blocker.verdict.unwrap_or(subject.finding.verdict.as_str());
        report
            .kept
            .push(kept_as(verdict, subject, Some(path), &blocker.reason));
        return Ok(false);
    }
    let real = info::real(path)?;
    let planned = Row::Worktree {
        repository: main.to_path_buf(),
        branch: subject.branch.map(str::to_owned),
        path: real.clone(),
    };
    if let Some(reason) = cli.refusal(&planned) {
        report.kept.push(kept(subject, Some(path), &reason));
        return Ok(false);
    }
    report.warnings.extend(cwds.own_in(&real));
    let daemons = cwds.daemons(&real);
    let action = format!(
        "snapshot backup, then git worktree remove --force {}",
        real.display()
    );
    if !cli.yes {
        let mut row = json!({
            "path": real,
            "branch": subject.branch,
            "verdict": subject.finding.verdict.as_str(),
            "evidence": subject.finding.evidence,
            "action": action,
            "ignored_lost": info::lost(&real)?,
            "untracked_lost": info::capped(info::untracked(&real)?),
        });
        note_listed(&mut row, "stop", &daemons);
        match super::hooks::resolve(main) {
            Ok(resolved) => {
                if let Some(untrusted) = resolved.untrusted {
                    row["hooks"] = json!({"untrusted": untrusted});
                }
            }
            Err(error) => row["hooks"] = json!({"error": error.to_string()}),
        }
        report.remove.push(row);
        report.planned.push(planned);
        return Ok(true);
    }
    // A sweep can take minutes; stderr shows each step while stdout keeps the JSON report.
    eprintln!(
        "agt: removing {} ({})",
        real.display(),
        subject.finding.verdict.as_str()
    );
    let stopped = match cwds.stop_daemons(&real) {
        Ok(stopped) => stopped,
        Err(why) => {
            report.kept.push(kept(
                subject,
                Some(path),
                &format!("in use after stopping daemons: {why}"),
            ));
            return Ok(false);
        }
    };
    // No snapshot keeps untracked files: they go only with `--dirty`, and a hook that writes
    // one keeps the worktree.
    let untracked = if cli.dirty {
        Untracked::Drop
    } else {
        Untracked::Refuse
    };
    match removal(main, &real, entry, true, untracked) {
        Ok(done) => {
            let mut row = json!({
                "path": real,
                "branch": subject.branch,
                "id": done["id"],
                "backup": done["backup"],
                "verdict": subject.finding.verdict.as_str(),
                "evidence": subject.finding.evidence,
                "ignored_lost": done["ignored_lost"],
                "untracked_lost": done["untracked_lost"],
            });
            note_listed(&mut row, "stopped", &stopped);
            if done.get("hooks").is_some() {
                row["hooks"] = done["hooks"].clone();
            }
            report.remove.push(row);
            Ok(true)
        }
        Err(error) => {
            report.kept.push(kept(
                subject,
                Some(path),
                &format!("removal failed: {error}"),
            ));
            Ok(false)
        }
    }
}

fn delete_branch(repo: &Repo, subject: &Subject, cli: &Options, report: &mut Report) -> Result<()> {
    let Some(branch) = subject.branch else {
        return Ok(());
    };
    let flag = if subject.finding.verdict == Verdict::Merged {
        "-d"
    } else {
        "-D"
    };
    let mut row = json!({
        "branch": branch,
        "tip": subject.tip,
        "verdict": subject.finding.verdict.as_str(),
        "evidence": subject.finding.evidence,
    });
    let planned = Row::Branch {
        repository: repo.root().to_path_buf(),
        branch: branch.to_owned(),
    };
    if let Some(reason) = cli.refusal(&planned) {
        report.kept.push(kept(subject, None, &reason));
        return Ok(());
    }
    if !cli.yes {
        row["action"] = json!(format!("git branch {flag} {branch}"));
        report.delete.push(row);
        report.planned.push(planned);
        return Ok(());
    }
    if repo.branch_tip(branch)?.as_deref() != Some(subject.tip) {
        report
            .kept
            .push(kept(subject, None, "the branch moved since it was judged"));
        return Ok(());
    }
    eprintln!("agt: deleting branch {branch}");
    match repo.git(&["branch", flag, "--", branch]) {
        Ok(_) => {
            row["restore"] = json!(format!("git branch {branch} {}", subject.tip));
            report.delete.push(row);
        }
        Err(error) => report.kept.push(kept(subject, None, &error.to_string())),
    }
    Ok(())
}
