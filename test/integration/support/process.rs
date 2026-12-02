//! Slow fake tools and the checks that agt leaves no process behind.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::{Env, OutputText, executable};

/// A tool that starts a child, records its pid and then sleeps for a minute.
pub fn slow_tool(env: &Env) -> (String, PathBuf) {
    let tool = env.path("slow-forge.sh");
    let pid = env.path("slow.pid");
    executable(
        &tool,
        format!(
            "#!/bin/sh\nsleep 60 &\necho $! > '{}'\nwait\n",
            pid.display()
        ),
    );
    (tool.display().to_string(), pid)
}

/// Starts a stand-in daemon in `dir` that sleeps for a minute, with `argv[0]` set to `program`.
/// It runs the test binary, as a copied system program may not run on macOS.
pub fn daemon(dir: &Path, program: &str, args: &[&str]) -> std::process::Child {
    use std::os::unix::process::CommandExt;
    std::process::Command::new(std::env::current_exe().unwrap())
        .arg0(program)
        .args([
            "--exact",
            "cleanup::sleeper",
            "--nocapture",
            "--test-threads=1",
        ])
        .args(args)
        .env("AGT_TEST_SLEEP", "1")
        .current_dir(dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap()
}

/// Polls until `done` holds, and panics with `what` after 20 seconds.
fn wait_until<T>(what: &str, mut done: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(found) = done() {
            return found;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The pid that the tool under test writes to `file`, once it has.
pub fn wait_for_pid(file: &Path) -> u32 {
    wait_until("no child", || read_pid(file))
}

/// The pid in `file`, or `None` while the file is missing or not yet fully written.
fn read_pid<T: std::str::FromStr>(file: &Path) -> Option<T> {
    fs::read_to_string(file).ok()?.trim().parse().ok()
}

/// The current directory of `pid` as the operating system reports it.
fn cwd_of(pid: u32) -> Option<PathBuf> {
    if cfg!(target_os = "linux") {
        return fs::read_link(format!("/proc/{pid}/cwd")).ok();
    }
    let output = std::process::Command::new("lsof")
        .args(["-a", "-d", "cwd", "-Fn", "-p", &pid.to_string()])
        .output()
        .ok()?;
    output
        .stdout_text()
        .lines()
        .find_map(|line| line.strip_prefix('n'))
        .map(PathBuf::from)
}

/// Waits until the process table shows `dir` as the current directory of `pid`.
/// `agt` can then see the process too.
pub fn wait_for_cwd(pid: u32, dir: &Path) {
    let dir = dir.canonicalize().unwrap();
    wait_until("the process directory is not visible", || {
        (cwd_of(pid)?.canonicalize().ok()? == dir).then_some(())
    });
}

/// Waits up to 5 seconds for the process whose pid is in `file` to exit, and fails if it runs on
/// or `file` is never written.
pub fn assert_gone(file: &Path) {
    assert!(wait_gone(file), "no pid was written to {}", file.display());
}

/// Like [`assert_gone`], but passes when `file` is never written: a tool killed at a sub-second
/// deadline can die before it records its child.
pub fn assert_gone_if_recorded(file: &Path) {
    wait_gone(file);
}

/// Waits up to 5 seconds for the process whose pid is in `file` to exit, and returns `false` when
/// `file` stays unwritten. A process still running then is killed and the test fails.
fn wait_gone(file: &Path) -> bool {
    let mut pid = None;
    for _ in 0..100 {
        pid = pid.or_else(|| read_pid(file));
        // SAFETY: signal 0 only asks whether the process exists.
        if let Some(pid) = pid
            && unsafe { libc::kill(pid, 0) } != 0
        {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let Some(pid) = pid else {
        return false;
    };
    // SAFETY: plain kill(2) of a process this test started.
    unsafe { libc::kill(pid, libc::SIGKILL) };
    panic!("process {pid} is still running");
}

/// Sends `signal` to `agt` once the tool it waits on has recorded its child in `pid`, and checks
/// that agt died of that signal and left neither the tool nor its child behind.
pub fn assert_signal_kills_the_tool(mut agt: std::process::Child, signal: i32, pid: &Path) {
    wait_for_pid(pid);
    let id = i32::try_from(agt.id()).unwrap();
    // SAFETY: plain kill(2) of the agt process this test started.
    unsafe { libc::kill(id, signal) };
    let status = agt.wait().unwrap();
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&status),
        Some(signal)
    );
    assert_gone(pid);
}

/// Runs `command` to the end and returns its output. Past `limit`, it kills the process and
/// panics, so a hang fails the test.
pub fn output_within(command: &mut Command, limit: Duration) -> Output {
    let child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = i32::try_from(child.id()).unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || sender.send(child.wait_with_output()));
    match receiver.recv_timeout(limit) {
        Ok(output) => output.unwrap(),
        Err(_) => {
            // SAFETY: plain kill(2) of the agt process this function started.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            panic!("{command:?} still ran after {limit:?}");
        }
    }
}
