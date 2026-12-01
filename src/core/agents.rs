//! Running processes and the live Claude Code sessions recorded for them. `agt cleanup`, `agt ps` and
//! `agt worktree` read them here; `agt cleanup` and `agt worktree` also stop processes here.

use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crate::core::clock;
use crate::core::harness;
use crate::core::local;
use serde_json::Value;

#[derive(Clone)]
pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    /// Unix seconds.
    pub start: i64,
    /// The start time in the OS's own finest unit, to tell a reused pid apart.
    pub start_key: u64,
    pub comm: String,
    /// The command line cut to 80 characters, for display.
    pub cmd: String,
    /// The whole command line, to match markers that sit far along it.
    pub args: String,
    pub claude_pid: Option<i32>,
}

#[cfg(target_os = "linux")]
mod os {
    use std::fs;

    use super::Proc;

    fn boot_time() -> Option<i64> {
        let stat = fs::read_to_string("/proc/stat").ok()?;
        stat.lines()
            .find_map(|line| line.strip_prefix("btime "))
            .and_then(|value| value.trim().parse().ok())
    }

    pub fn pids() -> Vec<i32> {
        pids_checked().unwrap_or_default()
    }

    pub fn pids_checked() -> std::io::Result<Vec<i32>> {
        let uid = unsafe { libc::getuid() };
        Ok(fs::read_dir("/proc")?
            .flatten()
            .filter_map(|entry| {
                let pid = entry.file_name().to_str()?.parse().ok()?;
                use std::os::unix::fs::MetadataExt;
                (entry.metadata().ok()?.uid() == uid).then_some(pid)
            })
            .collect())
    }

    /// Whether the process has exited and waits for its parent to reap it. A process whose
    /// state cannot be read is not a zombie.
    pub fn is_zombie(pid: i32) -> bool {
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return false;
        };
        // The command name may hold spaces and parentheses; the state follows the last `)`.
        stat.rfind(')')
            .and_then(|end| stat.get(end + 2..))
            .is_some_and(|rest| rest.starts_with('Z'))
    }

    pub fn cwds() -> std::io::Result<Vec<(i32, std::path::PathBuf)>> {
        cwds_in(std::path::Path::new("/proc"))
    }

    fn cwds_in(root: &std::path::Path) -> std::io::Result<Vec<(i32, std::path::PathBuf)>> {
        let mut all = Vec::new();
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse().ok())
            else {
                continue;
            };
            if let Ok(cwd) = fs::read_link(entry.path().join("cwd")) {
                all.push((pid, cwd));
            }
        }
        Ok(all)
    }

    pub fn cwd(pid: i32) -> Option<std::path::PathBuf> {
        fs::read_link(format!("/proc/{pid}/cwd")).ok()
    }

    pub fn read(pid: i32) -> Option<(Proc, Vec<String>)> {
        use std::os::unix::fs::MetadataExt;
        let dir = format!("/proc/{pid}");
        if fs::metadata(&dir).ok()?.uid() != unsafe { libc::getuid() } {
            return None;
        }
        let stat = fs::read_to_string(format!("{dir}/stat")).ok()?;
        // The command name may hold spaces and parentheses; fields resume after the last `)`.
        let fields: Vec<&str> = stat.get(stat.rfind(')')? + 2..)?.split(' ').collect();
        // An exited process waiting for its parent to reap it is gone, not running.
        if fields.first() == Some(&"Z") {
            return None;
        }
        let ppid = fields.get(1)?.parse().ok()?;
        let ticks: u64 = fields.get(19)?.parse().ok()?;
        let per_sec = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) })
            .ok()
            .filter(|n| *n > 0)
            .unwrap_or(100);
        let start = boot_time()? + i64::try_from(ticks / per_sec).ok()?;
        let environ = fs::read(format!("{dir}/environ")).unwrap_or_default();
        let claude_pid = super::claude_pid(environ.split(|byte| *byte == 0));
        let argv = super::argv(
            fs::read(format!("{dir}/cmdline"))
                .unwrap_or_default()
                .split(|byte| *byte == 0),
        );
        let args = argv.join(" ");
        let proc = Proc {
            pid,
            ppid,
            start,
            start_key: ticks,
            comm: fs::read_to_string(format!("{dir}/comm"))
                .unwrap_or_default()
                .trim_end()
                .to_owned(),
            cmd: super::shorten(&args),
            args,
            claude_pid,
        };
        Some((proc, argv))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn unreadable_processes_are_skipped_but_enumeration_errors_propagate() {
            let root = tempfile::tempdir().unwrap();
            let processes = root.path().join("proc");
            fs::create_dir(&processes).unwrap();
            for pid in [1, 2, 3] {
                fs::create_dir(processes.join(pid.to_string())).unwrap();
            }
            let cwd = root.path().join("worktree");
            fs::create_dir(&cwd).unwrap();
            std::os::unix::fs::symlink(&cwd, processes.join("1/cwd")).unwrap();
            // A vanished cwd and an unreadable cwd MUST NOT hide the readable process.
            fs::write(processes.join("3/cwd"), "not a readable process link").unwrap();
            assert_eq!(cwds_in(&processes).unwrap(), vec![(1, cwd)]);
            assert_eq!(
                cwds_in(&root.path().join("missing")).unwrap_err().kind(),
                std::io::ErrorKind::NotFound
            );
        }
    }
}

