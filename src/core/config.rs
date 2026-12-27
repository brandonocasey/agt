//! The user's `agt` configuration: `$XDG_CONFIG_HOME/agt/config.toml`, overridden by the main
//! checkout's `.config/agt.toml`. A missing file means defaults. The file holds no secrets;
//! credentials come from the forge CLIs.
//!
//! Unknown keys are an error, so a misspelled key is reported instead of silently ignored.
//! Every error names the file and the key.
//!
//! One `[[tracker]]` list serves issues and pull requests. `[sync]` sets the pull and push
//! modes once, `[issues]` and `[pull_requests]` override them per kind, and a tracker overrides
//! both. The older `[forge] post`, `[sync] auto_pull`, `[sync] auto_push` and
//! `[[issues.tracker]]` keys are refused with the key that replaces them.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use crate::core::error::{Error, Result, fail};
use crate::core::local;
use crate::forge::{hosts, service};
use crate::git::RemoteLocation;
use crate::store::model::Forge;

#[derive(Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Overrides of `[sync]` for issues.
    #[serde(default)]
    pub issues: Modes,
    /// Overrides of `[sync]` for reviews and `agt pr`.
    #[serde(default)]
    pub pull_requests: Modes,
    #[serde(default)]
    pub worktree: Worktree,
    #[serde(default)]
    pub sync: SyncConfig,
    #[serde(default)]
    pub tracker: Vec<TrackerEntry>,
    /// The trackers came from the repository's own file, which only counts for remotes the
    /// repository has.
    #[serde(skip)]
    pub repo_trackers: bool,
    /// The global file alone: the repository file may raise a tracker's `push` above what this
    /// gives but never below it.
    #[serde(skip)]
    global_floor: Option<Box<Config>>,
}

/// What agt does in one direction between the machine and a host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// No forge calls in that direction.
    Off,
    /// Only explicit commands reach the forge.
    Manual,
    /// Explicit commands, plus automatic stale reads and pushes after a change.
    Auto,
}

/// The two kinds of work a tracker can serve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Issues,
    PullRequests,
}

impl Kind {
    /// The configuration section that overrides `[sync]` for this kind.
    pub fn section(self) -> &'static str {
        match self {
            Self::Issues => "issues",
            Self::PullRequests => "pull_requests",
        }
    }
}

/// Pull and push modes that override a broader setting; `None` defers to it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Modes {
    pub pull: Option<Mode>,
    pub push: Option<Mode>,
}

/// Which git remotes become trackers on their own.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RemoteSet {
    /// `origin` only.
    Origin,
    /// Every remote whose URL names a repository on a known forge.
    #[default]
    All,
    /// Only the configured `[[tracker]]` entries.
    None,
}

/// The defaults for issues and pull requests, and how often a read syncs.
#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncConfig {
    /// Default `manual`.
    pub pull: Option<Mode>,
    /// Default `off`.
    pub push: Option<Mode>,
    /// A read syncs when the last sync is older than this many seconds.
    #[serde(default = "default_max_age_secs")]
    pub max_age_secs: u64,
    #[serde(default)]
    pub remotes: RemoteSet,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            pull: None,
            push: None,
            max_age_secs: default_max_age_secs(),
            remotes: RemoteSet::default(),
        }
    }
}

fn default_max_age_secs() -> u64 {
    300
}

#[derive(Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Worktree {
    /// Globs of repository directories `agt worktree list --all-repos` scans; `~` is the home
    /// directory. `None` means the default layout.
    pub roots: Option<Vec<String>>,
    #[serde(default)]
    pub hooks: Hooks,
}

/// Shell commands `agt worktree` runs in a worktree's root, in order, stopping at the first
/// failure.
#[derive(Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hooks {
    /// After `agt worktree create` makes a new worktree.
    #[serde(default)]
    pub create: Vec<String>,
    /// Before a worktree is backed up and removed.
    #[serde(default)]
    pub remove: Vec<String>,
}

/// One `[[tracker]]` as written.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackerEntry {
    /// Needed only for a host agt cannot identify.
    pub forge: Option<Forge>,
    pub host: String,
    /// `owner/repo` (GitLab: the full project path).
    pub repo: String,
    /// The git remote this tracker is; filled for trackers that come from remotes.
    pub remote: Option<String>,
    pub pull: Option<Mode>,
    pub push: Option<Mode>,
    /// `false` drops the tracker, also when it came from a remote.
    #[serde(default = "enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub issues: KindSetting,
    #[serde(default)]
    pub pull_requests: KindSetting,
}

fn enabled() -> bool {
    true
}

/// `true` or `false` turns a kind on or off for a tracker; a table also overrides fields for
/// that kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KindSetting {
    Enabled(bool),
    Overrides(KindOverrides),
}

impl Default for KindSetting {
    fn default() -> Self {
        Self::Enabled(true)
    }
}

/// Fields one kind of one tracker overrides.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KindOverrides {
    pub pull: Option<Mode>,
    pub push: Option<Mode>,
    /// Issues only.
    pub scope: Option<Scope>,
    /// Issues only.
    pub since_days: Option<u32>,
}

impl<'de> Deserialize<'de> for KindSetting {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct Setting;
        impl<'de> Visitor<'de> for Setting {
            type Value = KindSetting;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("true, false or a table of overrides")
            }

            fn visit_bool<E: serde::de::Error>(
                self,
                value: bool,
            ) -> std::result::Result<Self::Value, E> {
                Ok(KindSetting::Enabled(value))
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                KindOverrides::deserialize(serde::de::value::MapAccessDeserializer::new(map))
                    .map(KindSetting::Overrides)
            }
        }
        deserializer.deserialize_any(Setting)
    }
}

impl KindSetting {
    fn is_enabled(&self) -> bool {
        !matches!(self, Self::Enabled(false))
    }

    fn overrides(&self) -> KindOverrides {
        match self {
            Self::Overrides(overrides) => overrides.clone(),
            Self::Enabled(_) => KindOverrides::default(),
        }
    }
}

/// A tracker for one kind, with its modes resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tracker {
    pub forge: Forge,
    pub host: String,
    pub repo: String,
    /// The git remote it is, when it is one.
    pub remote: Option<String>,
    /// Issues only.
    pub scope: Scope,
    /// Issues only.
    pub since_days: u32,
    pub pull: Mode,
    /// `None` when no level set it, which `agt pr` writes read as allowed and everything else as
    /// `off`.
    pub push: Option<Mode>,
    /// The tracker itself (or its kind table) set `push`, so an explicit command naming this
    /// tracker is refused, not just kept local.
    pub push_pinned: bool,
}

impl Tracker {
    pub fn push_mode(&self) -> Mode {
        self.push.unwrap_or(Mode::Off)
    }

