//! Leftovers that cleanup lists but never deletes, because they may hold work or another tool
//! owns them: merged branches, backups, old Codex releases and superseded Playwright
//! browsers. Only leftovers at least [`MIN_DAYS`] old are listed. `--yes` saves the list to a
//! report, so a session can mention it without scanning every repository again.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::files::measure;
use crate::core::clock;
use crate::core::error::{Result, ctx};
use crate::core::harness;
use crate::core::local;
use crate::core::shell::quote;
use crate::store::{Namespace, Store};
use crate::worktree::prune::{self, Repositories};

const COUNT_PREFIX: &str = "<!-- count: ";

/// How old a leftover must be before it is listed.
pub const MIN_DAYS: i64 = 30;

/// Whether something last changed at `secs` is at least [`MIN_DAYS`] old at `now`.
fn old(secs: i64, now: i64) -> bool {
    now - secs >= MIN_DAYS * clock::SECS_PER_DAY
}

/// Whether nothing under `path` changed for [`MIN_DAYS`]; false when `path` cannot be read.
fn untouched(path: &Path, now: i64) -> bool {
    measure(path).is_ok_and(|(newest, _)| old(newest, now))
}

pub const SECTIONS: [(&str, &str); 4] = [
    (
        "branches",
        "Merged local branches. Delete with the command shown.",
    ),
    (
        "backups",
        "Backups. Never deleted automatically. Delete a worktree backup with the command shown.",
    ),
    (
        "codex_releases",
        "Old Codex releases. Keep current and the previous one.",
    ),
    ("playwright", "Superseded ms-playwright builds."),
];

pub struct Candidate {
    pub section: &'static str,
    /// The command to run, or the path to look at.
    pub item: String,
}

/// Merged branches under the configured roots no worktree holds and whose tip is old, each with
/// the command that deletes it. Merged worktrees are `agt cleanup --kind worktrees`.
fn merged(
    now: i64,
    repositories: &Repositories,
    found: &mut Vec<Candidate>,
    warnings: &mut Vec<String>,
) {
    for work in prune::candidates(repositories, warnings)
        .into_iter()
        .filter(|work| old(work.committed, now))
    {
        found.push(Candidate {
            section: "branches",
            item: format!(
                "git -C {} branch -d {}",
                quote(&work.repo.display().to_string()),
                quote(&work.branch)
            ),
        });
    }
}

/// Everything in the backups directory except agt's own backups, which the `backups` kind
/// handles, once old. A worktree backup is listed with the command that deletes it, by the
/// time its record states, else by its files.
fn backups(now: i64, found: &mut Vec<Candidate>) -> Result<()> {
    let store = Store::open(Namespace::Reviews)?;
    let own: Vec<PathBuf> = store
        .agt_backups()
        .unwrap_or_default()
        .into_iter()
        .map(|backup| backup.path)
        .collect();
    let worktree_backups = prune::backups()?;
    for backup in &worktree_backups {
        let made = clock::parse(&backup.created);
        if !made.map_or_else(|_| untouched(&backup.dir, now), |made| old(made, now)) {
            continue;
        }
        found.push(Candidate {
            section: "backups",
            item: format!("agt worktree backups delete {} --yes", quote(&backup.id)),
        });
    }
    let Ok(entries) = fs::read_dir(store.backups_dir()) else {
        return Ok(());
    };
    let mut sized: Vec<(u64, PathBuf)> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| !own.contains(path))
        .filter(|path| {
            !worktree_backups
                .iter()
                .any(|backup| backup.dir.parent() == Some(path.as_path()))
        })
        .filter_map(|path| {
            let (newest, bytes) = measure(&path).ok()?;
            old(newest, now).then_some((bytes, path))
        })
        .collect();
    sized.extend(unfinished_archives(&worktree_backups, now));
    sized.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (bytes, path) in sized {
        found.push(Candidate {
            section: "backups",
            item: format!("{:.1} MiB {}", bytes as f64 / 1_048_576.0, path.display()),
        });
    }
    Ok(())
}

/// The hidden `.partial` archives an interrupted worktree backup left beside the finished ones,
/// once old, with their sizes.
fn unfinished_archives(backups: &[prune::Backup], now: i64) -> Vec<(u64, PathBuf)> {
    let mut repos: Vec<&Path> = backups
        .iter()
        .filter_map(|backup| backup.dir.parent())
        .collect();
    repos.sort();
    repos.dedup();
    let mut found = Vec::new();
    for repo in repos {
        for entry in fs::read_dir(repo).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !(name.starts_with('.') && name.ends_with(".partial")) {
                continue;
            }
            if let Ok((newest, bytes)) = measure(&entry.path())
                && old(newest, now)
            {
                found.push((bytes, entry.path()));
            }
        }
    }
    found
}

/// Splits a name into text and number runs, so `1.10` sorts after `1.9` as `sort -V` does.
fn version_key(name: &str) -> Vec<(String, u64)> {
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut digits = String::new();
    for ch in name.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else {
            if !digits.is_empty() {
                parts.push((
                    std::mem::take(&mut text),
                    digits.parse().unwrap_or(u64::MAX),
                ));
                digits.clear();
            }
            text.push(ch);
        }
    }
    parts.push((text, digits.parse().unwrap_or(0)));
    parts
}

