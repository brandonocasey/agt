//! What `agt doctor --fix` may change: only the two things below, and only after `--yes`.
//! A line appended to the global git ignore, and a completion script written where bash or fish
//! load it, when no file is there yet.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use clap_complete::Shell;

use crate::core::error::{Result, ctx};

pub enum Fix {
    /// Add these lines to the end of the file, which is created when missing.
    AppendLines { path: PathBuf, lines: Vec<String> },
    /// Write the completion script of `shell` to a file that does not exist yet.
    Completions { path: PathBuf, shell: Shell },
}

impl Fix {
    pub fn path(&self) -> &Path {
        match self {
            Self::AppendLines { path, .. } | Self::Completions { path, .. } => path,
        }
    }

    /// What applying the fix does, in words.
    pub fn describe(&self) -> String {
        match self {
            Self::AppendLines { path, lines } => {
                format!("add {} to {}", lines.join(", "), path.display())
            }
            Self::Completions { path, shell } => {
                format!("write the {shell} completion script to {}", path.display())
            }
        }
    }

    /// Makes the change. `script` makes the completion script of a shell.
    pub fn apply(&self, script: &dyn Fn(Shell) -> Result<String>) -> Result<()> {
        match self {
            Self::AppendLines { path, lines } => append_lines(path, lines),
            Self::Completions { path, shell } => create_file(path, &script(*shell)?),
        }
    }
}

fn append_lines(path: &Path, lines: &[String]) -> Result<()> {
    make_parent(path)?;
    let existing = fs::read_to_string(path).unwrap_or_default();
    let mut text = String::new();
    if !existing.is_empty() && !existing.ends_with('\n') {
        text.push('\n');
    }
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    // Appending keeps a file that is a symlink into a dotfiles repository where it is.
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(ctx(format!("open {}", path.display())))?;
    file.write_all(text.as_bytes())
        .map_err(ctx(format!("write {}", path.display())))
}

/// Writes `text` to `path`, which MUST NOT exist: a script the user wrote is never replaced.
fn create_file(path: &Path, text: &str) -> Result<()> {
    make_parent(path)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(ctx(format!("create {}", path.display())))?;
    file.write_all(text.as_bytes())
        .map_err(ctx(format!("write {}", path.display())))
}

fn make_parent(path: &Path) -> Result<()> {
    match path.parent() {
        Some(dir) => fs::create_dir_all(dir).map_err(ctx(format!("create {}", dir.display()))),
        None => Ok(()),
    }
}
