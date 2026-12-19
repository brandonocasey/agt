//! `agt schema <command>`: the JSON shape a command prints, from one table.
//! `test/integration/schema.rs` keeps the table in step with the real output.

use clap::Args;
use serde_json::{Value, json};

use crate::core::error::{Result, usage};
use crate::core::output::Output;
use crate::core::shape;

#[derive(Args)]
pub struct Cli {
    /// The command to describe, such as `pr list` or `issue show`. Left out, lists every command.
    command: Vec<String>,
}

/// What a command prints.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// One JSON document.
    Json,
    /// One JSON document per line; the fields are those of each line.
    Lines,
    /// Text, whatever the format.
    Text,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Lines => "lines",
            Self::Text => "text",
        }
    }
}

/// A path (`a.b`, `*` maps an array: `items.*.id`) and its type: `string`, `number`, `boolean`,
/// `array` or `object`, joined with `|` for alternatives (`string|null`). A path ending in `?`
/// is left out in some cases, such as `plan?` which only a command run without `--yes` prints.
pub type Field = (&'static str, &'static str);

pub struct Shape {
    pub commands: &'static [&'static str],
    pub kind: Kind,
    pub fields: &'static [Field],
    /// A list command prints `{count, <plural>}`; these are the fields of each row.
    pub rows: Option<(&'static str, &'static [Field])>,
    /// Fields added to `fields`, or to each row of a list, that other commands share.
    pub also: &'static [Field],
}

/// What an issue has in a list and in `issue show`.
const ISSUE_SHARED: &[Field] = &[
    ("key", "string"),
    ("tracker", "string"),
    ("number", "number|null"),
    ("title", "string"),
    ("parent", "string|null"),
    ("task", "boolean"),
    ("state", "string"),
    ("reason", "string|null"),
    ("labels", "array"),
    ("assignees", "array"),
    ("author", "string|null"),
    ("url", "string|null"),
    ("updated_at", "string"),
    ("pending", "boolean"),
];

/// What a list and `issue create` add to [`ISSUE_SHARED`]: counts.
const ISSUE_ROW: &[Field] = &[("comments", "number"), ("conflicts", "number")];

/// What `issue show` adds to [`ISSUE_SHARED`]: the records themselves.
const ISSUE_FULL: &[Field] = &[
    ("comments", "array"),
    ("conflicts", "array"),
    ("sub_issues", "array"),
    ("body", "string"),
    ("native_state", "string|null"),
    ("milestone", "string|null"),
    ("due_date", "string|null"),
    ("created_at", "string"),
    ("synced_at", "string|null"),
    ("links", "object"),
    ("links.prs", "array"),
    ("links.issues", "array"),
    ("links.reviews", "array"),
    ("links.tasks", "array"),
    ("links.branches", "array"),
    ("notes", "array"),
    ("queued", "object"),
    ("errors", "array"),
];

const PR: &[Field] = &[
    ("number", "number|null"),
    ("url", "string|null"),
    ("title", "string"),
    ("state", "string"),
    ("draft", "boolean"),
    ("head_branch", "string"),
    ("base_branch", "string"),
    ("head_sha", "string"),
    ("author", "string|null"),
    ("labels", "array"),
    ("auto_merge", "string"),
    ("auto_merge_method", "string|null"),
    ("queue", "string|null"),
    ("mergeable", "string"),
    ("merge_state", "string"),
    ("conflicts", "boolean"),
];

const THREAD_RESULT: &[Field] = &[
    ("target", "string"),
    ("id", "string"),
    ("thread", "object"),
    ("thread.id", "string"),
    ("thread.type", "string"),
    ("thread.severity", "string|null"),
    ("thread.anchor", "object|null"),
    ("thread.resolved", "boolean"),
    ("thread.resolution", "object|null"),
    ("thread.comments", "array"),
    ("thread.created_at", "string"),
    ("thread.updated_at", "string"),
];

const THREAD_VIEW: &[Field] = &[
    ("target", "string"),
    ("kind", "string"),
    ("thread", "object"),
    ("thread.id", "string"),
    ("thread.comments", "array"),
];

