//! `agt cleanup --yes --plan <id>`: a confirmed run acts only on what its preview listed, while
//! a plain `--yes` still deletes what a fresh scan finds.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Output;

use serde_json::{Value, json};

use super::{Fixture, wgit};
use crate::support::{OutputText, backup_path, unix_now};

const DAY: i64 = 24 * 3600;
/// The days past the real time at which the runs happen, so a backup made now is old.
const DAYS_ON: i64 = 31;
const KINDS: [&str; 6] = [
    "--only",
    "reviews",
    "--only",
    "worktrees",
    "--only",
    "worktree-backups",
];

fn clock(days: i64) -> i64 {
    i64::try_from(unix_now()).unwrap() + days * DAY
}

fn cleanup_at(f: &Fixture, now: i64, args: &[&str]) -> Output {
    f.env
        .bin(&f.env.repo)
        .arg("cleanup")
        .args(args)
        .env("AGT_NOW", now.to_string())
        .output()
        .unwrap()
}

fn cleanup(f: &Fixture, args: &[&str]) -> Value {
    let output = cleanup_at(f, clock(DAYS_ON), args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        output.stderr_text()
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

/// Runs the preview `args` at `now` and returns its plan id.
fn preview(f: &Fixture, now: i64, args: &[&str]) -> String {
    let output = cleanup_at(f, now, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        output.stderr_text()
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let id = report["plan_id"].as_str().unwrap().to_owned();
    assert_eq!(
        report["next"],
        json!(format!("agt cleanup --yes --plan {id}"))
    );
    id
}

fn plan_file(f: &Fixture, id: &str) -> PathBuf {
    f.env
        .path("state/agents/cleanup/plans")
        .join(format!("{id}.json"))
}

/// A review last touched in 2020, which every clock this file uses finds expired.
fn old_review(f: &Fixture, key: &str) -> PathBuf {
    let path = f
        .env
        .path("state/agents/reviews/r")
        .join(format!("{key}.json"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let stamp = "2020-01-01T00:00:00Z";
    let target = json!({
        "version": 1, "revision": 1, "key": key, "repo": "r", "kind": "branch",
        "branch": key, "branch_birth": null, "base": null, "head": null,
        "created_at": stamp, "updated_at": stamp, "review": null,
        "runs": [], "records": [], "threads": [],
    });
    fs::write(&path, serde_json::to_vec(&target).unwrap()).unwrap();
    path
}

/// A worktree on a new branch `name` holding one commit, merged into `main`.
fn landed_worktree(f: &Fixture, name: &str) -> PathBuf {
    let wt = f.env.path("trees").join(name);
    f.env
        .git(&["worktree", "add", "-q", "-b", name, &wt.to_string_lossy()]);
    fs::write(wt.join(format!("{name}.txt")), name).unwrap();
    wgit(&f.env, &wt, &["add", "-A"]);
    wgit(&f.env, &wt, &["commit", "-q", "-m", name]);
    f.env.git(&["merge", "-q", "--no-edit", name]);
    wt
}

fn has_branch(f: &Fixture, name: &str) -> bool {
    !f.env.git(&["branch", "--list", name]).is_empty()
}

/// The branch and reason of each row of the worktree report that was kept.
fn kept_reasons(report: &Value) -> Vec<(String, String)> {
    report["worktrees"]["repositories"][0]["kept"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["branch"].as_str().unwrap().to_owned(),
                row["reason"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn a_confirmed_plan_leaves_what_its_preview_did_not_list_and_a_plain_yes_deletes_it() {
    let f = Fixture::new();
    let id = preview(&f, clock(DAYS_ON), &KINDS);
    let review = old_review(&f, "old");
    let wt = landed_worktree(&f, "late");
    let backed_up = landed_worktree(&f, "gone");
    let backup = f.json(&["remove", &backed_up.to_string_lossy(), "--yes"])["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let plan = cleanup(&f, &["--yes", "--plan", &id]);
    let why = format!("not in plan {id}");
    assert!(
        plan["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["category"] == "reviews" && row["why"] == json!(why)),
        "{plan}"
    );
    let kept = kept_reasons(&plan);
    assert!(kept.contains(&("late".into(), why.clone())), "{kept:?}");
    assert!(kept.contains(&("gone".into(), why.clone())), "{kept:?}");
    assert_eq!(plan["worktree_backups"]["removed"], json!([]), "{plan}");
    assert_eq!(plan["worktree_backups"]["kept"][0]["id"], json!(backup));
    assert_eq!(plan["worktree_backups"]["kept"][0]["reason"], json!(why));
    assert!(review.exists() && wt.exists() && backup_path(&f.env, &backup).exists());
    assert!(has_branch(&f, "late"));

    let mut plain = vec!["--yes"];
    plain.extend(KINDS);
    cleanup(&f, &plain);
    assert!(!review.exists() && !wt.exists() && !backup_path(&f.env, &backup).exists());
}

#[test]
fn a_confirmed_plan_removes_what_its_preview_listed_with_its_kinds_and_flags() {
    let f = Fixture::new();
    let review = old_review(&f, "old");
    let wt = landed_worktree(&f, "late");
    fs::write(wt.join("scratch.txt"), "untracked").unwrap();
    let mut args = vec!["--dirty"];
    args.extend(KINDS);
    let id = preview(&f, clock(DAYS_ON), &args);

    let done = cleanup(&f, &["--yes", "--plan", &id]);
    assert!(!review.exists() && !wt.exists(), "{done}");
    assert_eq!(done["plan_id"], json!(id));
    assert!(!has_branch(&f, "late"));
}

#[test]
fn a_plan_can_be_narrowed_with_worktree() {
    let f = Fixture::new();
    let (first, second) = (landed_worktree(&f, "first"), landed_worktree(&f, "second"));
    let id = preview(&f, clock(DAYS_ON), &["--only", "worktrees"]);

    cleanup(&f, &["--yes", "--plan", &id, "--worktree", "first"]);
    assert!(!first.exists());
    assert!(second.exists());
}

#[test]
fn a_plan_that_cannot_be_used_deletes_nothing() {
    let f = Fixture::new();
    let review = old_review(&f, "old");
    let now = clock(DAYS_ON);
    let id = preview(&f, now, &KINDS);
    let refused: [(&[&str], &str); 6] = [
        (
            &["--yes", "--plan", "cp-zzzzzzzz"],
            "no saved cleanup plan cp-zzzzzzzz",
        ),
        (
            &["--yes", "--plan", "../cp-zzzzzzzz"],
            "is not a cleanup plan id",
        ),
        (&["--plan", &id], "--yes"),
        (&["--yes", "--plan", &id, "--only", "reviews"], "--only"),
        (&["--yes", "--plan", &id, "--dirty"], "--dirty"),
        (&["--yes", "--plan", &id, "--count"], "--count"),
    ];
    for (args, message) in refused {
        let output = cleanup_at(&f, now, args);
        assert!(!output.status.success(), "{args:?}");
        let error = output.stderr_text();
        assert!(error.contains(message), "{args:?}: {error}");
        assert!(review.exists(), "{args:?}");
    }

    let output = cleanup_at(&f, now + DAY + 1, &["--yes", "--plan", &id]);
    assert!(!output.status.success());
    assert!(output.stderr_text().contains("more than a day old"));
    assert!(review.exists());
    let output = cleanup_at(&f, now + DAY, &["--yes", "--plan", &id]);
    assert!(output.status.success(), "{}", output.stderr_text());
    assert!(!review.exists());
}

#[test]
fn a_preview_deletes_the_plans_more_than_a_day_old() {
    let f = Fixture::new();
    let now = clock(DAYS_ON);
    let (old, kept) = (preview(&f, now, &KINDS), preview(&f, now + DAY, &KINDS));
    assert!(plan_file(&f, &old).exists());

    let newest = preview(&f, now + DAY + 1, &KINDS);
    assert!(!plan_file(&f, &old).exists());
    assert!(plan_file(&f, &kept).exists() && plan_file(&f, &newest).exists());
}

#[test]
fn a_plan_file_is_private() {
    let f = Fixture::new();
    let id = preview(&f, clock(DAYS_ON), &KINDS);
    let mode = fs::metadata(plan_file(&f, &id))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn a_confirmed_plan_clears_only_the_caches_its_preview_listed() {
    let f = Fixture::new();
    let exclude = f.env.repo.join(".git/info/exclude");
    fs::write(&exclude, "target/\n").unwrap();
    fs::create_dir_all(f.wt.join("node_modules/pkg")).unwrap();
    let id = preview(&f, clock(DAYS_ON), &["--only", "worktrees"]);
    fs::create_dir_all(f.wt.join("target")).unwrap();

    let done = cleanup(&f, &["--yes", "--plan", &id]);
    assert!(!f.wt.join("node_modules").exists(), "{done}");
    assert!(f.wt.join("target").exists(), "{done}");
    let why = format!("not in plan {id}");
    assert!(
        kept_reasons(&done).contains(&("feat".into(), why)),
        "{done}"
    );
}
