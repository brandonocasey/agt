//! Typed JSON documents for the namespaces that are not review targets (issues). A document is
//! a file `<name>.json` under a directory of the namespace, carries a `version`, and is
//! changed under the same per-file lock and atomic replace as a target.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::json::persist_json;
use super::prune::{Removal, remove_with_lock};
use super::schema::{lost_field_of, parse_versioned, refuse_lost_field};
use super::{Store, create_dir, ctx, doc_path, fail, lock_path, validate_key};
use crate::core::error::Result;
use crate::core::local::{lock_file, try_lock_file};
use crate::core::local::{read_dir_opt, read_json};

/// A document [`Store::docs_intact_by_name`] left out.
pub struct DocLeftOut {
    /// The file name without `.json`.
    pub name: String,
    pub reason: String,
    /// It cannot be read and no newer agt wrote it, so nothing can lose by deleting it.
    pub unreadable: bool,
}

/// The entries of `dir` in name order; a missing directory has none.
pub(super) fn read_entries(dir: &Path) -> Result<Vec<std::fs::DirEntry>> {
    let Some(found) = read_dir_opt(dir)? else {
        return Ok(Vec::new());
    };
    let mut entries = found
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(ctx("read store entry"))?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    Ok(entries)
}

impl Store {
    /// The directories directly under the namespace root.
    pub fn child_dirs(&self) -> Result<Vec<PathBuf>> {
        let entries = read_entries(&self.root)?;
        let mut dirs = Vec::new();
        for entry in entries {
            let kind = entry
                .file_type()
                .map_err(ctx(format!("stat {}", entry.path().display())))?;
            if kind.is_dir() {
                dirs.push(self.root.join(entry.file_name()));
            }
        }
        dirs.sort();
        Ok(dirs)
    }

    pub fn load_doc<T: DeserializeOwned>(&self, dir: &Path, name: &str) -> Result<Option<T>> {
        validate_key(name)?;
        let path = doc_path(dir, name);
        read_json::<Value>(&path)?
            .map(|document| self.parse_doc(&path, document).map(|(doc, _)| doc))
            .transpose()
    }

    /// Fails when the document holds a field this build does not know, as a change to it would;
    /// reads only, and passes when the document is gone.
    pub fn check_doc_intact<T: Serialize + DeserializeOwned>(
        &self,
        dir: &Path,
        name: &str,
    ) -> Result<()> {
        validate_key(name)?;
        let path = doc_path(dir, name);
        if let Some(document) = read_json::<Value>(&path)? {
            let (doc, document): (T, _) = self.parse_doc(&path, document)?;
            refuse_lost_field(&path, &document, &doc)?;
        }
        Ok(())
    }

    /// Every document of `dir` except the ones named in `skip`, in name order.
    pub fn docs<T: DeserializeOwned>(&self, dir: &Path, skip: &[&str]) -> Result<Vec<T>> {
        let mut docs = Vec::new();
        for path in self.doc_paths(dir, skip)? {
            if let Some(document) = read_json::<Value>(&path)? {
                docs.push(self.parse_doc(&path, document)?.0);
            }
        }
        Ok(docs)
    }

    /// Like [`Store::docs`], but leaves out documents with fields this build does not know,
    /// because acting on them would lose those fields, and documents it cannot read, so one bad
    /// file does not hide the rest. Each is named in the second list.
    pub fn docs_intact<T: Serialize + DeserializeOwned>(
        &self,
        dir: &Path,
        skip: &[&str],
    ) -> Result<(Vec<T>, Vec<String>)> {
        let (docs, left_out) = self.docs_intact_by_name(dir, skip)?;
        let warnings = left_out
            .into_iter()
            .map(|left| format!("{}; kept", left.reason))
            .collect();
        Ok((docs, warnings))
    }