const STATUS: &[Field] = &[
    ("repo", "string"),
    ("target", "string|null"),
    ("review", "object|null"),
    ("kind", "string"),
    ("branch", "string|null"),
    ("base", "string"),
    ("head", "string"),
    ("untested_commits", "array"),
    ("reviewed", "boolean"),
    ("reviews_at_head", "number"),
    ("last_reviewed_head", "string|null"),
    ("review_from", "string"),
    ("covered_by", "array"),
    ("imported_records", "array"),
    ("worktree", "object"),
    ("worktree.dirty", "boolean"),
    ("fixed", "object"),
    ("unreviewed_commits", "array"),
    ("already_reviewed", "number"),
    ("reviews", "object"),
    ("open_threads", "array"),
    ("outdated_threads", "array"),
    ("held_questions", "array"),
    ("tested_head", "string|null"),
    ("qa", "object|null"),
    ("opened_at", "string|null"),
];

const TASK: &[Field] = &[
    ("version", "number"),
    ("id", "string"),
    ("revision", "number"),
    ("objective", "string"),
    ("parent_pr", "string|null"),
    ("target_branch", "string|null"),
    ("task_boundary", "string|null"),
    ("corrections", "array"),
    ("context", "object"),
    ("context.host", "string"),
    ("context.repo", "string"),
    ("context.worktree", "string"),
    ("context.head", "string"),
    ("checks", "array"),
    ("authorization", "object|null"),
    ("next_step", "string|null"),
    ("status", "string"),
    ("created_at", "string"),
    ("updated_at", "string"),
];

