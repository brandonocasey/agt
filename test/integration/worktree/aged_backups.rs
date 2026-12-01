//! `agt cleanup --only worktree-backups`: old backups whose head already landed.

use serde_json::{Value, json};

use super::{Fixture, legacy_backup};
use crate::support::{backup_path, replace_backup_entry, unix_now};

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
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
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