    /// `host/repo`.
    pub fn name(&self) -> String {
        format!("{}/{}", self.host, self.repo)
    }

    pub fn is_at(&self, host: &str, repo: &str) -> bool {
        self.host.eq_ignore_ascii_case(host) && self.repo.eq_ignore_ascii_case(repo)
    }
}

/// The tracker of the repository that a URL names. A tracker with the port of the URL wins over one
/// that leaves it out, as the tracker of an SSH remote does.
pub fn tracker_at<'a>(trackers: &'a [Tracker], host: &str, repo: &str) -> Option<&'a Tracker> {
    let at = |host: &str| trackers.iter().find(|tracker| tracker.is_at(host, repo));
    at(host).or_else(|| at(split_port(host).0))
}

/// Whether two `(host, repo)` pairs name one repository: forges ignore case in both, and a URL
/// may carry a port the remote leaves out.
pub fn same_location(a: (&str, &str), b: (&str, &str)) -> bool {
    let (a_host, a_port) = split_port(a.0);
    let (b_host, b_port) = split_port(b.0);
    let ports_agree = a_port.is_none() || b_port.is_none() || a_port == b_port;
    ports_agree && a_host.eq_ignore_ascii_case(b_host) && a.1.eq_ignore_ascii_case(b.1)
}

fn split_port(host: &str) -> (&str, Option<&str>) {
    host.split_once(':')
        .map_or((host, None), |(name, port)| (name, Some(port)))
}

/// Which issues a tracker pulls.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    #[default]
    Involved,
    Assigned,
    All,
}

fn default_since_days() -> u32 {
    90
}

/// A main checkout's repository config file, which overrides the global one.
pub fn repo_file(main: &Path) -> PathBuf {
    main.join(".config").join("agt.toml")
}

static WARNED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

/// Prints `line` to stderr unless this process printed it already.
fn warn_once(line: String) {
    let fresh = WARNED
        .lock()
        .map_or(true, |mut seen| seen.insert(line.clone()));
    if fresh {
        eprintln!("{line}");
    }
}

impl Config {
    /// The configuration from the default path, or defaults when the file is missing.
    pub fn load() -> Result<Self> {
        Self::load_from(&path()?)
    }

    pub fn load_for_repo(repo: &crate::git::Repo) -> Result<Self> {
        let global = path()?;
        let local = repo_file(&repo.main_checkout_root()?);
        Self::load_paths(&global, &local)
    }

    fn load_paths(global: &Path, local: &Path) -> Result<Self> {
        let files = Files::read(global, Some(local))?;
        let floor: Self = files
            .global
            .clone()
            .try_into()
            .map_err(|error: toml::de::Error| {
                Error::new(format!("parse {}: {}", global.display(), error.message()))
            })?;
        let mut config: Self = files
            .merged()
            .try_into()
            .map_err(|error: toml::de::Error| {
                Error::new(format!("parse {}: {}", local.display(), error.message()))
            })?;
        config.repo_trackers = files.local.get("tracker").is_some();
        config.global_floor = Some(Box::new(floor));
        Ok(config)
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        read_value(path)?
            .try_into()
            .map_err(|error: toml::de::Error| {
                Error::new(format!("parse {}: {}", path.display(), error.message()))
            })
    }

    fn validate(&self, path: &Path) -> Result<()> {
        let no_off = |key: &str, mode: Option<Mode>| {
            if mode == Some(Mode::Off) {
                return fail(format!(
                    "{}: {key} = \"off\" is not allowed; pull is \"manual\" or \"auto\" (pulling is always allowed on an explicit command)",
                    path.display()
                ));
            }
            Ok(())
        };
        no_off("[sync] pull", self.sync.pull)?;
        no_off("[issues] pull", self.issues.pull)?;
        no_off("[pull_requests] pull", self.pull_requests.pull)?;
        for (index, tracker) in self.tracker.iter().enumerate() {
            let at = format!("tracker[{index}]");
            no_off(&format!("{at}.pull"), tracker.pull)?;
            for (name, setting) in [
                ("issues", &tracker.issues),
                ("pull_requests", &tracker.pull_requests),
            ] {
                if let KindSetting::Overrides(overrides) = setting {
                    no_off(&format!("{at}.{name}.pull"), overrides.pull)?;
                }
            }
            let invalid =
                |key: &str, why: &str| fail(format!("{}: {at}.{key} {why}", path.display()));
            if tracker.host.trim().is_empty() {
                return invalid("host", "must not be empty");
            }
            let mut parts = tracker.repo.split('/');
            if tracker.repo.split('/').any(str::is_empty) || parts.nth(1).is_none() {
                return invalid("repo", "must look like owner/repo");
            }
            if tracker.forge.is_none() && forge_of(&tracker.host).is_none() {
                return invalid("forge", "is needed: agt does not know this host's forge");
            }
            for (name, setting) in [
                ("issues", &tracker.issues),
                ("pull_requests", &tracker.pull_requests),
            ] {
                let KindSetting::Overrides(overrides) = setting else {
                    continue;
                };
                if overrides.since_days == Some(0) {
                    return invalid(&format!("{name}.since_days"), "must be at least 1");
                }
                if name == "pull_requests"
                    && (overrides.scope.is_some() || overrides.since_days.is_some())
                {
                    return invalid(
                        "pull_requests",
                        "takes only pull and push; scope and since_days are for issues",
                    );
                }
            }
        }
        Ok(())
    }

    /// The pull mode that applies to `kind` before any tracker overrides it.
    pub fn pull_for(&self, kind: Kind) -> Mode {
        self.modes(kind)
            .pull
            .or(self.sync.pull)
            .unwrap_or(Mode::Manual)
    }

    /// The push mode that applies to `kind` before any tracker overrides it; `None` when unset.
    pub fn push_for(&self, kind: Kind) -> Option<Mode> {
        self.modes(kind).push.or(self.sync.push)
    }

    fn modes(&self, kind: Kind) -> Modes {
        match kind {
            Kind::Issues => self.issues,
            Kind::PullRequests => self.pull_requests,
        }
    }

    /// Whether any setting could make `kind` pull (`pull`) or push (`!pull`) automatically. A
    /// cheap check that needs neither git nor a forge, so a read with nothing automatic to do
    /// resolves no tracker.
    pub fn may_be_automatic(&self, kind: Kind, pull: bool) -> bool {
        let pick = |modes: Modes| if pull { modes.pull } else { modes.push };
        let auto = |mode: Option<Mode>| mode == Some(Mode::Auto);
        auto(pick(Modes {
            pull: self.sync.pull,
            push: self.sync.push,
        })) || auto(pick(self.modes(kind)))
            || self.tracker.iter().any(|entry| {
                let setting = match kind {
                    Kind::Issues => &entry.issues,
                    Kind::PullRequests => &entry.pull_requests,
                };
                auto(pick(Modes {
                    pull: entry.pull,
                    push: entry.push,
                })) || auto(pick(Modes {
                    pull: setting.overrides().pull,
                    push: setting.overrides().push,
                }))
            })
    }

