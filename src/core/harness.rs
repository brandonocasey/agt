//! Names agt takes from the user's agent harness setup (Claude Code, Codex and the shared
//! `agents` cache) rather than from agt itself, in one place.

use std::path::{Path, PathBuf};

use super::transcripts::{self, json};

/// Task scratch space, relative to `$HOME` or a checkout; `agt doctor` wants it in the global git ignore.
pub const SCRATCH_DIR: &str = ".cache/agents/scratch";

/// The scratch directory as the anchored global git ignore pattern.
pub const SCRATCH_IGNORE: &str = "/.cache/agents/scratch/";

/// A path in the scratch directory that `git check-ignore` probes.
pub const SCRATCH_PROBE: &str = ".cache/agents/scratch/probe";

/// The scratch directory's name under the `agents` cache directory.
pub const SCRATCH_NAME: &str = "scratch";

/// Where Claude Code's settings put its temporary files, relative to `$HOME`.
pub const CLAUDE_TMP_DIR: &str = ".cache/claude-tmp";

/// Name prefix of Claude Code's per-profile config directories under `$HOME`: `.claude`,
/// `.claude-<name>`.
pub const CLAUDE_DIR_PREFIX: &str = ".claude";

/// The environment variable that relocates Claude Code's config directory.
pub const CLAUDE_CONFIG_ENV: &str = "CLAUDE_CONFIG_DIR";

/// Codex's config directory under `$HOME`.
pub const CODEX_DIR: &str = ".codex";

/// Where Codex keeps its standalone releases, relative to [`CODEX_DIR`].
pub const CODEX_STANDALONE_DIR: &str = "packages/standalone";

/// Path fragment of the skill files an agent reads.
pub const SKILLS_PATH: &str = "/skills/";

/// The user-message starts only a harness writes: Codex's `# AGENTS.md instructions`,
/// `<environment_context>` and `<skills_instructions>`, and the `<system...>` and
/// `<developer...>` tags.
pub const HARNESS_PREFIXES: [&str; 5] = [
    "# AGENTS.md instructions",
    "<environment_context>",
    "<skills_instructions>",
    "<system",
    "<developer",
];

/// Further starts of a user message that a typed prompt can share: any tag (Claude Code's
/// `<command-...>` and `<system-reminder>`) or Claude Code's `Caveat:`. Reports of what a
/// person typed drop these too; the session index keeps them.
pub const TYPED_PREFIXES: [&str; 2] = ["<", "Caveat:"];

/// Path fragment of files under Codex's config directory.
const CODEX_PATH: &str = "/.codex/";

/// An agent harness agt reads transcripts of and finds running.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Harness {
    Claude,
    Codex,
}

impl Harness {
    pub const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    /// The name reports and `agt ps` give the harness.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    /// The name of its process.
    pub const fn command(self) -> &'static str {
        self.id()
    }

    /// The harness a transcript file at `path` belongs to, going by its directory.
    pub fn of_path(path: &str) -> Self {
        if path.contains(CODEX_PATH) {
            Self::Codex
        } else {
            Self::Claude
        }
    }
}

/// Claude Code profile directories: `.claude` and `.claude-<name>` in `home`, links followed,
/// and `$CLAUDE_CONFIG_DIR` when set, sorted by path.
pub fn claude_profiles(home: &Path) -> Vec<PathBuf> {
    let mut profiles: Vec<PathBuf> = std::fs::read_dir(home)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(CLAUDE_DIR_PREFIX)
        })
        .map(|entry| entry.path())
        .chain(
            std::env::var_os(CLAUDE_CONFIG_ENV)
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from),
        )
        .filter(|path| path.is_dir())
        .collect();
    profiles.sort();
    profiles.dedup();
    profiles
}

/// A working directory or config path as Claude Code names its project directory: every
/// character but a letter or digit is `-`.
pub fn project_name(path: &str) -> String {
    path.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// A regex for the transcript project directory names of scratch, probe and `/tmp` sessions:
/// the scratch directory, Claude Code's temporary files, and `/private/tmp` and `/tmp`.
pub fn scratch_project_pattern() -> String {
    format!(
        "{}|{}|^-private-tmp|^-tmp",
        project_name(SCRATCH_DIR),
        project_name(CLAUDE_TMP_DIR)
    )
}

/// Whether `path` is inside a Claude Code profile directory: `.claude` or `.claude-<name>`
/// directly under `home`, or `$CLAUDE_CONFIG_DIR`.
pub fn in_claude_profile(path: &Path, home: &Path) -> bool {
    let under_home = path.strip_prefix(home).is_ok_and(|rest| {
        let mut parts = rest.components();
        parts.next().is_some_and(|first| {
            first
                .as_os_str()
                .to_string_lossy()
                .starts_with(CLAUDE_DIR_PREFIX)
        }) && parts.next().is_some()
    });
    under_home
        || std::env::var_os(CLAUDE_CONFIG_ENV)
            .filter(|dir| !dir.is_empty())
            .is_some_and(|dir| path.starts_with(dir))
}

/// What names the agent that runs agt: its model, effort, harness, harness version and session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub harness: Option<String>,
    pub harness_version: Option<String>,
    pub session: Option<String>,
}

