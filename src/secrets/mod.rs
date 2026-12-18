//! `agt secrets`: finds likely credentials in tracked files or staged blobs and reports
//! only `path`, `line` and rule name; matched text is never printed, not even in errors.

mod rules;

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use clap::Args;
use serde_json::json;

use crate::core::error::{Error, Result, ctx};
use crate::core::output::{self, Output};
use crate::git::Repo;

use rules::RULES;

/// The distinct findings of a scan: file, line and the rule that matched.
type Findings = BTreeSet<(String, usize, &'static str)>;

const ALLOW: &str = "agt-secrets: allow";
const FOUND: u8 = 1;

#[derive(Args)]
pub struct Cli {
    /// Limit the scan to these files or directories.
    paths: Vec<PathBuf>,
    /// Scan the staged blobs instead of the working tree.
    #[arg(long)]
    staged: bool,
    /// Print at most this many findings. The exit status still counts every one.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    limit: Option<u32>,
}

pub fn run(cli: Cli) -> Result<Output> {
    let rows = scan(&cli)?;
    Ok(report(&rows, cli.limit))
}

fn report(rows: &Findings, limit: Option<u32>) -> Output {
    let shown = rows
        .iter()
        .take(limit.map_or(usize::MAX, |limit| limit as usize));
    let output = if output::json_mode() {
        Output::Json(crate::core::shape::list(
            "findings",
            shown
                .map(|(path, line, rule)| json!({"path": path, "line": line, "rule": rule}))
                .collect(),
        ))
    } else {
        Output::Text(
            shown
                .map(|(path, line, rule)| format!("{path}:{line} {rule}\n"))
                .collect(),
        )
    };
    output.exiting(if rows.is_empty() { 0 } else { FOUND })
}

fn scan(args: &Cli) -> Result<Findings> {
    let repo = Repo::discover()?;
    let paths = scan_paths(&repo, args)?;
    let mut git: Vec<&str> = if args.staged {
        vec![
            "--literal-pathspecs",
            "diff",
            "--cached",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "-z",
            // `T` keeps a symlink replaced by a regular file; the mode check skips the reverse.
            "--diff-filter=ACMRT",
        ]
    } else {
        vec![
            "--literal-pathspecs",
            "ls-files",
            "-co",
            "--exclude-standard",
            "-z",
        ]
    };
    git.push("--");
    let listing = repo.checked_paths(&git, &paths, None, &[])?;
    let mut fields = listing
        .split(|&byte| byte == 0)
        .filter(|field| !field.is_empty());
    let mut rows = BTreeSet::new();
    while let Some(field) = fields.next() {
        let (name, object) = if args.staged {
            // `:<old mode> <new mode> <old id> <new id> <status>`, then the path.
            let meta = String::from_utf8_lossy(field).into_owned();
            let Some(name) = fields.next() else { break };
            let parts: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
            let [_, mode, _, id, _] = parts[..] else {
                continue;
            };
            // Submodules and symlinks are not file content.
            if mode == "160000" || mode == "120000" {
                continue;
            }
            (name, Some(id.to_owned()))
        } else {
            (field, None)
        };
        let Some(content) = read(&repo, name, object.as_deref())? else {
            continue;
        };
        scan_text(&String::from_utf8_lossy(name), &content, &mut rows);
    }
    Ok(rows)
}

fn scan_paths(repo: &Repo, args: &Cli) -> Result<Vec<PathBuf>> {
    let cwd = std::env::current_dir().map_err(ctx("read current directory"))?;
    let paths: Vec<PathBuf> = args.paths.iter().map(|path| cwd.join(path)).collect();
    // A missing path would match nothing and report clean, which a scanner MUST NOT do. A
    // staged scan also accepts a path in the index or in the staged diff, such as a staged
    // file since deleted from disk or a staged deletion that hooks pass along.
    for (path, full) in args.paths.iter().zip(&paths) {
        let found = full.symlink_metadata().is_ok()
            || (args.staged
                && (!repo
                    .checked_paths(
                        &["--literal-pathspecs", "ls-files", "-z", "--"],
                        std::slice::from_ref(full),
                        None,
                        &[],
                    )?
                    .is_empty()
                    || !repo
                        .checked_paths(
                            &[
                                "--literal-pathspecs",
                                "diff",
                                "--cached",
                                "--name-only",
                                "-z",
                                "--",
                            ],
                            std::slice::from_ref(full),
                            None,
                            &[],
                        )?
                        .is_empty()));
        if !found {
            return Err(Error::not_found(format!("path {}", path.display())));
        }
    }
    Ok(paths)
}

/// The file's bytes (the staged blob `object`, else the working-tree file), or `None` for a
/// file that is gone, binary or not a regular file (symlinks are never followed).
fn read(repo: &Repo, name: &[u8], object: Option<&str>) -> Result<Option<Vec<u8>>> {
    let content = if let Some(id) = object {
        repo.checked(&["cat-file", "blob", id], None, &[])?
    } else {
        let path = repo.root().join(OsStr::from_bytes(name));
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(ctx(format!("inspect {}", path.display()))(error)),
        }
        match std::fs::read(&path) {
            Ok(content) => content,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(ctx(format!("read {}", path.display()))(error)),
        }
    };
    Ok((!content.iter().take(8000).any(|&byte| byte == 0)).then_some(content))
}

fn scan_text(name: &str, content: &[u8], rows: &mut Findings) {
    for (index, line) in String::from_utf8_lossy(content).lines().enumerate() {
        if line.contains(ALLOW) {
            continue;
        }
        let hits: Vec<&'static str> = RULES
            .iter()
            .filter(|rule| rule.matches(line))
            .map(|rule| rule.name)
            .collect();
        // A named format explains the line; the generic rule would only repeat it.
        let named = hits.iter().any(|rule| *rule != rules::GENERIC);
        for rule in hits
            .into_iter()
            .filter(|rule| !named || *rule != rules::GENERIC)
        {
            rows.insert((name.to_owned(), index + 1, rule));
        }
    }
}
