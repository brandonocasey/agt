//! What git says about a repository's worktrees.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::disposable::{is_cache_dir, is_disposable, is_os_junk};
use super::nested;
use crate::core::agents::{Live, inside};
use crate::core::error::{Error, Result, ctx};
use crate::git::{Repo, Worktree, nul_fields};

/// The main checkout: the first entry of `git worktree list`.
pub fn main_checkout(repo: &Repo) -> Result<Worktree> {
    repo.worktrees()?
        .into_iter()
        .next()
        .ok_or_else(|| Error::new("git worktree list printed nothing"))
}

/// The root of the work tree that contains `dir`.
pub fn toplevel(dir: &Path) -> Result<PathBuf> {
    let not_in_work_tree =
        || Error::new(format!("{} is not inside a git work tree", dir.display()));
    // Git cannot run in a missing directory, so report it as outside any work tree.
    if !dir.is_dir() {
        return Err(not_in_work_tree());
    }
    Repo::at(dir).find_toplevel()?.ok_or_else(not_in_work_tree)
}

/// The ignored paths in the work tree at `root` and its submodules, sorted, with a directory
/// (ending in `/`) standing for everything in it. A backup keeps none of them.
pub fn ignored(root: &Path) -> Result<Vec<String>> {
    let found = listing(root, false)?.paths;
    let dirs: HashSet<&str> = found
        .iter()
        .filter(|path| path.ends_with('/'))
        .map(String::as_str)
        .collect();
    Ok(found
        .iter()
        .filter(|path| !parents(path).any(|dir| dirs.contains(dir)))
        .cloned()
        .collect())
}

/// The ignored paths that removing the worktree at `root` deletes for good: those no build or
/// install recreates. A directory stands for everything in it only when none of it is
/// disposable.
pub fn lost(root: &Path) -> Result<Vec<String>> {
    let found = listing(root, true)?;
    let disposable = |path: &str| {
        found.spare.contains(path) || parents(path).any(|dir| found.spare.contains(dir))
    };
    let mut mixed = HashSet::new();
    for path in found.paths.iter().filter(|path| disposable(path)) {
        mixed.extend(parents(path));
    }
    let whole: HashSet<&str> = found
        .paths
        .iter()
        .filter(|path| path.ends_with('/') && !mixed.contains(path.as_str()))
        .map(String::as_str)
        .collect();
    Ok(found
        .paths
        .iter()
        .filter(|path| {
            !disposable(path)
                && !mixed.contains(path.as_str())
                && !parents(path).any(|dir| whole.contains(dir))
        })
        .cloned()
        .collect())
}

/// Sorted ignored dependency and build-cache directories (`node_modules/`, `target/`) of the
/// work tree at `root`. Clearing a worktree deletes these. Git lists an ignored directory whole,
/// so none holds another.
pub fn caches(root: &Path) -> Result<Vec<String>> {
    let mut found = listing(root, false)?.paths;
    found.retain(|path| is_cache_dir(path));
    Ok(found)
}

/// Ignored paths relative to a worktree root, sorted, and those among them a build or install
/// recreates, judged inside their own repository so a submodule at `vendor/lib` keeps its
/// `.env`; everything under a spare directory is spare too.
#[derive(Default)]
struct Listing {
    paths: Vec<String>,
    spare: HashSet<String>,
}

impl Listing {
    fn push(&mut self, prefix: &str, rel: &str, spare: bool) {
        let path = format!("{prefix}{rel}");
        if spare {
            self.spare.insert(path.clone());
        }
        self.paths.push(path);
    }
}

/// Every ignored path under `root`, in registered submodules too. Git lists a directory whose
/// files are all ignored, and only sometimes the paths in it; `expand` adds those it left
/// out, except inside disposable directories and caches.
fn listing(root: &Path, expand: bool) -> Result<Listing> {
    let mut found = Listing::default();
    collect(root, "", expand, &mut found)?;
    found.paths.sort();
    found.paths.dedup();
    Ok(found)
}

