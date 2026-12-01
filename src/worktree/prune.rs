//! What `agt cleanup` lists for branches and worktree backups: branches already in the default
//! branch by local ancestry alone, and the backups `agt worktree remove` made; and the checkouts
//! whose scratch it sweeps. Nothing here
//! touches the network or runs `lsof`; removing the worktrees of landed work is
//! `agt cleanup --only worktrees`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::backup::{self, Record};
use super::extras;
use super::info;
use super::landed::Scene;
use super::roots;
use crate::core::clock;
use crate::core::error::{Result, ctx};
use crate::git::Repo;

/// A merged branch that `agt cleanup --only worktrees` would delete and no worktree holds.
pub struct Found {
    pub repo: PathBuf,
    pub branch: String,
    /// When the branch's tip was committed, in Unix seconds.
    pub committed: i64,
}

/// A worktree backup `agt worktree remove` made.
pub struct Backup {
    pub id: String,
    /// The backup's directory.
    pub dir: PathBuf,
    /// When it was made, as the record states it.
    pub created: String,
}

/// Every worktree backup, oldest first.
pub fn backups() -> Result<Vec<Backup>> {
    Ok(backup::all()?
        .into_iter()
        .map(|(record, dir)| Backup {
            id: record.id,
            dir,
            created: record.created,
        })
        .collect())
}

/// How old a worktree backup must be before `agt cleanup --only worktree-backups` deletes it.
const BACKUP_MIN_DAYS: i64 = 30;

/// Deletes (with `yes`) or lists each worktree backup at least [`BACKUP_MIN_DAYS`] old whose
/// recorded head is in its repository's default branch or a remote branch and that holds
/// nothing beyond that head. An old backup that fails either test, or that cannot be checked,
/// is listed as kept with the reason.
pub fn expire_backups(now: i64, yes: bool) -> Result<Value> {
    let (mut removing, mut kept) = (Vec::new(), Vec::new());
    for (record, path) in backup::all()? {
        let Some(verdict) = expiry(&record, &path, now) else {
            continue;
        };
        let mut row = backup_row(&record, &path);
        match verdict {
            Err(reason) => {
                row["reason"] = json!(reason);
                kept.push(row);
            }
            Ok(evidence) => {
                row["evidence"] = json!(evidence);
                let rows = if still_there(&record, &path, yes, &mut row) {
                    &mut kept
                } else {
                    &mut removing
                };
                rows.push(row);
            }
        }
    }
    let key = if yes { "removed" } else { "remove" };
    Ok(json!({ key: removing, "kept": kept }))
}

/// `None` for a backup younger than [`BACKUP_MIN_DAYS`]; else its evidence for deletion or the
/// reason it stays.
fn expiry(record: &Record, path: &Path, now: i64) -> Option<std::result::Result<String, String>> {
    match clock::parse(&record.created) {
        Ok(made) if now - made < BACKUP_MIN_DAYS * clock::SECS_PER_DAY => None,
        Ok(_) => Some(landed(record).and_then(|evidence| spare(record, path).map(|()| evidence))),
        Err(error) => Some(Err(format!("its created time cannot be read: {error}"))),
    }
}

fn backup_row(record: &Record, path: &Path) -> Value {
    json!({
        "id": record.id,
        "created": record.created,
        "repository": record.repository,
        "head": record.head,
        "backup": path,
    })
}

/// Deletes the backup when `yes`. `true`, with the reason set on `row`, when it is still there.
/// A backup that vanished since it was listed is as good as deleted.
fn still_there(record: &Record, path: &Path, yes: bool, row: &mut Value) -> bool {
    if yes
        && let Err(error) = backup::delete(record, path)
        && path.exists()
    {
        row["reason"] = json!(format!("not deleted: {error}"));
        return true;
    }
    false
}

/// Why the head of `record` is safe to lose with its backup, or why the backup stays.
fn landed(record: &Record) -> std::result::Result<String, String> {
    let head = &record.head;
    if !record.repository.is_dir() {
        return Err("its repository is gone".into());
    }
    if head.is_empty() || !head.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("its recorded head is not a commit id".into());
    }
    let repo = Repo::at(&record.repository);
    let unchecked = |error: crate::core::error::Error| format!("cannot check its head: {error}");
    if let Some(default) = repo.find_default_branch(None).map_err(unchecked)?
        && repo.is_ancestor(head, &default).map_err(unchecked)?
    {
        return Ok(format!("its head is in {default}"));
    }
    let remote = repo
        .git(&[
            "for-each-ref",
            "--contains",
            head,
            "--format=%(refname:short)",
            "refs/remotes",
        ])
        .map_err(unchecked)?;
    remote
        .lines()
        .find(|name| !name.ends_with("/HEAD") && name.contains('/'))
        .map(|name| format!("its head is in {name}"))
        .ok_or_else(|| "its head is in no default or remote branch".into())
}

/// Whether the backup at `path` is safe to lose: it holds no change, file or deletion beyond
/// its head, so git already has all of it. Else the reason it stays.
fn spare(record: &Record, path: &Path) -> std::result::Result<(), String> {
    match extras::beyond_head(record, path) {
        Ok(None) => Ok(()),
        Ok(Some(reason)) => Err(reason),
        Err(error) => Err(format!("cannot check what it holds: {error}")),
    }
}

/// The candidates of every repository under the configured roots, in repository order. A
/// repository git cannot read adds a warning and no candidates.
pub fn candidates(warnings: &mut Vec<String>) -> Result<Vec<Found>> {
    let mut found = Vec::new();
    for root in roots::repositories()? {
        match of(&Repo::at(&root)) {
            Ok(mut here) => found.append(&mut here),
            Err(error) => warnings.push(format!("{}: {error}", root.display())),
        }
    }
    Ok(found)
}

/// The repositories under the configured roots, then the one holding the current directory.
pub fn repositories_and_current() -> Result<Vec<PathBuf>> {
    let mut found = roots::repositories()?;
    if let Ok(here) = Repo::discover() {
        found.push(here.root().to_path_buf());
    }
    Ok(found)
}

/// Every checkout, main and linked, of [`repositories_and_current`] where git tracks nothing
/// under `path`.
pub fn untracked_checkouts(path: &str) -> Result<Vec<PathBuf>> {
    let mut found: Vec<PathBuf> = repositories_and_current()?
        .into_iter()
        .filter_map(|root| Repo::at(root).worktrees().ok())
        .flatten()
        .filter(|worktree| !worktree.bare && !worktree.prunable)
        .filter_map(|worktree| std::fs::canonicalize(worktree.path).ok())
        .collect();
    found.sort();
    found.dedup();
    found.retain(|checkout| {
        Repo::at(checkout)
            .git(&["ls-files", "-z", "--", path])
            .is_ok_and(|tracked| tracked.is_empty())
    });
    Ok(found)
}

fn of(repo: &Repo) -> Result<Vec<Found>> {
    let Some(scene) = Scene::read(repo)? else {
        return Ok(Vec::new());
    };
    let main = info::real(&scene.main().path)?;
    let mut found = Vec::new();
    for local in scene.local_findings(repo)? {
        if !local.finding.verdict.landed() || local.worktree.is_some() {
            continue;
        }
        if let Some(branch) = local.branch {
            let tip = format!("refs/heads/{branch}");
            let committed = repo.git(&["log", "-1", "--format=%ct", &tip])?;
            let committed = committed
                .trim()
                .parse()
                .map_err(ctx(format!("read the commit time of {tip}")))?;
            found.push(Found {
                repo: main.clone(),
                branch,
                committed,
            });
        }
    }
    Ok(found)
}