    /// Like [`Store::docs_intact`], with each document left out as a [`DocLeftOut`].
    pub fn docs_intact_by_name<T: Serialize + DeserializeOwned>(
        &self,
        dir: &Path,
        skip: &[&str],
    ) -> Result<(Vec<T>, Vec<DocLeftOut>)> {
        let (mut docs, mut left_out) = (Vec::new(), Vec::new());
        for path in self.doc_paths(dir, skip)? {
            let name = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
            match self.read_doc_intact::<T>(&path) {
                Ok(Some((None, doc))) => docs.push(doc),
                Ok(Some((Some(field), _))) => left_out.push(DocLeftOut {
                    name,
                    reason: format!(
                        "{} has field {field} that this agt does not know",
                        path.display()
                    ),
                    unreadable: false,
                }),
                Ok(None) => {}
                Err(error) => left_out.push(DocLeftOut {
                    name,
                    reason: error.to_string(),
                    unreadable: !self.is_newer(&path),
                }),
            }
        }
        Ok((docs, left_out))
    }

    /// The document and the first field this build does not know, if any; `None` when the file
    /// is gone.
    fn read_doc_intact<T: Serialize + DeserializeOwned>(
        &self,
        path: &Path,
    ) -> Result<Option<(Option<String>, T)>> {
        let Some(document) = read_json::<Value>(path)? else {
            return Ok(None);
        };
        let (doc, document): (T, _) = self.parse_doc(path, document)?;
        Ok(Some((lost_field_of(path, &document, &doc)?, doc)))
    }

    /// Whether the file is JSON with a `version` newer than this build's schema.
    fn is_newer(&self, path: &Path) -> bool {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|document| document.get("version").and_then(Value::as_u64))
            .is_some_and(|version| version > u64::from(self.schema.version))
    }

    /// Runs `change` on the document under its lock and writes the result atomically. A missing
    /// document starts from `init`.
    pub fn update_doc<T: Serialize + DeserializeOwned, R>(
        &self,
        dir: &Path,
        name: &str,
        init: impl FnOnce() -> T,
        change: impl FnOnce(&mut T) -> Result<R>,
    ) -> Result<R> {
        self.update_doc_with(dir, name, || Ok(init()), change)
    }

    pub fn update_existing_doc<T: Serialize + DeserializeOwned, R>(
        &self,
        dir: &Path,
        name: &str,
        change: impl FnOnce(&mut T) -> Result<R>,
    ) -> Result<R> {
        self.update_doc_with(
            dir,
            name,
            || fail(format!("{name} moved or was removed; retry the command")),
            change,
        )
    }

    fn update_doc_with<T: Serialize + DeserializeOwned, R>(
        &self,
        dir: &Path,
        name: &str,
        init: impl FnOnce() -> Result<T>,
        change: impl FnOnce(&mut T) -> Result<R>,
    ) -> Result<R> {
        validate_key(name)?;
        create_dir(dir)?;
        let _lock = lock_file(&lock_path(dir, name))?;
        let path = doc_path(dir, name);
        let mut doc = match read_json::<Value>(&path)? {
            Some(document) => {
                let (doc, document): (T, _) = self.parse_doc(&path, document)?;
                // Writing a file with fields this build does not know would drop them.
                refuse_lost_field(&path, &document, &doc)?;
                doc
            }
            None => init()?,
        };
        let result = change(&mut doc)?;
        self.backup_before_migration(&path)?;
        persist_json(&path, &doc, || Ok(()))?;
        Ok(result)
    }

    /// Deletes a document this build cannot read, re-reading it under its lock first. One that
    /// became readable since, or that a newer agt wrote, stays: it is not this build's to delete.
    pub fn remove_unreadable_doc<T: Serialize + DeserializeOwned>(
        &self,
        dir: &Path,
        name: &str,
    ) -> Result<Removal> {
        validate_key(name)?;
        let lock = lock_path(dir, name);
        let _lock = lock_file(&lock)?;
        let path = doc_path(dir, name);
        if fs::symlink_metadata(&path).is_err()
            || self.read_doc_intact::<T>(&path).is_ok()
            || self.is_newer(&path)
        {
            return Ok(Removal::Kept);
        }
        remove_with_lock(&path, &lock).map(Removal::Removed)
    }

    /// Deletes the document when `remove` approves it, re-reading it under its lock first. Gives
    /// up with [`Removal::Busy`] when another process holds the lock.
    pub fn try_remove_doc_if<T: Serialize + DeserializeOwned>(
        &self,
        dir: &Path,
        name: &str,
        remove: impl FnOnce(&T) -> bool,
    ) -> Result<Removal> {
        validate_key(name)?;
        let lock = lock_path(dir, name);
        let Some(_lock) = try_lock_file(&lock)? else {
            return Ok(Removal::Busy);
        };
        let path = doc_path(dir, name);
        let Some(document) = read_json::<Value>(&path)? else {
            return Ok(Removal::Kept);
        };
        let (doc, document): (T, _) = self.parse_doc(&path, document)?;
        // A document with fields this build does not know is not this build's to delete.
        if lost_field_of(&path, &document, &doc)?.is_some() || !remove(&doc) {
            return Ok(Removal::Kept);
        }
        remove_with_lock(&path, &lock).map(Removal::Removed)
    }

    /// Moves the document `from` to `to`, replacing nothing: it fails when `to` exists.
    pub fn rename_doc(&self, dir: &Path, from: &str, to: &str) -> Result<()> {
        validate_key(from)?;
        validate_key(to)?;
        let from_lock = lock_path(dir, from);
        let to_lock = lock_path(dir, to);
        let (first, second) = if from < to {
            (&from_lock, &to_lock)
        } else {
            (&to_lock, &from_lock)
        };
        let _first = lock_file(first)?;
        let _second = lock_file(second)?;
        let target = doc_path(dir, to);
        if target.exists() {
            return fail(format!("{} already exists", target.display()));
        }
        let source = doc_path(dir, from);
        fs::rename(&source, &target).map_err(ctx(format!("move {}", source.display())))?;
        fs::remove_file(&from_lock).map_err(ctx(format!("remove {}", from_lock.display())))?;
        Ok(())
    }

    fn parse_doc<T: DeserializeOwned>(&self, path: &Path, document: Value) -> Result<(T, Value)> {
        parse_versioned(path, document, self.schema)
    }
}

