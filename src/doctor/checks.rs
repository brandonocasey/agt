//! The checks behind `agt doctor`. Each returns rows; none writes anything.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::core::config::{self, Config};
use crate::core::harness;
use crate::core::local;
use crate::core::parallel::parallel;
use crate::forge::auto::Offline;
use crate::forge::transport::{Cli, TEA_LOGINS_LIST, parse_tea_logins, tea_login_for};
use crate::forge::{hosts, service};
use crate::git::Repo;
use crate::store::model::Forge;

use super::Row;
use super::fixes::Fix;

/// `git merge-tree --write-tree` arrived in this git version.
const MIN_GIT: [u64; 2] = [2, 38];
/// `tea api -d`, which agt sends every request body through, first shipped in this tea version.
const MIN_TEA: [u64; 2] = [0, 13];
const MISE_PIN: &str = "github:brandonocasey/agt";
const IGNORED: [(&str, &str); 3] = [
    (".worktrees/", ".worktrees/probe"),
    ("/.agt/", ".agt/probe"),
    (harness::SCRATCH_IGNORE, harness::SCRATCH_PROBE),
];

static VERSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\d+(?:\.\d+)+").expect("version pattern is valid"));
static ACCOUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:account|as) (\S+)").expect("account pattern is valid"));

pub fn all() -> Vec<Row> {
    let (repo, unreadable) = match Repo::try_discover() {
        Ok(repo) => (repo, None),
        Err(error) => (None, Some(error)),
    };
    let origin = repo
        .as_ref()
        .and_then(|repo| repo.origin_location().ok().flatten());
    // The groups wait on different subprocesses, so they run at once. Joining in spawn order
    // keeps the rows in report order.
    let (tools, auth, version, ignore, state, repository_rows) = std::thread::scope(|scope| {
        let tools = scope.spawn(tools);
        let auth = scope.spawn(|| forge_auth(origin.as_ref().map(|(host, _)| host.as_str())));
        let version = scope.spawn(agt_version);
        let ignore = scope.spawn(|| git_ignore(repo.as_ref()));
        let state = scope.spawn(|| state_and_config(repo.as_ref()));
        let repository_rows = repo
            .as_ref()
            .map(|repo| scope.spawn(|| repository(repo, origin.as_ref())));
        (
            join(tools),
            join(auth),
            join(version),
            join(ignore),
            join(state),
            repository_rows.map(join),
        )
    });
    let mut rows = tools;
    rows.extend(auth);
    rows.push(version);
    rows.push(ignore);
    rows.extend(state);
    rows.extend(super::completion::row());
    if let Some(error) = unreadable {
        rows.push(Row::warn(
            "repository",
            format!("git cannot read this repository: {error}"),
            "fix what git's message names, then run agt doctor again",
        ));
    }
    rows.extend(repository_rows.into_iter().flatten());
    rows
}

