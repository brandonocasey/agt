//! The AGENTS.md and CLAUDE.md files that apply to a change, read at its end tree.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use super::display;
use crate::core::error::{Result, ctx};
use crate::git::Repo;
use crate::git::diff::TreeEntry;

const NAMES: [&str; 3] = ["AGENTS.md", "CLAUDE.md", ".claude/CLAUDE.md"];
/// Claude Code follows `@path` imports this many files deep.
const MAX_IMPORT_DEPTH: usize = 5;
const MAX_SYMLINK_HOPS: usize = 40;

pub(super) struct RuleFile {
    /// Where the text is, after symlinks.
    path: PathBuf,
    /// Other names that lead to the same file.
    pub(super) aliases: Vec<String>,
    pub(super) text: Vec<u8>,
}

impl RuleFile {
    pub(super) fn name(&self) -> String {
        display(self.path.as_os_str().as_bytes())
    }
}

enum Found {
    File(PathBuf),
    Outside,
    /// A symlink that ends at nothing in the tree.
    Broken,
    Missing,
}

pub(super) struct Rules<'a> {
    repo: &'a Repo,
    tree: HashMap<PathBuf, TreeEntry>,
    /// The canonical work tree root, when the end of the change is the work tree: a rule file
    /// that git ignores is then read from disk.
    work_root: Option<PathBuf>,
    pub(super) files: Vec<RuleFile>,
    /// Rule files and imports that were not read, with why.
    pub(super) notes: Vec<String>,
}