impl Identity {
    /// This identity with the gaps filled from `other`.
    pub fn or(self, other: Identity) -> Identity {
        Identity {
            model: self.model.or(other.model),
            effort: self.effort.or(other.effort),
            harness: self.harness.or(other.harness),
            harness_version: self.harness_version.or(other.harness_version),
            session: self.session.or(other.session),
        }
    }
}

fn set(var: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    var(name).filter(|value| !value.trim().is_empty())
}

/// The identity `AGT_MODEL`, `AGT_EFFORT`, `AGT_HARNESS`, `AGT_HARNESS_VERSION` and
/// `AGT_SESSION` give.
pub fn env_identity(var: &dyn Fn(&str) -> Option<String>) -> Identity {
    Identity {
        model: set(var, "AGT_MODEL"),
        effort: set(var, "AGT_EFFORT"),
        harness: set(var, "AGT_HARNESS"),
        harness_version: set(var, "AGT_HARNESS_VERSION"),
        session: set(var, "AGT_SESSION"),
    }
}

/// The harness name of Claude Code in a stored author.
pub const CLAUDE_CODE: &str = "claude-code";

/// Whether this process runs under a Claude Code sub-agent. Claude Code names the agent source
/// in `AI_AGENT` (`claude-code_<version>_agent`); a sub-agent shares its parent's session id.
fn in_subagent(var: &dyn Fn(&str) -> Option<String>) -> bool {
    set(var, "AI_AGENT").is_some_and(|name| name.ends_with("_agent"))
}