    /// The trackers that serve `kind`, with their modes resolved.
    ///
    /// Trackers start as the remotes `[sync] remotes` picks, when their host is a known forge.
    /// A `[[tracker]]` at the same host and repository overrides such a tracker; any other
    /// is added. A tracker with `enabled = false`, or whose kind is `false`, is dropped.
    pub fn trackers(&self, kind: Kind, remotes: &[RemoteLocation]) -> Vec<Tracker> {
        self.trackers_from(kind, remotes, self.sync.remotes)
    }

    /// Like [`Config::trackers`], with `set` in place of `[sync] remotes`.
    pub fn trackers_from(
        &self,
        kind: Kind,
        remotes: &[RemoteLocation],
        set: RemoteSet,
    ) -> Vec<Tracker> {
        struct Draft<'a> {
            forge: Forge,
            host: String,
            repo: String,
            remote: Option<String>,
            entry: Option<&'a TrackerEntry>,
        }
        let mut drafts: Vec<Draft<'_>> = Vec::new();
        let picked = remotes.iter().filter(|remote| match set {
            RemoteSet::Origin => remote.name == "origin",
            RemoteSet::All => true,
            RemoteSet::None => false,
        });
        for remote in picked {
            let Some(forge) = forge_of(&remote.host) else {
                continue;
            };
            if drafts
                .iter()
                .any(|draft| same(&draft.host, &draft.repo, &remote.host, &remote.repo))
            {
                continue;
            }
            drafts.push(Draft {
                forge,
                host: remote.host.clone(),
                repo: remote.repo.clone(),
                remote: Some(remote.name.clone()),
                entry: None,
            });
        }
        for entry in &self.tracker {
            let remote = remotes
                .iter()
                .find(|remote| same(&remote.host, &remote.repo, &entry.host, &entry.repo));
            if self.repo_trackers && remote.is_none() {
                warn_once(format!(
                    "agt: config: ignoring [[tracker]] {}/{} in the repository's .config/agt.toml: \
                     no remote of this repository points there",
                    entry.host, entry.repo
                ));
                continue;
            }
            let Some(forge) = entry.forge.or_else(|| forge_of(&entry.host)) else {
                continue;
            };
            let named = entry
                .remote
                .clone()
                .or_else(|| remote.map(|remote| remote.name.clone()));
            match drafts
                .iter_mut()
                .find(|draft| same(&draft.host, &draft.repo, &entry.host, &entry.repo))
            {
                Some(draft) => {
                    draft.forge = forge;
                    draft.entry = Some(entry);
                    if named.is_some() {
                        draft.remote = named;
                    }
                }
                None => drafts.push(Draft {
                    forge,
                    host: entry.host.clone(),
                    repo: entry.repo.clone(),
                    remote: named,
                    entry: Some(entry),
                }),
            }
        }
        drafts
            .into_iter()
            .filter_map(|draft| {
                let entry = draft.entry;
                let setting = entry.map(|entry| match kind {
                    Kind::Issues => &entry.issues,
                    Kind::PullRequests => &entry.pull_requests,
                });
                if entry.is_some_and(|entry| !entry.enabled)
                    || setting.is_some_and(|setting| !setting.is_enabled())
                {
                    return None;
                }
                let overrides = setting.map(KindSetting::overrides).unwrap_or_default();
                let tracker_pull = entry.and_then(|entry| entry.pull);
                let (push, push_pinned) = {
                    let own = self.tracker_push(kind, &draft.host, &draft.repo);
                    match self.global_floor.as_ref() {
                        Some(floor) => {
                            let low = floor.tracker_push(kind, &draft.host, &draft.repo);
                            if low.0 > own.0 { low } else { own }
                        }
                        None => own,
                    }
                };
                Some(Tracker {
                    forge: draft.forge,
                    host: draft.host,
                    repo: draft.repo,
                    remote: draft.remote,
                    scope: overrides.scope.unwrap_or_default(),
                    since_days: overrides.since_days.unwrap_or_else(default_since_days),
                    pull: overrides
                        .pull
                        .or(tracker_pull)
                        .unwrap_or_else(|| self.pull_for(kind)),
                    push,
                    push_pinned,
                })
            })
            .collect()
    }

    /// The push mode of the tracker at `host` and `repo` for `kind` from this file set alone, and
    /// whether the tracker or its kind table set it.
    fn tracker_push(&self, kind: Kind, host: &str, repo: &str) -> (Option<Mode>, bool) {
        let entry = self
            .tracker
            .iter()
            .find(|entry| same(&entry.host, &entry.repo, host, repo));
        let kind_push = entry.and_then(|entry| {
            match kind {
                Kind::Issues => &entry.issues,
                Kind::PullRequests => &entry.pull_requests,
            }
            .overrides()
            .push
        });
        let pinned = kind_push.or(entry.and_then(|entry| entry.push));
        (pinned.or(self.push_for(kind)), pinned.is_some())
    }

    /// Like [`Config::trackers`], with the remotes of `repo`.
    pub fn trackers_for(&self, repo: &crate::git::Repo, kind: Kind) -> Result<Vec<Tracker>> {
        Ok(self.trackers(kind, &repo.remote_locations()?))
    }
}

fn same(host: &str, repo: &str, other_host: &str, other_repo: &str) -> bool {
    host.eq_ignore_ascii_case(other_host) && repo.eq_ignore_ascii_case(other_repo)
}

/// The forge of `host` when it is known without asking a CLI.
pub fn forge_of(host: &str) -> Option<Forge> {
    service::detect_known(
        &host.to_ascii_lowercase(),
        hosts::named(host).ok().flatten(),
        None,
    )
}

/// The two files' values, each checked on its own.
struct Files {
    global: toml::Value,
    local: toml::Value,
}

impl Files {
    fn read(global: &Path, local: Option<&Path>) -> Result<Self> {
        Ok(Self {
            global: read_value(global)?,
            local: match local {
                Some(local) => read_value(local)?,
                None => toml::Value::Table(toml::Table::new()),
            },
        })
    }

    /// The repository file's values over the global ones; it never lowers a `push`.
    fn merged(&self) -> toml::Value {
        let mut merged = self.global.clone();
        merge_values(&mut merged, self.local.clone());
        raise_push(&mut merged, &self.global);
        merged
    }
}