fn codex_releases(home: &Path, now: i64, found: &mut Vec<Candidate>) {
    let standalone = home
        .join(harness::CODEX_DIR)
        .join(harness::CODEX_STANDALONE_DIR);
    let releases = standalone.join("releases");
    let Ok(entries) = fs::read_dir(&releases) else {
        return;
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort_by_key(|name| version_key(name));
    let current = fs::read_link(standalone.join("current")).ok();
    let current_index = names
        .iter()
        .position(|name| current.as_deref() == Some(releases.join(name).as_path()));
    for (index, name) in names.iter().enumerate() {
        let keep = current_index.is_some_and(|at| index == at || index + 1 == at);
        if !keep && untouched(&releases.join(name), now) {
            found.push(Candidate {
                section: "codex_releases",
                item: releases.join(name).display().to_string(),
            });
        }
    }
}

/// Playwright's browser cache: `$PLAYWRIGHT_BROWSERS_PATH`, else its per-OS default
/// (`~/Library/Caches` on macOS, `$XDG_CACHE_HOME` or `~/.cache` elsewhere).
fn playwright_roots(home: &Path) -> Vec<PathBuf> {
    if let Some(path) = std::env::var_os("PLAYWRIGHT_BROWSERS_PATH").filter(|p| !p.is_empty()) {
        return vec![PathBuf::from(path)];
    }
    let mut roots = vec![home.join("Library").join("Caches").join("ms-playwright")];
    if let Ok(cache) = local::cache_home() {
        roots.push(cache.join("ms-playwright"));
    }
    roots.push(home.join(".cache").join("ms-playwright"));
    roots.dedup();
    roots
}

fn playwright(home: &Path, now: i64, found: &mut Vec<Candidate>) {
    for root in playwright_roots(home) {
        playwright_in(&root, now, found);
    }
}

fn playwright_in(root: &Path, now: i64, found: &mut Vec<Candidate>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut builds: Vec<(String, u64)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let (browser, build) = name.rsplit_once('-')?;
            let tail = browser.chars().last()?;
            (tail.is_ascii_lowercase() || tail == '_')
                .then(|| Some((browser.to_owned(), build.parse().ok()?)))
                .flatten()
        })
        .collect();
    builds.sort();
    for pair in builds.windows(2) {
        let build = root.join(format!("{}-{}", pair[0].0, pair[0].1));
        if pair[0].0 == pair[1].0 && untouched(&build, now) {
            found.push(Candidate {
                section: "playwright",
                item: build.display().to_string(),
            });
        }
    }
}

/// Every leftover at least [`MIN_DAYS`] old at `now`, and one warning per repository git cannot read.
pub fn candidates(
    now: i64,
    repositories: &Repositories,
    warnings: &mut Vec<String>,
) -> Result<Vec<Candidate>> {
    let mut found = Vec::new();
    merged(now, repositories, &mut found, warnings);
    backups(now, &mut found)?;
    let home = local::home()?;
    codex_releases(&home, now, &mut found);
    playwright(&home, now, &mut found);
    Ok(found)
}

pub fn json(candidates: &[Candidate]) -> Value {
    let mut map = serde_json::Map::new();
    for (section, _) in SECTIONS {
        let items: Vec<&str> = candidates
            .iter()
            .filter(|candidate| candidate.section == section)
            .map(|candidate| candidate.item.as_str())
            .collect();
        map.insert(section.to_owned(), json!(items));
    }
    Value::Object(map)
}

/// `$XDG_STATE_HOME/agents/reports/cleanup-candidates.md`.
pub fn report_path() -> Result<PathBuf> {
    Ok(local::agents_state()?
        .join("reports")
        .join("cleanup-candidates.md"))
}

/// Writes the report through a temporary file, so a reader never sees half of it.
pub fn save(candidates: &[Candidate], now: i64) -> Result<PathBuf> {
    let path = report_path()?;
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir).map_err(ctx("create the reports directory"))?;
    let mut text = format!(
        "# Cleanup candidates\n\n{COUNT_PREFIX}{} -->\nGenerated {}. List only; nothing here is deleted automatically.\n",
        candidates.len(),
        clock::format(now)
    );
    for (section, heading) in SECTIONS {
        text.push_str(&format!("\n## {heading}\n"));
        for candidate in candidates.iter().filter(|c| c.section == section) {
            text.push_str(&format!("- {}\n", candidate.item));
        }
    }
    local::write_atomic(&path, text.as_bytes(), false, || Ok(()))?;
    Ok(path)
}

/// The count the last saved report holds, `None` when there is no report.
pub fn saved_count() -> Result<Option<(usize, PathBuf)>> {
    let path = report_path()?;
    let Ok(text) = fs::read_to_string(&path) else {
        return Ok(None);
    };
    Ok(text
        .lines()
        .find_map(|line| {
            line.strip_prefix(COUNT_PREFIX)?
                .strip_suffix(" -->")?
                .parse()
                .ok()
        })
        .map(|count| (count, path)))
}

#[cfg(test)]
mod tests {
    use super::version_key;

    #[test]
    fn versions_sort_by_number() {
        let mut names = vec!["0.10.0", "0.9.1", "0.9.0"];
        names.sort_by_key(|name| version_key(name));
        assert_eq!(names, ["0.9.0", "0.9.1", "0.10.0"]);
    }
}