fn join<T>(handle: std::thread::ScopedJoinHandle<'_, T>) -> T {
    handle
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

fn numbers(text: &str) -> Option<Vec<u64>> {
    VERSION
        .find(text)?
        .as_str()
        .split('.')
        .map(|part| part.parse().ok())
        .collect()
}

/// Whether the version in `text` is `min` or newer.
fn at_least(text: &str, min: [u64; 2]) -> bool {
    numbers(text).is_some_and(|have| have[..] >= min[..])
}

fn git() -> Cli {
    Cli::other("git", "AGT_GIT_BIN")
}

fn mise() -> Cli {
    Cli::other("mise", "AGT_MISE_BIN")
}

fn gh() -> Cli {
    Cli::gh("github.com")
}

fn glab() -> Cli {
    Cli::glab_configured()
}

fn tea() -> Cli {
    Cli::tea()
}

/// The version a tool prints for `--version`; `None` when it is missing or fails.
fn version(cli: &Cli) -> Option<String> {
    let (ok, out, _) = cli.probe(&["--version"])?;
    let found = VERSION.find(&out)?.as_str().to_owned();
    ok.then_some(found)
}

fn tools() -> Vec<Row> {
    let forge_tools = [
        (Forge::Github, gh()),
        (Forge::Gitlab, glab()),
        (Forge::Forgejo, tea()),
    ]
    .map(|(forge, cli)| {
        let kind = service::kind(forge);
        (
            kind.tool,
            cli,
            format!("install {}: {}", kind.tool, kind.install),
        )
    });
    let others: Vec<_> = forge_tools
        .into_iter()
        .chain([(
            "mise",
            mise(),
            "install mise: https://mise.jdx.dev".to_owned(),
        )])
        .collect();
    let git_cli = git();
    let mut clis = vec![&git_cli];
    clis.extend(others.iter().map(|(_, cli, _)| cli));
    let mut found = parallel(&clis, clis.len(), |cli| version(cli)).into_iter();
    let mut rows = Vec::new();
    rows.push(match found.next().flatten() {
        Some(found) if at_least(&found, MIN_GIT) => Row::ok("git", found),
        Some(found) => Row::fail(
            "git",
            format!("{found}, older than 2.38 (needed for `git merge-tree --write-tree`)"),
            "upgrade git to 2.38 or newer",
        ),
        None => Row::fail("git", "not found", "install git 2.38 or newer"),
    });
    for ((name, _, hint), found) in others.into_iter().zip(found) {
        rows.push(match found {
            Some(found)
                if name == service::kind(Forge::Forgejo).tool && !at_least(&found, MIN_TEA) =>
            {
                Row::warn(
                    name,
                    format!("{found}, older than 0.13 (its `tea api` has no `-d`)"),
                    "upgrade tea to 0.13 or newer",
                )
            }
            Some(found) => Row::ok(name, found),
            None => Row::warn(name, "not found", hint),
        });
    }
    rows
}

/// The login of `auth status` output: the account name, the only part of it that is shown.
fn account(out: &str, err: &str) -> Option<String> {
    ACCOUNT
        .captures(&format!("{out}\n{err}"))
        .map(|found| found[1].to_owned())
}

fn forge_cli(forge: Forge, host: Option<&str>) -> Cli {
    match (forge, host) {
        (Forge::Github, Some(host)) => Cli::gh(host),
        (Forge::Github, None) => gh(),
        (Forge::Gitlab, Some(host)) => Cli::glab(host),
        (Forge::Gitlab, None) => glab(),
        (Forge::Forgejo, _) => tea(),
    }
}

/// Logged in to `host` (or to anything, without one) through the forge's CLI: `Ok` with the
/// account, `Err` with why not. A missing CLI is `Err(None)`.
fn login(forge: Forge, host: Option<&str>) -> Result<String, Option<String>> {
    if forge == Forge::Forgejo {
        return tea_login(host);
    }
    let mut args = vec!["auth", "status"];
    args.extend(host.map(|_| "--hostname").into_iter().chain(host));
    let (ok, out, err) = forge_cli(forge, host).probe(&args).ok_or(None)?;
    if ok {
        Ok(account(&out, &err).unwrap_or_else(|| "unknown account".into()))
    } else {
        Err(Some("not logged in".into()))
    }
}

/// Like [`login`] for tea, which has no `auth status`: its login list names the account.
fn tea_login(host: Option<&str>) -> Result<String, Option<String>> {
    let (ok, out, _) = tea().probe(TEA_LOGINS_LIST).ok_or(None)?;
    let logins = if ok {
        parse_tea_logins(&out)
    } else {
        Vec::new()
    };
    let found = match host {
        Some(host) => tea_login_for(&logins, host),
        None => logins.first(),
    };
    match found {
        Some(login) => Ok(login.user.clone().unwrap_or_else(|| login.name.clone())),
        None => Err(Some("not logged in".into())),
    }
}

fn forge_auth(origin_host: Option<&str>) -> Vec<Row> {
    if Offline::current().is_set() {
        return vec![Row::ok("auth", "skipped: offline")];
    }
    let own = origin_host.map(|host| {
        let named = hosts::named(host).ok().flatten();
        (host, service::detect(host, named, None))
    });
    let others: Vec<Forge> = [Forge::Github, Forge::Gitlab, Forge::Forgejo]
        .into_iter()
        .filter(|forge| !own.is_some_and(|(_, own)| own == Some(*forge)))
        .collect();
    // One login probe per row, all at once: they may wait on the network.
    let mut jobs: Vec<(Forge, Option<&str>)> = Vec::new();
    if let Some((host, Some(forge))) = own {
        jobs.push((forge, Some(host)));
    }
    jobs.extend(others.iter().map(|forge| (*forge, None)));
    let mut logins = parallel(&jobs, jobs.len(), |(forge, host)| login(*forge, *host)).into_iter();
    let mut rows = Vec::new();
    if let Some((host, forge)) = own {
        let name = format!("auth {host}");
        // An origin that is not a known forge has no probe. It must not take the next row's login.
        let probed = forge.and_then(|forge| Some((forge, logins.next()?)));
        rows.push(match probed {
            Some((forge, Ok(account))) => {
                Row::ok(&name, format!("{} as {account}", service::kind(forge).tool))
            }
            Some((forge, Err(why))) => Row::fail(
                &name,
                format!(
                    "{}: {}",
                    service::kind(forge).tool,
                    why.unwrap_or("not installed".into())
                ),
                service::kind(forge).login_command(Some(host)),
            ),
            // It may still be GitHub Enterprise or self-hosted GitLab that nobody logged in to.
            None => Row::warn(
                &name,
                format!("no gh, glab or tea login for {host}; forge features unavailable"),
                format!(
                    "{}, {} or {}",
                    service::kind(Forge::Github).login_command(Some(host)),
                    service::kind(Forge::Gitlab).login_command(Some(host)),
                    service::kind(Forge::Forgejo).login_command(Some(host))
                ),
            ),
        });
    }
    for (forge, outcome) in others.into_iter().zip(logins) {
        let name = format!("auth {}", service::kind(forge).tool);
        // A missing CLI is already a warning in the tools rows.
        match outcome {
            Ok(account) => rows.push(Row::ok(&name, format!("logged in as {account}"))),
            Err(Some(why)) => rows.push(Row::warn(
                &name,
                why,
                service::kind(forge).login_command(None),
            )),
            Err(None) => {}
        }
    }
    rows
}

/// The pinned agt version; the error is the detail and the fix hint.
fn pinned() -> Result<Option<String>, (String, String)> {
    let install = |why: &str| {
        (
            why.to_owned(),
            "install mise to track the pinned agt".to_owned(),
        )
    };
    let (ok, out, err) = mise()
        .probe(&["ls", "--current", "--json"])
        .ok_or_else(|| install("mise is not available"))?;
    if !ok {
        // mise puts warnings first: prefer its `ERROR` line, else the last line it printed.
        let lines = || err.lines().map(str::trim).filter(|line| !line.is_empty());
        let first = lines()
            .find(|line| line.contains("ERROR"))
            .or_else(|| lines().next_back());
        let hint = if err.to_lowercase().contains("not trusted") {
            "mise trust"
        } else {
            "fix the mise error above"
        };
        let why = match first {
            Some(line) => format!("`mise ls --current --json` failed: {line}"),
            None => "`mise ls --current --json` failed".to_owned(),
        };
        return Err((why, hint.to_owned()));
    }
    let listing: Value = serde_json::from_str(&out).map_err(|_| {
        (
            "unreadable mise output".to_owned(),
            "fix the mise error above".to_owned(),
        )
    })?;
    Ok(listing.as_object().and_then(|tools| {
        tools
            .iter()
            .find(|(name, _)| name.starts_with(MISE_PIN))
            .and_then(|(_, entries)| entries.get(0)?.get("version")?.as_str())
            .map(str::to_owned)
    }))
}

fn agt_version() -> Row {
    let running = env!("CARGO_PKG_VERSION");
    match pinned() {
        Err((why, hint)) => Row::warn("agt version", format!("{running} running; {why}"), hint),
        Ok(None) => Row::ok("agt version", format!("{running} (not pinned in mise)")),
        Ok(Some(pin)) if numbers(running) < numbers(&pin) => Row::warn(
            "agt version",
            format!("{running} running, {pin} pinned"),
            "mise install",
        ),
        Ok(Some(pin)) => Row::ok("agt version", format!("{running} running, {pin} pinned")),
    }
}

fn excludes_file() -> Option<PathBuf> {
    let configured = git()
        .probe(&["config", "--path", "core.excludesFile"])
        .filter(|(ok, ..)| *ok)
        .map(|(_, out, _)| out.trim().to_owned())
        .filter(|path| !path.is_empty());
    configured
        .map(PathBuf::from)
        .or_else(|| Some(local::config_home().ok()?.join("git").join("ignore")))
}

/// Whether the excludes-file `text` ignores `probe`, with no repository to ask `git check-ignore`.
/// The last matching line wins, so a later `!` line re-includes it.
fn excluded(text: &str, probe: &str) -> bool {
    let parts: Vec<&str> = probe.split('/').collect();
    let mut ignored = false;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (negated, pattern) = line
            .strip_prefix('!')
            .map_or((false, line), |rest| (true, rest));
        let directory_only = pattern.ends_with('/');
        let pattern = pattern.trim_end_matches('/');
        let anchored = pattern.contains('/');
        let pattern = pattern.trim_start_matches('/');
        let names = (1..=parts.len()).any(|depth| {
            // The probe itself is a file; a directory-only line cannot name it.
            if directory_only && depth == parts.len() {
                return false;
            }
            if anchored {
                parts[..depth].join("/") == pattern
            } else {
                parts[depth - 1] == pattern
            }
        });
        if names {
            ignored = !negated;
        }
    }
    ignored
}

