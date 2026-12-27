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
/// Files with rules that a packet leaves out.
const GUIDES: [&str; 2] = ["CONTRIBUTING.md", "REVIEW.md"];
/// The directories that can hold one PR/MR template file, in lowercase.
const TEMPLATE_HOMES: [&str; 5] = ["", ".github", "docs", ".forgejo", ".gitea"];
/// The directories of named PR/MR templates, in lowercase.
const TEMPLATE_DIRECTORIES: [&str; 6] = [
    "pull_request_template",
    "docs/pull_request_template",
    ".github/pull_request_template",
    ".gitlab/merge_request_templates",
    ".forgejo/pull_request_template",
    ".gitea/pull_request_template",
];
/// Claude Code follows `@path` imports this many files deep.
const MAX_IMPORT_DEPTH: usize = 5;
const MAX_SYMLINK_HOPS: usize = 40;
const NO_FILE: &str = "there is no such file";
const BROKEN: &str = "its symlink target is not a file of the change's end";

/// The rule files, guides and PR/MR templates for a change to `changed`, as `end_tree` holds them.
pub fn rule_paths<'p>(
    repo: &Repo,
    end_tree: &str,
    changed: impl Iterator<Item = &'p [u8]>,
) -> Result<BTreeSet<String>> {
    let tree = repo.tree_entries(end_tree)?;
    let names = || NAMES.iter().chain(&GUIDES);
    let rules = directories_above(changed)
        .into_iter()
        .flat_map(|directory| names().map(move |name| directory.join(name)))
        .filter(|path| tree.contains_key(path));
    let templates = tree.keys().filter(|path| is_template(path)).cloned();
    Ok(rules
        .chain(templates)
        .map(|path| path.to_string_lossy().into_owned())
        .collect())
}

/// The root and every directory above a path in `changed`.
fn directories_above<'p>(changed: impl Iterator<Item = &'p [u8]>) -> BTreeSet<&'p Path> {
    let mut directories = BTreeSet::from([Path::new("")]);
    for path in changed {
        directories.extend(Path::new(OsStr::from_bytes(path)).ancestors().skip(1));
    }
    directories
}

