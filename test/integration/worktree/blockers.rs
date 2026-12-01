//! What keeps `agt worktree remove` from removing a worktree: every blocking process is named,
//! and `--stop-daemons` stops only the daemons on its allowlist.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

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

/// A process in the worktree whose `argv[0]` is `program` and whose arguments are `args`.
fn running(f: &Fixture, program: &str, args: &[&str]) -> Reaped {
    let child = process::daemon(&f.wt, program, args);
    process::wait_for_cwd(child.id(), &f.wt);
    Reaped::new(child)
}

fn daemon(f: &Fixture, name: &str) -> Reaped {
    running(f, name, &[])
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
    let eslint = daemon(&f, "eslint_d");
    // A daemon started by its full path is still the daemon.
    let prettier = daemon(&f, "/opt/tools/node_modules/.bin/prettierd");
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

/// Not a test of its own: with `AGT_TEST_RESPAWN` and `AGT_TEST_RESPAWN_READY` set to file paths
/// it stands in for a daemon that starts again when stopped. Once it handles SIGTERM it writes
/// its own pid to the ready file. On SIGTERM it starts another `eslint_d` in its directory,
/// writes that one's pid to the first file, and exits.
#[test]
fn respawner() {
    static TERMINATED: AtomicBool = AtomicBool::new(false);
    extern "C" fn on_term(_: libc::c_int) {
        TERMINATED.store(true, Ordering::SeqCst);
    }
    let (Some(pid_file), Some(ready_file)) = (
        std::env::var_os("AGT_TEST_RESPAWN"),
        std::env::var_os("AGT_TEST_RESPAWN_READY"),
    ) else {
        return;
    };
    // SAFETY: the handler only stores to an atomic.
    unsafe {
        libc::signal(
            libc::SIGTERM,
            on_term as extern "C" fn(libc::c_int) as usize,
        )
    };
    std::fs::write(ready_file, std::process::id().to_string()).unwrap();
    while !TERMINATED.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let again = process::daemon(&std::env::current_dir().unwrap(), "eslint_d", &[]);
    std::fs::write(pid_file, again.id().to_string()).unwrap();
    // The new daemon outlives this one, as a daemon an editor starts again does.
    std::mem::forget(again);
}

#[test]
fn a_daemon_that_starts_again_keeps_the_worktree() {
    use std::os::unix::process::CommandExt;
    let f = Fixture::new();
    let wt = f.wt.to_string_lossy().into_owned();
    let pid_file = f.env.path("respawn.pid");
    let ready_file = f.env.path("respawn.ready");
    let first = std::process::Command::new(std::env::current_exe().unwrap())
        .arg0("eslint_d")
        .args([
            "--exact",
            "worktree::blockers::respawner",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("AGT_TEST_RESPAWN", &pid_file)
        .env("AGT_TEST_RESPAWN_READY", &ready_file)
        .current_dir(&f.wt)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    process::wait_for_cwd(first.id(), &f.wt);
    let first = Reaped::new(first);
    // The cwd is set before exec, so only the ready file shows SIGTERM is handled.
    process::wait_for_pid(&ready_file);

    let error = refusal(&f, &["remove", &wt, "--yes", "--stop-daemons"]);
    // The second daemon is not the test's child: stop it by its pid before asserting.
    let again: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    unsafe { libc::kill(again, libc::SIGKILL) };
    drop(first);
    assert!(
        error.contains(&format!("process {again} ("))
            && error.contains("[still running after it was stopped]"),
        "{error}"
    );
    assert!(f.wt.exists());
}

#[test]
fn only_the_allowlist_is_stopped() {
    let f = Fixture::new();
    let wt = f.wt.to_string_lossy().into_owned();
    // `npm ci`, a watcher or an editor helper is real work, whatever it is named, and so is a
    // program that only mentions a daemon in its arguments or sits under a path that names one.
    let decoys: [(&str, &[&str]); 4] = [
        ("file-watch", &[]),
        ("node", &["/src/prettierd-config/node_modules/.bin/vite"]),
        ("tail", &["/src/eslint_d/x.log"]),
        ("codex", &["exec", "fix prettierd"]),
    ];
    for (program, args) in decoys {
        let mut decoy = running(&f, program, args);
        let error = refusal(&f, &["remove", &wt, "--yes", "--stop-daemons"]);
        assert!(
            error.contains(&format!("process {} (", decoy.0.id())),
            "{program}: {error}"
        );
        assert!(!error.contains("[stoppable"), "{program}: {error}");
        assert!(decoy.0.try_wait().unwrap().is_none(), "{program}");
    }
}
