use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;

use serde_json::Value;
use tempfile::TempDir;

pub mod forge;
pub mod help;
pub mod issue;
pub mod process;
pub mod scenario;
pub mod steps;

pub const BIN: &str = env!("CARGO_BIN_EXE_agt");
pub const FAKE_FORGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/test/fixtures/fake-forge.sh");
pub const FAKE_TEA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/test/fixtures/fake-tea.sh");
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/test/fixtures");

/// The captured stdout and stderr of a finished process as text.
pub trait OutputText {
    fn stdout_text(&self) -> String;
    fn stderr_text(&self) -> String;
}

/// The message of the JSON error line a piped command leaves on stderr.
pub fn error_message(stderr: &str) -> String {
    let line: Value = serde_json::from_str(stderr.trim_end()).expect(stderr);
    line["error"]["message"].as_str().expect(stderr).to_owned()
}

impl OutputText for Output {
    fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// Variables that can change a test, besides the `GIT_` and `AGT_` ones removed by prefix. Tests
/// that need one set it after `Env::command`.
const SCRUBBED_ENV: &[&str] = &[
    "GH_HOST",
    "GITLAB_HOST",
    // A test run inside a Claude Code session would make every process it spawns
    // that session's own, which `agt worktree` ignores.
    "CLAUDE_CONFIG_DIR",
    "CLAUDE_PID",
    // The agent identity `agt review` and `agt qa` fill from the environment.
    "AGT_MODEL",
    "AGT_EFFORT",
    "AGT_HARNESS",
    "AGT_HARNESS_VERSION",
    "AGT_SESSION",
    "AI_AGENT",
    "CLAUDECODE",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_EFFORT",
    "PLAYWRIGHT_BROWSERS_PATH",
];

/// A temporary HOME, XDG dirs, git config and repository; nothing reads the user's real state.
pub struct Env {
    _temp: TempDir,
    root: PathBuf,
    pub repo: PathBuf,
    offline: bool,
}

impl Env {
    pub fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let root = temp.path().canonicalize().unwrap();
        for dir in ["home", "state", "config", "repo", "forge"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::write(
            root.join("gitconfig"),
            format!(
                "[user]\n\tname = Tester\n\temail = tester@example.com\n[init]\n\tdefaultBranch = main\n[core]\n\texcludesFile = {}\n[gc]\n\tauto = 0\n\tautoDetach = false\n[maintenance]\n\tauto = false\n",
                root.join("gitignore").display()
            ),
        )
        .unwrap();
        fs::write(root.join("gitignore"), "/.agt/\n").unwrap();
        let env = Self {
            repo: root.join("repo"),
            root,
            _temp: temp,
            offline: false,
        };
        env.git(&["init", "-q", "-b", "main"]);
        env.write_config("[sync]\npush = \"manual\"\n");
        env
    }

    /// Like [`Env::new`], with SHA-256 object ids in the repository.
    pub fn sha256() -> Self {
        let env = Self::new();
        std::fs::remove_dir_all(env.repo.join(".git")).unwrap();
        env.git(&["init", "-q", "--object-format=sha256", "-b", "main"]);
        env
    }

    /// Every command of this environment runs with `AGT_OFFLINE=1`, so reads stay local.
    pub fn offline(mut self) -> Self {
        self.offline = true;
        self
    }

    pub fn state(&self) -> PathBuf {
        self.repo.join(".agt").join("reviews")
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// A new SSH key that git can sign commits with, as the path of its private half.
    pub fn signing_key(&self) -> PathBuf {
        let key = self.path("signing-key");
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&key)
            .status()
            .unwrap();
        assert!(made.success());
        key
    }

    /// `agt review` in `dir`, in the isolated environment.
    pub fn agt(&self, dir: &Path) -> Command {
        let mut command = self.bin(dir);
        command.arg("review");
        command
    }

    /// The `agt` binary in `dir`, in the isolated environment.
    pub fn bin(&self, dir: &Path) -> Command {
        self.command(BIN, dir)
    }