fn is_template(path: &Path) -> bool {
    let path = path.to_string_lossy().to_lowercase();
    let (directory, name) = path.rsplit_once('/').unwrap_or(("", &path));
    let is_single = name == "pull_request_template.md" && TEMPLATE_HOMES.contains(&directory);
    let is_named = name.ends_with(".md") && TEMPLATE_DIRECTORIES.contains(&directory);
    is_single || is_named
}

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
    /// The canonical work tree root, when the change ends at the work tree. A rule file that git
    /// ignores is then read from disk.
    work_root: Option<PathBuf>,
    pub(super) files: Vec<RuleFile>,
    /// Imports of ignored files: where each one leads, and the path to show.
    ignored_imports: Vec<(PathBuf, PathBuf)>,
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
            ignored_imports: Vec::new(),
            notes: Vec::new(),
        };
        for directory in directories_above(changed) {
            for name in NAMES {
                let path = directory.join(name);
                if rules.load(&path, 0)? == Some(BROKEN) {
                    rules.skip(&path, BROKEN);
                }
            }
        }
        // A file that is also a rule file by its own name was read, so it gets no note.
        for (real, shown) in std::mem::take(&mut rules.ignored_imports) {
            if !rules.files.iter().any(|file| file.path == real) {
                rules.skip(&shown, "git ignores it or it is in a submodule");
            }
        }
        Ok(rules)
    }

    /// Reads the rule file or import at `path`. Returns why when it finds no file there.
    /// Notes any other file it does not read.
    fn load(&mut self, path: &Path, depth: usize) -> Result<Option<&'static str>> {
        let real = match self.resolve(path)? {
            Found::File(real) => real,
            Found::Outside => {
                self.skip(path, "it points outside the repository");
                return Ok(None);
            }
            // The symlink may lead to a file that git ignores, which the tree does not hold.
            Found::Broken => {
                let found = self.load_ignored(path, depth)?;
                let why = if self.misses_in_directory(path) {
                    NO_FILE
                } else {
                    BROKEN
                };
                return Ok((!found).then_some(why));
            }
            Found::Missing => {
                let found = self.load_ignored(path, depth)?;
                return Ok((!found).then_some(NO_FILE));
            }
        };
        let text = self.repo.blob(&self.tree[&real].oid)?;
        self.add(path, real, text, depth)?;
        Ok(None)
    }

    /// Whether the work tree has the directory of `path`, but nothing at `path`.
    fn misses_in_directory(&self, path: &Path) -> bool {
        self.work_root.as_ref().is_some_and(|root| {
            let full = root.join(path);
            full.parent().is_some_and(Path::is_dir) && fs::symlink_metadata(&full).is_err()
        })
    }

    /// A file that is on disk but not in the work tree's snapshot, because git ignores it. Only a
    /// rule file by its own name is read: an import could name a secret, such as `.env`.
    fn load_ignored(&mut self, path: &Path, depth: usize) -> Result<bool> {
        let Some(root) = &self.work_root else {
            return Ok(false);
        };
        let full = root.join(path);
        let Ok(metadata) = fs::symlink_metadata(&full) else {
            return Ok(false);
        };
        let Ok(canonical) = fs::canonicalize(&full) else {
            return Ok(false);
        };
        if canonical.is_dir() {
            return Ok(false);
        }
        let Ok(real) = canonical.strip_prefix(root).map(Path::to_path_buf) else {
            self.skip(path, "it points outside the repository");
            return Ok(true);
        };
        if self.tree.contains_key(&real) {
            return Ok(self.load(&real, depth)?.is_none());
        }
        if depth > 0 {
            self.ignored_imports.push((real, normalized(path)));
            return Ok(true);
        }
        // A symlink to another ignored file could name anything, such as `.env`.
        if !metadata.is_file() {
            self.skip(path, "it points to a file that git ignores");
            return Ok(true);
        }
        match fs::read(&canonical) {
            Ok(text) => self.add(path, real, text, depth)?,
            Err(error) => self.skip(path, &error.to_string()),
        }
        Ok(true)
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
            self.import(&directory, &target, depth)?;
        }
        Ok(())
    }

    /// Follows the `@target` of a rule file in `directory`, `depth` imports deep.
    fn import(&mut self, directory: &Path, target: &str, depth: usize) -> Result<()> {
        // A missing target is noted only when the word looks like a path. A mention such as
        // `@alice` stays quiet.
        if target.starts_with(['~', '/']) {
            if target.contains('/') {
                self.skip(Path::new(target), "it points outside the repository");
            }
            return Ok(());
        }
        let path = directory.join(target);
        if depth >= MAX_IMPORT_DEPTH {
            self.skip(&path, "the imports are too deep");
            return Ok(());
        }
        let looks_like_path = target.contains('/') || target.ends_with(".md");
        if let Some(why) = self.load(&path, depth + 1)?
            && looks_like_path
        {
            self.skip(&normalized(&path), why);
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
        // The last `own` parts of `pending` are from `path`, not from a symlink's target.
        let mut own = pending.len();
        // Where the symlinks lead, before the rest of `path`.
        let mut linked = PathBuf::new();
        while let Some(part) = pending.pop_front() {
            // The first part of `path` left starts where the symlinks before it lead.
            if pending.len() + 1 == own {
                linked.clone_from(&real);
            }
            if part == ".." {
                if !real.pop() {
                    return Ok(Found::Outside);
                }
                continue;
            }
            real.push(part);
            let Some(link) = self.tree.get(&real).filter(|entry| entry.is_symlink()) else {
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
            own = own.min(pending.len());
            let mut followed: VecDeque<OsString> = parts(target).collect();
            followed.append(&mut pending);
            pending = followed;
        }
        if self.tree.contains_key(&real) {
            return Ok(Found::File(real));
        }
        Ok(self.absent(hops, &linked, own))
    }

    /// What a path with no file is. `hops` symlinks led to `linked`. `own` parts of the path
    /// were still to follow below it.
    fn absent(&self, hops: usize, linked: &Path, own: usize) -> Found {
        let led_somewhere = own > 0 && self.tree.keys().any(|known| known.starts_with(linked));
        if hops == 0 || led_somewhere {
            Found::Missing
        } else {
            Found::Broken
        }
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