impl Store {
    fn doc_paths(&self, dir: &Path, skip: &[&str]) -> Result<Vec<PathBuf>> {
        let entries = read_entries(dir)?;
        let mut paths = Vec::new();
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(stem) = name.strip_suffix(".json") else {
                continue;
            };
            if name.starts_with('.') || skip.contains(&stem) || !entry.path().is_file() {
                continue;
            }
            paths.push(entry.path());
        }
        paths.sort();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::super::Namespace;
    use super::*;

    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    struct Note {
        version: u32,
        text: String,
    }

    fn note(text: &str) -> Note {
        Note {
            version: 1,
            text: text.into(),
        }
    }

    #[test]
    fn documents_are_created_changed_listed_and_moved() {
        let base = tempfile::tempdir().unwrap();
        let store = Store::at(base.path(), Namespace::Issues);
        let dir = store.repo_dir("gh-github.com-o-r").unwrap();
        store
            .update_doc(&dir, "1", || note("a"), |_| Ok(()))
            .unwrap();
        store
            .update_doc(
                &dir,
                "2",
                || note("b"),
                |doc| {
                    doc.text.push('!');
                    Ok(())
                },
            )
            .unwrap();
        store
            .update_doc(&dir, "tracker", || note("t"), |_| Ok(()))
            .unwrap();
        let listed: Vec<Note> = store.docs(&dir, &["tracker"]).unwrap();
        assert_eq!(listed, [note("a"), note("b!")]);
        store.rename_doc(&dir, "2", "3").unwrap();
        assert_eq!(store.load_doc::<Note>(&dir, "2").unwrap(), None);
        assert_eq!(store.load_doc(&dir, "3").unwrap(), Some(note("b!")));
        assert!(store.rename_doc(&dir, "1", "3").is_err());
        assert_eq!(store.child_dirs().unwrap(), [dir]);
    }

