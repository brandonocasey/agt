//! Polls one condition (a check command, or a file or process tested in-process) until it holds
//! or `--timeout` seconds pass. With no condition it sleeps `--timeout` seconds.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use clap::Args;
use regex::{Regex, RegexBuilder};

use crate::core::agents::{self, Proc};
use crate::core::clock;
use crate::core::error::{Error, Result};
use crate::core::output::Output;
use crate::core::process::{self, Polled};
use crate::core::waiting::{Options, Wait, timed_out};

#[derive(Args)]
#[command(group(clap::ArgGroup::new("condition").multiple(false)))]
#[command(after_help = "\
Examples:
  agt wait --exists out/done          # until the path exists
  agt wait --match '^exit ' --file run.log --timeout 120
  agt wait --gone 4242                # until process 4242 ends
  agt wait -- test -d dist            # until the command succeeds")]
pub struct Cli {
    /// With `--timeout`, a check still running is stopped, with its children.
    #[command(flatten)]
    waiting: Options,
    /// Done once this path exists.
    #[arg(long, value_name = "PATH", group = "condition")]
    exists: Option<PathBuf>,
    /// Done once this file exists and is not empty.
    #[arg(long, value_name = "PATH", group = "condition")]
    nonempty: Option<PathBuf>,
    /// Done once the text of `--file` matches this regular expression. A missing file does not match.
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
    /// Done once no running process of this user has a command line matching this regular
    /// expression; agt, its parent processes and other `agt wait` processes never count.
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
    fn condition(self) -> (Condition, Duration, Duration) {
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
        let wait = self.waiting.or(Wait::COMMAND);
        (condition, wait.timeout, wait.interval)
    }
}

/// A pattern whose `^` and `$` match at each line start and end of the file, before `\r\n` too.
fn line_regex(text: &str) -> std::result::Result<Regex, regex::Error> {
    RegexBuilder::new(text).multi_line(true).crlf(true).build()
}

/// Whether the text of `file` matches `pattern`. A path that is not a regular file is not yet
/// matching: reading a FIFO would block until a writer opens it.
fn file_matches(pattern: &Regex, file: &Path) -> bool {
    file.metadata().is_ok_and(|meta| meta.is_file())
        && std::fs::read(file).is_ok_and(|bytes| pattern.is_match(&String::from_utf8_lossy(&bytes)))
}

/// The options before a subcommand that take the next word as their value.
const GLOBAL_VALUE_OPTIONS: [&str; 4] = ["-C", "--directory", "--pick", "--format"];

/// Whether `proc`, with the argv elements `argv`, is an `agt wait` started by the `agt` program
/// named `agt_comm`, skipping the global options before the subcommand. `argv` is not the
/// space-joined `Proc::args`, which cannot tell `-C "my dir"` from two words.
fn is_agt_wait(proc: &Proc, argv: &[String], agt_comm: &str) -> bool {
    if proc.comm != agt_comm {
        return false;
    }
    let mut words = argv.iter().map(String::as_str).skip(1);
    while let Some(word) = words.next() {
        if GLOBAL_VALUE_OPTIONS.contains(&word) {
            words.next();
        } else if !word.starts_with('-') {
            return word == "wait";
        }
    }
    false
}