#[cfg(target_os = "macos")]
mod os {
    use std::ffi::CStr;

    use super::Proc;

    pub fn pids() -> Vec<i32> {
        pids_checked().unwrap_or_default()
    }

    pub fn pids_checked() -> std::io::Result<Vec<i32>> {
        // proc_listallpids returns a PID count, while its buffer size is in bytes.
        // https://github.com/apple-oss-distributions/xnu/blob/main/libsyscall/wrappers/libproc/libproc.c
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if count <= 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut capacity = count as usize + 64;
        loop {
            let mut pids = vec![0i32; capacity];
            let bytes = capacity
                .checked_mul(size_of::<i32>())
                .and_then(|size| i32::try_from(size).ok())
                .ok_or_else(|| std::io::Error::other("process table is too large"))?;
            let found = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
            if found <= 0 {
                return Err(std::io::Error::last_os_error());
            }
            if (found as usize) < capacity {
                pids.truncate(found as usize);
                pids.retain(|pid| *pid > 0);
                return Ok(pids);
            }
            capacity = capacity
                .checked_mul(2)
                .ok_or_else(|| std::io::Error::other("process table is too large"))?;
        }
    }

    pub fn cwds() -> std::io::Result<Vec<(i32, std::path::PathBuf)>> {
        let pids = pids_checked()?;
        let mut all = Vec::new();
        for pid in pids.into_iter().filter(|pid| *pid > 0) {
            let Ok(info) = info_checked(pid) else {
                continue;
            };
            if info.pbi_status == libc::SZOMB {
                continue;
            }
            if let Ok(cwd) = cwd_checked(pid) {
                all.push((pid, cwd));
            }
        }
        Ok(all)
    }