/// Every command that prints something, in the order `agt schema` lists them.
pub const SHAPES: &[Shape] = &[
    json(
        &["qa run start"],
        &[
            ("target", "string"),
            ("id", "string"),
            ("run", "string"),
            ("tester", "object"),
        ],
    ),
    json(
        &["review run end"],
        &[
            ("target", "string"),
            ("id", "string"),
            ("run", "string"),
            ("ended_at", "string"),
            ("recorded", "array"),
            ("repaired_head", "string"),
            ("pruned", "array"),
            ("spent", "object"),
            ("status", "object"),
        ],
    ),
    json(
        &["qa run end"],
        &[
            ("target", "string"),
            ("id", "string"),
            ("run", "object"),
            ("status", "object"),
        ],
    ),
    json(
        &["review run start", "review pass start"],
        &[
            ("target", "string"),
            ("id", "string"),
            ("run", "string"),
            ("pass", "object"),
            ("pass.id", "string"),
            ("pass.kind", "string"),
            ("pass.base", "string"),
            ("pass.head", "string"),
            ("already_reviewed", "object"),
        ],
    ),
    json(
        &["review pass end"],
        &[
            ("target", "string"),
            ("id", "string"),
            ("run", "string"),
            ("pass", "object"),
            ("added", "array"),
            ("killed", "array"),
        ],
    ),
    json(
        &[
            "review comment",
            "review reply",
            "review edit",
            "review resolve",
            "qa comment",
            "qa reply",
            "qa edit",
            "qa resolve",
        ],
        THREAD_RESULT,
    ),
    json(&["review show", "qa show"], THREAD_VIEW),
    json(
        &["review delete", "qa delete"],
        &[
            ("target", "string"),
            ("id", "string"),
            ("pending", "boolean"),
            ("thread_removed", "boolean"),
            ("deleted", "string"),
        ],
    ),
    json(
        &["review list"],
        &[
            ("target", "string|null"),
            ("count", "number"),
            ("threads", "array"),
            ("killed", "array"),
        ],
    ),
    json(
        &["qa list"],
        &[
            ("target", "string"),
            ("runs", "array"),
            ("checks", "array"),
            ("count", "number"),
            ("threads", "array"),
        ],
    ),
    json(&["review status"], STATUS),
    Shape {
        also: &[
            ("pr", "object|null"),
            ("ci", "object|null"),
            ("pushed", "object|null"),
            ("landable", "object|null"),
        ],
        ..json(&["status"], STATUS)
    },
    json(
        &["qa status"],
        &[
            ("target", "string"),
            ("head", "string"),
            ("qa", "object"),
            ("opened_at", "string|null"),
            ("untested_commits", "array"),
            ("tested_head", "string|null"),
            ("fixed", "object"),
        ],
    ),
    json(&["task create", "task show", "task edit"], TASK),
    json(
        &["review pass abort"],
        &[("plan?", "boolean"), ("next?", "string")],
    ),
    json(
        &["review finding kill"],
        &[
            ("plan?", "boolean"),
            ("next?", "string"),
            ("target", "string"),
            ("id", "string"),
            ("killed", "object|array|string"),
        ],
    ),
    json(&["review sync", "qa sync"], &[("trackers", "array")]),
    json(
        &[
            "review publish",
            "review approve",
            "qa publish",
            "qa approve",
        ],
        &[("dry_run", "boolean"), ("posted?", "array")],
    ),
    json(
        &["qa check"],
        &[("target", "string"), ("id", "string"), ("check", "object")],
    ),
    json(&["qa finding"], THREAD_RESULT),
    json(&["issue sync"], &[("trackers", "array")]),
    json(
        &["issue push"],
        &[("dry_run", "boolean"), ("trackers", "array")],
    ),
    list(
        &["pr upload"],
        "images",
        &[
            ("file", "string"),
            ("url", "string"),
            ("markdown", "string"),
        ],
    ),
    json(
        &["worktree delete"],
        &[
            ("plan?", "boolean"),
            ("next?", "string"),
            ("path?", "string"),
            ("branch?", "string"),
            ("removed?", "string"),
            ("id?", "string"),
            ("backup?", "string"),
            ("warnings", "array"),
        ],
    ),
    json(
        &["worktree trust remove", "worktree backups delete"],
        &[("plan?", "boolean"), ("next?", "string")],
    ),
    list(&["sessions search", "sessions show"], "results", &[]),
    json(&["sessions report"], &[("cost?", "object")]),
    json(
        &["worktree restore"],
        &[
            ("sparse_checkout", "boolean"),
            ("restored", "string"),
            ("id", "string"),
            ("branch", "string|null"),
            ("head", "string"),
            ("copied_ignored", "number"),
            ("warnings", "array"),
        ],
    ),
    json(
        &["worktree backups show"],
        &[
            ("id", "string"),
            ("branch", "string|null"),
            ("head", "string"),
            ("created_at", "string"),
        ],
    ),
    json(
        &["worktree setup"],
        &[
            ("pid?", "number"),
            ("status?", "string"),
            ("log?", "string"),
        ],
    ),
    list(&["task list"], "tasks", &[]),
    json(
        &["task delete"],
        &[
            ("plan?", "boolean"),
            ("next?", "string"),
            ("deleted?", "string"),
            ("id", "string"),
            ("revision", "number"),
            ("status", "string"),
            ("objective", "string"),
        ],
    ),
    json(
        &[
            "issue create",
            "issue edit",
            "issue close",
            "issue reopen",
            "issue comment",
            "issue link",
        ],
        ISSUE_ROW,
    )
    .with(ISSUE_SHARED),
    json(&["issue show"], ISSUE_FULL).with(ISSUE_SHARED),
    list(&["issue list"], "issues", ISSUE_ROW).with(ISSUE_SHARED),
    json(&["issue status"], &[("trackers", "array")]),
    json(
        &["issue delete"],
        &[
            ("plan", "boolean"),
            ("key", "string"),
            ("tracker", "string"),
            ("discard", "object"),
            ("next", "string"),
        ],
    ),
    json(
        &[
            "pr show",
            "pr create",
            "pr edit",
            "pr merge",
            "pr auto-merge",
            "pr close",
            "pr reopen",
            "pr ready",
        ],
        PR,
    ),
    json(
        &["pr comment"],
        &[
            ("number", "number|null"),
            ("url", "string|null"),
            ("commented", "boolean"),
        ],
    ),
    list(&["pr list"], "prs", PR),
    json(
        &["branch check"],
        &[("checks", "object"), ("status", "number")],
    ),
    json(
        &["check run"],
        &[
            ("cached", "boolean"),
            ("name", "string"),
            ("key", "string|null"),
            ("dirty", "boolean"),
            ("recorded", "boolean"),
            ("reason", "string|null"),
            ("warnings", "array"),
            ("command", "array"),
            ("exit", "number"),
            ("ran_at", "string"),
            ("duration_ms", "number"),
            ("log", "string"),
        ],
    ),
    json(
        &["check list"],
        &[
            ("count", "number"),
            ("checks", "array"),
            ("checks.*.key", "string"),
            ("checks.*.name", "string"),
            ("checks.*.tree", "string"),
            ("checks.*.dir", "string"),
            ("checks.*.command", "array"),
            ("checks.*.ran_at", "string|null"),
            ("checks.*.duration_ms", "number"),
            ("checks.*.log", "string"),
            ("checks.*.log_exists", "boolean"),
            ("warnings", "array"),
        ],
    ),
    json(
        &["check status"],
        &[
            ("tree", "string"),
            ("dirty", "boolean"),
            ("passed", "boolean"),
            ("count", "number"),
            ("checks", "array"),
            ("warnings", "array"),
        ],
    ),
    json(
        &["check clear"],
        &[
            ("plan?", "boolean"),
            ("next?", "string"),
            ("count", "number"),
            ("checks", "array"),
            ("warnings", "array"),
            ("removed?", "number"),
            ("busy?", "array"),
        ],
    ),
    lines(
        &["ci wait", "ci watch"],
        &[("event", "string"), ("occurred_at", "string")],
    ),
    text(&[
        "ci failures",
        "ci log",
        "wait",
        "cleanup count",
        "completions",
    ]),
    json(
        &["ci retry"],
        &[
            ("forge", "string"),
            ("host", "string"),
            ("repo", "string"),
            ("retried", "string"),
        ],
    ),
    list(
        &["secrets"],
        "findings",
        &[("path", "string"), ("line", "number"), ("rule", "string")],
    ),
    json(
        &["doctor"],
        &[
            ("status", "string"),
            ("checks", "array"),
            ("checks.*.name", "string"),
            ("checks.*.status", "string"),
            ("checks.*.detail", "string"),
            ("checks.*.fix", "string|null"),
            ("fixes?", "array"),
            ("plan?", "boolean"),
            ("next?", "string"),
        ],
    ),
    list(
        &["ps"],
        "agents",
        &[
            ("harness", "string"),
            ("pid", "number"),
            ("name", "string|null"),
            ("status", "string"),
            ("cwd", "string"),
            ("session", "string|null"),
            ("model", "string|null"),
            ("usd", "number|null"),
            ("branch", "string|null"),
        ],
    ),
    json(
        &["worktree list"],
        &[
            ("count", "number"),
            ("worktrees", "array"),
            ("warnings", "array"),
        ],
    ),
    json(
        &["worktree create"],
        &[
            ("reused", "boolean"),
            ("base", "object"),
            ("warnings", "array"),
            ("path", "string"),
            ("branch", "string"),
            ("commit", "string"),
            ("submodules", "boolean"),
        ],
    ),
    json(
        &["worktree prepare"],
        &[
            ("path", "string"),
            ("deps_from", "string"),
            ("cloned", "array"),
            ("steps", "array"),
            ("clone_available", "boolean"),
            ("ok", "boolean"),
        ],
    ),
    json(
        &["worktree port"],
        &[("path", "string"), ("port", "number")],
    ),
    list(&["worktree trust list"], "trusted", &[]),
    list(&["worktree backups list"], "backups", &[]),
    json(
        &["cleanup"],
        &[
            ("dry_run", "boolean"),
            ("now", "string"),
            ("retention_days", "number"),
            ("plan", "object"),
            ("totals", "object"),
            ("warnings", "array"),
            ("plan_id", "string"),
            ("next", "string"),
            ("manual", "object"),
        ],
    ),
    json(
        &["sessions coverage"],
        &[
            ("updated_at", "string"),
            ("roots", "array"),
            ("discovered", "number"),
            ("indexed", "number"),
            ("malformed_lines", "number"),
        ],
    ),
    json(
        &["config show"],
        &[
            ("count", "number"),
            ("settings", "array"),
            ("settings.*.key", "string"),
            ("settings.*.value", "string|number|boolean|array"),
            ("settings.*.file", "string"),
            ("files", "object"),
            ("files.global", "string"),
            ("files.repo", "string|null"),
        ],
    ),
    json(
        &["config check"],
        &[
            ("ok", "boolean"),
            ("files", "array"),
            ("files.*.name", "string"),
            ("files.*.path", "string|null"),
            ("files.*.exists", "boolean"),
            ("files.*.ok", "boolean"),
            ("files.*.error", "string|null"),
        ],
    ),
    json(
        &["schema"],
        &[
            ("command", "string"),
            ("output", "string"),
            ("fields", "array"),
            ("fields.*.path", "string"),
            ("fields.*.type", "string"),
        ],
    ),
];

