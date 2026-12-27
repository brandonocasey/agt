//! `agt cleanup --only worktree-backups`: old backups whose head already landed.

use std::fs;
use std::io::Read;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use serde_json::{Value, json};

use super::{Fixture, legacy_backup, wgit};
use crate::support::{Env, OutputText, backup_path, replace_backup_entry, unix_now};

const DAY: i64 = 24 * 3600;

/// The cleanup report with the clock `days` after the backups were made.
fn cleanup(f: &Fixture, days: i64, args: &[&str]) -> Value {
    let now = i64::try_from(unix_now()).unwrap() + days * DAY;
    let output = f
        .env
        .bin(&f.env.repo)
        .arg("cleanup")
        .args(args)
        .env("AGT_NOW", now.to_string())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", output.stderr_text());
    serde_json::from_slice(&output.stdout).unwrap()
}

/// Removes the worktree into an archive and returns its id.
fn archived(f: &Fixture) -> String {
    f.json(&["remove", &f.wt.to_string_lossy(), "--yes"])["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn kept_reason(report: &Value) -> String {
    let kept = report["worktree_backups"]["kept"].as_array().unwrap();
    assert_eq!(kept.len(), 1, "{report}");
    kept[0]["reason"].as_str().unwrap().to_owned()
}

/// Adds the file `name` under `files/` in the archive at `path`.
fn add_backup_file(path: &Path, name: &str, contents: &[u8]) {
    let mut archive =
        tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(path).unwrap()));
    let mut rewritten = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        let header = entry.header().clone();
        let mut data = Vec::new();
        entry.read_to_end(&mut data).unwrap();
        rewritten.append(&header, data.as_slice()).unwrap();
    }
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o644);
    header.set_size(contents.len() as u64);
    rewritten
        .append_data(&mut header, format!("files/{name}"), contents)
        .unwrap();
    fs::write(path, rewritten.into_inner().unwrap().finish().unwrap()).unwrap();
}

/// Lands the head, then asserts that cleanup keeps backup `id` for `reason`.
/// The backup file must still exist.
fn assert_kept(f: &Fixture, id: &str, reason: &str) {
    f.env.git(&["merge", "-q", "feat"]);
    let report = cleanup(f, 31, &["--only", "worktree-backups", "--yes"]);
    assert!(kept_reason(&report).contains(reason), "{reason}: {report}");
    assert_eq!(report["worktree_backups"]["removed"], json!([]), "{report}");
    assert!(backup_path(&f.env, id).exists(), "{reason}");
}

#[test]
fn a_landed_old_backup_goes_only_when_named_and_confirmed() {
    let f = Fixture::new();
    let id = archived(&f);
    let archive = backup_path(&f.env, &id);
    f.env.git(&["merge", "-q", "feat"]);

    let plan = cleanup(&f, 31, &["--only", "worktree-backups"]);
    assert_eq!(
        plan["worktree_backups"]["remove"][0]["id"],
        json!(id),
        "{plan}"
    );
    assert_eq!(
        plan["worktree_backups"]["remove"][0]["evidence"],
        "its head is in refs/heads/main"
    );
    assert!(archive.exists());
    // The default pass and a confirmed pass that does not name the kind keep it.
    let all = cleanup(&f, 31, &["--yes"]);
    assert!(all.get("worktree_backups").is_none(), "{all}");
    assert!(archive.exists());

    let done = cleanup(&f, 31, &["--only", "worktree-backups", "--yes"]);
    assert_eq!(
        done["worktree_backups"]["removed"][0]["id"],
        json!(id),
        "{done}"
    );
    assert!(!archive.exists());
}

#[test]
fn a_young_backup_stays_unlisted() {
    let f = Fixture::new();
    let id = archived(&f);
    f.env.git(&["merge", "-q", "feat"]);
    let report = cleanup(&f, 29, &["--only", "worktree-backups", "--yes"]);
    assert_eq!(
        report["worktree_backups"],
        json!({"removed": [], "kept": []})
    );
    assert!(backup_path(&f.env, &id).exists());
}

