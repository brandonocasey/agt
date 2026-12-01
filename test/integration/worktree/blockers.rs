//! What keeps `agt worktree remove` from removing a worktree: every blocking process is named,
//! and `--stop-daemons` stops only the daemons on its allowlist.

use super::{Fixture, Reaped};
use crate::support::process;

/// A process that is not on the allowlist, running in the worktree.
fn sleeper(f: &Fixture) -> Reaped {
    let child = std::process::Command::new("sleep")
        .arg("60")
        .current_dir(&f.wt)
        .spawn()
        .unwrap();
    process::wait_for_cwd(child.id(), &f.wt);
    Reaped::new(child)
}

fn daemon(f: &Fixture, name: &str) -> Reaped {
    let child = process::daemon(&f.wt, name);
    process::wait_for_cwd(child.id(), &f.wt);
    Reaped::new(child)
}

fn refusal(f: &Fixture, args: &[&str]) -> String {
    let output = f.agt(&f.env.repo, args);
    assert_eq!(output.status.code(), Some(1), "{args:?}");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn every_blocking_process_is_named_once() {
    let f = Fixture::new();
    let wt = f.wt.to_string_lossy().into_owned();
    let (first, second) = (sleeper(&f), sleeper(&f));
    let error = refusal(&f, &["remove", &wt]);
    for child in [&first, &second] {
        let pid = child.0.id().to_string();
        assert_eq!(
            error.matches(&format!("process {pid} (")).count(),
            1,
            "{error}"
        );
    }
    assert!(!error.contains("[stoppable"), "{error}");
    assert!(f.wt.exists());
}

#[test]
fn a_daemon_blocks_without_the_flag_and_is_named_as_stoppable() {
    let f = Fixture::new();
    let wt = f.wt.to_string_lossy().into_owned();
    let mut child = daemon(&f, "eslint_d");
    let error = refusal(&f, &["remove", &wt, "--yes"]);
    assert!(
        error.contains(&format!("process {} (", child.0.id()))
            && error.contains("[stoppable with --stop-daemons]"),
        "{error}"
    );
    assert!(child.0.try_wait().unwrap().is_none());
    assert!(f.wt.exists());
}

#[test]
fn the_plan_lists_the_daemons_and_stops_nothing() {
    let f = Fixture::new();
    let wt = f.wt.to_string_lossy().into_owned();
    let (eslint, prettier) = (daemon(&f, "eslint_d"), daemon(&f, "prettierd"));
    let plan = f.json(&["remove", &wt, "--stop-daemons"]);
    assert_eq!(plan["plan"], true);
    let mut listed: Vec<u64> = plan["stop"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["pid"].as_u64().unwrap())
        .collect();
    listed.sort_unstable();
    let mut expected = [u64::from(eslint.0.id()), u64::from(prettier.0.id())];
    expected.sort_unstable();
    assert_eq!(listed, expected, "{plan}");
    for mut child in [eslint, prettier] {
        assert!(child.0.try_wait().unwrap().is_none());
    }
    assert!(f.wt.exists());
}

#[test]
fn stop_daemons_stops_the_daemons_and_removes_the_worktree() {
    let f = Fixture::new();
    let wt = f.wt.to_string_lossy().into_owned();
    let mut child = daemon(&f, "eslint_d");
    let done = f.json(&["remove", &wt, "--yes", "--stop-daemons"]);
    assert_eq!(done["stopped"][0]["pid"], child.0.id(), "{done}");
    assert!(!f.wt.exists());
    // SIGTERM ended it: a process the test started, so it is reaped here.
    assert!(std::os::unix::process::ExitStatusExt::signal(&child.0.wait().unwrap()).is_some());
}

#[test]
fn stop_daemons_leaves_a_worktree_with_another_blocker_alone() {
    let f = Fixture::new();
    let wt = f.wt.to_string_lossy().into_owned();
    let mut child = daemon(&f, "eslint_d");
    let other = sleeper(&f);
    let error = refusal(&f, &["remove", &wt, "--yes", "--stop-daemons"]);
    assert!(
        error.contains(&format!("process {} (", other.0.id())),
        "{error}"
    );
    assert!(
        error.contains("[blocking]") && error.contains("[stoppable]"),
        "{error}"
    );
    assert!(
        child.0.try_wait().unwrap().is_none(),
        "the daemon was stopped"
    );
    assert!(f.wt.exists());
}

#[test]
fn only_the_allowlist_is_stopped() {
    let f = Fixture::new();
    let wt = f.wt.to_string_lossy().into_owned();
    // `npm ci`, a watcher or an editor helper is real work, whatever it is named.
    let mut watcher = daemon(&f, "file-watch");
    let error = refusal(&f, &["remove", &wt, "--yes", "--stop-daemons"]);
    assert!(
        error.contains(&format!("process {} (", watcher.0.id())),
        "{error}"
    );
    assert!(!error.contains("[stoppable"), "{error}");
    assert!(watcher.0.try_wait().unwrap().is_none());
}