/// Whether no process in `pids`, other than those `ignored` skips, has a command line matching
/// `pattern`.
/// A process table that could not be read is an error, never an empty one.
fn none_matching(
    pattern: &Regex,
    ignored: impl Fn(&Proc, &[String]) -> bool,
    pids: std::io::Result<Vec<i32>>,
) -> std::io::Result<bool> {
    Ok(!pids?
        .into_iter()
        .filter_map(agents::read_argv)
        .filter(|(proc, argv)| !ignored(proc, argv))
        .any(|(proc, _)| pattern.is_match(&proc.args)))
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
    // `last` cannot tell `agt wait --` from `agt wait`, and a check that expands to nothing
    // MUST NOT read as a condition that holds.
    if cli.check.is_empty() && std::env::args_os().any(|arg| arg == "--") {
        return Err(Error::usage("a check is required after `--`"));
    }
    let (condition, timeout, interval) = cli.condition();
    if matches!(condition, Condition::Sleep) {
        clock::sleep(timeout);
        return Ok(Output::Text(format!(
            "agt wait: slept {}s\n",
            timeout.as_secs_f64()
        )));
    }
    let (skip, agt_comm) = match condition {
        Condition::GoneMatching(_) => (
            agents::lineage(),
            agents::read(std::process::id().cast_signed()).map_or_else(String::new, |own| own.comm),
        ),
        _ => (Vec::new(), String::new()),
    };
    let mut warned = false;
    let start = Instant::now();
    let polled = process::poll_until(timeout, interval, |deadline| {
        let met = match &condition {
            Condition::Sleep => false,
            // A check that exits 0 after the deadline does not count.
            Condition::Check(check) => passes(check, deadline) && Instant::now() < deadline,
            Condition::Exists(path) => path.exists(),
            Condition::Nonempty(path) => path
                .metadata()
                .is_ok_and(|meta| meta.is_file() && meta.len() > 0),
            Condition::Match(pattern, file) => file_matches(pattern, file),
            Condition::Gone(pid) => agents::is_gone(*pid),
            Condition::GoneMatching(pattern) => {
                let ignored = |proc: &Proc, argv: &[String]| {
                    skip.contains(&proc.pid) || is_agt_wait(proc, argv, &agt_comm)
                };
                none_matching(pattern, ignored, agents::pids_checked()).unwrap_or_else(
                        |error| {
                            if !warned {
                                warned = true;
                                eprintln!(
                                    "agt: warning: cannot list processes ({error}); waiting until the timeout"
                                );
                            }
                            false
                        },
                    )
            }
        };
        Ok::<_, Error>(met.then_some(()))
    })?;
    Ok(match polled {
        Polled::Done(()) => Output::Text(format!(
            "agt wait: done after {}s\n",
            start.elapsed().as_secs()
        )),
        Polled::TimedOut => timed_out(&format!(
            "agt wait: condition not met after {}s",
            timeout.as_secs_f64()
        )),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(comm: &str) -> Proc {
        Proc {
            pid: 1,
            ppid: 0,
            start: 0,
            start_key: 0,
            comm: comm.into(),
            cmd: String::new(),
            args: String::new(),
            claude_pid: None,
        }
    }

    #[test]
    fn an_unreadable_process_table_is_not_an_empty_one() {
        let anything = Regex::new("x").unwrap();
        let unreadable = Err(std::io::Error::other("no process table"));
        assert!(none_matching(&anything, |_, _| false, unreadable).is_err());
        assert!(none_matching(&anything, |_, _| false, Ok(Vec::new())).unwrap());
    }

    #[test]
    fn every_global_option_with_a_value_is_known() {
        let command = <crate::cli::Cli as clap::CommandFactory>::command();
        let mut names = Vec::new();
        for option in command.get_arguments() {
            if option.is_global_set() && option.get_action().takes_values() {
                names.extend(option.get_short().map(|short| format!("-{short}")));
                names.extend(option.get_long().map(|long| format!("--{long}")));
            }
        }
        assert_eq!(names, GLOBAL_VALUE_OPTIONS);
    }

    #[test]
    fn agt_wait_is_found_after_global_options() {
        for (args, expected) in [
            (&["agt", "wait", "--gone-matching", "x"][..], true),
            (&["/bin/agt", "-C", "/tmp/a", "wait", "--", "true"], true),
            (&["agt", "-C", "/tmp/my dir", "wait"], true),
            (&["agt", "--directory", "d", "wait"], true),
            (&["agt", "--offline", "wait"], true),
            (&["agt", "--format", "text", "wait"], true),
            (&["agt", "--format=text", "wait"], true),
            (&["agt", "--pick", "a.b", "wait"], true),
            (&["agt", "ci", "wait", "x"], false),
            (&["agt", "-C", "wait"], false),
            (&["agt", "wait"], true),
            (&["agt"], false),
        ] {
            let argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
            assert_eq!(
                is_agt_wait(&proc("agt"), &argv, "agt"),
                expected,
                "{args:?}"
            );
        }
        let argv = vec!["agt".to_owned(), "wait".to_owned()];
        assert!(!is_agt_wait(&proc("sh"), &argv, "agt"));
    }
}
