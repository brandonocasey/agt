//! What `agt cleanup` may delete from the store, and the locked, non-blocking ways to delete it, so
//! a prune never waits for or corrupts a concurrent agt run.

pub mod backups;
mod local_repo;
mod presence;
mod stray;

pub use stray::remove_lock_if;

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use super::schema::read_target_intact;
use super::{Store, ctx, doc_path, fail, lock_path, publish_lock_path, validate_key};
use crate::core::error::Result;
use crate::core::local::{is_current, try_lock_file};
use crate::store::model::Target;

/// How long a finished thing is kept before `prune` drops it.
pub const PRUNE_AFTER_SECS: i64 = 90 * 24 * 60 * 60;

/// Whether something last changed at `last` has been kept for [`PRUNE_AFTER_SECS`] at `now`.
pub fn past_retention(now: i64, last: i64) -> bool {
    now - last >= PRUNE_AFTER_SECS
}

/// The outcome of one guarded deletion.
#[derive(Debug, PartialEq, Eq)]
pub enum Removal {
    /// Deleted; the bytes freed.
    Removed(u64),
    /// The thing is gone or no longer qualifies.
    Kept,
    /// Another process holds its lock.
    Busy,
}

pub(super) fn remove_with_lock(path: &Path, lock_path: &Path) -> Result<u64> {
    let bytes = fs::metadata(path).map_or(0, |meta| meta.len());
    fs::remove_file(path).map_err(ctx(format!("remove {}", path.display())))?;
    // Waiters on the old lock inode notice the unlink and retry on a fresh file.
    fs::remove_file(lock_path).map_err(ctx(format!("remove {}", lock_path.display())))?;
    Ok(bytes)
}

impl Store {
    /// Like [`Store::remove_if`], but gives up with [`Removal::Busy`] instead of waiting.
    pub fn try_remove_if(
        &self,
        dir: &Path,
        key: &str,
        remove: impl FnOnce(&Target) -> Result<bool>,
    ) -> Result<Removal> {
        validate_key(key)?;
        let lock = lock_path(dir, key);
        let Some(_lock) = try_lock_file(&lock)? else {
            return Ok(Removal::Busy);
        };
        // A publish in flight has the target's comments in hand; deleting under it would lose them.
        let publish_path = publish_lock_path(dir, key);
        let created = !publish_path.exists();
        let Some(file) = try_lock_file(&publish_path)? else {
            return Ok(Removal::Busy);
        };
        // Taking the lock may have made its file; it goes again on every way out unless it
        // belongs to a target that stays.
        let mut publish = PublishLock {
            file,
            path: &publish_path,
            unlink: created,
        };
        let path = doc_path(dir, key);
        // A file with fields this agt does not know may be newer than it; it stays.
        let Some(Ok(target)) = read_target_intact(&path, self.schema)? else {
            return Ok(Removal::Kept);
        };
        if !remove(&target)? {
            return Ok(Removal::Kept);
        }
        publish.unlink = true;
        let bytes = remove_with_lock(&path, &lock)?;
        Ok(Removal::Removed(bytes))
    }
}

/// A held publish lock that deletes its file when dropped and `unlink` is set, provided the path
/// still names the file held, so a replacement made by someone else is never removed.
struct PublishLock<'a> {
    file: fs::File,
    path: &'a Path,
    unlink: bool,
}

impl Drop for PublishLock<'_> {
    fn drop(&mut self) {
        if self.unlink && is_current(&self.file, self.path).unwrap_or(false) {
            let _ = fs::remove_file(self.path);
        }
    }
}

fn remove_if_present(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => fail(format!("remove {}: {error}", path.display())),
    }
}

#[cfg(test)]
mod tests;