fn git_ignore(repo: Option<&Repo>) -> Row {
    let file = excludes_file();
    let text = file
        .as_deref()
        .and_then(|path| fs::read_to_string(path).ok())
        .unwrap_or_default();
    let is_ignored = parallel(&IGNORED, IGNORED.len(), |(_, probe)| match repo {
        Some(repo) => repo
            .succeeds(&["check-ignore", "-q", "--", probe])
            .unwrap_or(false),
        None => excluded(&text, probe),
    });
    let missing: Vec<&str> = IGNORED
        .iter()
        .zip(is_ignored)
        .filter(|(_, ignored)| !ignored)
        .map(|((pattern, _), _)| *pattern)
        .collect();
    if missing.is_empty() {
        return Row::ok(
            "git ignore",
            format!(
                ".worktrees/, /.agt/ and {} are ignored",
                harness::SCRATCH_IGNORE
            ),
        );
    }
    let target = file
        .as_ref()
        .map_or("your global git ignore".into(), |path| {
            path.display().to_string()
        });
    let row = Row::warn(
        "git ignore",
        format!("not ignored: {}", missing.join(", ")),
        format!("printf '{}\\n' >> {target}", missing.join("\\n")),
    );
    match file {
        Some(path) => row.with_action(Fix::AppendLines {
            path,
            lines: missing.iter().map(|line| (*line).to_owned()).collect(),
        }),
        None => row,
    }
}