    fn info_checked(pid: i32) -> std::io::Result<libc::proc_bsdinfo> {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = size_of::<libc::proc_bsdinfo>() as i32;
        let read = unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size)
        };
        checked_size(read, size)?;
        Ok(info)
    }

    fn checked_size(read: i32, size: i32) -> std::io::Result<()> {
        if read <= 0 {
            return Err(std::io::Error::last_os_error());
        }
        if read != size {
            return Err(std::io::Error::other("incomplete process information"));
        }
        Ok(())
    }

    fn info(pid: i32) -> Option<libc::proc_bsdinfo> {
        info_checked(pid).ok()
    }

    /// Whether the process has exited and waits for its parent to reap it. macOS reports a
    /// zombie that `kill` still finds as "no such process" to `proc_pidinfo`; any other failure
    /// to read the state is not a zombie.
    pub fn is_zombie(pid: i32) -> bool {
        match info_checked(pid) {
            Ok(info) => info.pbi_status == libc::SZOMB,
            Err(error) => error.raw_os_error() == Some(libc::ESRCH),
        }
    }

    /// argv and environment from `KERN_PROCARGS2`: argc, the exec path, padding, argv, env.
    fn args(pid: i32) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
        let mut max: libc::c_int = 0;
        let mut size = size_of::<libc::c_int>();
        let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
        let ok = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                2,
                (&raw mut max).cast(),
                &raw mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        let Ok(max) = usize::try_from(max) else {
            return (Vec::new(), Vec::new());
        };
        if ok != 0 || max == 0 {
            return (Vec::new(), Vec::new());
        }
        let mut buffer = vec![0u8; max];
        let mut size = max;
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        let ok = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                buffer.as_mut_ptr().cast(),
                &raw mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if ok != 0 {
            return (Vec::new(), Vec::new());
        }
        split_procargs(&buffer[..size])
    }

    /// argv and environment from a `KERN_PROCARGS2` buffer. A process that rewrote its title
    /// leaves empty argv strings, which MUST NOT pull environment entries into argv.
    fn split_procargs(buffer: &[u8]) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
        let Some((count, rest)) = buffer.split_first_chunk::<4>() else {
            return (Vec::new(), Vec::new());
        };
        let argc = usize::try_from(i32::from_ne_bytes(*count)).unwrap_or(0);
        let exec_end = rest
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(rest.len());
        let argv_start = rest[exec_end..]
            .iter()
            .position(|byte| *byte != 0)
            .map_or(rest.len(), |padding| exec_end + padding);
        let mut parts = rest[argv_start..]
            .split(|byte| *byte == 0)
            .map(<[u8]>::to_vec);
        let argv = parts.by_ref().take(argc).collect();
        (argv, parts.filter(|part| !part.is_empty()).collect())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_retitled_process_keeps_its_environment_out_of_argv() {
            let procargs = |argc: i32, body: &[u8]| [&argc.to_ne_bytes()[..], body].concat();
            let strings = |parts: Vec<Vec<u8>>| -> Vec<String> {
                parts
                    .into_iter()
                    .map(|part| String::from_utf8(part).unwrap())
                    .collect()
            };
            // `node -e x` after `process.title = 'prettierd'`: the title, then NULs where argv was.
            let (argv, env) = split_procargs(&procargs(
                3,
                b"/usr/bin/node\0\0\0prettierd\0\0\0\0\0\0TOKEN=secret\0HOME=/h\0",
            ));
            assert_eq!(strings(argv), ["prettierd", "", ""]);
            assert_eq!(strings(env), ["TOKEN=secret", "HOME=/h"]);
            let (argv, env) = split_procargs(&procargs(2, b"/bin/sleep\0\0sleep\0600\0A=1\0"));
            assert_eq!(strings(argv), ["sleep", "600"]);
            assert_eq!(strings(env), ["A=1"]);
            assert_eq!(split_procargs(b"\x01\0"), (Vec::new(), Vec::new()));
        }
    }

    pub fn cwd(pid: i32) -> Option<std::path::PathBuf> {
        cwd_checked(pid).ok()
    }

    fn cwd_checked(pid: i32) -> std::io::Result<std::path::PathBuf> {
        use std::os::unix::ffi::OsStrExt;
        let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
        let size = size_of::<libc::proc_vnodepathinfo>() as i32;
        let read = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDVNODEPATHINFO,
                0,
                (&raw mut info).cast(),
                size,
            )
        };
        checked_size(read, size)?;
        let path = unsafe { CStr::from_ptr(info.pvi_cdir.vip_path.as_ptr().cast()) };
        let path = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(path.to_bytes()));
        if path.as_os_str().is_empty() {
            return Err(std::io::Error::other("process has no current directory"));
        }
        Ok(path)
    }

    pub fn read(pid: i32) -> Option<(Proc, Vec<String>)> {
        let info = info(pid)?;
        // An exited process waiting for its parent to reap it is gone, not running.
        if info.pbi_status == libc::SZOMB {
            return None;
        }
        if info.pbi_uid != unsafe { libc::getuid() } {
            return None;
        }
        let (argv, env) = args(pid);
        let claude_pid = super::claude_pid(env.iter().map(Vec::as_slice));
        let argv = super::argv(argv.iter().map(Vec::as_slice));
        let line = argv.join(" ");
        let comm = unsafe { CStr::from_ptr(info.pbi_comm.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        let proc = Proc {
            pid,
            ppid: i32::try_from(info.pbi_ppid).ok()?,
            start: i64::try_from(info.pbi_start_tvsec).ok()?,
            start_key: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
            comm,
            cmd: super::shorten(&line),
            args: line,
            claude_pid,
        };
        Some((proc, argv))
    }
}

/// Enumeration errors MUST reach callers that use current directories to permit deletion.
/// Individual processes can disappear or deny access; only readable directories are returned.
pub fn cwds_checked() -> std::io::Result<Vec<(i32, PathBuf)>> {
    os::cwds()
}

/// The non-empty elements of a process's argv, from the NUL-separated `parts`.
fn argv<'a>(parts: impl Iterator<Item = &'a [u8]>) -> Vec<String> {
    parts
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect()
}

