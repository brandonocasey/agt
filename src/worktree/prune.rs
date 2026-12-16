//! What `agt cleanup` lists for branches and worktree backups: branches already in the default
//! branch by local ancestry alone, and the backups `agt worktree remove` made; and the checkouts
//! whose scratch it sweeps. Nothing here
//! touches the network or runs `lsof`; removing the worktrees of landed work is
//! `agt cleanup --only worktrees`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::{Value, json};

use super::backup::{self, Record};
use super::cleanup::{Row, Rows};
use super::extras;
use super::gate;
use super::info;
use super::landed::Scene;
use super::roots;
use crate::core::clock;
use crate::core::error::{Result, ctx};
use crate::core::parallel::{parallel, workers};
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

/// Lists each worktree backup at least [`BACKUP_MIN_DAYS`] old that may go, and deletes it
/// with `yes`. A backup may go when its head is in its repository's default branch or a remote
/// branch, and it holds nothing beyond that head. An old backup that fails either test, or
/// cannot be checked, is listed as kept with the reason. With `plan`, a backup it did not list
/// is kept too. Also returns the backups it listed.
pub fn expire_backups(now: i64, yes: bool, plan: Option<&Rows>) -> Result<(Value, Vec<Row>)> {
    let (mut removing, mut kept, mut planned) = (Vec::new(), Vec::new(), Vec::new());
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
                let listed = Row::Backup {
                    id: record.id.clone(),
                    path: path.clone(),
                };
                let failure = if yes {
                    plan.and_then(|rows| rows.refusal(&listed))
                        .or_else(|| delete_failure(&record, &path))
                } else {
                    None
                };
                match failure {
                    Some(reason) => {
                        row["reason"] = json!(reason);
                        kept.push(row);
                    }
                    None => {
                        removing.push(row);
                        planned.push(listed);
                    }
                }
            }
        }
    }
    let key = if yes { "removed" } else { "remove" };
    Ok((json!({ key: removing, "kept": kept }), planned))
}

/// `None` for a backup younger than [`BACKUP_MIN_DAYS`].
/// Otherwise its evidence for deletion, or the reason it stays.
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

/// Deletes the backup, and returns why it is still there if that failed.
/// A backup that vanished since it was listed counts as deleted.
fn delete_failure(record: &Record, path: &Path) -> Option<String> {
    let error = backup::delete(record, path).err()?;
    path.exists().then(|| format!("not deleted: {error}"))
}

/// Evidence that `record`'s head is landed, or why the backup stays.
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
    let remote = gate::branches_holding(&repo, head, &["refs/remotes"]).map_err(unchecked)?;
    remote
        .iter()
        .find(|name| !name.ends_with("/HEAD") && name.contains('/'))
        .map(|name| format!("its head is in {name}"))
        .ok_or_else(|| "its head is in no default or remote branch".into())
}

/// `Ok` when the backup at `path` holds nothing beyond its head, so git has all of it.
/// Otherwise the reason it stays.
fn spare(record: &Record, path: &Path) -> std::result::Result<(), String> {
    match extras::beyond_head(record, path) {
        Ok(None) => Ok(()),
        Ok(Some(reason)) => Err(reason),
        Err(error) => Err(format!("cannot check what it holds: {error}")),
    }
}

/// The repositories one run scans: those under the configured roots, then the one holding
/// the current directory when it is none of them. Each `Repo` reads its worktree list once
/// however many kinds ask.
pub struct Repositories {
    repos: Vec<Repo>,
    /// How many of `repos` come from the roots.
    roots: usize,
    /// The warning for a current repository git cannot read, which is left out of `repos`.
    skipped: Option<String>,
    mains: OnceLock<Vec<usize>>,
}

impl Repositories {
    /// A current repository git cannot read is left out; [`Self::take_skipped_current`] says why.
    pub fn read() -> Result<Self> {
        let mut repos: Vec<Repo> = roots::repositories()?.into_iter().map(Repo::at).collect();
        let roots = repos.len();
        let (current, skipped) = match current_repository() {
            Ok(current) => (current, None),
            Err(warning) => (None, Some(warning)),
        };
        if let Some(current) = current.map(|dir| std::fs::canonicalize(&dir).unwrap_or(dir))
            && !repos.iter().any(|repo| repo.root() == current)
        {
            repos.push(Repo::at(current));
        }
        Ok(Self {
            repos,
            roots,
            skipped,
            mains: OnceLock::new(),
        })
    }

    /// The warning for a current repository git cannot read, with git's message; `None` once
    /// taken, so a run reports it once.
    pub fn take_skipped_current(&mut self) -> Option<String> {
        self.skipped.take()
    }

    /// The repositories under the configured roots.
    fn roots(&self) -> &[Repo] {
        &self.repos[..self.roots]
    }

    /// One `Repo` per main checkout, the first of each; one whose main checkout git cannot
    /// name is left out.
    pub fn main_checkouts(&self) -> impl Iterator<Item = &Repo> {
        let mains = self.mains.get_or_init(|| {
            let roots = parallel(&self.repos, workers(), |repo| {
                repo.main_checkout_root().ok()
            });
            let mut seen = BTreeSet::new();
            roots
                .into_iter()
                .enumerate()
                .filter_map(|(index, root)| seen.insert(root?).then_some(index))
                .collect()
        });
        mains.iter().map(|&index| &self.repos[index])
    }
}

/// The candidates of every repository under the configured roots, in repository order. A
/// repository git cannot read adds a warning and no candidates.
pub fn candidates(repositories: &Repositories, warnings: &mut Vec<String>) -> Vec<Found> {
    let mut found = Vec::new();
    let roots = repositories.roots();
    let results = parallel(roots, workers(), of);
    for (repo, result) in roots.iter().zip(results) {
        match result {
            Ok(mut here) => found.append(&mut here),
            Err(error) => warnings.push(format!("{}: {error}", repo.root().display())),
        }
    }
    found
}

/// The root of the repository holding the current directory; `None` outside any work tree.
/// A repository git cannot read is the warning, with git's message.
fn current_repository() -> std::result::Result<Option<PathBuf>, String> {
    match Repo::try_discover() {
        Ok(here) => Ok(here.map(|repo| repo.root().to_path_buf())),
        Err(error) => Err(format!("current repository skipped: {error}")),
    }
}

/// Main and linked checkouts of `repositories` with `path` on disk and nothing tracked under it.
pub fn untracked_checkouts(path: &str, repositories: &Repositories) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = parallel(&repositories.repos, workers(), Repo::worktrees_once)
        .into_iter()
        .filter_map(std::result::Result::ok)
        .flatten()
        .filter(|worktree| !worktree.bare && !worktree.prunable)
        .filter_map(|worktree| std::fs::canonicalize(worktree.path).ok())
        // Without the path there is nothing to ask git about. One that cannot be read stays, so
        // the caller reports why.
        .filter(|checkout| {
            !matches!(
                checkout.join(path).symlink_metadata(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound
            )
        })
        .collect();
    found.sort();
    found.dedup();
    let untracked = parallel(&found, workers(), |checkout| {
        Repo::at(checkout)
            .git(&["ls-files", "-z", "--", path])
            .is_ok_and(|tracked| tracked.is_empty())
    });
    // `parallel` keeps the item order, so each answer belongs to the checkout at its index.
    let mut untracked = untracked.into_iter();
    found.retain(|_| untracked.next() == Some(true));
    found
}

fn of(repo: &Repo) -> Result<Vec<Found>> {
    let Some(scene) = Scene::read_listed(repo, repo.worktrees_once()?)? else {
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
