//! The CLI runner spawns `gh`, `glab` or `tea` under a deadline. It says how to log in when
//! the tool has no login.

use std::ffi::OsString;
use std::io::ErrorKind;
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::TransportError;
use super::status::status_in;
use crate::core::env;
use crate::core::error::ctx;
use crate::core::process;
use crate::forge::service::{self, SERVICES};
use crate::store::model::Forge;

/// When the forge calls of the current command must be done. Only the auto-sync of a read sets
/// it; explicit commands run without a cap.
static DEADLINE: Mutex<Option<(Instant, Duration)>> = Mutex::new(None);

/// Caps the forge calls started from now on at `limit` in total, until [`clear_deadline`].
pub fn set_deadline(limit: Duration) {
    if let Ok(mut deadline) = DEADLINE.lock() {
        *deadline = Some((Instant::now() + limit, limit));
    }
}

pub fn clear_deadline() {
    if let Ok(mut deadline) = DEADLINE.lock() {
        *deadline = None;
    }
}

fn deadline() -> Option<(Instant, Duration)> {
    DEADLINE.lock().ok().and_then(|deadline| *deadline)
}

fn timed_out(name: &str, limit: Duration) -> TransportError {
    TransportError {
        timed_out: true,
        ..TransportError::new(format!("{name} timed out after {limit:?}"))
    }
}

/// A CLI process: `gh`, `glab` or `tea` with its environment.
pub struct Cli {
    pub(super) program: OsString,
    pub(super) name: &'static str,
    pub(super) env: Vec<(&'static str, String)>,
    /// The host the tool is logged in to.
    pub(super) host: Option<String>,
}

/// Words in a tool's error text that say it has no usable login.
const LOGIN_MARKERS: &[&str] = &["auth login", "login add", "not logged in"];

impl Cli {
    pub fn gh(host: &str) -> Self {
        let name = service::kind(Forge::Github).tool;
        Self {
            program: env::value_or("AGT_GH_BIN", name),
            name,
            env: vec![("GH_HOST", host.to_owned())],
            host: Some(host.to_owned()),
        }
    }

    pub fn glab(host: &str) -> Self {
        Self {
            env: vec![("GITLAB_HOST", host.to_owned())],
            host: Some(host.to_owned()),
            ..Self::glab_configured()
        }
    }

    /// glab on the host its own configuration names.
    pub fn glab_configured() -> Self {
        let name = service::kind(Forge::Gitlab).tool;
        Self {
            program: env::value_or("AGT_GLAB_BIN", name),
            name,
            env: Vec::new(),
            host: None,
        }
    }

    /// tea, which holds a login per host and takes none from the environment.
    pub fn tea() -> Self {
        let name = service::kind(Forge::Forgejo).tool;
        Self {
            program: env::value_or("AGT_TEA_BIN", name),
            name,
            env: Vec::new(),
            host: None,
        }
    }

    /// A tool other than gh, glab and tea, such as `git` or `mise`; the `AGT_*` variable `over`
    /// overrides the program.
    pub fn other(name: &'static str, over: &str) -> Self {
        Self {
            program: env::value_or(over, name),
            name,
            env: Vec::new(),
            host: None,
        }
    }

    /// Whether a read-only command succeeded, with its stdout and stderr; `None` when the tool
    /// is missing or the deadline passed.
    pub fn probe(&self, args: &[&str]) -> Option<(bool, String, String)> {
        let output = self.capture(args, None).ok()?.output;
        Some((
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ))
    }

    /// The trimmed output of a read-only command, such as `glab config get host`; `None` when
    /// it fails or the tool is missing, which callers read as "not configured".
    pub fn text(&self, args: &[&str]) -> Option<String> {
        let output = self.run(args, None).ok()?;
        Some(String::from_utf8_lossy(&output).trim().to_owned())
    }

    pub(super) fn run(
        &self,
        args: &[&str],
        input: Option<&[u8]>,
    ) -> std::result::Result<Vec<u8>, TransportError> {
        self.run_with_stderr(args, input).map(|(stdout, _)| stdout)
    }

    /// Like [`Cli::run`], and also the stderr of a successful run.
    pub(super) fn run_with_stderr(
        &self,
        args: &[&str],
        input: Option<&[u8]>,
    ) -> std::result::Result<(Vec<u8>, String), TransportError> {
        let name = self.name;
        let captured = self.capture(args, input)?;
        let output = captured.output;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(self.with_login_hint(TransportError {
                status: status_in(&stderr),
                message: format!(
                    "{name} {} failed: {}",
                    args.first().copied().unwrap_or_default(),
                    stderr.trim()
                ),
                timed_out: false,
            }));
        }
        captured.input.map_err(ctx(format!("write to {name}")))?;
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        Ok((output.stdout, stderr))
    }

