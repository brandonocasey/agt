mod backup;
mod docs;
pub mod issues;
mod json;
pub mod model;
pub mod prune;
mod repository;
mod schema;
pub mod sidecars;

use std::fs::{self, DirBuilder, File};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use self::docs::read_entries;
use self::schema::{
    REVIEW_MIGRATIONS, Schema, is_target_document, is_target_file, parse_target, read_target,
    read_target_for_write, read_target_intact, write_target,
};
use crate::core::error::{Result, ctx, fail};
use crate::core::local::read_json;
use crate::core::local::{self, lock_file, try_lock_file};
use crate::store::model::{Target, VERSION};

const MAX_KEY: usize = 200;

/// Files left out of a read, each as its key and the warning that says why.
pub type LeftOut = Vec<(String, String)>;

/// A store area with its own directory and schema version, so a change to one cannot break
/// another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Namespace {
    Reviews,
    Issues,
    Tasks,
    Checks,
}

impl Namespace {
    pub const ALL: [Self; 4] = [Self::Reviews, Self::Issues, Self::Tasks, Self::Checks];

    pub fn dir_name(self) -> &'static str {
        match self {
            Self::Reviews => "reviews",
            Self::Issues => "issues",
            Self::Tasks => "tasks",
            Self::Checks => "checks",
        }
    }

    fn schema(self) -> Schema {
        match self {
            Self::Reviews => Schema {
                version: VERSION,
                migrations: REVIEW_MIGRATIONS,
            },
            Self::Issues | Self::Tasks | Self::Checks => Schema {
                version: 1,
                migrations: &[],
            },
        }
    }
}

pub struct Store {
    root: PathBuf,
    local: bool,
    agents: PathBuf,
    backups: PathBuf,
    namespace: Namespace,
    schema: Schema,
    backed_up: AtomicBool,
}

impl Store {
    pub fn open(namespace: Namespace) -> Result<Self> {
        Ok(Self::at(&local::state_home()?, namespace))
    }

    /// The namespace directory, for domains whose documents are not review targets.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The shared backups directory, `agents/backups`.
    pub fn backups_dir(&self) -> &Path {
        &self.backups
    }

    /// Opens `namespace` under the state directory `base` (the parent of `agents`).
    fn at(base: &Path, namespace: Namespace) -> Self {
        let agents = base.join("agents");
        Self {
            root: agents.join(namespace.dir_name()),
            local: false,
            agents: agents.clone(),
            backups: agents.join("backups"),
            namespace,
            schema: namespace.schema(),
            backed_up: AtomicBool::new(false),
        }
    }

    fn write(&self, path: &Path, target: &Target, expected: Option<u64>) -> Result<()> {
        self.backup_before_migration(path)?;
        write_target(path, target, expected, self.schema)
    }

    pub fn repo_dir(&self, repo_key: &str) -> Result<PathBuf> {
        if self.local && self.namespace == Namespace::Reviews {
            return Ok(self.root.clone());
        }
        let mut dir = self.root.clone();
        for part in repo_key.split('/') {
            let part: String = part
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            if part.is_empty() || part.chars().all(|c| c == '.') {
                return fail(format!("invalid repository key: {repo_key}"));
            }
            dir.push(part);
        }
        Ok(dir)
    }

    pub fn relative(&self, dir: &Path) -> String {
        dir.strip_prefix(&self.root)
            .unwrap_or(dir)
            .to_string_lossy()
            .into_owned()
    }

    pub fn load(&self, dir: &Path, key: &str) -> Result<Option<Target>> {
        validate_key(key)?;
        read_target(&doc_path(dir, key), self.schema)
    }

    /// Fails when [`Store::update`] would refuse the target `key` as it is stored, without
    /// writing or locking.
    pub fn check_writable(&self, dir: &Path, key: &str) -> Result<()> {
        validate_key(key)?;
        read_target_for_write(&doc_path(dir, key), self.schema).map(drop)
    }

