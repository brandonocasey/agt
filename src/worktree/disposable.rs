//! Which ignored paths a backup skips: what a build or install recreates.

use crate::core::harness;

const DIRS: [&str; 20] = [
    "node_modules",
    ".venv",
    "vendor",
    "target",
    "dist",
    "build",
    "coverage",
    // Caches a tool regenerates on its next run.
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".next",
    ".gradle",
    ".turbo",
    ".parcel-cache",
    ".tox",
    ".hypothesis",
    ".svelte-kit",
    ".terraform",
    "htmlcov",
];

/// Whether `name`, a file name, is a file the operating system writes and recreates.
pub fn is_os_junk(name: &str) -> bool {
    matches!(name, ".DS_Store" | "Thumbs.db" | "desktop.ini")
}

/// Whether `path` (`/`-separated, ending in `/`) is a dependency or build-cache directory, such
/// as `node_modules/`. An install or build recreates these.
pub fn is_cache_dir(path: &str) -> bool {
    path.strip_suffix('/')
        .and_then(|dir| dir.rsplit('/').next())
        .is_some_and(is_cache_name)
}

fn is_cache_name(name: &str) -> bool {
    DIRS.contains(&name) || name.ends_with(".egg-info")
}

/// Whether `path` (relative, `/`-separated; a trailing `/` marks a directory) is disposable.
/// Files such as `.env*`, credentials, notes and source are never disposable.
pub fn is_disposable(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    let dirs = &parts[..parts.len() - 1];
    let name = if path.ends_with('/') {
        ""
    } else {
        parts[parts.len() - 1]
    };
    if dirs.iter().any(|dir| is_cache_name(dir)) {
        return true;
    }
    let scratch: Vec<&str> = harness::SCRATCH_DIR.split('/').collect();
    if dirs
        .windows(scratch.len())
        .any(|window| window == scratch.as_slice())
    {
        return true;
    }
    is_os_junk(name)
        || name.ends_with(".log")
        || name.ends_with(".tsbuildinfo")
        || name == ".coverage"
        || name.starts_with(".coverage.")
        || name == ".eslintcache"
        || name.ends_with(".swp")
        || name.ends_with(".swo")
        || name.ends_with('~')
        || name.starts_with(".#")
        || (name.len() > 1 && name.starts_with('#') && name.ends_with('#'))
}

#[cfg(test)]
mod tests;
