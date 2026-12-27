//! Diffs between two trees that the user's git config cannot change.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::Write as _;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use super::history::DIFF_FLAGS;
use super::{Repo, nul_fields, text};
use crate::core::error::{Error, Result, ctx, fail};

/// Git's built-in function patterns by file name, plus `agt-js`, which it lacks. An attributes
/// file named by `core.attributesFile` ranks below the repository's own attributes.
const ATTRIBUTES: &str = "\
*.rs diff=rust
*.py diff=python
*.go diff=golang
*.rb diff=ruby
*.java diff=java
*.kt diff=kotlin
*.kts diff=kotlin
*.c diff=cpp
*.h diff=cpp
*.cc diff=cpp
*.cpp diff=cpp
*.hpp diff=cpp
*.cs diff=csharp
*.m diff=objc
*.mm diff=objc
*.php diff=php
*.sh diff=bash
*.bash diff=bash
*.css diff=css
*.scss diff=css
*.html diff=html
*.md diff=markdown
*.ex diff=elixir
*.exs diff=elixir
*.js diff=agt-js
*.jsx diff=agt-js
*.mjs diff=agt-js
*.cjs diff=agt-js
*.ts diff=agt-js
*.tsx diff=agt-js
*.mts diff=agt-js
*.cts diff=agt-js
";

/// The lines that start a JavaScript or TypeScript function, class or method. A missed start
/// only widens the context. The patterns leave out what could also be a call or a local.
const JS_FUNCTION: &str = concat!(
    "!^[ \t]*(if|else|for|while|switch|catch|do|return|with|await|new|throw)[^A-Za-z0-9_$]\n",
    "^[ \t]*((export|default|declare|abstract)[ \t]+)*((async[ \t]+)?function|class|interface|enum|namespace)([ \t*].*)$\n",
    "^[ \t]*(((public|private|protected|static|readonly|override|async|get|set|abstract)[ \t]+)*[*#]?[A-Za-z_$][A-Za-z0-9_$]*[ \t]*(<[^()]*>)?\\(.*\\)[ \t]*(:[^=(){}]*)?\\{[ \t]*)$\n",
    "^[ \t]*(((public|private|protected|static|override|async)[ \t]+)+[*#]?[A-Za-z_$][A-Za-z0-9_$]*[ \t]*(<[^()]*>)?\\([ \t]*)$\n",
    "^((export[ \t]+)?(default[ \t]+)?(const|let|var)[ \t]+[A-Za-z_$][A-Za-z0-9_$]*.*(=>|function).*)$",
);

/// One changed file between two trees.
pub struct Change {
    /// Git's status letter: `A`, `C`, `D`, `M`, `R` or `T`.
    pub status: char,
    /// Git's raw bytes of the path in the new tree. A deletion has its old path.
    pub path: Vec<u8>,
    /// Source path of a rename.
    pub old_path: Option<Vec<u8>>,
    /// Added and removed lines; `None` for a file git treats as binary.
    pub lines: Option<(u64, u64)>,
    /// True when the file changed type, which git shows as a deletion and an addition.
    split: bool,
}

impl Change {
    /// Its path, then the source path of a rename.
    pub fn paths(&self) -> impl Iterator<Item = &[u8]> {
        std::iter::once(self.path.as_slice()).chain(self.old_path.as_deref())
    }
}

/// The unchanged lines a patch shows around each change.
#[derive(Clone, Copy)]
pub enum Context {
    ThreeLines,
    /// Three lines, widened to the whole function around the change.
    WholeFunction,
}

/// Reads diffs with the global and system git config off. Diff tools, prefixes, context and
/// function patterns set there have no effect.
pub struct PlainDiff<'a> {
    repo: &'a Repo,
    attributes: tempfile::NamedTempFile,
}

impl<'a> PlainDiff<'a> {
    pub fn new(repo: &'a Repo) -> Result<Self> {
        let mut attributes =
            tempfile::NamedTempFile::new().map_err(ctx("create temporary attributes file"))?;
        attributes
            .write_all(ATTRIBUTES.as_bytes())
            .map_err(ctx("write temporary attributes file"))?;
        Ok(Self { repo, attributes })
    }