#[test]
fn a_head_in_no_default_or_remote_branch_stays() {
    let f = Fixture::new();
    let id = archived(&f);
    let report = cleanup(&f, 31, &["--only", "worktree-backups", "--yes"]);
    assert_eq!(
        kept_reason(&report),
        "its head is in no default or remote branch"
    );
    assert!(backup_path(&f.env, &id).exists());
}

#[test]
fn a_head_on_a_remote_branch_counts() {
    let f = Fixture::new();
    let id = archived(&f);
    let remote = f.env.path("origin.git");
    f.env
        .git(&["init", "-q", "--bare", &remote.to_string_lossy()]);
    f.env
        .git(&["remote", "add", "origin", &remote.to_string_lossy()]);
    f.env.git(&["push", "-q", "origin", "feat"]);
    let report = cleanup(&f, 31, &["--only", "worktree-backups", "--yes"]);
    assert_eq!(
        report["worktree_backups"]["removed"][0]["evidence"], "its head is in origin/feat",
        "{report}"
    );
    assert!(!backup_path(&f.env, &id).exists());
}

#[test]
fn a_backup_whose_repository_or_head_cannot_be_checked_stays() {
    for (field, value, reason) in [
        (
            "repository",
            "/nonexistent/agt-repo",
            "its repository is gone",
        ),
        (
            "head",
            "not-a-commit",
            "its recorded head is not a commit id",
        ),
        (
            "head",
            "1111111111111111111111111111111111111111",
            "cannot check its head",
        ),
    ] {
        let f = Fixture::new();
        let id = archived(&f);
        f.env.git(&["merge", "-q", "feat"]);
        let archive = backup_path(&f.env, &id);
        let mut record = crate::support::read_backup(&archive).record;
        record[field] = json!(value);
        replace_backup_entry(&archive, "backup.json", record.to_string().as_bytes());
        let report = cleanup(&f, 31, &["--only", "worktree-backups", "--yes"]);
        assert!(kept_reason(&report).contains(reason), "{field}: {report}");
        assert!(archive.exists(), "{field}");
    }
}

#[test]
fn an_older_directory_backup_goes_with_its_ref() {
    let f = Fixture::new();
    let (id, dir) = legacy_backup(&f, json!([]));
    f.env.git(&["merge", "-q", "feat"]);
    assert_ne!(f.env.git(&["for-each-ref", "refs/agt/backups"]), "");
    let done = cleanup(&f, 31, &["--only", "worktree-backups", "--yes"]);
    assert_eq!(
        done["worktree_backups"]["removed"][0]["id"],
        json!(id),
        "{done}"
    );
    assert!(!dir.exists());
    assert_eq!(f.env.git(&["for-each-ref", "refs/agt/backups"]), "");
}

