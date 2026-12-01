//! Whether a worktree backup holds anything beyond its head commit, judged from the backup
//! alone. Only a backup that holds nothing more is a copy of what git already has.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

use flate2::read::GzDecoder;
use sha1_smol::Sha1;
use sha2::{Digest, Sha256};

use super::archive::{self, Stored};
use super::backup::{self, Record};
use super::snapshot::{SAVED_GIT_DIR, SAVED_GIT_FILES};
use crate::core::error::{Result, ctx};
use crate::git::{Repo, nul_fields};

/// The mode and object id of each file in a commit, by path.
type HeadFiles = HashMap<Vec<u8>, (String, String)>;

/// Why `record`'s backup at `path` is more than a copy of its head commit, or `None` when it
/// holds only files and links the head has with the same content, and no per-worktree git
/// file. A backup that cannot be read or compared is an error.
pub(super) fn beyond_head(record: &Record, path: &Path) -> Result<Option<String>> {
    if !record.copied.is_empty() {
        return Ok(Some("holds copied ignored files".into()));
    }
    if !record.deleted.is_empty() {
        return Ok(Some("holds deleted paths".into()));
    }
    if holds_git_files(path)? {
        return Ok(Some("holds sparse-checkout or per-worktree config".into()));
    }
    let repo = Repo::at(&record.repository);
    if backup::is_archive(path) {
        in_archive(&repo, record, path)
    } else {
        in_directory(&repo, record)
    }
}

/// Whether the backup keeps the worktree's sparse-checkout patterns or its own config, which
/// restore reapplies and git does not have.
fn holds_git_files(path: &Path) -> Result<bool> {
    let saved = |name: &str| Path::new(SAVED_GIT_DIR).join(name);
    if !backup::is_archive(path) {
        return Ok(SAVED_GIT_FILES
            .iter()
            .any(|name| path.join(saved(name)).is_file()));
    }
    let reading = |error: io::Error| ctx(format!("read {}", path.display()))(error);
    let file = File::open(path).map_err(reading)?;
    let mut archive = tar::Archive::new(GzDecoder::new(BufReader::new(file)));
    for entry in archive.entries().map_err(reading)? {
        let entry = entry.map_err(reading)?;
        let name = entry.path().map_err(reading)?.into_owned();
        if SAVED_GIT_FILES.iter().any(|file| name == saved(file)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A directory backup pins a snapshot commit of the whole worktree: it holds nothing more
/// than the head when the snapshot's tree is the head's.
fn in_directory(repo: &Repo, record: &Record) -> Result<Option<String>> {
    let snapshot = record.snapshot.as_deref().unwrap_or_default();
    let tree = |commit: &str| {
        repo.git(&[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{commit}^{{tree}}"),
        ])
    };
    if tree(snapshot)? == tree(&record.head)? {
        return Ok(None);
    }
    Ok(Some("holds uncommitted changes".into()))
}

/// An archive keeps the worktree's tracked files, edited or not, under `files/`.
fn in_archive(repo: &Repo, record: &Record, path: &Path) -> Result<Option<String>> {
    let head = head_files(repo, &record.head)?;
    archive::find_file(path, |file| {
        let name = String::from_utf8_lossy(file.path).into_owned();
        let Some((mode, id)) = head.get(file.path) else {
            return Ok(Some(format!("holds a file its head lacks: {name}")));
        };
        let same = file.mode == Some(mode.as_str()) && blob_id(file, id.len())? == *id;
        Ok((!same).then(|| format!("holds uncommitted changes to {name}")))
    })
}

/// The files of `head`, each with its git mode and object id.
fn head_files(repo: &Repo, head: &str) -> Result<HeadFiles> {
    let listing = repo.checked(&["ls-tree", "-r", "-z", "--full-tree", head], None, &[])?;
    Ok(nul_fields(&listing)
        .filter_map(|line| {
            let tab = line.iter().position(|byte| *byte == b'\t')?;
            let info = String::from_utf8_lossy(&line[..tab]);
            let mut parts = info.split(' ');
            let (mode, id) = (parts.next()?, parts.nth(1)?);
            Some((line[tab + 1..].to_vec(), (mode.to_owned(), id.to_owned())))
        })
        .collect())
}

/// A running hash of a blob, in the hash the repository's object ids use.
enum Blob {
    Sha1(Sha1),
    Sha256(Sha256),
}

impl Blob {
    fn update(&mut self, bytes: &[u8]) {
        match self {
            Self::Sha1(hash) => hash.update(bytes),
            Self::Sha256(hash) => hash.update(bytes),
        }
    }

    fn hex(self) -> String {
        match self {
            Self::Sha1(hash) => hash.digest().to_string(),
            Self::Sha256(hash) => format!("{:x}", hash.finalize()),
        }
    }
}

/// The object id git gives `file`'s bytes as a blob, in a repository whose ids are
/// `id_len` hex digits long (40 for SHA-1, 64 for SHA-256).
fn blob_id(mut file: Stored, id_len: usize) -> Result<String> {
    let mut blob = if id_len == 64 {
        Blob::Sha256(Sha256::new())
    } else {
        Blob::Sha1(Sha1::new())
    };
    blob.update(format!("blob {}\0", file.size).as_bytes());
    let mut buffer = [0u8; 64 * 1024];
    loop {
        match file.contents.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => blob.update(&buffer[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(ctx("read a backed up file")(error)),
        }
    }
    Ok(blob.hex())
}