    /// Appends the exact login command to `error` on a 401 or a no-login reply.
    pub(super) fn with_login_hint(&self, mut error: TransportError) -> TransportError {
        let Some(kind) = SERVICES.iter().find(|kind| kind.tool == self.name) else {
            return error;
        };
        let command = kind.login_command(self.host.as_deref());
        let logged_out = error.status == Some(401)
            || LOGIN_MARKERS
                .iter()
                .any(|marker| error.message.contains(marker));
        if logged_out && !error.message.contains(&command) {
            error.message = format!("{}\nlog in with `{command}`", error.message);
        }
        error
    }

    /// The error for a tool that did not start. A missing one says where to install it.
    fn spawn_failed(&self, error: &std::io::Error) -> TransportError {
        let mut message = format!("run {}: {error}", self.name);
        let kind = SERVICES.iter().find(|kind| kind.tool == self.name);
        if let Some(kind) = kind.filter(|_| error.kind() == ErrorKind::NotFound) {
            message = format!("{message}\ninstall {} from {}", self.name, kind.install);
        }
        TransportError::new(message)
    }

    fn capture(
        &self,
        args: &[&str],
        input: Option<&[u8]>,
    ) -> std::result::Result<process::Captured, TransportError> {
        let deadline = deadline();
        process::output(
            Command::new(&self.program)
                .args(args)
                .envs(self.env.iter().map(|(key, value)| (key, value))),
            input,
            deadline.map(|(end, _)| end),
        )
        .map_err(|error| match deadline {
            Some((_, limit)) if error.kind() == ErrorKind::TimedOut => timed_out(self.name, limit),
            _ => self.spawn_failed(&error),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::testing::Sandbox;

    #[test]
    fn consecutive_forge_calls_share_the_remaining_deadline() {
        let sandbox = Sandbox::new();
        let tool = Cli {
            program: "sh".into(),
            name: "test forge",
            host: None,
            env: [
                "HOME",
                "XDG_STATE_HOME",
                "XDG_CONFIG_HOME",
                "XDG_CACHE_HOME",
            ]
            .into_iter()
            .map(|key| (key, sandbox.path().display().to_string()))
            .collect(),
        };
        set_deadline(Duration::from_millis(2500));
        let started = Instant::now();
        let first = tool.run(&["-c", "sleep 1"], None);
        let second = tool.run(&["-c", "sleep 60"], None);
        let elapsed = started.elapsed();
        let exhausted = tool.run(&["-c", "exit 0"], None);
        clear_deadline();
        assert!(first.is_ok(), "{first:?}");
        assert!(second.unwrap_err().message.contains("timed out after 2.5s"));
        assert!(exhausted.is_err());
        assert!(elapsed < Duration::from_millis(3500), "{elapsed:?}");
    }

    #[test]
    fn a_login_failure_names_the_login_command_for_its_host() {
        let tool = |name, host: Option<&str>| Cli {
            program: "sh".into(),
            name,
            env: Vec::new(),
            host: host.map(str::to_owned),
        };
        let fails = |cli: &Cli, stderr: &str| {
            cli.run(&["-c", &format!("echo '{stderr}' >&2; exit 1")], None)
                .unwrap_err()
                .message
        };
        let gh = fails(
            &tool("gh", Some("ghe.test")),
            "gh: Requires authentication (HTTP 401)",
        );
        assert!(gh.contains("`gh auth login --hostname ghe.test`"), "{gh}");
        let glab = fails(
            &tool("glab", Some("lab.test")),
            "To log in, run: glab auth login",
        );
        assert!(
            glab.contains("`glab auth login --hostname lab.test`"),
            "{glab}"
        );
        let tea = fails(&tool("tea", Some("git.test")), "tea: not logged in");
        assert!(
            tea.contains("`tea login add --url https://git.test`"),
            "{tea}"
        );
        let other = fails(&tool("gh", Some("ghe.test")), "gh: Not Found (HTTP 404)");
        assert!(!other.contains("auth login"), "{other}");
        let git = fails(&tool("git", None), "fatal: HTTP 401");
        assert!(!git.contains("login"), "{git}");
    }

    #[test]
    fn a_missing_tool_names_where_to_install_it() {
        let tool = |name| Cli {
            program: "/no/such/tool".into(),
            name,
            env: Vec::new(),
            host: None,
        };
        let tea = tool("tea").run(&[], None).unwrap_err().message;
        assert!(
            tea.contains("install tea from https://gitea.com/gitea/tea"),
            "{tea}"
        );
        let git = tool("git").run(&[], None).unwrap_err().message;
        assert!(!git.contains("install"), "{git}");
    }
}