fn shorten(args: &str) -> String {
    args.chars().take(80).collect()
}

/// The `CLAUDE_PID` among a process's `NAME=value` environment entries.
fn claude_pid<'a>(vars: impl IntoIterator<Item = &'a [u8]>) -> Option<i32> {
    vars.into_iter()
        .find_map(|var| var.strip_prefix(b"CLAUDE_PID="))
        .and_then(|value| std::str::from_utf8(value).ok()?.parse().ok())
}

/// The `CLAUDE_PID` of this process's own environment.
pub fn own_claude_pid() -> Option<i32> {
    std::env::var("CLAUDE_PID")
        .ok()
        .and_then(|value| value.parse().ok())
}

pub fn read(pid: i32) -> Option<Proc> {
    read_argv(pid).map(|(proc, _)| proc)
}

/// `read`, plus the process's argv elements, which `Proc::args` joins with spaces.
pub fn read_argv(pid: i32) -> Option<(Proc, Vec<String>)> {
    os::read(pid)
}

/// The first element of the process's argv, which a Node program that sets `process.title`
/// replaces with the title. `None` when it cannot be read.
pub fn argv0(pid: i32) -> Option<String> {
    let (_, argv) = read_argv(pid)?;
    argv.into_iter().next().filter(|argv0| !argv0.is_empty())
}

pub fn pids() -> Vec<i32> {
    os::pids()
}

/// Like [`pids`], but an error when the process table cannot be read.
pub fn pids_checked() -> std::io::Result<Vec<i32>> {
    os::pids_checked()
}

/// The directories where Claude Code records live sessions as `<pid>.json`: `sessions` in
/// each Claude Code profile directory.
pub fn session_dirs() -> Vec<PathBuf> {
    // Without a home only `$CLAUDE_CONFIG_DIR` can name a profile; an empty path lists nothing.
    let home = local::home().unwrap_or_default();
    harness::claude_profiles(&home)
        .into_iter()
        .map(|profile| profile.join("sessions"))
        .collect()
}

/// `ps`'s `lstart` text, such as `Fri Oct 16 16:41:54 2026`, as Unix seconds read in local time
/// and read in UTC: `ps` prints local time, Claude Code writes UTC on macOS.
fn parse_lstart(text: &str) -> Option<(i64, i64)> {
    let text = std::ffi::CString::new(text.trim()).ok()?;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let end =
        unsafe { libc::strptime(text.as_ptr(), c"%a %b %d %H:%M:%S %Y".as_ptr(), &raw mut tm) };
    if end.is_null() || unsafe { *end } != 0 {
        return None;
    }
    let mut utc = tm;
    let local = clock::mktime_local(&mut tm);
    let utc = unsafe { libc::timegm(&raw mut utc) };
    (local != -1 && utc != -1).then_some((local, utc))
}