fn collect(dir: &Path, prefix: &str, expand: bool, found: &mut Listing) -> Result<()> {
    let listing = Repo::at(dir).checked(
        &[
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ],
        None,
        &[],
    )?;
    let mut listed: Vec<String> = nul_fields(&listing)
        .map(|entry| String::from_utf8_lossy(entry).into_owned())
        .collect();
    listed.sort();
    for (at, rel) in listed.iter().enumerate() {
        found.push(prefix, rel, is_disposable(rel) || is_cache(&dir.join(rel)));
        let has_child = listed
            .get(at + 1)
            .is_some_and(|next| next.starts_with(rel.as_str()));
        if !expand || !rel.ends_with('/') {
            continue;
        }
        if !has_child {
            descend(dir, rel, prefix, found);
        }
    }
    for submodule in nested::submodule_paths(dir)? {
        let inner = dir.join(&submodule);
        if inner.join(".git").exists() {
            collect(&inner, &format!("{prefix}{submodule}/"), expand, found)?;
        }
    }
    Ok(())
}

/// Adds the paths under the directory `rel` of `dir`. A directory it cannot read stands for
/// itself: the listing only informs, so it never fails on a tree that changes under it.
fn descend(dir: &Path, rel: &str, prefix: &str, found: &mut Listing) {
    if is_disposable(rel) || is_cache(&dir.join(rel)) {
        return;
    }
    let Ok(children) = fs::read_dir(dir.join(rel)) else {
        return;
    };
    for child in children.flatten() {
        let Ok(kind) = child.file_type() else {
            continue;
        };
        let name = child.file_name().to_string_lossy().into_owned();
        let path = if kind.is_dir() {
            format!("{rel}{name}/")
        } else {
            format!("{rel}{name}")
        };
        found.push(
            prefix,
            &path,
            is_disposable(&path) || is_cache(&dir.join(&path)),
        );
        if kind.is_dir() {
            descend(dir, &path, prefix, found);
        }
    }
}

/// Whether `dir` is a cache a tool marked with a `CACHEDIR.TAG`, as Cargo marks `target`
/// under any name (<https://bford.info/cachedir/>).
fn is_cache(dir: &Path) -> bool {
    const SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";
    let mut head = [0; SIGNATURE.len()];
    fs::File::open(dir.join("CACHEDIR.TAG"))
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut head))
        .is_ok_and(|()| head == SIGNATURE)
}

/// The directories above `path`, each ending in `/`.
pub(super) fn parents(path: &str) -> impl Iterator<Item = &str> {
    path.trim_end_matches('/')
        .match_indices('/')
        .map(move |(at, _)| &path[..=at])
}

/// What `git status` lists: whether each path is untracked, and the path.
fn status(root: &Path) -> Result<Vec<(bool, String)>> {
    Ok(Repo::at(root)
        .status(true, &[])?
        .into_iter()
        .map(|entry| (entry.untracked(), entry.path))
        .collect())
}

/// Modified tracked (staged or not, deleted) and untracked, non-ignored file counts.
pub fn dirty(root: &Path) -> Result<(usize, usize)> {
    let listed = status(root)?;
    let untracked = listed.iter().filter(|(untracked, _)| *untracked).count();
    let hidden = Repo::at(root).hidden_edits()?.len();
    Ok((listed.len() - untracked + hidden, untracked))
}

/// Untracked, non-ignored paths, except files the operating system recreates: work that no
/// backup keeps, so a plain `worktree remove` refuses it.
pub fn untracked(root: &Path) -> Result<Vec<String>> {
    Ok(status(root)?
        .into_iter()
        .filter(|(untracked, path)| {
            *untracked && !is_os_junk(path.rsplit('/').next().unwrap_or_default())
        })
        .map(|(_, path)| path)
        .collect())
}