/// Whether `text` looks like a version, such as `2.1.333`.
fn is_version(text: &str) -> bool {
    let mut parts = text.split('.');
    parts.clone().count() >= 2
        && parts.all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// What Claude Code's environment says, without the model: `None` outside Claude Code.
fn claude_identity(var: &dyn Fn(&str) -> Option<String>) -> Option<Identity> {
    if set(var, "CLAUDECODE").as_deref() != Some("1") {
        return None;
    }
    let version = set(var, "CLAUDE_CODE_EXECPATH").and_then(|path| {
        let last = path.rsplit(['/', '\\']).next()?.to_owned();
        is_version(&last).then_some(last)
    });
    Some(Identity {
        model: None,
        effort: set(var, "CLAUDE_EFFORT"),
        harness: Some(CLAUDE_CODE.to_owned()),
        harness_version: version,
        session: set(var, "CLAUDE_CODE_SESSION_ID"),
    })
}

/// The `model` of the last assistant record of the main transcript of Claude Code `session`.
fn session_model(home: &Path, session: &str) -> Option<String> {
    let mut model = None;
    for file in transcripts::session_files(home, session) {
        if file.harness != Harness::Claude || file.agent != "main" {
            continue;
        }
        file.records("", |record| {
            if json::text(record, "type") != "assistant" {
                return;
            }
            let found = json::text(json::object(record, "message"), "model");
            if !found.is_empty() && !found.starts_with('<') {
                model = Some(found.to_owned());
            }
        });
    }
    model
}

/// The model of the main Claude Code session, when this process is not a sub-agent's. A
/// sub-agent shares that session id but not its model, and Claude Code does not say which
/// transcript is the sub-agent's own, so a sub-agent has none.
pub fn detect_model(var: &dyn Fn(&str) -> Option<String>, home: &Path) -> Option<String> {
    if in_subagent(var) {
        return None;
    }
    let session = claude_identity(var)?.session?;
    session_model(home, &session)
}

/// The identity of the running agent for the gaps flags leave: `AGT_*` first, then Claude
/// Code's environment and, only when `want_model` and nothing else names it, its transcript.
pub fn current(want_model: bool) -> Identity {
    let var = |name: &str| std::env::var(name).ok();
    let mut found = env_identity(&var).or(claude_identity(&var).unwrap_or_default());
    if want_model
        && found.model.is_none()
        && let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty())
    {
        found.model = detect_model(&var, Path::new(&home));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scratch_pattern_names_the_scratch_and_tmp_directories() {
        assert_eq!(
            scratch_project_pattern(),
            r"-cache-agents-scratch|-cache-claude-tmp|^-private-tmp|^-tmp"
        );
    }

    #[test]
    fn only_claude_profile_directories_count_as_claude_paths() {
        let home = Path::new("/home/al");
        for inside in [
            "/home/al/.claude/rules/x.md",
            "/home/al/.claude-work/skills/y",
        ] {
            assert!(in_claude_profile(Path::new(inside), home), "{inside}");
        }
        for outside in [
            "/home/al/repo/.claude/settings.json",
            "/home/al/.claude.json",
            "/home/al/.claude",
            "/srv/.claude/x",
        ] {
            assert!(!in_claude_profile(Path::new(outside), home), "{outside}");
        }
    }

    fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        }
    }

    #[test]
    fn claude_code_names_harness_version_session_and_effort() {
        let var = vars(&[
            ("CLAUDECODE", "1"),
            (
                "CLAUDE_CODE_EXECPATH",
                "/home/al/.local/share/claude/versions/2.1.333",
            ),
            ("CLAUDE_CODE_SESSION_ID", "abc-123"),
            ("CLAUDE_EFFORT", "high"),
        ]);
        assert_eq!(
            claude_identity(&var),
            Some(Identity {
                model: None,
                effort: Some("high".into()),
                harness: Some("claude-code".into()),
                harness_version: Some("2.1.333".into()),
                session: Some("abc-123".into()),
            })
        );
        assert_eq!(claude_identity(&vars(&[("CLAUDECODE", "0")])), None);
        assert_eq!(claude_identity(&vars(&[])), None);
    }

    #[test]
    fn only_a_path_ending_in_a_version_gives_a_version() {
        for (path, version) in [
            ("/x/claude/versions/2.1.333", Some("2.1.333")),
            ("/x/claude/bin/claude", None),
            ("/x/claude/versions/2.1.", None),
            ("/x/claude/versions/2", None),
            ("", None),
        ] {
            let var = vars(&[("CLAUDECODE", "1"), ("CLAUDE_CODE_EXECPATH", path)]);
            let found = claude_identity(&var).unwrap().harness_version;
            assert_eq!(found.as_deref(), version, "{path}");
        }
    }

    #[test]
    fn agt_variables_come_before_detection_and_blanks_count_as_unset() {
        let env = env_identity(&vars(&[("AGT_MODEL", "m"), ("AGT_EFFORT", " ")]));
        assert_eq!(env.model.as_deref(), Some("m"));
        assert_eq!(env.effort, None);
        let detected = claude_identity(&vars(&[("CLAUDECODE", "1"), ("CLAUDE_EFFORT", "low")]));
        let merged = env.or(detected.unwrap());
        assert_eq!(merged.model.as_deref(), Some("m"));
        assert_eq!(merged.effort.as_deref(), Some("low"));
        assert_eq!(merged.harness.as_deref(), Some("claude-code"));
    }

    #[test]
    fn the_model_is_the_main_sessions_last_assistant_record() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join(".claude/projects/-repo");
        let session = "5a5a5a5a-1111-2222-3333-444444444444";
        std::fs::create_dir_all(project.join(session).join("subagents")).unwrap();
        let record = |model: &str| {
            format!("{{\"type\":\"assistant\",\"message\":{{\"model\":\"{model}\"}}}}\n")
        };
        std::fs::write(
            project.join(format!("{session}.jsonl")),
            format!(
                "{}{}{}{{\"type\":\"user\"}}\n",
                record("first"),
                record("second"),
                record("<synthetic>")
            ),
        )
        .unwrap();
        std::fs::write(
            project.join(session).join("subagents/agent-a1.jsonl"),
            record("sub-model"),
        )
        .unwrap();
        let var = vars(&[("CLAUDECODE", "1"), ("CLAUDE_CODE_SESSION_ID", session)]);
        assert_eq!(detect_model(&var, home.path()).as_deref(), Some("second"));
        let sub = vars(&[
            ("CLAUDECODE", "1"),
            ("CLAUDE_CODE_SESSION_ID", session),
            ("AI_AGENT", "claude-code_2-1-333_agent"),
        ]);
        assert_eq!(
            detect_model(&sub, home.path()),
            None,
            "a sub-agent has no attributable model"
        );
        let other = vars(&[
            ("CLAUDECODE", "1"),
            ("CLAUDE_CODE_SESSION_ID", "no-such-session"),
        ]);
        assert_eq!(detect_model(&other, home.path()), None);
        assert_eq!(detect_model(&vars(&[]), home.path()), None);
    }
}