const fn json(commands: &'static [&'static str], fields: &'static [Field]) -> Shape {
    Shape {
        commands,
        kind: Kind::Json,
        fields,
        rows: None,
        also: &[],
    }
}

const fn lines(commands: &'static [&'static str], fields: &'static [Field]) -> Shape {
    Shape {
        commands,
        kind: Kind::Lines,
        fields,
        rows: None,
        also: &[],
    }
}

const fn text(commands: &'static [&'static str]) -> Shape {
    Shape {
        commands,
        kind: Kind::Text,
        fields: &[],
        rows: None,
        also: &[],
    }
}

const fn list(
    commands: &'static [&'static str],
    plural: &'static str,
    rows: &'static [Field],
) -> Shape {
    Shape {
        commands,
        kind: Kind::Json,
        fields: &[],
        rows: Some((plural, rows)),
        also: &[],
    }
}

impl Shape {
    /// This shape with the fields `also` shared with another one.
    const fn with(mut self, also: &'static [Field]) -> Self {
        self.also = also;
        self
    }

    /// Every path of the output with its type, rows of a list included as `<plural>.*.<field>`.
    pub fn paths(&self) -> Vec<(String, &'static str)> {
        let rows = self
            .rows
            .map_or((String::new(), self.fields), |(plural, rows)| {
                (format!("{plural}.*."), rows)
            });
        let (prefix, fields) = rows;
        let mut paths: Vec<(String, &'static str)> = Vec::new();
        if let Some((plural, _)) = self.rows {
            paths.push(("count".to_owned(), "number"));
            paths.push((plural.to_owned(), "array"));
        }
        for (path, kind) in fields.iter().chain(self.also) {
            paths.push((format!("{prefix}{path}"), *kind));
        }
        paths
    }
}

pub fn run(cli: Cli) -> Result<Output> {
    if cli.command.is_empty() {
        let rows = SHAPES
            .iter()
            .flat_map(|shape| {
                shape
                    .commands
                    .iter()
                    .map(|command| json!({"command": command, "output": shape.kind.name()}))
            })
            .collect();
        return Ok(Output::Json(shape::list("commands", rows)));
    }
    let wanted = cli.command.join(" ");
    match find(&wanted) {
        Some(found) => Ok(Output::Json(describe(&wanted, found))),
        None => usage(format!(
            "no output shape for `{wanted}`; `agt schema` lists the commands"
        )),
    }
}

/// The shape of `command`, written as `pr list` with no `agt` in front.
pub fn find(command: &str) -> Option<&'static Shape> {
    SHAPES
        .iter()
        .find(|shape| shape.commands.contains(&command))
}

