//! Slow fake tools and the checks that agt leaves no process behind.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::{Env, executable};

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

/// Starts a stand-in for a per-directory daemon, running in `dir` and sleeping for a minute: the
/// test binary's `cleanup::sleeper`, since a copy of a system program may not run on macOS. Its
/// `argv[0]` is `program`, as a Node daemon's is once it sets `process.title`, and `args` follow.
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
    wait_until("no child", || {
        fs::read_to_string(file).ok()?.trim().parse().ok()
    })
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
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix('n'))
        .map(PathBuf::from)
}

/// Waits until the process table shows `dir` as the current directory of `pid`, which is when
/// `agt` can see the process too.
pub fn wait_for_cwd(pid: u32, dir: &Path) {
    let dir = dir.canonicalize().unwrap();
    wait_until("the process directory is not visible", || {
        (cwd_of(pid)?.canonicalize().ok()? == dir).then_some(())
    });
}

/// Waits for the process in `pid` to exit; a process still running after 5 seconds is killed
/// and the test fails. Only for a process the test started.
pub fn assert_gone(pid: &Path) {
    let pid: i32 = fs::read_to_string(pid).unwrap().trim().parse().unwrap();
    for _ in 0..100 {
        // SAFETY: signal 0 only asks whether the process exists.
        if unsafe { libc::kill(pid, 0) } != 0 {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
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
