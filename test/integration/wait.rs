//! `agt wait`: exit 0 when the check passes, 3 when `--timeout` passes first, 2 on bad usage.

use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};

use crate::support::{Env, OutputText};

/// Exit code and stdout of `agt wait` in the isolated environment, as text.
fn wait(env: &Env, args: &[&str]) -> (Option<i32>, String) {
    let output = env
        .bin(&env.repo)
        .args(["--format", "text", "wait"])
        .args(args)
        .output()
        .expect("agt runs");
    (output.status.code(), output.stdout_text())
}

#[test]
fn a_passing_check_ends_the_wait() {
    let env = Env::new();
    assert_eq!(
        wait(&env, &["--", "true"]),
        (Some(0), "agt wait: done after 0s\n".into())
    );
}

#[test]
fn the_check_runs_until_it_passes() {
    let env = Env::new();
    let flag = env.path("flag");
    let script = format!("[ -e {0} ] || {{ touch {0}; exit 1; }}", flag.display());
    let started = Instant::now();
    let (code, out) = wait(
        &env,
        &[
            "--interval",
            "1",
            "--timeout",
            "10",
            "--",
            "sh",
            "-c",
            &script,
        ],
    );
    assert_eq!(code, Some(0));
    assert!(out.starts_with("agt wait: done after "), "{out}");
    assert!(started.elapsed() >= Duration::from_secs(1));
}

#[test]
fn a_failing_check_times_out_with_exit_3() {
    let env = Env::new();
    assert_eq!(
        wait(&env, &["--timeout", "1", "--interval", "1", "--", "false"]),
        (Some(3), "agt wait: condition not met after 1s\n".into())
    );
    let missing = [
        "--timeout",
        "1",
        "--interval",
        "1",
        "--",
        "/nonexistent/check",
    ];
    assert_eq!(wait(&env, &missing).0, Some(3));
}

#[test]
fn a_timeout_in_json_mode_is_one_error_line_on_stderr() {
    let env = Env::new();
    let missing = env.path("never");
    let output = env
        .bin(&env.repo)
        .args(["wait", "--timeout", "1", "--interval", "1", "--exists"])
        .arg(&missing)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(output.stdout_text(), "");
    let line: serde_json::Value = serde_json::from_str(output.stderr_text().trim_end()).unwrap();
    assert_eq!(line["error"]["kind"], "timeout", "{line}");
}

#[test]
fn bad_usage_exits_2() {
    let env = Env::new();
    for args in [
        &["true"][..],
        &["--timeout", "0", "--", "true"],
        &["--interval", "x", "--", "true"],
        &["--match", "x"],
        &["--file", "f"],
        &["--file", "f", "--exists", "x"],
        &["--file", "f", "--", "true"],
        &["--file", "f", "--gone", "1"],
        &["--gone", "0"],
        &["--gone=-1"],
        &["--"],
        &["--timeout", "1", "--"],
    ] {
        assert_eq!(wait(&env, args).0, Some(2), "{args:?}");
    }
}