    pub fn command(&self, program: &str, dir: &Path) -> Command {
        let mut command = Command::new(program);
        command.current_dir(dir);
        for (name, _) in std::env::vars_os() {
            let bytes = name.as_encoded_bytes();
            if bytes.starts_with(b"GIT_") || bytes.starts_with(b"AGT_") {
                command.env_remove(name);
            }
        }
        for name in SCRUBBED_ENV {
            command.env_remove(name);
        }
        command
            .env("HOME", self.root.join("home"))
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("GIT_CONFIG_GLOBAL", self.root.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_EDITOR", "true")
            .env("TZ", "UTC")
            .env("AGT_GH_BIN", FAKE_FORGE)
            .env("AGT_GLAB_BIN", FAKE_FORGE)
            .env("AGT_TEA_BIN", FAKE_TEA)
            .env("FAKE_FORGE_DIR", self.root.join("forge"))
            // `agt cleanup` must see only this environment: its cache, its tmp, no processes.
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("AGT_CLEANUP_TMP", self.root.join("tmp"))
            .env("AGT_CLEANUP_PID", "0");
        if self.offline {
            command.env("AGT_OFFLINE", "1");
        }
        command
    }

    /// A `git` in front of the real one, in the directory `dir` of this environment: it runs the
    /// shell `prelude` first (which may `exit` to keep a call from reaching git), then the real
    /// git. Returns the `PATH` that puts it first.
    pub fn git_wrapper(&self, dir: &str, prelude: &str) -> String {
        let bin = self.path(dir);
        fs::create_dir_all(&bin).unwrap();
        let real =
            String::from_utf8(Command::new("which").arg("git").output().unwrap().stdout).unwrap();
        executable(
            &bin.join("git"),
            format!("#!/bin/sh\n{prelude}exec '{}' \"$@\"\n", real.trim()),
        );
        path_with(&bin)
    }

    /// Registers a canned fake gh/glab response for exactly these arguments, with a GraphQL
    /// query given as `query=<operation name>`.
    pub fn respond(&self, args: &[&str], body: &str) {
        fs::write(self.forge_file(args, "json"), body).unwrap();
    }

    /// Like [`Env::respond`], for glab only (a call with `GITLAB_HOST` set), such as an
    /// `auth status` that gh must not see.
    pub fn respond_glab(&self, args: &[&str], body: &str) {
        fs::write(self.forge_file(args, "glab.json"), body).unwrap();
    }

    /// Makes the fake tea answer the call with the HTTP status line `status`, such as
    /// `404 Not Found`, as `tea api -i` prints it to stderr; the body stays what
    /// [`Env::respond`] set, and the exit status is 0 as tea's always is.
    pub fn respond_status(&self, args: &[&str], status: &str) {
        fs::write(self.forge_file(args, "status"), status).unwrap();
    }

    /// Like [`Env::respond`], for the `call`-th call with these arguments only (from 1, counted
    /// since the last [`Env::reset_calls`]).
    pub fn respond_nth(&self, args: &[&str], call: usize, body: &str) {
        fs::write(self.forge_file(args, &format!("{call}.json")), body).unwrap();
    }

    /// Makes calls with these arguments fail after their input is read, as when a write
    /// reaches the host but its response is lost.
    pub fn fail_call(&self, args: &[&str]) {
        fs::write(self.forge_file(args, "fail"), "").unwrap();
    }

    /// Like [`Env::fail_call`], with the error text the tool prints, such as one naming an
    /// HTTP status.
    pub fn fail_call_with(&self, args: &[&str], stderr: &str) {
        fs::write(self.forge_file(args, "fail"), stderr).unwrap();
    }

    /// Runs the shell script `script` while the fake serves a call with these arguments.
    pub fn hook_call(&self, args: &[&str], script: &str) {
        fs::write(self.forge_file(args, "hook"), script).unwrap();
    }

    /// Undoes [`Env::fail_call`].
    pub fn pass_call(&self, args: &[&str]) {
        fs::remove_file(self.forge_file(args, "fail")).unwrap();
    }

    /// Restarts the per-arguments call counts that [`Env::respond_nth`] uses.
    pub fn reset_calls(&self) {
        for entry in fs::read_dir(self.root.join("forge")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|ext| ext == "count") {
                fs::remove_file(path).unwrap();
            }
        }
    }