    #[test]
    fn a_newer_document_is_refused_for_reads_and_writes() {
        let base = tempfile::tempdir().unwrap();
        let store = Store::at(base.path(), Namespace::Issues);
        let dir = store.repo_dir("t").unwrap();
        create_dir(&dir).unwrap();
        fs::write(dir.join("1.json"), r#"{"version":2,"text":"x"}"#).unwrap();
        let error = store.load_doc::<Note>(&dir, "1").err().unwrap().message;
        assert!(error.contains("upgrade agt"), "{error}");
        assert!(
            store
                .update_doc(&dir, "1", || note("a"), |_| Ok(()))
                .is_err()
        );
    }

    #[test]
    fn documents_migrate_through_the_same_steps_as_targets() {
        let base = tempfile::tempdir().unwrap();
        let mut store = Store::at(base.path(), Namespace::Issues);
        store.schema = super::super::schema::Schema {
            version: 2,
            migrations: &[super::super::schema::Migration {
                rewrites: true,
                apply: |document| {
                    document["text"] = serde_json::Value::from("migrated");
                },
            }],
        };
        let dir = store.repo_dir("t").unwrap();
        create_dir(&dir).unwrap();
        fs::write(dir.join("1.json"), r#"{"version":1,"text":"x"}"#).unwrap();
        fs::write(dir.join("0.json"), r#"{"version":0,"text":"x"}"#).unwrap();
        let loaded = store
            .load_doc::<serde_json::Value>(&dir, "1")
            .unwrap()
            .unwrap();
        assert_eq!(loaded["text"], "migrated");
        assert_eq!(loaded["version"], 2);
        let error = store.load_doc::<Note>(&dir, "0").err().unwrap().message;
        assert!(error.contains("unsupported version 0"), "{error}");
    }

    #[test]
    fn writing_refuses_to_drop_unknown_fields() {
        let base = tempfile::tempdir().unwrap();
        let store = Store::at(base.path(), Namespace::Issues);
        let dir = store.repo_dir("t").unwrap();
        create_dir(&dir).unwrap();
        fs::write(dir.join("1.json"), r#"{"version":1,"text":"x","extra":1}"#).unwrap();
        let error = store
            .update_doc(&dir, "1", || note("a"), |_| Ok(()))
            .err()
            .unwrap()
            .message;
        assert!(error.contains("field extra"), "{error}");
    }

    #[test]
    fn a_document_with_unknown_fields_is_not_removed_or_listed_as_intact() {
        let base = tempfile::tempdir().unwrap();
        let store = Store::at(base.path(), Namespace::Issues);
        let dir = store.repo_dir("t").unwrap();
        create_dir(&dir).unwrap();
        fs::write(dir.join("1.json"), r#"{"version":1,"text":"x","extra":1}"#).unwrap();
        fs::write(dir.join("2.json"), r#"{"version":1,"text":"y"}"#).unwrap();
        fs::write(dir.join("3.json"), "{ nope").unwrap();
        fs::write(dir.join("4.json"), r#"{"version":9,"text":"z"}"#).unwrap();
        let (docs, unknown) = store.docs_intact::<Note>(&dir, &[]).unwrap();
        assert_eq!(docs, [note("y")]);
        assert_eq!(unknown.len(), 3, "{unknown:?}");
        assert!(unknown[0].contains("field extra"), "{unknown:?}");
        assert!(unknown[1].contains("3.json"), "{unknown:?}");
        assert!(unknown[2].contains("schema version 9"), "{unknown:?}");
        let kept = store
            .try_remove_doc_if::<Note>(&dir, "1", |_| true)
            .unwrap();
        assert_eq!(kept, Removal::Kept);
        assert!(dir.join("1.json").exists());
        let gone = store
            .try_remove_doc_if::<Note>(&dir, "2", |_| true)
            .unwrap();
        assert!(matches!(gone, Removal::Removed(_)));
        assert!(!dir.join("2.json").exists());
    }
}
