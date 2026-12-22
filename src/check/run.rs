//! Running the command with its output teed to stderr and a log file.

use std::fs::File;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::core::error::{Result, ctx, fail};
use crate::core::{clock, local, process};

/// How long after the command exits its remaining output is still copied.
const DRAIN_GRACE: Duration = Duration::from_millis(500);

pub(super) struct Outcome {
    pub code: i32,
    pub ran_at: String,
    pub duration_ms: u64,
    pub log: PathBuf,
}

/// Runs `argv` with inherited stdin, copying stdout and stderr to our stderr (stdout stays for
/// the JSON summary) and to a new `check-<name>-` log in the agt cache `output` directory.
pub(super) fn execute(name: &str, argv: &[String]) -> Result<Outcome> {
    let dir = local::agents_cache()?.join("output");
    std::fs::create_dir_all(&dir).map_err(ctx(format!("create {}", dir.display())))?;
    let label: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(60)
        .collect();
    let log = dir.join(format!(
        "check-{label}-{}-{}.log",
        std::process::id(),
        clock::unix_nanos()
    ));
    let sink = File::create(&log).map_err(ctx(format!("create {}", log.display())))?;
    let ran_at = clock::now()?;
    let started = Instant::now();
    let mut child = Command::new(&argv[0])
        .args(&argv[1..])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(ctx(format!("run {}", argv[0])))?;
    let (status, copied) = process::tee(&mut child, sink, DRAIN_GRACE)
        .map_err(ctx(format!("wait for {}", argv[0])))?;
    if copied.is_err() {
        return fail("copying the command output failed");
    }
    Ok(Outcome {
        code: process::shell_code(status),
        ran_at,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        log,
    })
}