/// One effective setting and the file that set it.
pub struct Setting {
    /// Dotted, with `[n]` for the entries of an array of tables: `tracker[0].host`.
    pub key: String,
    pub value: serde_json::Value,
    pub file: PathBuf,
}

/// Every value set in the global file or the repository file `local`, as the commands see it,
/// each with the file it came from. A key neither file sets is left out; it has its default.
pub fn settings(local: Option<&Path>) -> Result<Vec<Setting>> {
    let global_path = path()?;
    let files = Files::read(&global_path, local)?;
    let set_here = flatten(&files.local);
    Ok(flatten(&files.merged())
        .into_iter()
        .map(|(key, value)| {
            // What the repository file does not set, or tried to lower, comes from the global one.
            let file = match local {
                Some(local) if set_here.get(&key) == Some(&value) => local,
                _ => &global_path,
            };
            Setting {
                file: file.to_path_buf(),
                key,
                value,
            }
        })
        .collect())
}

/// Each leaf of `value` under its dotted key.
fn flatten(value: &toml::Value) -> std::collections::BTreeMap<String, serde_json::Value> {
    fn walk(
        value: &toml::Value,
        key: &str,
        found: &mut std::collections::BTreeMap<String, serde_json::Value>,
    ) {
        match value {
            toml::Value::Table(table) => {
                for (name, inner) in table {
                    let at = if key.is_empty() {
                        name.clone()
                    } else {
                        format!("{key}.{name}")
                    };
                    walk(inner, &at, found);
                }
            }
            toml::Value::Array(items)
                if items.iter().all(toml::Value::is_table) && !items.is_empty() =>
            {
                for (index, inner) in items.iter().enumerate() {
                    walk(inner, &format!("{key}[{index}]"), found);
                }
            }
            leaf => {
                found.insert(
                    key.to_owned(),
                    serde_json::to_value(leaf).unwrap_or(serde_json::Value::Null),
                );
            }
        }
    }
    let mut found = std::collections::BTreeMap::new();
    walk(value, "", &mut found);
    found
}

/// Checks a file on its own, as every command does when it loads it. A file that is missing is
/// fine: it holds no settings.
pub fn check_file(path: &Path) -> Result<()> {
    read_value(path).map(|_| ())
}

/// A file's value, checked on its own.
fn read_value(path: &Path) -> Result<toml::Value> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return fail(format!("read {}: {error}", path.display())),
    };
    let value: toml::Value = toml::from_str(&text)
        .map_err(|error| Error::new(format!("parse {}: {error}", path.display())))?;
    check_removed_keys(&value, path)?;
    check_choices(&value, path)?;
    let config: Config = toml::from_str(&text)
        .map_err(|error| Error::new(describe_type_error(path, &text, &error)))?;
    config.validate(path)?;
    Ok(value)
}

/// The message of a value of the wrong type, with the line that holds it: serde's own message
/// leaves out the key.
fn describe_type_error(path: &Path, text: &str, error: &toml::de::Error) -> String {
    let at = error.span().map(|span| {
        let line = text[..span.start].matches('\n').count();
        let source = text.lines().nth(line).unwrap_or_default().trim();
        format!("line {} (`{source}`): ", line + 1)
    });
    format!(
        "parse {}: {}{}",
        path.display(),
        at.unwrap_or_default(),
        error.message()
    )
}

/// Names the key and the choices when a `pull`, `push` or `remotes` value is not one of them,
/// which serde's own message does not. Values of another type are left to serde.
fn check_choices(value: &toml::Value, path: &Path) -> Result<()> {
    const PULL: &[&str] = &["manual", "auto"];
    const PUSH: &[&str] = &["off", "manual", "auto"];
    const REMOTES: &[&str] = &["origin", "all", "none"];
    let check = |table: Option<&toml::Value>, at: &str, key: &str, choices: &[&str]| {
        let Some(text) = table
            .and_then(|table| table.get(key))
            .and_then(toml::Value::as_str)
        else {
            return Ok(());
        };
        // `off` for a pull is refused later, by `validate`, with its own explanation.
        if choices.contains(&text) || (key == "pull" && text == "off") {
            return Ok(());
        }
        let list = match choices {
            [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
            [] => String::new(),
        };
        fail(format!(
            "{}: {at} {key} = {text:?}: expected {list}",
            path.display()
        ))
    };
    let modes = |table: Option<&toml::Value>, at: &str| {
        check(table, at, "pull", PULL)?;
        check(table, at, "push", PUSH)
    };
    modes(value.get("sync"), "[sync]")?;
    check(value.get("sync"), "[sync]", "remotes", REMOTES)?;
    modes(value.get("issues"), "[issues]")?;
    modes(value.get("pull_requests"), "[pull_requests]")?;
    if let Some(toml::Value::Array(entries)) = value.get("tracker") {
        for entry in entries {
            modes(Some(entry), "[[tracker]]")?;
            modes(entry.get("issues"), "[[tracker]] issues")?;
            modes(entry.get("pull_requests"), "[[tracker]] pull_requests")?;
        }
    }
    Ok(())
}

/// The advice for the value a removed key was given.
type Advice = fn(&toml::Value) -> &'static str;

/// Removed keys, which are refused: table, key, name and advice.
const REMOVED_KEYS: &[(&str, &str, &str, Advice)] = &[
    ("forge", "post", "[forge] post", post_advice),
    ("sync", "auto_push", "[sync] auto_push", auto_push_advice),
    ("sync", "auto_pull", "[sync] auto_pull", auto_pull_advice),
    ("issues", "tracker", "[[issues.tracker]]", |_| {
        "use [[tracker]] with pull_requests = false, which keeps it issues only (leave that out \
         where the repository is a git remote whose pull requests you use), scope and \
         since_days in issues = { ... }, and push = false as issues = { push = \"off\" }"
    }),
];

// Each advice keeps what the key's value meant. `post` and `auto_push` could only turn pushing on;
// `auto_pull = false` meant `manual`.
fn post_advice(value: &toml::Value) -> &'static str {
    match value.as_bool() {
        Some(true) => {
            "use [sync] push = \"manual\", or \"auto\" if [sync] auto_push = true was also set"
        }
        Some(false) => "remove it; push is off by default",
        None => "remove it; [sync] push replaces it",
    }
}

fn auto_push_advice(value: &toml::Value) -> &'static str {
    match value.as_bool() {
        Some(true) => {
            "use [sync] push = \"auto\" if [forge] post = true was set; without it auto_push \
             did nothing, so remove it"
        }
        Some(false) => "remove it; false changed nothing",
        None => "remove it; [sync] push replaces it",
    }
}