/// `paths` cut to 100 entries, with a last entry counting the rest, so a report stays small.
pub fn capped(mut paths: Vec<String>) -> Vec<String> {
    const MAX: usize = 100;
    if paths.len() > MAX {
        let more = paths.len() - MAX;
        paths.truncate(MAX);
        paths.push(format!("... and {more} more"));
    }
    paths
}

/// Modified tracked files and untracked files that are not disposable: what removing the
/// worktree would only keep in its snapshot.
pub fn unsaved(root: &Path) -> Result<usize> {
    let shown = status(root)?
        .iter()
        .filter(|(untracked, path)| {
            !*untracked || !is_disposable(path) || root.join(path).join(".git").exists()
        })
        .count();
    Ok(shown + Repo::at(root).hidden_edits()?.len())
}

/// One worktree as `agt worktree list` prints it.
pub fn describe(
    repo: &Repo,
    entry: &Worktree,
    default: Option<&(String, String)>,
) -> Result<Value> {
    if !entry.path.exists() {
        return Ok(json!({
            "path": entry.path,
            "branch": entry.branch,
            "head": entry.head,
            "locked": entry.locked,
            "missing": true,
        }));
    }
    let (modified, untracked) = dirty(&entry.path)?;
    let ignored = lost(&entry.path)?.len();
    let (mut ahead, mut behind, mut merged) = (Value::Null, Value::Null, Value::Null);
    // A branch with no commit yet has no HEAD to compare.
    let unborn = entry.unborn();
    if let Some((_, reference)) = default.filter(|_| !unborn) {
        let counts = repo.git(&[
            "rev-list",
            "--left-right",
            "--count",
            &format!("{reference}...{}", entry.head),
        ])?;
        let mut numbers = counts.split_whitespace().map(str::parse::<u64>);
        if let (Some(Ok(left)), Some(Ok(right))) = (numbers.next(), numbers.next()) {
            behind = json!(left);
            ahead = json!(right);
        }
        merged = json!(repo.is_ancestor(&entry.head, reference)?);
    }
    Ok(json!({
        "path": entry.path,
        "branch": entry.branch,
        "detached": entry.branch.is_none(),
        "unborn": unborn,
        "head": entry.head,
        "locked": entry.locked,
        "modified": modified,
        "untracked": untracked,
        "ignored": ignored,
        "default_branch": default.map(|(name, _)| name),
        "ahead": ahead,
        "behind": behind,
        "merged": merged,
    }))
}

/// The live Claude Code sessions whose working directory is inside the worktree.
pub fn agents_in(live: &[Live], path: &Path) -> Value {
    let root = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let found: Vec<Value> = live
        .iter()
        .filter(|session| inside(&session.cwd, &root))
        .map(|session| {
            let text = |key: &str| session.record.get(key).and_then(Value::as_str);
            json!({
                "pid": session.pid,
                "name": text("name"),
                "status": text("status"),
                "session": text("sessionId"),
            })
        })
        .collect();
    json!(found)
}

/// The worktree a command argument names: an existing path, else the linked worktree that has
/// the branch `name` checked out. A name that is neither stays as written, so the caller's
/// own error names it.
pub fn locate(name: &Path) -> PathBuf {
    if name.exists() {
        return name.to_owned();
    }
    let Some(branch) = name.to_str() else {
        return name.to_owned();
    };
    let found = Repo::discover()
        .and_then(|repo| repo.worktrees())
        .ok()
        .and_then(|entries| {
            entries
                .into_iter()
                .find(|entry| entry.branch.as_deref() == Some(branch))
        });
    found.map_or_else(|| name.to_owned(), |entry| entry.path)
}

/// The branch or path argument of a worktree command (see [`locate`]), else the current directory.
pub fn dir_or_cwd(path: Option<PathBuf>) -> Result<PathBuf> {
    match path {
        Some(path) => Ok(locate(&path)),
        None => std::env::current_dir().map_err(ctx("read the current directory")),
    }
}

pub fn real(path: &Path) -> Result<PathBuf> {
    fs::canonicalize(path).map_err(|error| Error::new(format!("{}: {error}", path.display())))
}