/// Whether a session record describes the running process, by the `procStart` Claude Code
/// wrote: clock ticks since boot on Linux, `ps` `lstart` text on macOS. `None` when the
/// record cannot tell, such as one with no `procStart` or a time in a DST shift.
pub fn record_matches(record: &Value, proc: &Proc) -> Option<bool> {
    let value = record.get("procStart")?;
    let text = value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_u64().map(|n| n.to_string()))?;
    if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) {
        if !cfg!(target_os = "linux") {
            return None;
        }
        return Some(text.parse::<u64>().ok()? == proc.start_key);
    }
    let (local, utc) = parse_lstart(&text)?;
    if (utc - proc.start).abs() <= 1 {
        return Some(true);
    }
    match (local - proc.start).abs() {
        0 | 1 => Some(true),
        // A local time inside a daylight saving shift can read an hour off.
        3599..=3601 => None,
        _ => Some(false),
    }
}

pub fn exists(pid: i32) -> bool {
    pid > 0
        && (unsafe { libc::kill(pid, 0) } == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM))
}

/// Whether the process is gone: `kill(pid, 0)` fails with ESRCH, or the process has exited and
/// is a zombie. A process this user cannot signal (EPERM) or inspect still counts as running.
pub fn is_gone(pid: i32) -> bool {
    !exists(pid) || os::is_zombie(pid)
}

/// How long [`stop`] waits after SIGTERM before it sends SIGKILL.
const GRACE: Duration = Duration::from_secs(10);

/// Whether `proc` is still the process that was read, not a reused pid.
fn same(proc: &Proc) -> bool {
    read(proc.pid).is_some_and(|now| now.start_key == proc.start_key)
}

/// Sends SIGTERM to each process that is still the one planned, waits up to ten seconds, then
/// sends SIGKILL to those still running. Returns, per process, whether it was signalled.
pub fn stop(procs: &[Proc]) -> Vec<(Proc, std::result::Result<&'static str, String>)> {
    let mut results = Vec::new();
    let mut waiting = Vec::new();
    for proc in procs {
        if !same(proc) {
            results.push((
                proc.clone(),
                Err("already gone or its pid was reused".into()),
            ));
        } else if unsafe { libc::kill(proc.pid, libc::SIGTERM) } == 0 {
            waiting.push(proc.clone());
        } else {
            let error = std::io::Error::last_os_error();
            results.push((proc.clone(), Err(format!("SIGTERM: {error}"))));
        }
    }
    let deadline = Instant::now() + GRACE;
    while waiting.iter().any(same) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(100));
    }
    for proc in waiting {
        let signal = if same(&proc) && unsafe { libc::kill(proc.pid, libc::SIGKILL) } == 0 {
            "SIGKILL"
        } else {
            "SIGTERM"
        };
        results.push((proc, Ok(signal)));
    }
    results
}

/// A running Claude Code session and its record.
pub struct Live {
    pub pid: i32,
    pub cwd: PathBuf,
    pub record: Value,
}

/// Every live Claude Code session. A record counts when its pid runs and its `procStart`
/// matches the process start time.
pub fn live() -> Vec<Live> {
    let mut found = Vec::new();
    for dir in session_dirs() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(pid) = path
                .file_stem()
                .and_then(|stem| stem.to_str()?.parse::<i32>().ok())
                .filter(|_| path.extension().is_some_and(|ext| ext == "json"))
            else {
                continue;
            };
            let Some(record) = std::fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            else {
                continue;
            };
            let Some(cwd) = record.get("cwd").and_then(Value::as_str).map(PathBuf::from) else {
                continue;
            };
            if !read(pid).is_some_and(|proc| record_matches(&record, &proc) == Some(true)) {
                continue;
            }
            found.push(Live { pid, cwd, record });
        }
    }
    found
}