fn describe(command: &str, found: &Shape) -> Value {
    let fields: Vec<Value> = found
        .paths()
        .iter()
        .map(|(path, kind)| json!({"path": path, "type": kind}))
        .collect();
    json!({"command": command, "output": found.kind.name(), "fields": fields})
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Collects the path of every command without subcommands, such as `pr list`.
    fn leaves(command: &clap::Command, path: &mut Vec<String>, found: &mut Vec<String>) {
        for sub in command
            .get_subcommands()
            .filter(|sub| sub.get_name() != "help")
        {
            path.push(sub.get_name().to_owned());
            if sub.has_subcommands() {
                leaves(sub, path, found);
            }
            found.push(path.join(" "));
            path.pop();
        }
    }

    #[test]
    fn every_command_has_a_shape() {
        let mut found = Vec::new();
        leaves(&crate::cli::command(), &mut Vec::new(), &mut found);
        let groups: Vec<String> = found
            .iter()
            .filter(|path| {
                found
                    .iter()
                    .any(|other| other.starts_with(&format!("{path} ")))
            })
            .cloned()
            .collect();
        let missing: Vec<_> = found
            .iter()
            .filter(|path| find(path).is_none() && !groups.contains(path))
            .collect();
        assert!(missing.is_empty(), "no schema entry for {missing:?}");
        for shape in SHAPES {
            for command in shape.commands {
                assert!(
                    found.iter().any(|path| path == command),
                    "unknown command {command}"
                );
            }
        }
    }
}