#[test]
fn a_sleep_interval_never_extends_the_deadline() {
    let env = Env::new();
    let started = Instant::now();
    let (code, _) = wait(&env, &["--timeout", "1", "--interval", "60", "--", "false"]);
    assert_eq!(code, Some(3));
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn an_overdue_check_cannot_report_late_success() {
    let env = Env::new();
    let started = Instant::now();
    let (code, _) = wait(
        &env,
        &["--timeout", "1", "--", "sh", "-c", "sleep 60; exit 0"],
    );
    assert_eq!(code, Some(3));
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn an_overdue_check_loses_its_descendants() {
    let env = Env::new();
    let pid = env.path("child.pid");
    let script = format!("sleep 60 & echo $! > '{}'; wait", pid.display());
    let (code, _) = wait(&env, &["--timeout", "3", "--", "sh", "-c", &script]);
    assert_eq!(code, Some(3));
    crate::support::process::assert_gone(&pid);
}

const DONE: &str = "agt wait: done after ";
const TIMED_OUT: &str = "agt wait: condition not met after 1s\n";

fn wait_up_to(env: &Env, seconds: &str, args: &[&str]) -> (Option<i32>, String) {
    let mut all = vec!["--timeout", seconds, "--interval", "1"];
    all.extend_from_slice(args);
    wait(env, &all)
}

fn assert_met(env: &Env, args: &[&str]) {
    let (code, out) = wait_up_to(env, "60", args);
    assert_eq!(
        (code, out.starts_with(DONE)),
        (Some(0), true),
        "{args:?}: {out}"
    );
}

fn assert_timed_out(env: &Env, args: &[&str]) {
    assert_eq!(
        wait_up_to(env, "1", args),
        (Some(3), TIMED_OUT.into()),
        "{args:?}"
    );
}

#[test]
fn exists_waits_for_a_path() {
    let env = Env::new();
    let path = env.path("ready");
    let arg = path.to_str().unwrap();
    assert_timed_out(&env, &["--exists", arg]);
    std::fs::write(&path, "").unwrap();
    assert_met(&env, &["--exists", arg]);
}

#[test]
fn nonempty_waits_for_content() {
    let env = Env::new();
    let path = env.path("out.log");
    let arg = path.to_str().unwrap();
    assert_timed_out(&env, &["--nonempty", arg]);
    std::fs::write(&path, "").unwrap();
    assert_timed_out(&env, &["--nonempty", arg]);
    std::fs::write(&path, "x").unwrap();
    assert_met(&env, &["--nonempty", arg]);
}

#[test]
fn nonempty_needs_a_regular_file() {
    let env = Env::new();
    let dir = env.path("out");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("entry"), "x").unwrap();
    assert_timed_out(&env, &["--nonempty", dir.to_str().unwrap()]);
    let link = env.path("out.link");
    std::os::unix::fs::symlink(dir.join("entry"), &link).unwrap();
    assert_met(&env, &["--nonempty", link.to_str().unwrap()]);
}

#[test]
fn match_waits_for_text_in_a_file() {
    let env = Env::new();
    let path = env.path("run.log");
    let arg = path.to_str().unwrap();
    assert_timed_out(&env, &["--match", "^exit [0-9]+$", "--file", arg]);
    std::fs::write(&path, "running\n").unwrap();
    assert_timed_out(&env, &["--match", "^exit [0-9]+$", "--file", arg]);
    std::fs::write(&path, "running\nexit 0\n").unwrap();
    assert_met(&env, &["--match", "^exit [0-9]+$", "--file", arg]);
}

#[test]
fn match_needs_a_regular_file() {
    let env = Env::new();
    let fifo = env.path("run.fifo");
    let path = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    // SAFETY: `path` is a NUL-terminated string that outlives the call.
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    // Reading a FIFO blocks until a writer opens it, so this would never reach the deadline.
    assert_timed_out(&env, &["--match", ".", "--file", fifo.to_str().unwrap()]);
    let dir = env.path("run.dir");
    std::fs::create_dir(&dir).unwrap();
    assert_timed_out(&env, &["--match", ".*", "--file", dir.to_str().unwrap()]);
}

#[test]
fn match_treats_crlf_as_a_line_end() {
    let env = Env::new();
    let path = env.path("run.log");
    std::fs::write(&path, "running\r\nexit 0\r\n").unwrap();
    assert_met(
        &env,
        &["--match", "^exit [0-9]+$", "--file", path.to_str().unwrap()],
    );
}

#[test]
fn gone_waits_for_a_process_to_exit() {
    let env = Env::new();
    let own = std::process::id().to_string();
    assert_timed_out(&env, &["--gone", &own]);
    let mut child = Command::new("sleep").arg("30").spawn().unwrap();
    let pid = child.id().to_string();
    assert_timed_out(&env, &["--gone", &pid]);
    child.kill().unwrap();
    child.wait().unwrap();
    assert_met(&env, &["--gone", &pid]);
}

#[test]
fn gone_counts_another_users_process_as_running() {
    // Pid 1 belongs to root: `kill` fails with EPERM and agt cannot inspect it.
    if unsafe { libc::getuid() } == 0 {
        return;
    }
    assert_timed_out(&Env::new(), &["--gone", "1"]);
}

#[test]
fn gone_counts_an_unreaped_zombie_as_gone() {
    let env = Env::new();
    let mut child = Command::new("sleep").arg("30").spawn().unwrap();
    let pid = child.id().to_string();
    child.kill().unwrap();
    // The child stays a zombie until `child.wait()`, which runs after agt exits.
    let (code, out) = wait(
        &env,
        &["--timeout", "60", "--interval", "1", "--gone", &pid],
    );
    child.wait().unwrap();
    assert_eq!((code, out.starts_with(DONE)), (Some(0), true), "{out}");
}

#[test]
fn gone_matching_waits_for_no_process_with_the_command_line() {
    let env = Env::new();
    let marker = format!("agt-wait-marker-{}", std::process::id());
    assert_met(&env, &["--gone-matching", &marker]);
    let mut child = Command::new("sh")
        .args(["-c", &format!("sleep 30; : {marker}")])
        .process_group(0)
        .spawn()
        .unwrap();
    assert_timed_out(&env, &["--gone-matching", &marker]);
    // SAFETY: signals the process group the shell leads, so its sleep child ends too.
    unsafe { libc::kill(-child.id().cast_signed(), libc::SIGKILL) };
    child.wait().unwrap();
    assert_met(&env, &["--gone-matching", &marker]);
}

#[test]
fn gone_matching_ignores_other_agt_wait_processes() {
    let env = Env::new();
    let marker = format!("agt-wait-ignored-{}", std::process::id());
    // A directory whose name holds a space keeps `-C DIR` one argv element.
    let spaced = env.repo.join("my dir");
    std::fs::create_dir_all(&spaced).unwrap();
    for global in [&[][..], &["-C", spaced.to_str().unwrap()]] {
        // Another wait whose command line holds the marker and which stays running.
        let mut other = env
            .bin(&env.repo)
            .args(global)
            .args([
                "wait",
                "--timeout",
                "600",
                "--exists",
                &format!("/nonexistent/{marker}"),
            ])
            .spawn()
            .unwrap();
        let (code, out) = wait_up_to(&env, "60", &["--gone-matching", &marker]);
        other.kill().unwrap();
        other.wait().unwrap();
        assert_eq!(
            (code, out.starts_with(DONE)),
            (Some(0), true),
            "{global:?}: {out}"
        );
    }
}

#[test]
fn no_condition_sleeps_for_the_timeout() {
    let env = Env::new();
    let started = Instant::now();
    assert_eq!(
        wait(&env, &["--timeout", "1"]),
        (Some(0), "agt wait: slept 1s\n".into())
    );
    assert!(started.elapsed() >= Duration::from_secs(1));
}

#[test]
fn only_one_condition_is_allowed() {
    let env = Env::new();
    for args in [
        &["--exists", "a", "--nonempty", "b"][..],
        &["--exists", "a", "--gone", "1"],
        &["--gone", "1", "--gone-matching", "x"],
        &["--nonempty", "a", "--match", "x", "--file", "a"],
        &["--exists", "a", "--", "true"],
        &["--match", "x", "--file", "a", "--", "true"],
    ] {
        let output = env.bin(&env.repo).arg("wait").args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let stderr = output.stderr_text();
        assert!(stderr.contains("cannot be used with"), "{args:?}: {stderr}");
    }
}

/// Every waiting command takes the same two options, read the same way.
#[test]
fn every_waiting_command_shares_the_timeout_and_interval_options() {
    let env = Env::new();
    let commands: [&[&str]; 5] = [
        &["wait"],
        &["ci", "wait", "#1"],
        &["ci", "watch", "#1"],
        &["worktree", "prepare", "--wait"],
        &["pr", "--local", "merge", "x", "--sha", "abc", "--auto"],
    ];
    for command in commands {
        for flag in ["--timeout", "--interval"] {
            for bad in ["0", "soon"] {
                let output = env
                    .bin(&env.repo)
                    .args(command)
                    .args([flag, bad])
                    .output()
                    .unwrap();
                assert_eq!(
                    output.status.code(),
                    Some(2),
                    "{command:?} {flag} {bad}: {}",
                    output.stderr_text()
                );
            }
        }
    }
}