impl<'a> Rules<'a> {
    /// Reads the rule files of the root and of every directory above a path in `changed`.
    pub(super) fn collect<'p>(
        repo: &'a Repo,
        end_tree: &str,
        working: bool,
        changed: impl Iterator<Item = &'p [u8]>,
    ) -> Result<Self> {
        let work_root = if working {
            Some(fs::canonicalize(repo.root()).map_err(ctx("resolve the work tree root"))?)
        } else {
            None
        };
        let mut rules = Self {
            repo,
            tree: repo.tree_entries(end_tree)?,
            work_root,
            files: Vec::new(),
            notes: Vec::new(),
        };
        let mut directories = BTreeSet::from([Path::new("")]);
        for path in changed {
            directories.extend(Path::new(OsStr::from_bytes(path)).ancestors().skip(1));
        }
        for directory in directories {
            for name in NAMES {
                rules.load(&directory.join(name), 0)?;
            }
        }
        Ok(rules)
    }

    fn load(&mut self, path: &Path, depth: usize) -> Result<()> {
        let real = match self.resolve(path)? {
            Found::File(real) => real,
            Found::Outside => {
                self.skip(path, "it points outside the repository");
                return Ok(());
            }
            Found::Broken => {
                self.skip(path, "its symlink target is not a file of the change's end");
                return Ok(());
            }
            Found::Missing => return self.load_ignored(path, depth),
        };
        let text = self.repo.blob(&self.tree[&real].oid)?;
        self.add(path, real, text, depth)
    }

    /// A rule file that is on disk but not in the work tree's snapshot, because git ignores it.
    fn load_ignored(&mut self, path: &Path, depth: usize) -> Result<()> {
        let Some(root) = &self.work_root else {
            return Ok(());
        };
        let full = root.join(path);
        let Ok(metadata) = fs::symlink_metadata(&full) else {
            return Ok(());
        };
        if metadata.is_dir() {
            return Ok(());
        }
        let Ok(canonical) = fs::canonicalize(&full) else {
            self.skip(path, "its symlink target does not exist");
            return Ok(());
        };
        let Ok(real) = canonical.strip_prefix(root).map(Path::to_path_buf) else {
            self.skip(path, "it points outside the repository");
            return Ok(());
        };
        if self.tree.contains_key(&real) {
            return self.load(&real, depth);
        }
        // A symlink to another ignored file could name anything, such as `.env`.
        if !metadata.is_file() {
            self.skip(path, "it points to a file that git ignores");
            return Ok(());
        }
        match fs::read(&full) {
            Ok(text) => self.add(path, path.to_path_buf(), text, depth),
            Err(error) => {
                self.skip(path, &error.to_string());
                Ok(())
            }
        }
    }

    fn add(&mut self, path: &Path, real: PathBuf, text: Vec<u8>, depth: usize) -> Result<()> {
        let name = normalized(path);
        let alias = (name != real).then(|| display(name.as_os_str().as_bytes()));
        if let Some(known) = self.files.iter_mut().find(|file| file.path == real) {
            if let Some(alias) = alias
                && !known.aliases.contains(&alias)
            {
                known.aliases.push(alias);
            }
            return Ok(());
        }
        let directory = real.parent().unwrap_or(Path::new("")).to_path_buf();
        let targets = imports(&String::from_utf8_lossy(&text));
        self.files.push(RuleFile {
            path: real,
            aliases: alias.into_iter().collect(),
            text,
        });
        for target in targets {
            if target.starts_with(['~', '/']) {
                // Other `@` words, such as a mention, are not paths.
                if target.contains('/') {
                    self.skip(Path::new(&target), "it points outside the repository");
                }
            } else if depth < MAX_IMPORT_DEPTH {
                self.load(&directory.join(target), depth + 1)?;
            } else {
                self.skip(&directory.join(target), "the imports are too deep");
            }
        }
        Ok(())
    }

    fn skip(&mut self, path: &Path, why: &str) {
        let note = format!("{}: not read, {why}", display(path.as_os_str().as_bytes()));
        if !self.notes.contains(&note) {
            self.notes.push(note);
        }
    }

    /// Follows the tree's symlinks, so nothing outside the tree is ever opened.
    fn resolve(&self, path: &Path) -> Result<Found> {
        let mut pending: VecDeque<OsString> = parts(path).collect();
        let mut real = PathBuf::new();
        let mut hops = 0;
        while let Some(part) = pending.pop_front() {
            if part == ".." {
                if !real.pop() {
                    return Ok(Found::Outside);
                }
                continue;
            }
            real.push(part);
            let Some(link) = self.tree.get(&real).filter(|entry| entry.symlink) else {
                continue;
            };
            hops += 1;
            if hops > MAX_SYMLINK_HOPS {
                return Ok(Found::Broken);
            }
            let target = self.repo.blob(&link.oid)?;
            let target = Path::new(OsStr::from_bytes(&target));
            if target.is_absolute() {
                return Ok(Found::Outside);
            }
            real.pop();
            let mut followed: VecDeque<OsString> = parts(target).collect();
            followed.append(&mut pending);
            pending = followed;
        }
        Ok(match self.tree.contains_key(&real) {
            true => Found::File(real),
            false if hops > 0 => Found::Broken,
            false => Found::Missing,
        })
    }
}

/// `path` with each `name/..` pair of an import removed, to show it.
fn normalized(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for part in parts(path) {
        if part != ".." || !normal.pop() {
            normal.push(part);
        }
    }
    normal
}

/// The names and `..` steps of a relative path.
fn parts(path: &Path) -> impl Iterator<Item = OsString> {
    path.components().filter_map(|part| match part {
        Component::Normal(name) => Some(name.to_owned()),
        Component::ParentDir => Some("..".into()),
        _ => None,
    })
}

/// The `@path` words of a rule file, outside code blocks and code spans.
fn imports(text: &str) -> Vec<String> {
    let mut fenced = false;
    let mut found = Vec::new();
    for line in text.lines() {
        let start = line.trim_start();
        if start.starts_with("```") || start.starts_with("~~~") {
            fenced = !fenced;
        } else if !fenced {
            let words = line.split('`').step_by(2).flat_map(str::split_whitespace);
            found.extend(words.filter_map(|word| {
                let target = word.strip_prefix('@')?;
                let target = target.trim_end_matches(['.', ',', ';', ':', ')']);
                (!target.is_empty()).then(|| target.to_owned())
            }));
        }
    }
    found
}