/// A directory agt writes to: ok when it is writable, or absent with a writable parent that
/// agt creates it in on first use.
fn directory(name: &str, path: &Path) -> Row {
    if path.is_dir() {
        return if local::writable(path) {
            Row::ok(name, path.display().to_string())
        } else {
            Row::fail(
                name,
                format!("{} is not writable", path.display()),
                format!("chmod u+rwx {}", path.display()),
            )
        };
    }
    match path.ancestors().skip(1).find(|parent| parent.is_dir()) {
        Some(parent) if local::writable(parent) => {
            Row::ok(name, format!("{} (created on first use)", path.display()))
        }
        _ => Row::fail(
            name,
            format!("{} is missing and cannot be created", path.display()),
            format!("mkdir -p {}", path.display()),
        ),
    }
}

fn state_and_config(repo: Option<&Repo>) -> Vec<Row> {
    let mut rows = Vec::new();
    if let Ok(agents) = local::agents_state() {
        rows.push(directory("state dir", &agents));
    }
    let Ok(global) = config::path() else {
        rows.push(Row::fail(
            "config",
            "HOME is not set",
            "set HOME or XDG_CONFIG_HOME",
        ));
        return rows;
    };
    if let Some(dir) = global.parent().and_then(Path::parent) {
        rows.push(directory("config dir", dir));
    }
    rows.push(config_row(
        "global config",
        &global,
        Config::load_from(&global),
    ));
    rows.extend(old_keys_row("global config", &global));
    if let Some(repo) = repo
        && let Ok(main) = repo.main_checkout_root()
    {
        let local = config::repo_file(&main);
        if local.is_file() {
            // The file alone: loading it with the global one would repeat the global file's error.
            rows.push(config_row("repo config", &local, Config::load_from(&local)));
            rows.extend(old_keys_row("repo config", &local));
        }
    }
    rows
}

/// Every removed key of the config file at `path`, with what replaces it; the config row above
/// names only the first one the loader meets.
fn old_keys_row(name: &str, path: &Path) -> Option<Row> {
    let found = config::removed_keys(path);
    if found.is_empty() {
        return None;
    }
    Some(Row::warn(
        &format!("old keys in {name}"),
        found
            .iter()
            .map(|(key, _)| key.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        found
            .iter()
            .map(|(key, advice)| format!("{key}: {advice}"))
            .collect::<Vec<_>>()
            .join("; "),
    ))
}

fn config_row(name: &str, path: &Path, loaded: crate::core::error::Result<Config>) -> Row {
    match loaded {
        Ok(_) if path.is_file() => Row::ok(name, format!("{} parses", path.display())),
        Ok(_) => Row::ok(name, format!("{} absent (defaults)", path.display())),
        Err(error) => Row::fail(
            name,
            error.message,
            format!("fix the error in {}", path.display()),
        ),
    }
}

fn repository(repo: &Repo, origin: Option<&(String, String)>) -> Vec<Row> {
    let mut rows = vec![match origin {
        // Host and path only: an origin URL may embed credentials.
        Some((host, path)) => Row::ok("origin", format!("{host}/{path}")),
        None => Row::warn(
            "origin",
            "no origin remote, or one agt cannot read",
            "git remote add origin <url>",
        ),
    }];
    rows.push(match repo.default_branch(None) {
        Ok(branch) => Row::ok(
            "default branch",
            branch.strip_prefix("refs/").unwrap_or(&branch).to_owned(),
        ),
        Err(_) => Row::fail(
            "default branch",
            "cannot find the default branch",
            "git remote set-head origin --auto, or create main",
        ),
    });
    rows
}