    fn run(&self, args: &[&str], input: Option<Vec<u8>>) -> Result<Vec<u8>> {
        let Some(attributes) = self.attributes.path().to_str() else {
            return fail("the temporary directory path is not UTF-8");
        };
        let attributes = format!("core.attributesFile={attributes}");
        let function = format!("diff.agt-js.xfuncname={JS_FUNCTION}");
        // Ownership was already checked under the user's `safe.directory`, which is off here.
        let safe = format!("safe.directory={}", self.repo.root().display());
        let mut all = vec![
            "-c",
            &attributes,
            "-c",
            &function,
            "-c",
            &safe,
            "-c",
            "diff.suppressBlankEmpty=false",
        ];
        all.extend_from_slice(args);
        let env = [
            ("GIT_CONFIG_GLOBAL", Path::new("/dev/null")),
            ("GIT_CONFIG_NOSYSTEM", Path::new("1")),
            ("GIT_ATTR_NOSYSTEM", Path::new("1")),
            ("GIT_DIFF_OPTS", Path::new("")),
        ];
        self.repo.checked(&all, input, &env)
    }

    fn diff_tree(&self, options: &[&str], base: &str, head: &str) -> Result<Vec<u8>> {
        let mut args = vec!["diff-tree", "-r", "-M", "--ignore-submodules=none"];
        args.extend_from_slice(options);
        args.extend_from_slice(&[base, head]);
        self.run(&args, None)
    }

    /// Changed files in git's order, with renames detected.
    pub fn changes(&self, base: &str, head: &str) -> Result<Vec<Change>> {
        let listing = self.diff_tree(&["-z", "--raw", "--numstat"], base, head)?;
        parse_changes(&listing)
    }

    /// The patch of each of `changes`.
    pub fn patches(
        &self,
        base: &str,
        head: &str,
        changes: &[Change],
        context: Context,
    ) -> Result<Vec<Vec<u8>>> {
        let mut options = vec![
            "-p",
            "-U3",
            "--inter-hunk-context=0",
            "--diff-algorithm=histogram",
            "--indent-heuristic",
        ];
        options.extend(DIFF_FLAGS);
        if matches!(context, Context::WholeFunction) {
            options.push("-W");
        }
        let output = self.diff_tree(&options, base, head)?;
        // Content lines start with ` `, `+`, `-` or `\`. This matches only headers.
        let mut starts: Vec<usize> = output
            .split_inclusive(|byte| *byte == b'\n')
            .scan(0, |offset, line| {
                let start = *offset;
                *offset += line.len();
                Some((start, line.starts_with(b"diff --git ")))
            })
            .filter_map(|(start, header)| header.then_some(start))
            .collect();
        let expected: usize = changes.iter().map(patch_count).sum();
        if starts.len() != expected {
            return fail(format!(
                "git diff-tree printed {} patches for {expected} expected",
                starts.len()
            ));
        }
        starts.push(output.len());
        let mut next = 0;
        Ok(changes
            .iter()
            .map(|change| {
                let end = next + patch_count(change);
                let patch = output[starts[next]..starts[end]].to_vec();
                next = end;
                patch
            })
            .collect())
    }

    /// The paths among `changes` that the attributes mark `linguist-generated`.
    pub fn generated(&self, changes: &[Change]) -> Result<HashSet<Vec<u8>>> {
        let mut input = Vec::new();
        for change in changes {
            input.extend_from_slice(&change.path);
            input.push(0);
        }
        if input.is_empty() {
            return Ok(HashSet::new());
        }
        let output = self.run(
            &["check-attr", "-z", "--stdin", "linguist-generated"],
            Some(input),
        )?;
        let fields: Vec<&[u8]> = output.split(|byte| *byte == 0).collect();
        Ok(fields
            .chunks_exact(3)
            .filter(|entry| matches!(entry[2], b"set" | b"true"))
            .map(|entry| entry[0].to_vec())
            .collect())
    }
}