/// This process and its ancestors, nearest first.
pub fn lineage() -> Vec<i32> {
    let mut pids = vec![std::process::id().cast_signed()];
    let mut current = read(pids[0]).map(|proc| proc.ppid);
    while let Some(pid) = current.filter(|pid| *pid > 1 && !pids.contains(pid)) {
        pids.push(pid);
        current = read(pid).map(|proc| proc.ppid);
    }
    pids
}

/// The processes below the calling Claude Code session: every descendant of an ancestor of
/// agt that has a live session record, or of `CLAUDE_PID` when set. Its task servers and
/// shells live there; agt's own ancestors are not in the list.
pub fn session_tree() -> Vec<i32> {
    let lineage = lineage();
    let live_pids: Vec<i32> = live().into_iter().map(|session| session.pid).collect();
    let mut found: Vec<i32> = lineage
        .iter()
        .copied()
        .filter(|pid| live_pids.contains(pid))
        .collect();
    found.extend(own_claude_pid());
    if found.is_empty() {
        return found;
    }
    let table: Vec<(i32, i32)> = pids()
        .into_iter()
        .filter_map(read)
        .map(|proc| (proc.pid, proc.ppid))
        .collect();
    let mut next = 0;
    while next < found.len() {
        let parent = found[next];
        next += 1;
        for (pid, ppid) in &table {
            if *ppid == parent && !found.contains(pid) {
                found.push(*pid);
            }
        }
    }
    found
}

/// Whether `path`, links resolved, is `root` or inside it; `root` is already canonical.
pub fn inside(path: &Path, root: &Path) -> bool {
    path.canonicalize()
        .unwrap_or_else(|_| path.to_owned())
        .starts_with(root)
}

/// A running `codex` process and its working directory, when the platform lets it be read.
pub struct CodexProc {
    pub proc: Proc,
    pub cwd: Option<PathBuf>,
}

pub fn codex_procs() -> Vec<CodexProc> {
    pids()
        .into_iter()
        .filter_map(read)
        .filter(|proc| proc.comm == harness::Harness::Codex.command())
        .map(|proc| CodexProc {
            cwd: os::cwd(proc.pid),
            proc,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc_started(start: i64) -> Proc {
        Proc {
            pid: 1,
            ppid: 0,
            start,
            start_key: 0,
            comm: String::new(),
            cmd: String::new(),
            args: String::new(),
            claude_pid: None,
        }
    }

    /// `lstart` text for `secs`, in UTC or local time.
    fn lstart(secs: i64, utc: bool) -> String {
        let mut buffer = [0 as libc::c_char; 64];
        let mut tm = clock::local_tm(secs);
        unsafe {
            if utc {
                libc::gmtime_r(&secs, &raw mut tm);
            }
            libc::strftime(
                buffer.as_mut_ptr(),
                buffer.len(),
                c"%a %b %d %H:%M:%S %Y".as_ptr(),
                &raw const tm,
            );
            std::ffi::CStr::from_ptr(buffer.as_ptr())
                .to_string_lossy()
                .into_owned()
        }
    }

    #[test]
    fn a_proc_start_in_utc_or_local_time_matches_the_process() {
        let start = 1_792_282_349;
        let proc = proc_started(start);
        for utc in [true, false] {
            let record = serde_json::json!({ "procStart": lstart(start, utc) });
            assert_eq!(record_matches(&record, &proc), Some(true), "utc: {utc}");
        }
        let other = serde_json::json!({ "procStart": lstart(start - 7200 - 600, true) });
        assert_eq!(record_matches(&other, &proc), Some(false));
    }

    #[test]
    fn a_process_is_gone_only_when_it_no_longer_exists() {
        assert!(!is_gone(std::process::id().cast_signed()));
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id().cast_signed();
        child.wait().unwrap();
        assert!(is_gone(pid));
        // Pid 1 belongs to root, so `kill` fails with EPERM and `read` cannot inspect it.
        if unsafe { libc::getuid() } != 0 {
            assert!(!is_gone(1));
        }
    }
}