    pub fn targets(&self, dir: &Path) -> Result<Vec<Target>> {
        let entries = read_entries(dir)?;
        let mut targets = Vec::new();
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || !name.ends_with(".json") {
                continue;
            }
            let is_dir = entry
                .file_type()
                .map_err(ctx(format!("stat {}", entry.path().display())))?
                .is_dir();
            if is_dir {
                continue;
            }
            let path = entry.path();
            let Some(document) = read_json::<serde_json::Value>(&path)? else {
                continue;
            };
            if is_target_document(&document) {
                targets.push(parse_target(&path, document, self.schema)?.0);
            }
        }
        targets.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(targets)
    }

    /// The targets in `dir` that can be rewritten without losing anything, plus a warning for
    /// each file left out: one that cannot be read or parsed, or that holds fields this agt does
    /// not know. One bad file does not hide the others.
    pub fn targets_intact(&self, dir: &Path) -> Result<(Vec<Target>, Vec<String>)> {
        let (targets, left_out) = self.targets_intact_by_key(dir)?;
        Ok((
            targets,
            left_out.into_iter().map(|(_, warning)| warning).collect(),
        ))
    }

    /// Like [`Store::targets_intact`], with each file left out as its key and warning.
    pub fn targets_intact_by_key(&self, dir: &Path) -> Result<(Vec<Target>, LeftOut)> {
        let entries = read_entries(dir)?;
        let (mut targets, mut warnings) = (Vec::new(), Vec::new());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
            if name.starts_with('.') || !name.ends_with(".json") || is_dir {
                continue;
            }
            let path = entry.path();
            let key = name.trim_end_matches(".json").to_owned();
            match read_target_intact(&path, self.schema) {
                Ok(Some(Ok(target))) => targets.push(target),
                Ok(Some(Err(field))) => warnings.push((
                    key,
                    format!(
                        "{} has field {field} that this agt does not know; kept",
                        path.display()
                    ),
                )),
                Ok(None) => {}
                Err(error) => warnings.push((key, format!("{error}; kept"))),
            }
        }
        targets.sort_by(|a, b| a.key.cmp(&b.key));
        Ok((targets, warnings))
    }

    /// Every directory under the store root that holds at least one target file. A directory or file that cannot be read is skipped with a
    /// warning instead of ending the search.
    pub fn repo_dirs_lenient(&self) -> (Vec<PathBuf>, Vec<String>) {
        let mut warnings = Vec::new();
        let found = self.find_repo_dirs(Some(&mut warnings)).unwrap_or_default();
        (found, warnings)
    }

    /// With `warnings`, a problem is recorded and the search goes on; without, it ends the search.
    fn find_repo_dirs(&self, mut warnings: Option<&mut Vec<String>>) -> Result<Vec<PathBuf>> {
        let mut found = Vec::new();
        let mut pending = vec![self.root.clone()];
        let note = |warnings: &mut Option<&mut Vec<String>>, message: String| match warnings
            .as_deref_mut()
        {
            Some(warnings) => {
                warnings.push(message);
                Ok(())
            }
            None => fail(message),
        };
        while let Some(dir) = pending.pop() {
            let entries = match local::read_dir_opt(&dir) {
                Ok(Some(entries)) => entries,
                Ok(None) => continue,
                Err(error) => {
                    note(&mut warnings, error.message)?;
                    continue;
                }
            };
            let mut has_target = false;
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        note(&mut warnings, format!("read {}: {error}", dir.display()))?;
                        continue;
                    }
                };
                let path = entry.path();
                let kind = match entry.file_type() {
                    Ok(kind) => kind,
                    Err(error) => {
                        note(&mut warnings, format!("stat {}: {error}", path.display()))?;
                        continue;
                    }
                };
                let name = entry.file_name().to_string_lossy().into_owned();
                if kind.is_dir() {
                    pending.push(path);
                } else if kind.is_file() && !name.starts_with('.') && name.ends_with(".json") {
                    match is_target_file(&path) {
                        Ok(is_target) => has_target |= is_target,
                        // Lenient: the caller reads the directory and warns about this file once.
                        Err(_) if warnings.is_some() => has_target = true,
                        Err(error) => return Err(error),
                    }
                }
            }
            if has_target {
                found.push(dir);
            }
        }
        found.sort();
        Ok(found)
    }

    /// Uses a separate lock so publishing can still take the target's store-update lock.
    pub fn publish_lock(&self, dir: &Path, key: &str) -> Result<File> {
        validate_key(key)?;
        create_dir(dir)?;
        lock_file(&dir.join(format!(".{key}.publish.lock")))
    }

    /// Like [`Store::publish_lock`], but gives up with `None` when another process holds it.
    pub fn try_publish_lock(&self, dir: &Path, key: &str) -> Result<Option<File>> {
        validate_key(key)?;
        create_dir(dir)?;
        try_lock_file(&dir.join(format!(".{key}.publish.lock")))
    }

    /// Runs `change` on the target under its lock and writes the result atomically. A missing
    /// target starts from `init`.
    pub fn update<R>(
        &self,
        dir: &Path,
        key: &str,
        now: &str,
        init: impl FnOnce() -> Target,
        change: impl FnOnce(&mut Target) -> Result<R>,
    ) -> Result<R> {
        validate_key(key)?;
        create_dir(dir)?;
        let _lock = lock_file(&dir.join(format!(".{key}.lock")))?;
        let path = doc_path(dir, key);
        let current = read_target_for_write(&path, self.schema)?;
        let expected = current.as_ref().map(|target| target.revision);
        let mut target = current.unwrap_or_else(init);
        let result = change(&mut target)?;
        target.revision = expected.unwrap_or(0) + 1;
        target.updated_at = now.to_owned();
        self.write(&path, &target, expected)?;
        Ok(result)
    }

    /// Like [`Store::update`] for the target `earlier` was read as, but fails when it is gone, so
    /// a change planned from an earlier read never recreates a target deleted since.
    pub fn update_existing<R>(
        &self,
        dir: &Path,
        earlier: &Target,
        now: &str,
        change: impl FnOnce(&mut Target) -> Result<R>,
    ) -> Result<R> {
        let key = earlier.key.as_str();
        let missing = std::cell::Cell::new(false);
        let init = || {
            missing.set(true);
            earlier.clone()
        };
        self.update(dir, key, now, init, |target| {
            if missing.get() {
                return fail(format!("target {key} vanished"));
            }
            change(target)
        })
    }

    /// Like [`Store::update`], but stores the result under `to` and deletes `from`. Both locks are
    /// held, taken in key order so two renames cannot deadlock. When both files exist, `from`'s
    /// runs, threads and records that `to` lacks are merged in.
    pub fn update_renamed<R>(
        &self,
        dir: &Path,
        from: &str,
        to: &str,
        now: &str,
        init: impl FnOnce() -> Target,
        change: impl FnOnce(&mut Target) -> Result<R>,
    ) -> Result<R> {
        if from == to {
            return self.update(dir, to, now, init, change);
        }
        validate_key(from)?;
        validate_key(to)?;
        create_dir(dir)?;
        let from_lock = dir.join(format!(".{from}.lock"));
        let to_lock = dir.join(format!(".{to}.lock"));
        let (first, second) = if from < to {
            (&from_lock, &to_lock)
        } else {
            (&to_lock, &from_lock)
        };
        let _first = lock_file(first)?;
        let _second = lock_file(second)?;
        let from_path = doc_path(dir, from);
        let to_path = doc_path(dir, to);
        let old = read_target_for_write(&from_path, self.schema)?;
        let current = read_target_for_write(&to_path, self.schema)?;
        let expected = current.as_ref().map(|target| target.revision);
        let had_old = old.is_some();
        let base_revision = expected.or(old.as_ref().map(|target| target.revision));
        let mut target = match (current, old) {
            (Some(mut current), Some(old)) => {
                current.absorb(old);
                current
            }
            (Some(current), None) => current,
            (None, Some(old)) => old,
            (None, None) => init(),
        };
        target.key = to.to_owned();
        let result = change(&mut target)?;
        target.revision = base_revision.unwrap_or(0) + 1;
        target.updated_at = now.to_owned();
        self.write(&to_path, &target, expected)?;
        if had_old {
            fs::remove_file(&from_path).map_err(ctx(format!("remove {}", from_path.display())))?;
            fs::remove_file(&from_lock).map_err(ctx(format!("remove {}", from_lock.display())))?;
        }
        Ok(result)
    }
}

/// The file of the document `name` in `dir`.
pub fn doc_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.json"))
}

/// The lock file of the document `name` in `dir`.
fn lock_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!(".{name}.lock"))
}

/// The lock a publish of the target `key` in `dir` holds.
fn publish_lock_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!(".{key}.publish.lock"))
}

fn validate_key(key: &str) -> Result<()> {
    let valid = !key.is_empty()
        && key.len() <= MAX_KEY
        && !key.starts_with('.')
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '%'));
    if valid {
        Ok(())
    } else {
        fail(format!("invalid target key: {key}"))
    }
}

fn create_dir(dir: &Path) -> Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(ctx(format!("create {}", dir.display())))
}

#[cfg(test)]
mod tests;
