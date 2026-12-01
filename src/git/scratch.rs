use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use super::{Repo, nul_fields, text};
use crate::core::error::{Result, ctx, fail};

impl Repo {
    /// A copy of the index in a scratch directory, to run index-changing commands against.
    fn scratch_index(&self) -> Result<(tempfile::TempDir, PathBuf)> {
        let index = self.git(&["rev-parse", "--path-format=absolute", "--git-path", "index"])?;
        let scratch = tempfile::tempdir().map_err(ctx("create temporary index directory"))?;
        let temp_index = scratch.path().join("index");
        // Keep the index's mtime on the copy: git trusts cached stat data only for entries
        // older than the index file, so a newer copy would hide files changed in the same
        // second as the last `git add` (racy git). macOS copies keep it; Linux copies do not.
        // Read the time before copying: if git replaces the index meanwhile, an older time
        // only makes git recheck more files.
        let modified = fs::metadata(&index).and_then(|meta| meta.modified());
        match fs::copy(&index, &temp_index) {
            Ok(_) => {
                let modified = modified.map_err(ctx(format!("read git index time {index}")))?;
                fs::File::options()
                    .write(true)
                    .open(&temp_index)
                    .and_then(|file| file.set_modified(modified))
                    .map_err(ctx("set temporary index time"))?;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return fail(format!("copy git index {index}: {error}")),
        }
        Ok((scratch, temp_index))
    }

    /// Tree id of the work tree as `git add -A` would stage it, built in a copy of the index so
    /// the real index is untouched and tracked ignored files stay in the tree.
    pub fn worktree_tree(&self) -> Result<String> {
        let (_scratch, temp_index) = self.scratch_index()?;
        let env = [("GIT_INDEX_FILE", temp_index.as_path())];
        self.checked(&["add", "-A"], None, &env)?;
        text(self.checked(&["write-tree"], None, &env)?)
    }

    /// Like [`Self::worktree_tree`], but a tracked file marked skip-worktree or assume-unchanged
    /// that exists on disk is taken as it is, not as the index has it. A file that is gone (a
    /// sparse checkout) keeps its entry, or the tree would record it as deleted.
    pub fn worktree_tree_with_hidden_edits(&self) -> Result<String> {
        let (_scratch, temp_index) = self.scratch_index()?;
        self.unhide(&temp_index)?;
        let env = [("GIT_INDEX_FILE", temp_index.as_path())];
        // `--sparse` (git 2.35) makes add take files outside the sparse-checkout patterns too.
        // `-u`: tracked files only. A backup never keeps untracked files.
        let sparse = self.exec(&["add", "--sparse", "-u"], None, &env)?;
        if !sparse.status.success() {
            let stderr = String::from_utf8_lossy(&sparse.stderr);
            if !(stderr.contains("unknown option") || stderr.contains("usage:")) {
                return fail(format!("git add --sparse -u failed: {}", stderr.trim()));
            }
            // An older git cannot add paths outside the patterns: take what it can, then
            // refuse if the tree is not the working tree, rather than lose an edit.
            self.checked(&["add", "-u"], None, &env)?;
            let tree = text(self.checked(&["write-tree"], None, &env)?)?;
            let lost = self.checked(&["diff-files", "--name-only", "-z"], None, &env)?;
            if let Some(name) = nul_fields(&lost).next() {
                return fail(format!(
                    "{} is outside the sparse-checkout patterns and this git ({}) cannot back it up; widen the patterns with `git sparse-checkout add` or upgrade to git 2.35",
                    String::from_utf8_lossy(name),
                    self.git(&["--version"])?
                ));
            }
            return Ok(tree);
        }
        text(self.checked(&["write-tree"], None, &env)?)
    }

    /// The tracked files marked skip-worktree or assume-unchanged that exist on disk and differ
    /// from the index: edits `git status` does not show.
    pub fn hidden_edits(&self) -> Result<Vec<String>> {
        let (_scratch, temp_index) = self.scratch_index()?;
        let flagged = self.unhide(&temp_index)?;
        if flagged.is_empty() {
            return Ok(Vec::new());
        }
        let env = [("GIT_INDEX_FILE", temp_index.as_path())];
        let changed = self.checked(&["diff", "--name-only", "-z", "--no-renames"], None, &env)?;
        Ok(nul_fields(&changed)
            .map(|name| String::from_utf8_lossy(name).into_owned())
            .filter(|name| flagged.contains(name))
            .collect())
    }

    /// Clears skip-worktree and assume-unchanged in the scratch index for each flagged file that
    /// exists on disk; returns those paths.
    fn unhide(&self, temp_index: &Path) -> Result<Vec<String>> {
        let env = [("GIT_INDEX_FILE", temp_index)];
        let listing = self.checked(&["ls-files", "-v", "-z"], None, &env)?;
        let mut flagged = Vec::new();
        let mut input = Vec::new();
        for entry in nul_fields(&listing).filter(|e| e.len() > 2) {
            let (tag, path) = (entry[0], &entry[2..]);
            if tag != b'S' && !tag.is_ascii_lowercase() {
                continue;
            }
            let name = String::from_utf8_lossy(path).into_owned();
            if fs::symlink_metadata(self.root.join(OsStr::from_bytes(path))).is_ok() {
                input.extend_from_slice(path);
                input.push(0);
                flagged.push(name);
            }
        }
        if !input.is_empty() {
            // One flag per run: with both, git clears only one of them.
            for flag in ["--no-skip-worktree", "--no-assume-unchanged"] {
                self.checked(
                    &["update-index", flag, "-z", "--stdin"],
                    Some(input.clone()),
                    &env,
                )?;
            }
        }
        Ok(flagged)
    }
}