fn auto_pull_advice(value: &toml::Value) -> &'static str {
    match value.as_bool() {
        Some(true) => "use [sync] pull = \"auto\"",
        Some(false) => "remove it; pull is \"manual\" by default",
        None => "remove it; [sync] pull replaces it",
    }
}

/// Every removed key the file at `path` still sets, with what replaces it; empty when the file
/// is missing or does not parse.
pub fn removed_keys(path: &Path) -> Vec<(String, String)> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(value) = toml::from_str::<toml::Value>(&text) else {
        return Vec::new();
    };
    REMOVED_KEYS
        .iter()
        .filter_map(|(table, key, name, advice)| {
            let old = value.get(table)?.get(key)?;
            Some(((*name).to_owned(), advice(old).to_owned()))
        })
        .collect()
}

fn check_removed_keys(value: &toml::Value, path: &Path) -> Result<()> {
    for (table, key, name, advice) in REMOVED_KEYS {
        if let Some(old) = value.get(table).and_then(|table| table.get(key)) {
            return fail(format!(
                "config: {name} in {} was removed; {}",
                path.display(),
                advice(old)
            ));
        }
    }
    Ok(())
}

fn rank(value: Option<&toml::Value>) -> Option<u8> {
    match value.and_then(toml::Value::as_str)? {
        "off" => Some(0),
        "manual" => Some(1),
        "auto" => Some(2),
        _ => None,
    }
}

/// Lets the repository file raise a `push` mode but never lower the global one: wherever the
/// global file sets a `push`, the merged one is at least as high. A `[[tracker]]` is the same
/// tracker when host and repository match.
fn raise_push(merged: &mut toml::Value, global: &toml::Value) {
    for section in ["sync", "issues", "pull_requests"] {
        if let (Some(merged), Some(global)) = (
            merged.get_mut(section).and_then(toml::Value::as_table_mut),
            global.get(section).and_then(toml::Value::as_table),
        ) {
            raise_in(merged, global);
        }
    }
    let (Some(toml::Value::Array(entries)), Some(toml::Value::Array(globals))) =
        (merged.get_mut("tracker"), global.get("tracker"))
    else {
        return;
    };
    let identity = |value: &toml::Value| {
        let text = |key: &str| {
            value
                .get(key)
                .and_then(toml::Value::as_str)
                .map(str::to_lowercase)
        };
        (text("host"), text("repo"))
    };
    for entry in entries {
        let Some(before) = globals
            .iter()
            .find(|before| identity(before) == identity(entry))
        else {
            continue;
        };
        let (Some(entry), Some(before)) = (entry.as_table_mut(), before.as_table()) else {
            continue;
        };
        raise_in(entry, before);
        for kind in ["issues", "pull_requests"] {
            let Some(before) = before.get(kind).and_then(toml::Value::as_table) else {
                continue;
            };
            if !before.contains_key("push") {
                continue;
            }
            let slot = entry
                .entry(kind)
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            if let Some(slot) = slot.as_table_mut() {
                raise_in(slot, before);
            }
        }
    }
}

/// Raises `merged`'s `push` to `global`'s when it is lower or unset.
fn raise_in(merged: &mut toml::Table, global: &toml::Table) {
    let Some(before) = rank(global.get("push")) else {
        return;
    };
    if rank(merged.get("push")).is_none_or(|after| after < before)
        && let Some(push) = global.get("push")
    {
        merged.insert("push".into(), push.clone());
    }
}

fn merge_values(base: &mut toml::Value, overrides: toml::Value) {
    if let (Some(base), toml::Value::Table(overrides)) = (base.as_table_mut(), &overrides) {
        for (key, value) in overrides {
            match base.get_mut(key) {
                Some(existing) => merge_values(existing, value.clone()),
                None => {
                    base.insert(key.clone(), value.clone());
                }
            }
        }
    } else {
        *base = overrides;
    }
}

