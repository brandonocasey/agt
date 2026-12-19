//! The options every command that waits takes: `--timeout` and `--interval`. Each command has its
//! own defaults, and they are all in [`Wait`]. A wait that passes its timeout exits 3.

use std::time::Duration;

use clap::Args;

use super::error::{Error, ErrorKind};
use super::output::{self, Output, TIMED_OUT};
use super::{duration, env};

/// The defaults of one waiting command.
#[derive(Clone, Copy)]
pub struct Wait {
    pub timeout: Duration,
    /// The time between looks; `ci` doubles it up to `--max-interval`.
    pub interval: Duration,
}

impl Wait {
    /// `agt wait`.
    pub const COMMAND: Self = Self::secs(270, 5);
    /// `agt ci wait` and `agt ci watch`.
    pub const CI: Self = Self::secs(3600, 15);
    /// `agt worktree prepare --wait`.
    pub const PREPARE: Self = Self::secs(270, 1);

    /// `agt pr merge --auto --local` and `agt pr auto-merge on --local`. Tests replace the timeout
    /// with the seconds in `AGT_AUTO_MERGE_WAIT_SECS`.
    pub fn local_merge() -> Self {
        let mut defaults = Self::secs(270, 5);
        if let Some(seconds) = env::number::<u64>("AGT_AUTO_MERGE_WAIT_SECS") {
            defaults.timeout = Duration::from_secs(seconds);
        }
        defaults
    }

    const fn secs(timeout: u64, interval: u64) -> Self {
        Self {
            timeout: Duration::from_secs(timeout),
            interval: Duration::from_secs(interval),
        }
    }
}

/// The result of a wait that passed its timeout: a text line, or in JSON mode the error line on
/// stderr with kind `timeout`. Exits 3 either way.
pub fn timed_out(message: &str) -> Output {
    if output::json_mode() {
        return Output::Failure(Error::of(ErrorKind::Timeout, message), TIMED_OUT);
    }
    Output::Text(format!("{message}\n")).exiting(TIMED_OUT)
}

/// `--timeout` and `--interval` as given; [`Options::or`] fills in what a command leaves out.
#[derive(Args, Clone, Copy, Default)]
pub struct Options {
    /// Give up after this long (`90s`, `5m`, `1h` or plain seconds) and exit 3.
    /// Default: 270s; `ci wait` and `ci watch` 1h; `ps --watch` none unless `--until` is given.
    #[arg(long, value_name = "TIME", value_parser = duration::parse_positive)]
    timeout: Option<Duration>,
    /// Time between looks. Default: 5s; `ci wait` and `ci watch` 15s, then doubling;
    /// `worktree prepare --wait` 1s.
    #[arg(long, value_name = "TIME", value_parser = duration::parse_positive)]
    interval: Option<Duration>,
}

impl Options {
    /// Whether either flag was given.
    pub fn given(&self) -> bool {
        self.timeout.is_some() || self.interval.is_some()
    }

    /// The `--timeout` given, if any.
    pub fn timeout(&self) -> Option<Duration> {
        self.timeout
    }

    /// The flags given, else `defaults`.
    pub fn or(&self, defaults: Wait) -> Wait {
        Wait {
            timeout: self.timeout.unwrap_or(defaults.timeout),
            interval: self.interval.unwrap_or(defaults.interval),
        }
    }
}