    fn forge_file(&self, args: &[&str], suffix: &str) -> PathBuf {
        let key = blob_hash(&format!("{}\n", args.join("\n")));
        self.root.join("forge").join(format!("{key}.{suffix}"))
    }

    /// Every fake gh/glab call that sent a body, as `(<arguments>, <body>)`.
    pub fn forge_inputs(&self) -> Vec<(String, String)> {
        self.forge_calls()
            .iter()
            .enumerate()
            .filter_map(|(index, call)| {
                let input = fs::read_to_string(
                    self.root.join("forge").join(format!("input-{}", index + 1)),
                )
                .ok()?;
                Some((
                    call.split('\t').nth(1).unwrap_or_default().to_owned(),
                    input,
                ))
            })
            .collect()
    }

    /// Every fake gh/glab call as `<GITLAB_HOST>\t<arguments>`.
    pub fn forge_calls(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("forge").join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

/// Matches `git hash-object --stdin` for `text`: the SHA-1 of git's blob header and the text.
/// `fake-forge.sh` keys its answers by this hash of the argument list, one argument per line.
fn blob_hash(text: &str) -> String {
    let mut hash = sha1_smol::Sha1::new();
    hash.update(format!("blob {}\0", text.len()).as_bytes());
    hash.update(text.as_bytes());
    hash.digest().to_string()
}

/// Writes `body` to `path` as an executable script.
pub fn executable(path: &Path, body: impl AsRef<[u8]>) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A directory made unreadable, readable again when dropped so the temporary tree can go.
pub struct Sealed(PathBuf);

impl Sealed {
    pub fn new(dir: &Path) -> Self {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o000)).unwrap();
        Self(dir.to_owned())
    }
}

impl Drop for Sealed {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}

/// The `procStart` Claude Code records for `pid`: clock ticks since boot on Linux, `ps`'s
/// `lstart` text on macOS.
pub fn proc_start(pid: u32) -> String {
    if cfg!(target_os = "linux") {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let after = &stat[stat.rfind(')').unwrap() + 2..];
        after.split(' ').nth(19).unwrap().to_owned()
    } else {
        let output = Command::new("ps")
            .args(["-o", "lstart=", "-p", &pid.to_string()])
            // Every agt under test runs with `TZ=UTC` (see `Env::command`), and Claude Code writes
            // UTC; the machine's own zone would put the record hours off the process.
            .env("TZ", "UTC")
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }
}

/// The real clock in whole seconds, for tests that offset `AGT_NOW` from the present.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// `dir` in front of the current `PATH`.
pub fn path_with(dir: &Path) -> String {
    format!(
        "{}:{}",
        dir.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

/// A fixture of `test/fixtures` (`github/threads-1.json`) with `{{NAME}}` placeholders replaced.
pub fn fixture(name: &str, vars: &[(&str, &str)]) -> String {
    let mut text = fs::read_to_string(Path::new(FIXTURES).join(name)).unwrap();
    for (name, value) in vars {
        text = text.replace(&format!("{{{{{name}}}}}"), value);
    }
    assert!(!text.contains("{{"), "unfilled placeholder in {name}");
    text
}

impl Env {
    pub fn git(&self, args: &[&str]) -> String {
        self.git_env(args, &[])
    }

    pub fn git_env(&self, args: &[&str], env: &[(&str, &str)]) -> String {
        let output = self
            .command("git", &self.repo)
            .args(args)
            .envs(env.iter().copied())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            output.stderr_text()
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    pub fn git_stdin(&self, args: &[&str], input: &str) -> String {
        let mut child = self
            .command("git", &self.repo)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    pub fn git_status(&self, args: &[&str]) -> bool {
        self.command("git", &self.repo)
            .args(args)
            .output()
            .unwrap()
            .status
            .success()
    }

    /// Writes the global `$XDG_CONFIG_HOME/agt/config.toml`, as given. A new environment starts
    /// with `[sync] push = "manual"`, so posting to the fake forge is on until a test replaces it.
    pub fn write_config(&self, text: &str) {
        let dir = self.path("config").join("agt");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.toml"), text).unwrap();
    }

    /// Writes the repository's `.config/agt.toml`.
    pub fn write_repo_config(&self, text: &str) {
        self.write(".config/agt.toml", text);
    }

    pub fn write(&self, path: &str, content: &str) {
        let file = self.repo.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, content).unwrap();
    }

    /// Adds remote `name` at `url`, and a bare repository `<name>.git`.
    /// Git's `insteadOf` maps `url` to that bare path, so `name` reads as hosted.
    /// Returns the bare path.
    pub fn add_bare_remote(&self, name: &str, url: &str) -> PathBuf {
        let bare = self.path(&format!("{name}.git"));
        self.git(&["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()]);
        self.git(&["remote", "add", name, url]);
        self.git(&["config", &format!("url.{}.insteadOf", bare.display()), url]);
        bare
    }

    /// Commits `base.txt` on `main` and pushes it to a bare `origin` that reads as `url`.
    /// Sets `origin/HEAD` to `main`. Returns the bare path.
    pub fn bare_origin(&self, url: &str) -> PathBuf {
        self.write("base.txt", "base\n");
        self.commit_all("base");
        let bare = self.add_bare_remote("origin", url);
        self.git(&["push", "-q", "origin", "main"]);
        self.git(&["remote", "set-head", "origin", "main"]);
        bare
    }

    pub fn commit_all(&self, message: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    pub fn exec(&self, args: &[&str], stdin: Option<&str>, env: &[(&str, &str)]) -> Output {
        let mut command = self.agt(&self.repo);
        command
            .args(args)
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        input.write_all(stdin.unwrap_or("").as_bytes()).unwrap();
        drop(input);
        child.wait_with_output().unwrap()
    }

    pub fn run_with(&self, args: &[&str], stdin: Option<&str>, env: &[(&str, &str)]) -> Value {
        let output = self.exec(args, stdin, env);
        assert!(
            output.status.success(),
            "agt review {args:?} failed: {}",
            output.stderr_text()
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    pub fn run(&self, args: &[&str]) -> Value {
        self.run_with(args, None, &[])
    }

    /// Runs a `sync` as a pull only: it reads its configuration from a directory whose `[sync]`
    /// keeps `push` off, so nothing is published and no write call is needed.
    pub fn pull(&self, args: &[&str]) -> Value {
        self.pull_with(args, &[])
    }

    /// [`Env::pull`] with extra environment variables.
    pub fn pull_with(&self, args: &[&str], extra: &[(&str, &str)]) -> Value {
        let config = self.root.join("pull-only");
        fs::create_dir_all(config.join("agt")).unwrap();
        fs::write(
            config.join("agt").join("config.toml"),
            "[sync]\npush = \"off\"\n",
        )
        .unwrap();
        let hosts = self.path("config").join("agt").join("hosts.json");
        if hosts.exists() {
            fs::copy(hosts, config.join("agt").join("hosts.json")).unwrap();
        }
        let mut envs = vec![("XDG_CONFIG_HOME", config.to_str().unwrap())];
        envs.extend_from_slice(extra);
        self.run_with(args, None, &envs)
    }

    /// Runs agt review from another directory, such as a linked worktree.
    pub fn run_in(&self, dir: &Path, args: &[&str]) -> Value {
        let output = self.agt(dir).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "agt review {args:?} failed: {}",
            output.stderr_text()
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    pub fn run_stdin(&self, args: &[&str], stdin: &str) -> Value {
        self.run_with(args, Some(stdin), &[])
    }

    pub fn text(&self, args: &[&str]) -> String {
        let output = self.exec(args, None, &[]);
        assert!(output.status.success(), "{}", output.stderr_text());
        String::from_utf8(output.stdout).unwrap()
    }

    /// Runs a command that must fail with exit 6 and returns its stderr.
    #[track_caller]
    pub fn fail(&self, args: &[&str], stdin: Option<&str>) -> String {
        self.fail_with(6, args, stdin)
    }

    /// Like `usage_fail`, with standard input.
    #[track_caller]
    pub fn usage_fail_with(&self, args: &[&str], stdin: Option<&str>) -> String {
        self.fail_with(2, args, stdin)
    }

    /// Runs a command that must fail with exit 2 (usage) and returns its stderr.
    pub fn usage_fail(&self, args: &[&str]) -> String {
        self.fail_with(2, args, None)
    }

    #[track_caller]
    fn fail_with(&self, code: i32, args: &[&str], stdin: Option<&str>) -> String {
        let output = self.exec(args, stdin, &[]);
        assert_eq!(
            output.status.code(),
            Some(code),
            "agt review {args:?} should exit {code}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
        String::from_utf8(output.stderr).unwrap()
    }

    /// Starts a run with one reviewer, runs one full pass and returns the run id.
    pub fn review(&self, kind: &str) -> String {
        self.review_named(kind, &[])
    }

    /// Like [`Env::review`], with `extra` flags on `pass start` such as `--review writing`.
    pub fn review_named(&self, kind: &str, extra: &[&str]) -> String {
        let mut args = vec!["pass", "start", "--kind", kind, "--reviewers", "-"];
        args.extend(extra);
        let started = self.run_stdin(&args, REVIEWERS);
        let run = started["run"].as_str().unwrap().to_owned();
        let id = started["pass"]["id"].as_str().unwrap().to_owned();
        self.run(&["pass", "end", "--run", &run, "--pass", &id]);
        self.run(&["run", "end", "--run", &run]);
        run
    }

    /// Records the approval of the head through a dry-run `publish --approve` on PR `pr` (the
    /// fake forge already knows it) and returns its thread id.
    pub fn approve(&self, pr: &str, extra: &[&str]) -> String {
        let mut args = vec!["publish", "--pr", pr, "--approve", "--dry-run"];
        args.extend(extra);
        self.run(&args);
        self.approval()
    }

    /// The id of the approval thread `publish --approve` recorded last.
    pub fn approval(&self) -> String {
        let list = self.run(&["list"]);
        list["threads"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|thread| thread["approval"].is_object())
            .unwrap_or_else(|| panic!("no approval thread: {list}"))["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    pub fn reviewed_pass(&self, run: &str, kind: &str) -> String {
        let pass = self.run_stdin(
            &[
                "pass",
                "start",
                "--run",
                run,
                "--kind",
                kind,
                "--reviewers",
                "-",
            ],
            REVIEWERS,
        );
        let id = pass["pass"]["id"].as_str().unwrap().to_owned();
        self.run(&["pass", "end", "--run", run, "--pass", &id]);
        id
    }

    /// Base repo: `a.txt` with ten numbered lines on `main`, then a `feat` branch.
    pub fn with_branch() -> Self {
        let env = Self::new();
        env.write("a.txt", &numbered(10, &[]));
        env.commit_all("base");
        env.git(&["switch", "-q", "-c", "feat"]);
        env
    }
}

const REVIEWERS: &str = r#"[{"model":"claude-opus-5-5","effort":"xhigh","harness":"claude-code","harness_version":"2.1.296"}]"#;

pub fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|arg| (*arg).to_owned()).collect()
}

pub fn strs(list: &[String]) -> Vec<&str> {
    list.iter().map(String::as_str).collect()
}

/// Lines `1..=count`, with `(line, text)` replacements.
pub fn numbered(count: usize, changes: &[(usize, &str)]) -> String {
    (1..=count)
        .map(|line| {
            let text = changes
                .iter()
                .find(|(at, _)| *at == line)
                .map_or_else(|| line.to_string(), |(_, text)| (*text).to_owned());
            format!("{text}\n")
        })
        .collect()
}

/// Every file under `dir` with its contents and modification time.
pub fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let entry = entry.unwrap();
            let meta = entry.metadata().unwrap();
            if meta.is_dir() {
                pending.push(entry.path());
                found.push((entry.path(), Vec::new(), meta.modified().unwrap()));
            } else {
                found.push((
                    entry.path(),
                    fs::read(entry.path()).unwrap(),
                    meta.modified().unwrap(),
                ));
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// Appends every `.rs` file under `dir` to `out`, recursing into subdirectories.
pub fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// A TCP host on a free local port and the ssh URL that reaches it. `accepted` receives a
/// message for each connection, which is how a test sees that agt reached a remote.
pub struct Host {
    pub url: String,
    pub accepted: mpsc::Receiver<()>,
}

/// A host that closes each connection at once, so a client fails.
pub fn refusing_host() -> Host {
    host("ssh", drop)
}

/// An HTTP host that answers every request with `401` and a Basic challenge.
/// A git client then asks for credentials. `Host::url` is an `http` URL.
pub fn challenging_host() -> Host {
    host("http", |mut stream| {
        let mut seen = Vec::new();
        let mut chunk = [0_u8; 1024];
        while !seen.ends_with(b"\r\n\r\n") {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(count) => seen.extend_from_slice(&chunk[..count]),
            }
        }
        let _ = stream.write_all(
            b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"agt\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
    })
}

fn host(scheme: &str, mut on_connect: impl FnMut(TcpStream) + Send + 'static) -> Host {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "{scheme}://127.0.0.1:{}/repo.git",
        listener.local_addr().unwrap().port()
    );
    let (accepted, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            on_connect(stream);
            let _ = accepted.send(());
        }
    });
    Host {
        url,
        accepted: receiver,
    }
}

/// A backup archive read back: its record, the `files/` entries with modes, and `worktree-git/`.
pub struct BackupArchive {
    pub record: Value,
    pub files: BTreeMap<String, Vec<u8>>,
    pub modes: BTreeMap<String, u32>,
    pub git: BTreeMap<String, Vec<u8>>,
}

/// Where the backup `id` of the fixture repository is.
pub fn backup_path(env: &Env, id: &str) -> PathBuf {
    env.path("state/agents/backups/repo")
        .join(format!("{id}.tar.gz"))
}

pub fn read_backup(path: &Path) -> BackupArchive {
    let mut archive =
        tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(path).unwrap()));
    let mut backup = BackupArchive {
        record: Value::Null,
        files: BTreeMap::new(),
        modes: BTreeMap::new(),
        git: BTreeMap::new(),
    };
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        let name = entry.path().unwrap().to_string_lossy().into_owned();
        let mode = entry.header().mode().unwrap();
        let mut contents = Vec::new();
        entry.read_to_end(&mut contents).unwrap();
        if name == "backup.json" {
            backup.record = serde_json::from_slice(&contents).unwrap();
        } else if let Some(file) = name.strip_prefix("files/") {
            backup.modes.insert(file.to_owned(), mode & 0o7777);
            backup.files.insert(file.to_owned(), contents);
        } else if let Some(file) = name.strip_prefix("worktree-git/") {
            backup.git.insert(file.to_owned(), contents);
        }
    }
    backup
}

/// Rewrites the archive at `path` with the contents of its entry `name` replaced.
pub fn replace_backup_entry(path: &Path, name: &str, contents: &[u8]) {
    let mut archive =
        tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(path).unwrap()));
    let mut rewritten = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        let mut header = entry.header().clone();
        let mut data = Vec::new();
        entry.read_to_end(&mut data).unwrap();
        if entry.path().unwrap().to_string_lossy() == name {
            data = contents.to_vec();
            header.set_size(data.len() as u64);
            header.set_cksum();
        }
        rewritten.append(&header, data.as_slice()).unwrap();
    }
    fs::write(path, rewritten.into_inner().unwrap().finish().unwrap()).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Env::respond` and `fake-forge.sh` MUST key an argument list alike, or no canned answer
    /// is found.
    #[test]
    fn the_forge_key_is_what_git_hash_object_prints() {
        let env = Env::new();
        for args in [
            &["api", "repos/o/r/issues?per_page=100"][..],
            &["api", "title with space", "h\u{e9}llo", "", "last"],
            &[""],
            &[],
        ] {
            let text = format!("{}\n", args.join("\n"));
            let key = env.git_stdin(&["hash-object", "--stdin"], &text);
            let body = format!("{args:?}");
            env.respond(args, &body);
            let stored = fs::read_to_string(env.path("forge").join(format!("{key}.json")));
            assert_eq!(stored.ok(), Some(body), "{args:?}");
        }
    }
}
