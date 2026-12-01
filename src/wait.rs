//! `agt wait`: rerun a check, or test a file or process in-process, until it holds, for at most
//! `--timeout` seconds. Agents run it in the background so they wake within `--timeout` (default
//! 270 s, under the 5-minute prompt cache) to check on a long job. With no condition it just
//! sleeps `--timeout` seconds.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use clap::Args;
use regex::{Regex, RegexBuilder};

use crate::core::agents;
use crate::core::error::{Error, Result};
use crate::core::output::{Output, TIMED_OUT};
use crate::core::process::{self, Polled};

#[derive(Args)]
#[command(group(clap::ArgGroup::new("condition").multiple(false)))]
pub struct Cli {
    /// Give up after this many seconds, stopping any check still running and its children.
    #[arg(long, default_value_t = 270, value_parser = clap::value_parser!(u64).range(1..=process::MAX_WAIT_SECS))]
    timeout: u64,
    /// Seconds between checks.
    #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u64).range(1..=process::MAX_WAIT_SECS))]
    interval: u64,
    /// Done once this path exists.
    #[arg(long, value_name = "PATH", group = "condition")]
    exists: Option<PathBuf>,
    /// Done once this file exists and is not empty.
    #[arg(long, value_name = "PATH", group = "condition")]
    nonempty: Option<PathBuf>,
    /// Done once the text of `--file` matches this regular expression (a missing file is not yet).
    #[arg(
        long = "match",
        value_name = "REGEX",
        group = "condition",
        requires = "file",
        value_parser = line_regex
    )]
    pattern: Option<Regex>,
    /// The file `--match` reads.
    // `requires` alone is skipped when another condition is present, because `--match` could not
    // be added beside it; the conflicts make clap reject that case.
    #[arg(
        long,
        value_name = "PATH",
        requires = "pattern",
        conflicts_with_all = ["exists", "nonempty", "gone", "gone_matching", "check"]
    )]
    file: Option<PathBuf>,
    /// Done once the process with this id no longer exists.
    #[arg(long, value_name = "PID", group = "condition", value_parser = clap::value_parser!(i32).range(1..))]
    gone: Option<i32>,
    /// Done once no running process has a command line matching this regular expression; agt and
    /// its parent processes never count.
    #[arg(long, value_name = "REGEX", group = "condition")]
    gone_matching: Option<Regex>,
    /// The check and its arguments, after `--`. Its output is discarded.
    #[arg(last = true, value_name = "CHECK", group = "condition")]
    check: Vec<OsString>,
}

/// What `agt wait` polls for.
enum Condition {
    Sleep,
    Check(Vec<OsString>),
    Exists(PathBuf),
    Nonempty(PathBuf),
    Match(Regex, PathBuf),
    Gone(i32),
    GoneMatching(Regex),
}

impl Cli {
    fn condition(self) -> (Condition, u64, u64) {
        let condition = if !self.check.is_empty() {
            Condition::Check(self.check)
        } else if let Some(path) = self.exists {
            Condition::Exists(path)
        } else if let Some(path) = self.nonempty {
            Condition::Nonempty(path)
        } else if let (Some(pattern), Some(file)) = (self.pattern, self.file) {
            Condition::Match(pattern, file)
        } else if let Some(pid) = self.gone {
            Condition::Gone(pid)
        } else if let Some(pattern) = self.gone_matching {
            Condition::GoneMatching(pattern)
        } else {
            Condition::Sleep
        };
        (condition, self.timeout, self.interval)
    }
}

/// A pattern whose `^` and `$` match at each line start and end of the file, before `\r\n` too.
fn line_regex(text: &str) -> std::result::Result<Regex, regex::Error> {
    RegexBuilder::new(text).multi_line(true).crlf(true).build()
}

fn file_matches(pattern: &Regex, file: &Path) -> bool {
    std::fs::read(file).is_ok_and(|bytes| pattern.is_match(&String::from_utf8_lossy(&bytes)))
}

/// Whether no process outside `skip` has a command line matching `pattern`.
fn none_matching(pattern: &Regex, skip: &[i32]) -> bool {
    !agents::pids()
        .into_iter()
        .filter(|pid| !skip.contains(pid))
        .filter_map(agents::read)
        .any(|proc| pattern.is_match(&proc.args))
}

/// Whether the process is gone or only a zombie. `kill` succeeds for processes of this user,
/// which `agents::read` can inspect and reports as `None` once they exit; EPERM marks another
/// user's process, whose state is unknown, so it counts as running.
fn is_gone(pid: i32) -> bool {
    if unsafe { libc::kill(pid, 0) } == 0 {
        return agents::read(pid).is_none();
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::EPERM)
}

fn passes(check: &[OsString], deadline: Instant) -> bool {
    let mut command = Command::new(&check[0]);
    command
        .args(&check[1..])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    process::status_until(&mut command, deadline).is_ok_and(|status| status.success())
}

pub fn run(cli: Cli) -> Result<Output> {
    let (condition, timeout, interval) = cli.condition();
    if matches!(condition, Condition::Sleep) {
        std::thread::sleep(Duration::from_secs(timeout));
        return Ok(Output::Text(format!("agt wait: slept {timeout}s\n")));
    }
    let skip = match condition {
        Condition::GoneMatching(_) => agents::lineage(),
        _ => Vec::new(),
    };
    let start = Instant::now();
    let polled = process::poll_until(
        Duration::from_secs(timeout),
        Duration::from_secs(interval),
        |deadline| {
            let met = match &condition {
                Condition::Sleep => false,
                // A check that passes after the deadline passed only because it was killed.
                Condition::Check(check) => passes(check, deadline) && Instant::now() < deadline,
                Condition::Exists(path) => path.exists(),
                Condition::Nonempty(path) => path
                    .metadata()
                    .is_ok_and(|meta| meta.is_file() && meta.len() > 0),
                Condition::Match(pattern, file) => file_matches(pattern, file),
                Condition::Gone(pid) => is_gone(*pid),
                Condition::GoneMatching(pattern) => none_matching(pattern, &skip),
            };
            Ok::<_, Error>(met.then_some(()))
        },
    )?;
    Ok(match polled {
        Polled::Done(()) => Output::Text(format!(
            "agt wait: done after {}s\n",
            start.elapsed().as_secs()
        )),
        Polled::TimedOut => Output::Text(format!("agt wait: condition not met after {timeout}s\n"))
            .exiting(TIMED_OUT),
    })
}