#[test]
fn a_clean_backup_with_an_executable_and_a_symlink_goes() {
    for env in [Env::new(), Env::sha256()] {
        let f = Fixture::with(env);
        fs::write(f.wt.join("run.sh"), "#!/bin/sh\n").unwrap();
        fs::set_permissions(f.wt.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        symlink("a.txt", f.wt.join("link")).unwrap();
        wgit(&f.env, &f.wt, &["add", "-A"]);
        wgit(&f.env, &f.wt, &["commit", "-q", "-m", "more"]);
        let id = archived(&f);
        f.env.git(&["merge", "-q", "feat"]);
        let done = cleanup(&f, 31, &["--only", "worktree-backups", "--yes"]);
        assert_eq!(
            done["worktree_backups"]["removed"][0]["id"],
            json!(id),
            "{done}"
        );
        assert!(!backup_path(&f.env, &id).exists());
    }
}

#[test]
fn a_backup_with_a_tracked_edit_stays() {
    let f = Fixture::new();
    fs::write(f.wt.join("a.txt"), "a changed\n").unwrap();
    let id = archived(&f);
    assert_kept(&f, &id, "holds uncommitted changes to a.txt");
}

#[test]
fn a_backup_with_only_a_mode_change_stays() {
    let f = Fixture::new();
    fs::set_permissions(f.wt.join("a.txt"), fs::Permissions::from_mode(0o755)).unwrap();
    let id = archived(&f);
    assert_kept(&f, &id, "holds uncommitted changes to a.txt");
}

#[test]
fn a_backup_with_a_deleted_path_stays() {
    let f = Fixture::new();
    fs::remove_file(f.wt.join("c.txt")).unwrap();
    let id = archived(&f);
    assert_kept(&f, &id, "holds deleted paths");
}

#[test]
fn a_backup_with_a_file_its_head_lacks_stays() {
    let f = Fixture::new();
    let id = archived(&f);
    add_backup_file(&backup_path(&f.env, &id), "notes.txt", b"untracked\n");
    assert_kept(&f, &id, "holds a file its head lacks: notes.txt");
}

#[test]
fn an_older_directory_backup_with_edits_or_copied_files_stays() {
    let f = Fixture::new();
    fs::write(f.wt.join("a.txt"), "a changed\n").unwrap();
    let (id, dir) = legacy_backup(&f, json!([]));
    f.env.git(&["merge", "-q", "feat"]);
    let report = cleanup(&f, 31, &["--only", "worktree-backups", "--yes"]);
    assert!(
        kept_reason(&report).contains("holds uncommitted changes"),
        "{report}"
    );
    assert!(dir.exists(), "{id}");

    let f = Fixture::new();
    let (id, dir) = legacy_backup(&f, json!([]));
    f.env.git(&["merge", "-q", "feat"]);
    let mut record: Value =
        serde_json::from_slice(&fs::read(dir.join("backup.json")).unwrap()).unwrap();
    record["copied"] = json!([".env"]);
    fs::write(dir.join("backup.json"), record.to_string()).unwrap();
    let report = cleanup(&f, 31, &["--only", "worktree-backups", "--yes"]);
    assert!(
        kept_reason(&report).contains("holds copied ignored files"),
        "{report}"
    );
    assert!(dir.exists(), "{id}");
}

#[test]
fn a_backup_with_sparse_checkout_or_worktree_config_stays() {
    // `sparse-checkout set` writes both per-worktree files; `--worktree` config only its own.
    let setups: [&[&[&str]]; 2] = [
        &[&["sparse-checkout", "set", "--no-cone", "/*"]],
        &[
            &["config", "extensions.worktreeConfig", "true"],
            &["config", "--worktree", "agt.example", "1"],
        ],
    ];
    for setup in setups {
        for directory in [false, true] {
            let f = Fixture::new();
            for args in setup {
                wgit(&f.env, &f.wt, args);
            }
            let reason = "holds sparse-checkout or per-worktree config";
            if !directory {
                let id = archived(&f);
                assert_kept(&f, &id, reason);
                continue;
            }
            let (id, dir) = legacy_backup(&f, json!([]));
            f.env.git(&["merge", "-q", "feat"]);
            let report = cleanup(&f, 31, &["--only", "worktree-backups", "--yes"]);
            assert!(kept_reason(&report).contains(reason), "{setup:?}: {report}");
            assert!(dir.exists(), "{id}");
        }
    }
}

#[test]
fn a_backup_that_cannot_be_compared_with_its_head_stays() {
    let f = Fixture::new();
    let (id, dir) = legacy_backup(&f, json!([]));
    f.env.git(&["merge", "-q", "feat"]);
    let mut record: Value =
        serde_json::from_slice(&fs::read(dir.join("backup.json")).unwrap()).unwrap();
    record["snapshot"] = json!("1111111111111111111111111111111111111111");
    fs::write(dir.join("backup.json"), record.to_string()).unwrap();
    let report = cleanup(&f, 31, &["--only", "worktree-backups", "--yes"]);
    assert!(
        kept_reason(&report).contains("cannot check what it holds"),
        "{report}"
    );
    assert!(dir.exists(), "{id}");
}