fn patch_count(change: &Change) -> usize {
    if change.split { 2 } else { 1 }
}

/// Parses `diff-tree -z --raw --numstat`: every raw record, then every numstat record.
fn parse_changes(listing: &[u8]) -> Result<Vec<Change>> {
    let broken = || Error::new("git diff-tree printed an unexpected record");
    let mut fields = nul_fields(listing).peekable();
    let mut changes = Vec::new();
    while let Some(meta) = fields.next_if(|field| field.starts_with(b":")) {
        let meta = std::str::from_utf8(meta).map_err(|_| broken())?;
        let parts: Vec<&str> = meta[1..].split(' ').collect();
        let [old_mode, new_mode, _, _, status] = parts.as_slice() else {
            return Err(broken());
        };
        let status = status.chars().next().ok_or_else(broken)?;
        let first = fields.next().ok_or_else(broken)?.to_vec();
        let (path, old_path) = if matches!(status, 'R' | 'C') {
            (fields.next().ok_or_else(broken)?.to_vec(), Some(first))
        } else {
            (first, None)
        };
        // The file type is the mode without its three permission digits.
        let split = status == 'T' && old_mode.get(..3) != new_mode.get(..3);
        changes.push(Change {
            status,
            path,
            old_path,
            lines: None,
            split,
        });
    }
    for change in &mut changes {
        let record = fields.next().ok_or_else(broken)?;
        let mut parts = record.splitn(3, |byte| *byte == b'\t');
        let mut count = || {
            let field = parts.next()?;
            std::str::from_utf8(field).ok()?.parse::<u64>().ok()
        };
        let (added, removed) = (count(), count());
        change.lines = added.zip(removed);
        // A rename's record has an empty path. The next two fields name both paths.
        if change.old_path.is_some() {
            fields.nth(1).ok_or_else(broken)?;
        }
    }
    Ok(changes)
}

/// An entry of a tree other than a directory.
pub struct TreeEntry {
    /// Git's file mode, such as `100644`.
    pub mode: String,
    pub oid: String,
}

impl TreeEntry {
    pub fn is_symlink(&self) -> bool {
        self.mode == "120000"
    }
}

impl Repo {
    /// Every entry below the directories of `tree`, submodules included, with its raw path.
    pub fn tree_listing(&self, tree: &str) -> Result<Vec<(Vec<u8>, TreeEntry)>> {
        let listing = self.checked(&["ls-tree", "-r", "-z", "--full-tree", tree], None, &[])?;
        Ok(nul_fields(&listing)
            .filter_map(|record| {
                let tab = record.iter().position(|byte| *byte == b'\t')?;
                let meta = std::str::from_utf8(&record[..tab]).ok()?;
                let mut fields = meta.split(' ');
                let (mode, oid) = (fields.next()?, fields.nth(1)?);
                let entry = TreeEntry {
                    mode: mode.to_owned(),
                    oid: oid.to_owned(),
                };
                Some((record[tab + 1..].to_vec(), entry))
            })
            .collect())
    }

    /// The files and symlinks of `tree`, by path.
    pub fn tree_entries(&self, tree: &str) -> Result<HashMap<PathBuf, TreeEntry>> {
        Ok(self
            .tree_listing(tree)?
            .into_iter()
            // A submodule is a commit, with no contents here.
            .filter(|(_, entry)| entry.mode != "160000")
            .map(|(path, entry)| (PathBuf::from(OsString::from_vec(path)), entry))
            .collect())
    }

    pub fn blob(&self, oid: &str) -> Result<Vec<u8>> {
        self.checked(&["cat-file", "blob", oid], None, &[])
    }

    /// The id of the tree with no entries, in this repository's hash format.
    pub fn empty_tree(&self) -> Result<String> {
        text(self.checked(
            &["hash-object", "-t", "tree", "--stdin"],
            Some(Vec::new()),
            &[],
        )?)
    }
}
