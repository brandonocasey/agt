//! Names agt takes from the user's agent harness setup (Claude Code, Codex and the shared
//! `agents` cache) rather than from agt itself, in one place.

use std::path::{Path, PathBuf};

use clap::Args;
use serde::{Deserialize, Serialize};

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
/// It is the stored shape of a reviewer's identity, so the field names and `null` for a missing
/// harness version MUST NOT change.
#[derive(Args, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    /// Agent model id.
    #[arg(long)]
    pub model: Option<String>,
    /// Reasoning effort the agent ran at, such as `high`.
    #[arg(long)]
    pub effort: Option<String>,
    /// Agent harness, such as `claude-code` or `codex`.
    #[arg(long)]
    pub harness: Option<String>,
    /// Version of the agent harness.
    #[arg(long)]
    pub harness_version: Option<String>,
    /// The harness's id for the agent, such as the main session's id; posted comments name its
    /// first 8 characters.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

impl Identity {
    /// This identity with the gaps filled from `other`.
    fn or(self, other: Identity) -> Identity {
        Identity {
            model: self.model.or(other.model),
            effort: self.effort.or(other.effort),
            harness: self.harness.or(other.harness),
            harness_version: self.harness_version.or(other.harness_version),
            session: self.session.or(other.session),
        }
    }

    /// Fills the gaps from `other`. When both name different harnesses, `other`'s effort,
    /// version and session do not fill.
    pub fn or_same_harness(self, mut other: Identity) -> Identity {
        if self.harness.is_some() && other.harness.is_some() && self.harness != other.harness {
            other.effort = None;
            other.harness_version = None;
            other.session = None;
        }
        self.or(other)
    }

    /// This identity with the gaps filled from the environment `var` reads: `AGT_*` first, then
    /// Claude Code's.
    fn or_environment(self, var: &dyn Fn(&str) -> Option<String>) -> Identity {
        self.or_same_harness(env_identity(var))
            .or_same_harness(claude_identity(var).unwrap_or_default())
    }

    /// This identity with the gaps filled from the process environment.
    pub fn or_current_environment(self) -> Identity {
        self.or_environment(&|name| std::env::var(name).ok())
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
const CLAUDE_CODE: &str = "claude-code";

/// Whether `text` looks like a version, such as `2.1.333`.
fn is_version(text: &str) -> bool {
    let mut parts = text.split('.');
    parts.clone().count() >= 2
        && parts.all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// What Claude Code's environment says, which never includes the model: `None` outside Claude Code.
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

    #[test]
    fn blank_agt_variables_count_as_unset() {
        let var = |name: &str| match name {
            "AGT_MODEL" => Some("m".to_owned()),
            "AGT_EFFORT" | "AGT_HARNESS" => Some(" ".to_owned()),
            _ => None,
        };
        assert_eq!(
            env_identity(&var),
            Identity {
                model: Some("m".into()),
                ..Identity::default()
            }
        );
    }
}