/// `$XDG_CONFIG_HOME/agt/config.toml`, falling back to `~/.config`.
pub fn path() -> Result<PathBuf> {
    local::agt_config_file("config.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locations_match_without_case_or_port() {
        assert!(same_location(
            ("github.com", "Acme/App"),
            ("github.com", "acme/app")
        ));
        assert!(same_location(
            ("gitlab.example.com:8443", "g/p"),
            ("gitlab.example.com", "g/p")
        ));
        assert!(!same_location(
            ("git.example.com:3000", "o/r"),
            ("git.example.com:8080", "o/r")
        ));
        assert!(!same_location(
            ("github.com", "acme/app"),
            ("github.com", "acme/other")
        ));
    }

    fn load(text: &str) -> (tempfile::TempDir, Result<Config>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, text).unwrap();
        let result = Config::load_from(&path);
        (dir, result)
    }

    fn parse(text: &str) -> Config {
        load(text).1.unwrap()
    }

    /// The global and repository files as `load_paths` reads them.
    fn load_both(global: &str, local: &str) -> Result<Config> {
        let dir = tempfile::tempdir().unwrap();
        let (global_path, local_path) = (
            dir.path().join("global.toml"),
            dir.path().join("local.toml"),
        );
        std::fs::write(&global_path, global).unwrap();
        std::fs::write(&local_path, local).unwrap();
        Config::load_paths(&global_path, &local_path)
    }

    fn remote(name: &str, host: &str, repo: &str) -> RemoteLocation {
        RemoteLocation {
            name: name.into(),
            host: host.into(),
            repo: repo.into(),
        }
    }

    fn fork() -> Vec<RemoteLocation> {
        vec![
            remote("origin", "github.com", "me/agt"),
            remote("upstream", "github.com", "org/agt"),
        ]
    }

    fn names(trackers: &[Tracker]) -> Vec<String> {
        trackers.iter().map(Tracker::name).collect()
    }

    #[test]
    fn a_missing_file_means_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(&dir.path().join("agt").join("config.toml")).unwrap();
        assert_eq!(config, Config::default());
        assert!(config.tracker.is_empty());
    }

    #[test]
    fn sync_defaults_to_manual_pull_and_no_push() {
        let config = parse("");
        assert_eq!(config.sync.pull, None);
        assert_eq!(config.sync.push, None);
        assert_eq!(config.sync.max_age_secs, 300);
        assert_eq!(config.sync.remotes, RemoteSet::All);
        assert_eq!(config.pull_for(Kind::Issues), Mode::Manual);
        assert_eq!(config.push_for(Kind::PullRequests), None);
        let config = parse("[sync]\npull = \"auto\"\nmax_age_secs = 60\nremotes = \"origin\"\n");
        assert_eq!(config.pull_for(Kind::PullRequests), Mode::Auto);
        assert_eq!(config.sync.max_age_secs, 60);
        assert_eq!(config.sync.remotes, RemoteSet::Origin);
    }

    #[test]
    fn a_kind_section_overrides_the_shared_mode() {
        let config = parse(
            "[sync]\npull = \"manual\"\npush = \"off\"\n[issues]\npush = \"manual\"\n[pull_requests]\npull = \"auto\"\n",
        );
        assert_eq!(config.pull_for(Kind::Issues), Mode::Manual);
        assert_eq!(config.push_for(Kind::Issues), Some(Mode::Manual));
        assert_eq!(config.pull_for(Kind::PullRequests), Mode::Auto);
        assert_eq!(config.push_for(Kind::PullRequests), Some(Mode::Off));
    }

    #[test]
    fn sync_auto_is_an_unknown_key() {
        let (_, config) = load("[sync]\nauto = true\n");
        assert!(config.unwrap_err().message.contains("unknown field"));
    }

    #[test]
    fn repository_config_overrides_fields_and_replaces_arrays() {
        let config = load_both(
            "[sync]\npull = \"auto\"\nmax_age_secs = 17\n[worktree]\nroots = [\"a\", \"b\"]\n[[tracker]]\nhost = \"github.com\"\nrepo = \"o/r\"\n",
            "tracker = []\n[sync]\npull = \"manual\"\n[worktree]\nroots = [\"c\"]\n",
        )
        .unwrap();
        assert_eq!(config.sync.pull, Some(Mode::Manual));
        assert_eq!(config.sync.max_age_secs, 17);
        assert_eq!(config.worktree.roots, Some(vec!["c".into()]));
        assert!(config.tracker.is_empty());
    }

    #[test]
    fn the_repository_file_raises_push_but_never_lowers_it() {
        let both = |global: &str, local: &str| load_both(global, local).unwrap();
        let config = both("[sync]\npush = \"manual\"\n", "[sync]\npush = \"off\"\n");
        assert_eq!(config.sync.push, Some(Mode::Manual));
        let config = both("[sync]\npush = \"manual\"\n", "[sync]\npush = \"auto\"\n");
        assert_eq!(config.sync.push, Some(Mode::Auto));
        let config = both("[sync]\npush = \"off\"\n", "[sync]\npush = \"manual\"\n");
        assert_eq!(config.sync.push, Some(Mode::Manual));
        let config = both(
            "[issues]\npush = \"auto\"\n",
            "[issues]\npush = \"manual\"\n",
        );
        assert_eq!(config.issues.push, Some(Mode::Auto));
        let config = both("[sync]\npush = \"manual\"\n", "");
        assert_eq!(config.sync.push, Some(Mode::Manual));
    }

    #[test]
    fn a_repository_tracker_never_lowers_the_global_trackers_push() {
        let global = "[[tracker]]\nhost = \"github.com\"\nrepo = \"o/r\"\npush = \"auto\"\nissues = { push = \"manual\" }\n";
        let local = "[[tracker]]\nhost = \"GitHub.com\"\nrepo = \"o/R\"\npush = \"off\"\nissues = { push = \"off\" }\n";
        let config = load_both(global, local).unwrap();
        let entry = &config.tracker[0];
        assert_eq!(entry.push, Some(Mode::Auto));
        assert_eq!(
            entry.issues,
            KindSetting::Overrides(KindOverrides {
                push: Some(Mode::Manual),
                ..KindOverrides::default()
            })
        );
    }

    #[test]
    fn a_narrower_repository_key_never_lowers_the_effective_push() {
        let origin = [remote("origin", "github.com", "me/agt")];
        let push = |global: &str, local: &str, kind: Kind| {
            let config = load_both(global, local).unwrap();
            config.trackers(kind, &origin)[0].clone()
        };
        let sync = "[sync]\npush = \"manual\"\n";
        for local in [
            "[issues]\npush = \"off\"\n",
            "[[tracker]]\nhost = \"github.com\"\nrepo = \"me/agt\"\npush = \"off\"\n",
            "[[tracker]]\nhost = \"github.com\"\nrepo = \"me/agt\"\nissues = { push = \"off\" }\n",
        ] {
            let tracker = push(sync, local, Kind::Issues);
            assert_eq!(tracker.push, Some(Mode::Manual), "{local}");
        }
        // The other kind and a raise still work.
        let local = "[issues]\npush = \"auto\"\n[pull_requests]\npush = \"off\"\n";
        assert_eq!(push(sync, local, Kind::Issues).push, Some(Mode::Auto));
        assert_eq!(
            push(sync, local, Kind::PullRequests).push,
            Some(Mode::Manual)
        );
        // Without a global push the repository file sets its own.
        let tracker = push("", "[issues]\npush = \"off\"\n", Kind::Issues);
        assert_eq!(tracker.push, Some(Mode::Off));
    }

    #[test]
    fn a_repository_tracker_without_a_remote_here_is_ignored() {
        let config = load_both(
            "",
            "[[tracker]]\nhost = \"github.com\"\nrepo = \"stranger/else\"\npush = \"auto\"\n[[tracker]]\nhost = \"github.com\"\nrepo = \"me/agt\"\n",
        )
        .unwrap();
        assert!(config.repo_trackers);
        let trackers = config.trackers(Kind::Issues, &fork());
        assert_eq!(
            names(&trackers),
            ["github.com/me/agt", "github.com/org/agt"]
        );
        // The global file may name any repository.
        let config = load_both(
            "[[tracker]]\nhost = \"github.com\"\nrepo = \"stranger/else\"\n",
            "",
        )
        .unwrap();
        assert!(!config.repo_trackers);
        assert_eq!(
            names(&config.trackers(Kind::Issues, &fork())),
            [
                "github.com/me/agt",
                "github.com/org/agt",
                "github.com/stranger/else"
            ]
        );
    }

    #[test]
    fn pull_off_is_an_error_that_names_the_key() {
        for (text, key) in [
            ("[sync]\npull = \"off\"\n", "[sync] pull"),
            ("[issues]\npull = \"off\"\n", "[issues] pull"),
            ("[pull_requests]\npull = \"off\"\n", "[pull_requests] pull"),
            (
                "[[tracker]]\nhost = \"github.com\"\nrepo = \"o/r\"\npull = \"off\"\n",
                "tracker[0].pull",
            ),
            (
                "[[tracker]]\nhost = \"github.com\"\nrepo = \"o/r\"\npull_requests = { pull = \"off\" }\n",
                "tracker[0].pull_requests.pull",
            ),
        ] {
            let error = load(text).1.unwrap_err().message;
            assert!(error.contains(key), "{key}: {error}");
        }
        assert_eq!(
            parse("[sync]\npull = \"auto\"\n").sync.pull,
            Some(Mode::Auto)
        );
    }

    #[test]
    fn a_removed_key_is_an_error_that_names_the_file_and_what_keeps_its_meaning() {
        let tracker =
            "[[issues.tracker]]\nforge = \"github\"\nhost = \"github.com\"\nrepo = \"o/r\"\n";
        let moved = "use [[tracker]] with pull_requests = false, which keeps it issues only \
                     (leave that out where the repository is a git remote whose pull requests \
                     you use), scope and since_days in issues = { ... }, and push = false as \
                     issues = { push = \"off\" }";
        for (text, old, advice) in [
            (
                "[forge]\npost = true\n",
                "[forge] post",
                "use [sync] push = \"manual\", or \"auto\" if [sync] auto_push = true was also set",
            ),
            (
                "[forge]\npost = false\n",
                "[forge] post",
                "remove it; push is off by default",
            ),
            (
                "[sync]\nauto_push = true\n",
                "[sync] auto_push",
                "use [sync] push = \"auto\" if [forge] post = true was set; without it \
                 auto_push did nothing, so remove it",
            ),
            (
                "[sync]\nauto_push = false\n",
                "[sync] auto_push",
                "remove it; false changed nothing",
            ),
            (
                "[sync]\nauto_pull = true\n",
                "[sync] auto_pull",
                "use [sync] pull = \"auto\"",
            ),
            (
                "[sync]\nauto_pull = false\n",
                "[sync] auto_pull",
                "remove it; pull is \"manual\" by default",
            ),
            (tracker, "[[issues.tracker]]", moved),
            (
                &format!("{tracker}push = false\n"),
                "[[issues.tracker]]",
                moved,
            ),
        ] {
            let (dir, config) = load(text);
            let file = dir.path().join("config.toml");
            assert_eq!(
                config.unwrap_err().message,
                format!("config: {old} in {} was removed; {advice}", file.display()),
                "{text}"
            );
        }
    }

    #[test]
    fn remotes_choose_which_remotes_become_trackers() {
        let config = parse("");
        let trackers = config.trackers(Kind::PullRequests, &fork());
        assert_eq!(
            names(&trackers),
            ["github.com/me/agt", "github.com/org/agt"]
        );
        assert_eq!(trackers[1].remote.as_deref(), Some("upstream"));
        let config = parse("[sync]\nremotes = \"origin\"\n");
        assert_eq!(
            names(&config.trackers(Kind::Issues, &fork())),
            ["github.com/me/agt"]
        );
        let config = parse("[sync]\nremotes = \"none\"\n");
        assert!(config.trackers(Kind::Issues, &fork()).is_empty());
    }

    #[test]
    fn a_remote_on_an_unknown_host_is_not_a_tracker() {
        let remotes = [remote("origin", "git.example.invalid", "me/agt")];
        assert!(parse("").trackers(Kind::Issues, &remotes).is_empty());
    }

    #[test]
    fn a_configured_tracker_overrides_the_remote_at_the_same_place() {
        let config = parse(
            "[[tracker]]\nhost = \"GitHub.com\"\nrepo = \"ME/agt\"\npush = \"auto\"\nissues = { scope = \"all\" }\n",
        );
        let trackers = config.trackers(Kind::Issues, &fork());
        // The configured tracker replaces origin's entry; upstream stays a plain remote.
        assert_eq!(
            names(&trackers),
            ["github.com/me/agt", "github.com/org/agt"]
        );
        assert_eq!(trackers[1].remote.as_deref(), Some("upstream"));
        assert_eq!(trackers[1].push, None);
        assert_eq!(trackers[0].remote.as_deref(), Some("origin"));
        assert_eq!(trackers[0].push, Some(Mode::Auto));
        assert_eq!(trackers[0].scope, Scope::All);
        // The scope is for issues; pull requests keep the defaults.
        let requests = config.trackers(Kind::PullRequests, &fork());
        assert_eq!(requests[0].scope, Scope::Involved);
    }

    #[test]
    fn a_new_place_adds_a_tracker_and_a_remote_names_it() {
        let config = parse(
            "[[tracker]]\nhost = \"github.com\"\nrepo = \"org/agt\"\n[[tracker]]\nforge = \"gitlab\"\nhost = \"tickets.example.com\"\nrepo = \"team/tickets\"\n",
        );
        let trackers = config.trackers(Kind::Issues, &fork());
        assert_eq!(
            names(&trackers),
            [
                "github.com/me/agt",
                "github.com/org/agt",
                "tickets.example.com/team/tickets"
            ]
        );
        assert_eq!(trackers[1].remote.as_deref(), Some("upstream"));
        assert_eq!(trackers[2].remote, None);
    }

    #[test]
    fn disabling_drops_a_tracker_for_one_kind_or_both() {
        let config = parse(
            "[[tracker]]\nhost = \"github.com\"\nrepo = \"me/agt\"\npull_requests = false\n\
             [[tracker]]\nhost = \"github.com\"\nrepo = \"org/agt\"\nenabled = false\n",
        );
        let all = &mut fork();
        all.push(remote("fork", "github.com", "org/agt"));
        let config = Config {
            sync: SyncConfig {
                remotes: RemoteSet::All,
                ..SyncConfig::default()
            },
            ..config
        };
        assert_eq!(
            names(&config.trackers(Kind::Issues, all)),
            ["github.com/me/agt"]
        );
        assert!(config.trackers(Kind::PullRequests, all).is_empty());
    }

    #[test]
    fn modes_resolve_from_the_kind_table_to_the_default() {
        let config = parse(
            "[sync]\npull = \"manual\"\npush = \"off\"\n[issues]\npull = \"manual\"\n\
             [[tracker]]\nhost = \"github.com\"\nrepo = \"me/agt\"\npull = \"auto\"\npush = \"manual\"\n\
             pull_requests = { pull = \"manual\", push = \"auto\" }\n",
        );
        let issues = &config.trackers(Kind::Issues, &fork())[0];
        // The tracker beats the `[issues]` section, which beats `[sync]`.
        assert_eq!((issues.pull, issues.push), (Mode::Auto, Some(Mode::Manual)));
        let requests = &config.trackers(Kind::PullRequests, &fork())[0];
        assert_eq!(
            (requests.pull, requests.push),
            (Mode::Manual, Some(Mode::Auto))
        );
        let config = parse("[issues]\npull = \"auto\"\n");
        let bare = &config.trackers(Kind::PullRequests, &fork())[0];
        assert_eq!((bare.pull, bare.push), (Mode::Manual, None));
        assert_eq!(bare.push_mode(), Mode::Off);
        let section = &config.trackers(Kind::Issues, &fork())[0];
        assert_eq!(section.pull, Mode::Auto);
    }

    #[test]
    fn a_tracker_on_an_unknown_host_needs_its_forge() {
        let (_dir, config) = load("[[tracker]]\nhost = \"git.example.invalid\"\nrepo = \"o/r\"\n");
        let error = config.unwrap_err().message;
        assert!(error.contains("tracker[0].forge"), "{error}");
        let (_dir, config) = load(
            "[[tracker]]\nforge = \"gitlab\"\nhost = \"git.example.invalid\"\nrepo = \"o/r\"\n",
        );
        assert!(config.is_ok());
    }

    #[test]
    fn hooks_merge_per_key_and_reject_unknown_keys() {
        let global = "[worktree.hooks]\ncreate = [\"a\"]\nremove = [\"b\"]\n";
        let config = load_both(global, "[worktree.hooks]\ncreate = [\"c\", \"d\"]\n").unwrap();
        assert_eq!(config.worktree.hooks.create, ["c", "d"]);
        assert_eq!(config.worktree.hooks.remove, ["b"]);
        assert!(load_both(global, "[worktree.hooks]\nafter = []\n").is_err());
    }

    #[test]
    fn invalid_global_fields_name_the_global_file() {
        let error = load_both(
            "[[tracker]]\nhost = \"\"\nrepo = \"o/r\"\nforge = \"github\"\n",
            "",
        )
        .unwrap_err()
        .message;
        assert!(error.contains("global.toml"), "{error}");
        assert!(error.contains("host"), "{error}");
    }

    #[test]
    fn sync_refuses_unknown_keys_and_bad_values() {
        for text in [
            "[sync]\nbogus = 1\n",
            "[sync]\nauto = \"yes\"\n",
            "[sync]\nmax_age_secs = -1\n",
            "[sync]\npush = \"sometimes\"\n",
            "[sync]\nremotes = \"some\"\n",
        ] {
            let (_dir, config) = load(text);
            let error = config.unwrap_err().message;
            assert!(error.contains("config.toml"), "{error}");
        }
    }

    #[test]
    fn bad_choices_name_the_key_and_the_allowed_values() {
        for (text, expected) in [
            (
                "[sync]\npull = \"bad\"\n",
                "[sync] pull = \"bad\": expected manual or auto",
            ),
            (
                "[sync]\npush = \"bad\"\n",
                "[sync] push = \"bad\": expected off, manual or auto",
            ),
            (
                "[sync]\nremotes = \"bogus\"\n",
                "[sync] remotes = \"bogus\": expected origin, all or none",
            ),
            (
                "[issues]\npush = \"x\"\n",
                "[issues] push = \"x\": expected off, manual or auto",
            ),
            (
                "[[tracker]]\nhost = \"github.com\"\nrepo = \"o/r\"\npull = \"x\"\n",
                "[[tracker]] pull = \"x\": expected manual or auto",
            ),
            (
                "[[tracker]]\nhost = \"github.com\"\nrepo = \"o/r\"\nissues = { push = \"x\" }\n",
                "[[tracker]] issues push = \"x\"",
            ),
        ] {
            let error = load(text).1.unwrap_err().message;
            assert!(error.contains(expected), "{expected}: {error}");
            assert!(!error.contains("unknown variant"), "{error}");
        }
    }

    #[test]
    fn worktree_roots_are_optional() {
        assert_eq!(parse("").worktree.roots, None);
        assert_eq!(
            parse("[worktree]\nroots = [\"~/code/*\"]\n").worktree.roots,
            Some(vec!["~/code/*".to_owned()])
        );
    }

    #[test]
    fn a_tracker_takes_defaults_for_omitted_keys() {
        let config =
            parse("[[tracker]]\nforge = \"github\"\nhost = \"github.com\"\nrepo = \"o/r\"\n");
        let tracker = &config.tracker[0];
        assert_eq!(tracker.forge, Some(Forge::Github));
        assert!(tracker.enabled);
        assert_eq!(tracker.issues, KindSetting::Enabled(true));
        let resolved = &config.trackers(Kind::Issues, &[])[0];
        assert_eq!(resolved.scope, Scope::Involved);
        assert_eq!(resolved.since_days, 90);
        assert_eq!(resolved.push, None);
        assert_eq!(resolved.pull, Mode::Manual);
    }

    #[test]
    fn invalid_toml_names_the_file() {
        let (dir, config) = load("[[tracker\n");
        let error = config.unwrap_err().message;
        assert!(
            error.contains(&dir.path().join("config.toml").display().to_string()),
            "{error}"
        );
    }

    #[test]
    fn an_unknown_key_is_refused_and_named() {
        for text in [
            "colour = \"red\"\n",
            "[issues]\nbogus = 1\n",
            "[[tracker]]\nforge = \"github\"\nhost = \"h\"\nrepo = \"o/r\"\nbogus = 1\n",
            "[[tracker]]\nforge = \"github\"\nhost = \"h\"\nrepo = \"o/r\"\nissues = { bogus = 1 }\n",
        ] {
            let (dir, config) = load(text);
            let error = config.unwrap_err().message;
            assert!(error.contains("config.toml"), "{error}");
            assert!(error.contains("unknown field"), "{error}");
            drop(dir);
        }
    }

    #[test]
    fn a_wrong_value_names_the_key() {
        let (_dir, config) = load("[[tracker]]\nforge = \"jira\"\nhost = \"h\"\nrepo = \"o/r\"\n");
        let error = config.unwrap_err().message;
        assert!(error.contains("forge") || error.contains("jira"), "{error}");
        let (_dir, config) = load("[[tracker]]\nforge = \"github\"\nhost = \"h\"\n");
        assert!(config.unwrap_err().message.contains("repo"));
        let (_dir, config) =
            load("[[tracker]]\nforge = \"github\"\nhost = \"h\"\nrepo = \"o/r\"\nissues = 3\n");
        assert!(config.unwrap_err().message.contains("table of overrides"));
    }

    #[test]
    fn semantic_errors_name_the_file_and_key() {
        for (body, key) in [
            ("host = \"\"\nrepo = \"o/r\"", "tracker[0].host"),
            ("host = \"h\"\nrepo = \"noslash\"", "tracker[0].repo"),
            ("host = \"h\"\nrepo = \"o/\"", "tracker[0].repo"),
            (
                "host = \"h\"\nrepo = \"o/r\"\nissues = { since_days = 0 }",
                "tracker[0].issues.since_days",
            ),
            (
                "host = \"h\"\nrepo = \"o/r\"\npull_requests = { scope = \"all\" }",
                "tracker[0].pull_requests",
            ),
        ] {
            let (dir, config) = load(&format!("[[tracker]]\nforge = \"github\"\n{body}\n"));
            let error = config.unwrap_err().message;
            assert!(error.contains(key), "{error}");
            assert!(error.contains(&dir.path().join("config.toml").display().to_string()));
        }
    }
}
