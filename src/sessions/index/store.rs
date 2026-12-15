//! How the session index sits on disk: a small manifest, and one shard file per source file, so
//! a run rewrites only the shards of the sources that changed.

use std::collections::HashSet;
use std::fs;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::thread;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha1_smol::Sha1;

use super::scan::FileState;
use crate::core::error::{Result, ctx, fail};
use crate::core::local::{private_dir, tasks_dir, write_atomic};

const INDEX_VERSION: u64 = 6;
const MANIFEST: &str = "manifest.json";
const SHARDS: &str = "shards";
/// The single-document index of older versions, removed once a manifest is written.
const OLD_INDEX: &str = "index.json";

/// What the index knows: each source file's state in the order the sources were first indexed,
/// the coverage of the last run, and which states changed since they were read.
pub struct Index {
    pub files: IndexMap<String, FileState>,
    pub coverage: Value,
    pub updated_at: Option<String>,
    changed: HashSet<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    version: u64,
    /// The sources in index order; each has a shard named by the SHA-1 of its path.
    files: Vec<String>,
    #[serde(default)]
    coverage: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    updated_at: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Shard {
    path: String,
    state: FileState,
}

impl Index {
    pub fn empty() -> Self {
        Self {
            files: IndexMap::new(),
            coverage: json!({}),
            updated_at: None,
            changed: HashSet::new(),
        }
    }

    /// Records the state of `file` and marks its shard to be written.
    pub fn set(&mut self, file: String, state: FileState) {
        self.changed.insert(file.clone());
        self.files.insert(file, state);
    }
}

/// The index sits in the tasks directory, which agt creates private.
fn index_root() -> Result<PathBuf> {
    Ok(tasks_dir()?.join("session-index"))
}

/// The index directory, created private; a link there is refused.
pub fn ensure_index_root() -> Result<PathBuf> {
    private_dir(&tasks_dir()?)?;
    let directory = index_root()?;
    refuse_link(&directory, "session index directory")?;
    private_dir(&directory)?;
    Ok(directory)
}

fn refuse_link(path: &Path, what: &str) -> Result<()> {
    if fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        return fail(format!("{what} must not be a symbolic link"));
    }
    Ok(())
}

fn shard_path(directory: &Path, source: &str) -> PathBuf {
    let name = Sha1::from(source.as_bytes()).digest().to_string();
    directory.join(SHARDS).join(format!("{name}.json"))
}

/// The contents of `file`, `None` when it does not exist; a link is refused.
fn read_plain(file: &Path, what: &str) -> Result<Option<String>> {
    let opened = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(file);
    let mut handle = match opened {
        Ok(handle) => handle,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
            return fail(format!("{what} must not be a symbolic link"));
        }
        Err(error) => return fail(format!("read {}: {error}", file.display())),
    };
    let mut raw = String::new();
    match handle.read_to_string(&mut raw) {
        Ok(_) => Ok(Some(raw)),
        Err(error) => fail(format!("read {}: {error}", file.display())),
    }
}

/// The stored index. A manifest that is missing, not valid or from another version gives an empty
/// index, and a shard that is missing or not valid leaves its source out: both are rebuilt from the
/// sources.
pub fn read_index(directory: &Path) -> Result<Index> {
    let Some(raw) = read_plain(&directory.join(MANIFEST), "session index")? else {
        return Ok(Index::empty());
    };
    let Some(manifest) = serde_json::from_str::<Manifest>(&raw)
        .ok()
        .filter(|manifest| manifest.version == INDEX_VERSION)
    else {
        return Ok(Index::empty());
    };
    let mut index = Index::empty();
    let states = read_shards(directory, &manifest.files)?;
    for (source, state) in manifest.files.into_iter().zip(states) {
        if let Some(state) = state {
            index.files.insert(source, state);
        }
    }
    index.coverage = manifest.coverage;
    index.updated_at = manifest.updated_at;
    Ok(index)
}

/// The state stored for each of `sources`, in order, read by several threads: a shard is a file of
/// its own, and parsing them is most of a run.
fn read_shards(directory: &Path, sources: &[String]) -> Result<Vec<Option<FileState>>> {
    let threads = thread::available_parallelism().map_or(1, usize::from);
    let part = sources.len().div_ceil(threads).max(1);
    let parts: Vec<Result<Vec<Option<FileState>>>> = thread::scope(|scope| {
        let readers: Vec<_> = sources
            .chunks(part)
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .map(|source| read_shard(directory, source))
                        .collect()
                })
            })
            .collect();
        readers
            .into_iter()
            .map(|reader| {
                reader
                    .join()
                    .unwrap_or_else(|_| fail("a session index reader stopped unexpectedly"))
            })
            .collect()
    });
    let mut states = Vec::with_capacity(sources.len());
    for part in parts {
        states.extend(part?);
    }
    Ok(states)
}

/// The state in the shard of `source`; `None` when the shard is missing or not valid.
fn read_shard(directory: &Path, source: &str) -> Result<Option<FileState>> {
    let Some(raw) = read_plain(&shard_path(directory, source), "session index shard")? else {
        return Ok(None);
    };
    Ok(serde_json::from_str::<Shard>(&raw)
        .ok()
        .filter(|shard| shard.path == source)
        .map(|shard| shard.state))
}

/// Writes the shards of the changed sources, then the manifest, and drops the shards of sources
/// no longer indexed and the old single-document index. A failed cleanup only warns.
pub fn write_index(directory: &Path, index: &Index) -> Result<()> {
    let shards = directory.join(SHARDS);
    refuse_link(&shards, "session index shard directory")?;
    private_dir(&shards)?;
    for source in index
        .files
        .keys()
        .filter(|source| index.changed.contains(*source))
    {
        let shard = Shard {
            path: source.clone(),
            state: index.files[source].clone(),
        };
        let data = serde_json::to_vec(&shard).map_err(ctx("serialize session index shard"))?;
        write_atomic(&shard_path(directory, source), &data, false, || Ok(()))?;
    }
    let manifest = Manifest {
        version: INDEX_VERSION,
        files: index.files.keys().cloned().collect(),
        coverage: index.coverage.clone(),
        updated_at: index.updated_at.clone(),
    };
    let mut data = serde_json::to_string(&manifest).map_err(ctx("serialize session index"))?;
    data.push('\n');
    write_atomic(&directory.join(MANIFEST), data.as_bytes(), false, || Ok(()))?;
    if let Err(error) = drop_unused(directory, index) {
        eprintln!("warning: session index cleanup failed: {error}");
    }
    Ok(())
}

fn drop_unused(directory: &Path, index: &Index) -> Result<()> {
    let keep: HashSet<PathBuf> = index
        .files
        .keys()
        .map(|source| shard_path(directory, source))
        .collect();
    let shards = directory.join(SHARDS);
    for entry in fs::read_dir(&shards).map_err(ctx("list session index shards"))? {
        let path = entry.map_err(ctx("list session index shards"))?.path();
        let is_shard = path
            .extension()
            .is_some_and(|extension| extension == "json");
        if is_shard && !keep.contains(&path) {
            fs::remove_file(&path).map_err(ctx(format!("remove {}", path.display())))?;
        }
    }
    match fs::remove_file(directory.join(OLD_INDEX)) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            fail(format!("remove {OLD_INDEX}: {error}"))
        }
        _ => Ok(()),
    }
}
