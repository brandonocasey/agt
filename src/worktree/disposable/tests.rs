use super::is_disposable;

#[test]
fn dependency_build_and_scratch_paths_are_disposable() {
    for path in [
        "node_modules/",
        "web/node_modules/a/b.js",
        ".venv/",
        "target/debug/agt",
        "dist/",
        "coverage/lcov.info",
        "pkg/__pycache__/",
        ".pytest_cache/v/cache",
        ".mypy_cache/",
        ".ruff_cache/",
        "web/.next/cache/x",
        ".gradle/",
        ".turbo/",
        ".parcel-cache/",
        ".tox/py/lib",
        "app.log",
        "x/tsconfig.tsbuildinfo",
        ".DS_Store",
        "src/.DS_Store",
        "Thumbs.db",
        "assets/desktop.ini",
        "a.swp",
        "notes.txt~",
        ".#lock",
        "#draft#",
        ".cache/agents/scratch/t/file",
        ".cache/agents/scratch/",
        ".hypothesis/",
        "web/.svelte-kit/output/x",
        "infra/.terraform/",
        "htmlcov/index.html",
        "src/pkg.egg-info/",
        ".coverage",
        ".coverage.host.1234",
        "web/.eslintcache",
    ] {
        assert!(is_disposable(path), "{path}");
    }
}

#[test]
fn secrets_notes_and_source_are_kept() {
    for path in [
        ".env",
        ".env.local",
        ".next.env",
        "__pycache__",
        ".tox",
        "config/credentials.json",
        "NOTES.md",
        "src/main.rs",
        "build",
        "dist.txt",
        ".cache/other/file",
        ".cache/agents/keep.txt",
        "secrets/",
        ".coveragerc",
        "terraform.tfstate",
    ] {
        assert!(!is_disposable(path), "{path}");
    }
}
