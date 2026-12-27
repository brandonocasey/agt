//! `agt schema <command>`: the JSON shape a command prints, from one table.
//! `test/integration/schema.rs` keeps the table in step with the real output.

use clap::Args;
use serde_json::{Value, json};

use crate::core::error::{Result, usage};
use crate::core::output::{
    Output, QA_STATUS_SHORT, Rule, STATUS_SHORT, Trim, WATCH_BODY_SHORT, WATCH_COMMENT_SHORT,
};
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
/// A path ending in `.**` (type `object`) says the keys below its parent are a stored record
/// that is not listed.
pub type Field = (&'static str, &'static str);

pub struct Shape {
    pub commands: &'static [&'static str],
    pub kind: Kind,
    pub fields: &'static [Field],
    /// A list command prints `{count, <plural>}`; these are the fields of each row.
    pub rows: Option<(&'static str, &'static [Field])>,
    /// Fields added to `fields`, or to each row of a list, that other commands share.
    pub also: &'static [Field],
    /// Field lists that sit below a path of the output: `("pr", PR)` lists `pr.number`, and so on.
    /// An empty path adds the list at the top.
    pub mounts: &'static [(&'static str, &'static [Field])],
    /// The long fields the command prints only with `--full`; see [`output::shorten`].
    pub trim: &'static [&'static [Rule]],
}

/// Short output cuts the comment bodies and finding evidence of the thread at `$at`.
/// It leaves out the test list.
macro_rules! thread_short {
    ($at:literal) => {
        &[
            (concat!($at, ".comments.*.body"), Trim::Cut),
            (concat!($at, ".finding.evidence"), Trim::Cut),
            (concat!($at, ".finding.tests_run"), Trim::Drop),
        ]
    };
}

/// What short output does to the killed finding at `$at`: its text is cut, its test list left out.
macro_rules! killed_short {
    ($at:literal) => {
        &[
            (concat!($at, ".scenario"), Trim::Cut),
            (concat!($at, ".evidence"), Trim::Cut),
            (concat!($at, ".tests_run"), Trim::Drop),
        ]
    };
}

/// What short output does to the QA check at `$at`: its steps, evidence and note are cut.
macro_rules! check_short {
    ($at:literal) => {
        &[
            (concat!($at, ".steps"), Trim::Cut),
            (concat!($at, ".evidence"), Trim::Cut),
            (concat!($at, ".note"), Trim::Cut),
        ]
    };
}

/// What short output does to the dry-run write at `$at`: its request arguments and body are
/// dropped.
macro_rules! write_short {
    ($at:literal) => {
        &[
            (concat!($at, ".args"), Trim::Drop),
            (concat!($at, ".body"), Trim::Drop),
        ]
    };
}

/// One write of an `issue push` or `issue sync` dry run.
const DRY_WRITE: &[Field] = &[
    ("issue", "string"),
    ("kind", "string"),
    ("title", "string"),
    ("args?", "array"),
    ("body?", "string"),
];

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
    ("queued.create", "boolean"),
    ("queued.parent", "object|null"),
    ("queued.parent.key", "string|null"),
    ("queued.title", "string|null"),
    ("queued.body", "string|null"),
    ("queued.state", "object|null"),
    ("queued.state.state", "string"),
    ("queued.state.reason", "string|null"),
    ("queued.labels", "array|null"),
    ("queued.assignees", "array|null"),
    ("queued.comments", "array"),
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
    ("labels.*", "string"),
    ("auto_merge", "string"),
    ("auto_merge_method", "string|null"),
    ("queue", "string|null"),
    ("mergeable", "string"),
    ("merge_state", "string"),
    ("conflicts", "boolean"),
];

/// A stored review thread as the commands print it.
const THREAD: &[Field] = &[
    ("id", "string"),
    ("type", "string"),
    ("severity", "string|null"),
    ("anchor", "object|null"),
    ("anchor.path", "string"),
    ("anchor.line", "number|null"),
    ("anchor.old_line", "number|null"),
    ("anchor.side", "string"),
    ("anchor.start_line", "number|null"),
    ("anchor.commit", "string|null"),
    ("anchor.tree", "string"),
    ("resolved", "boolean"),
    ("resolution", "object|string|null"),
    ("triage", "string|null"),
    ("held", "boolean"),
    ("finding", "object|null"),
    ("finding.run", "string"),
    ("finding.pass", "string"),
    ("finding.reviewer", "string"),
    ("finding.evidence", "string|null"),
    ("finding.tests_run", "array"),
    ("finding.post_reveal", "boolean"),
    ("comments", "array"),
    ("comments.*.id", "string"),
    ("comments.*.author", "object"),
    ("comments.*.author.kind", "string"),
    ("comments.*.author.**", "object"),
    ("comments.*.body", "string"),
    ("comments.*.created_at", "string"),
    ("comments.*.post", "string"),
    ("comments.*.attempt", "string|null"),
    ("comments.*.sent", "string|null"),
    ("comments.*.began_at?", "string"),
    ("comments.*.remote", "object|null"),
    ("comments.*.remote.**", "object"),
    ("comments.*.draft_id", "string|null"),
    ("comments.*.local", "boolean"),
    ("comments.*.qa?", "boolean"),
    ("comments.*.edit_pending?", "boolean"),
    ("comments.*.delete_pending?", "boolean"),
    ("comments.*.deleted_remote", "boolean"),
    ("comments.*.deleted_seen_at", "string|null"),
    ("remote", "object|null"),
    ("remote.**", "object"),
    ("resolve_pending", "boolean|null"),
    ("deleted_remote", "boolean"),
    ("deleted_seen_at", "string|null"),
    ("created_at", "string"),
    ("updated_at", "string"),
    ("closed_at?", "string"),
    ("approval?", "object"),
    ("approval.**", "object"),
    ("check?", "string"),
    ("issue?", "string"),
    ("current?", "boolean|null"),
];

const THREAD_RESULT: &[Field] = &[("target", "string"), ("id", "string"), ("thread", "object")];

const THREAD_VIEW: &[Field] = &[
    ("target", "string"),
    ("kind", "string"),
    ("thread", "object"),
];

/// What a check run left, as `check list`, `check status` and `check clear` print it.
const CHECK_ROW: &[Field] = &[
    ("checks.*.name", "string"),
    ("checks.*.key", "string"),
    ("checks.*.tree", "string"),
    ("checks.*.dir", "string"),
    ("checks.*.command", "array"),
    ("checks.*.ran_at", "string"),
    ("checks.*.duration_ms", "number"),
    ("checks.*.log", "string"),
    ("checks.*.log_exists", "boolean"),
];

/// How `check run` ran a check: the command, its exit code, when, for how long, and where it logged.
const CHECK_RAN: &[Field] = &[
    ("command", "array"),
    ("exit", "number"),
    ("ran_at", "string"),
    ("duration_ms", "number"),
    ("log", "string"),
];

/// The state of a PR/MR's checks, as `agt status` adds it.
const CI_STATE: &[Field] = &[("status", "string"), ("reason", "string|null")];

/// The keys of a checks state that `ci wait` and `ci watch` merge into an event line. Which ones
/// appear depends on the forge and on why the state is not final.
const CI_STATE_KEYS: &[Field] = &[
    ("expectedHead?", "string"),
    ("observedHead?", "string|null"),
    ("expectedPipeline?", "number|null"),
    ("observedPipeline?", "number|null"),
    ("url?", "string|null"),
    ("view?", "object"),
    ("view.**", "object"),
    ("state?", "string|null"),
    ("pipeline?", "object"),
    ("pipeline.id", "number|null"),
    ("pipeline.status", "string|null"),
    ("pipeline.link", "string|null"),
    ("mergeStatus?", "string|null"),
    ("missingChecks?", "array"),
    ("idle?", "boolean"),
    ("requiredContexts?", "string"),
    ("checks.*.name?", "string|null"),
    ("checks.*.state?", "string|null"),
    ("checks.*.bucket?", "string|null"),
    ("checks.*.description?", "string|null"),
    ("checks.*.link?", "string|null"),
    ("checks.*.workflow?", "string|null"),
    ("checks.*.event?", "string|null"),
    ("checks.*.stage?", "string|null"),
    ("checks.*.allowFailure?", "boolean|null"),
];

/// One change `doctor --fix` made or would make; `done` and `error` only after `--yes`.
const DOCTOR_FIX: &[Field] = &[
    ("check", "string"),
    ("action", "string"),
    ("path", "string"),
    ("done?", "boolean"),
    ("error?", "string"),
];

/// The fields only a `ci watch` change line carries, by the kind of change.
const WATCH_CHANGE: &[Field] = &[
    ("from?", "string|object|null"),
    ("to?", "string|object|null"),
    ("from.branch?", "string|null"),
    ("from.sha?", "string|null"),
    ("to.branch?", "string|null"),
    ("to.sha?", "string|null"),
    ("forced?", "boolean"),
    ("change?", "string"),
    ("added?", "array"),
    ("removed?", "array"),
    ("id?", "string|number|null"),
    ("thread?", "string|null"),
    ("author?", "string|null"),
    ("body?", "string|null"),
    ("path?", "string|null"),
    ("edited?", "boolean"),
];

/// One target of the final `ci wait` line, with the failed checks.
const WAIT_RESULT: &[Field] = &[
    ("target?", "string"),
    ("status?", "string"),
    ("reason?", "string"),
    ("checks?", "array"),
    ("detail?", "string"),
    ("failed?", "array"),
];

/// One target of the final `ci watch` line.
const WATCH_RESULT: &[Field] = &[
    ("target?", "string"),
    ("state?", "string"),
    ("head?", "string"),
    ("checks?", "object"),
    ("checks.status?", "string"),
    ("checks.reason?", "string|null"),
    ("detail?", "string"),
];

/// What `branch check` reports for `landable`.
const LANDABLE: &[Field] = &[
    ("status", "number"),
    ("error?", "string"),
    ("report?", "object"),
    ("report.branch", "string"),
    ("report.commit", "string"),
    ("report.target", "string"),
    ("report.target_commit", "string"),
    ("report.behind", "number"),
    ("report.ahead", "number"),
    ("report.conflicts", "array"),
    ("report.already_in_target", "array"),
];

/// What `branch check` reports for `pushed`.
const PUSHED: &[Field] = &[
    ("status", "number"),
    ("error?", "string"),
    ("report?", "object"),
    ("report.branch", "string"),
    ("report.remote", "string"),
    ("report.commit", "string"),
    ("report.remote_commit", "string|null"),
    ("report.state", "string"),
    ("report.ahead", "number|null"),
    ("report.behind", "number|null"),
    ("report.uncommitted", "number|null"),
    ("report.pr", "object|null"),
];

/// The PR/MR that `pushed` reports for the branch.
const PUSHED_PR: &[Field] = &[
    ("number", "number|null"),
    ("url", "string|null"),
    ("head", "string"),
    ("head_matches", "boolean"),
    ("pipeline", "object"),
    ("pipeline.sha", "string"),
    ("pipeline.exists", "boolean|null"),
];

/// The cost and place `agt ps` adds to each agent.
const AGENT_SPEND_AND_PLACE: &[Field] = &[
    ("model", "string|null"),
    ("context_tokens", "number|null"),
    ("usd", "number|null"),
    ("unpriced_calls", "number|null"),
    ("repository", "string|null"),
    ("branch", "string|null"),
    ("worktree", "string|null"),
];

/// What each tracker of `issue status` is.
const ISSUE_TRACKER: &[Field] = &[
    ("tracker", "string"),
    ("forge", "string|null"),
    ("host", "string"),
    ("repo", "string"),
    ("push", "boolean"),
    ("synced_at", "string|null"),
    ("watermark", "string|null"),
];

/// What each tracker of `issue status` holds.
const ISSUE_TRACKER_COUNTS: &[Field] = &[
    ("issues", "number"),
    ("open", "number"),
    ("closed", "number"),
    ("pending", "array"),
    ("conflicts", "array"),
    ("errors", "array"),
];

const STATUS: &[Field] = &[
    ("repo", "string"),
    ("target", "string|null"),
    ("review", "object|null"),
    ("kind", "string"),
    ("branch", "string|null"),
    ("base", "string"),
    ("head", "string"),
    ("reviewed", "boolean"),
    ("reviews_at_head", "number"),
    ("last_reviewed_head", "string|null"),
    ("review_from", "string"),
    ("covered_by", "array"),
    ("covered_by.*.target", "string"),
    ("covered_by.*.run", "string"),
    ("covered_by.*.pass", "string"),
    ("covered_by.*.kind", "string"),
    ("covered_by.*.major_found", "boolean"),
    ("covered_by.*.match", "array"),
    ("imported_records", "array"),
    ("worktree", "object"),
    ("worktree.dirty", "boolean"),
    ("worktree.covered_by", "array"),
    ("worktree.covered_by.*.target", "string"),
    ("worktree.covered_by.*.run", "string"),
    ("worktree.covered_by.*.pass", "string"),
    ("worktree.covered_by.*.kind", "string"),
    ("worktree.covered_by.*.major_found", "boolean"),
    ("worktree.covered_by.*.match", "array"),
    ("worktree.reviewed", "boolean"),
    ("worktree.reviews", "number"),
    ("fixed", "object"),
    ("fixed.checks", "array"),
    ("fixed.threads", "array"),
    ("unreviewed_commits", "array"),
    ("already_reviewed", "number"),
    ("reviews", "object"),
    ("open_threads", "array"),
    ("open_threads.*.id", "string"),
    ("open_threads.*.target", "string"),
    ("open_threads.*.type", "string"),
    ("open_threads.*.severity", "string|null"),
    ("open_threads.*.summary", "string"),
    ("open_threads.*.post", "string"),
    ("open_threads.*.held", "boolean"),
    ("open_threads.*.triage", "string|null"),
    ("open_threads.*.check", "string|null"),
    ("open_threads.*.current", "boolean|null"),
    ("open_threads.*.remote_id", "string|null"),
    ("open_threads.*.url", "string|null"),
    ("outdated_threads", "array"),
    ("held_questions", "array"),
    ("tested_head", "string|null"),
    ("qa", "object|null"),
    ("opened_at", "string|null"),
];

/// The per-commit list that `review status` and `status` print and short output leaves out.
const STATUS_COMMITS: &[Field] = &[
    ("commits", "array"),
    ("commits.*.sha", "string"),
    ("commits.*.subject", "string"),
    ("commits.*.patch_id", "string|null"),
    ("commits.*.reviewed", "boolean"),
    ("commits.*.match", "string|null"),
    ("commits.*.by", "array"),
];

/// The runs and trees that `review status` and `status` print and short output leaves out.
const STATUS_RUNS: &[Field] = &[
    ("runs", "array"),
    ("runs.*.id", "string"),
    ("runs.*.started_at", "string"),
    ("runs.*.ended_at", "string|null"),
    ("runs.*.passes", "array"),
    ("runs.*.record", "string|null"),
    ("runs.*.repaired_head", "string|null"),
    ("head_tree", "string|null"),
    ("worktree.tree", "string"),
];

/// The commits a status lists as not yet reviewed or tested.
const UNTESTED_COMMITS: &[Field] = &[
    ("untested_commits", "array"),
    ("untested_commits.*.sha", "string"),
    ("untested_commits.*.subject", "string"),
];

/// The target, review and run that a run or pass command reports.
const RUN_REF: &[Field] = &[("target", "string"), ("id", "string"), ("run", "string")];

/// The per-commit list and the runs of `qa status`, which short output leaves out.
const QA_COMMITS: &[Field] = &[
    ("commits", "array"),
    ("commits.*.sha", "string"),
    ("commits.*.subject", "string"),
    ("commits.*.tested?", "boolean"),
    ("qa_runs", "array"),
    ("qa_runs.*.**", "object"),
];

/// What `qa status` prints.
const QA_STATUS: &[Field] = &[
    ("qa", "object|null"),
    ("head", "string"),
    ("target", "string"),
    ("tested_head", "string|null"),
    ("opened_at", "string|null"),
    ("fixed", "object"),
    ("fixed.checks", "array"),
    ("fixed.threads", "array"),
];

/// The free text of a QA check, which short output cuts.
const CHECK_TEXT: &[Field] = &[
    ("steps?", "string|null"),
    ("evidence?", "array"),
    ("note?", "string|null"),
];

/// Short output cuts the free text of a task and leaves out the inputs of its checks.
const TASK_SHORT: &[Rule] = &[
    ("objective", Trim::Cut),
    ("task_boundary", Trim::Cut),
    ("next_step", Trim::Cut),
    ("corrections.*.text", Trim::Cut),
    ("checks.*.result", Trim::Cut),
    ("checks.*.environment", Trim::Cut),
    ("checks.*.inputs", Trim::Drop),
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
            ("ended_at", "string"),
            ("recorded", "array"),
            ("repaired_head", "string"),
            ("pruned", "array"),
            ("spent", "object"),
            ("spent.total_secs", "number"),
            ("spent.reviewing_secs", "number"),
            ("spent.fixing_secs", "number"),
            ("spent.reviewer_tokens", "number|null"),
            ("spent.main_tokens", "number|null"),
            ("spent.roles", "array"),
            ("status", "object"),
        ],
    )
    .with(RUN_REF)
    .mount(&[
        ("status", STATUS),
        ("status", UNTESTED_COMMITS),
        ("status.qa.checks.*", CHECK_TEXT),
    ])
    .short(&[check_short!("status.qa.checks.*")]),
    json(
        &["qa run end"],
        &[
            ("target", "string"),
            ("id", "string"),
            ("run", "object"),
            ("run.**", "object"),
            ("status", "object"),
            ("status.qa.**", "object"),
        ],
    )
    .mount(&[
        ("run.checks.*", CHECK_TEXT),
        ("status", QA_STATUS),
        ("status", UNTESTED_COMMITS),
        ("status.qa.checks.*", CHECK_TEXT),
    ])
    .short(&[
        check_short!("run.checks.*"),
        check_short!("status.qa.checks.*"),
    ]),
    json(
        &["review run start", "review pass start"],
        &[
            ("pass", "object"),
            ("pass.id", "string"),
            ("pass.kind", "string"),
            ("pass.base", "string|null"),
            ("pass.head", "string"),
            ("pass.cycle", "number"),
            ("pass.number", "number"),
            ("pass.tree", "string"),
            ("pass.dirty", "boolean"),
            ("pass.commit_count", "number"),
            ("pass.covered?", "array"),
            ("pass.range_patch_id", "string|null"),
            ("pass.head_patch_id", "string|null"),
            ("pass.partial", "boolean"),
            ("pass.reviewers", "array"),
            ("pass.reviewers.*.**", "object"),
            ("pass.started_at", "string"),
            ("pass.ended_at", "string|null"),
            ("pass.locked", "boolean"),
            ("pass.major_found", "boolean"),
            ("pass.killed", "array"),
            ("pass.killed.*.**", "object"),
            ("pass.risk?", "object"),
            ("pass.review?", "string"),
            ("already_reviewed", "object"),
            ("already_reviewed.commits", "array"),
            ("already_reviewed.head", "array"),
            ("already_reviewed.hint", "string|null"),
            ("already_reviewed.unreviewed", "array"),
        ],
    )
    .with(RUN_REF),
    json(
        &["review pass end"],
        &[
            ("pass", "object"),
            ("added", "array"),
            ("killed", "array"),
            ("pass.killed.*.scenario", "string"),
            ("pass.killed.*.evidence", "string|null"),
            ("pass.killed.*.tests_run", "array"),
        ],
    )
    .with(RUN_REF)
    .short(&[killed_short!("pass.killed.*")]),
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
    )
    .mount(&[("thread", THREAD)])
    .short(&[thread_short!("thread")]),
    json(&["review show", "qa show"], THREAD_VIEW).mount(&[("thread", THREAD)]),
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
    Shape {
        fields: &[("target", "string|null"), ("killed", "array")],
        ..list(&["review list"], "threads", THREAD)
    }
    .short(&[thread_short!("threads.*"), killed_short!("killed.*")]),
    json(
        &["qa list"],
        &[
            ("target", "string"),
            ("runs", "array"),
            ("checks", "array"),
            ("count", "number"),
            ("threads", "array"),
            ("threads.*.body", "string|null"),
        ],
    )
    .mount(&[("checks.*", CHECK_TEXT)])
    .short(&[&[("threads.*.body", Trim::Cut)], check_short!("checks.*")]),
    json(
        &["review packet"],
        &[
            ("path", "string"),
            ("range", "object"),
            ("range.base", "string|null"),
            ("range.head", "string|null"),
            ("bytes", "number"),
            ("files", "number"),
            ("reduced", "array"),
            ("reduced.*.path", "string"),
            ("reduced.*.reason", "string"),
            ("rules", "array"),
        ],
    ),
    json(
        &["review setup"],
        &[
            ("outcome", "string"),
            ("target", "object"),
            ("target.kind", "string"),
            ("target.given", "string|null"),
            ("target.url", "string|null"),
            ("target.branch", "string|null"),
            ("range", "object"),
            ("range.base", "string|null"),
            ("range.head", "string|null"),
            ("store", "object"),
            ("store.flags", "array"),
            ("store.review_from", "string|null"),
            ("worktree", "object|null"),
            ("worktree.path", "string"),
            ("worktree.branch", "string|null"),
            ("worktree.clean", "boolean"),
            ("reviews", "object|null"),
            ("reviews.reviewed", "boolean"),
            ("reviews.reviews_at_head", "number"),
            ("reviews.unreviewed_commits", "array"),
            ("reviews.open_threads", "array"),
            ("reviews.runs", "array"),
            ("pr", "object|null"),
            ("pr.number", "number"),
            ("pr.url", "string"),
            ("pr.title", "string"),
            ("pr.state", "string"),
            ("pr.draft", "boolean"),
            ("pr.head_branch", "string"),
            ("pr.base_branch", "string"),
            ("pr.head_sha", "string"),
            ("pr.author", "string"),
            ("pr.labels", "array"),
            ("pr.auto_merge", "string"),
            ("pr.auto_merge_method", "string|null"),
            ("pr.queue", "string|null"),
            ("pr.mergeable", "string"),
            ("pr.merge_state", "string"),
            ("pr.conflicts", "boolean"),
            ("pr.own", "boolean|null"),
            ("pr.squash", "string"),
            ("writing_prs", "array"),
            ("ci", "object|null"),
            ("ci.status", "string"),
            ("ci.reason", "string"),
            ("ci.head", "string|null"),
            ("ci.failed", "array"),
            ("ci.failed.*.name", "string"),
            ("ci.failed.*.url", "string"),
            ("ci.pending", "array"),
            ("ci.pending.*.name", "string"),
            ("ci.pending.*.url", "string"),
            ("issues", "array"),
            ("issues.*.key", "string"),
            ("issues.*.title", "string"),
            ("issues.*.url", "string|null"),
            ("changed", "object"),
            ("changed.lines", "number"),
            ("changed.files", "array"),
            ("changed.files.*.path", "string"),
            ("changed.files.*.added", "number"),
            ("changed.files.*.deleted", "number"),
            ("rules", "array"),
            ("packet", "object|null"),
            ("packet.path", "string"),
            ("packet.bytes", "number"),
            ("packet.reduced", "array"),
            ("unknown", "array"),
            ("unknown.*.fact", "string"),
            ("unknown.*.reason", "string"),
        ],
    ),
    json(&["review status"], STATUS)
        .mount(&[
            ("", STATUS_COMMITS),
            ("", STATUS_RUNS),
            ("", UNTESTED_COMMITS),
            ("qa.checks.*", CHECK_TEXT),
        ])
        .short(&[check_short!("qa.checks.*"), STATUS_SHORT]),
    Shape {
        also: &[
            ("pr", "object|null"),
            ("ci", "object|null"),
            ("pushed", "object|null"),
            ("landable", "object|null"),
        ],
        ..json(&["status"], STATUS)
    }
    .short(&[check_short!("qa.checks.*"), STATUS_SHORT])
    .mount(&[
        ("", STATUS_COMMITS),
        ("", STATUS_RUNS),
        ("", UNTESTED_COMMITS),
        ("qa.checks.*", CHECK_TEXT),
        ("pr", PR),
        ("ci", CI_STATE),
        ("pushed", PUSHED),
        ("pushed.report.pr", PUSHED_PR),
        ("landable", LANDABLE),
    ]),
    json(&["qa status"], QA_STATUS)
        .mount(&[
            ("", UNTESTED_COMMITS),
            ("", QA_COMMITS),
            ("qa.checks.*", CHECK_TEXT),
        ])
        .short(&[check_short!("qa.checks.*"), QA_STATUS_SHORT]),
    json(&["task show"], TASK),
    json(&["task create", "task edit"], TASK).short(&[TASK_SHORT]),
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
    )
    .short(&[killed_short!("killed")]),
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
    json(&["qa finding"], THREAD_RESULT)
        .mount(&[("thread", THREAD)])
        .short(&[thread_short!("thread")]),
    json(
        &["issue sync"],
        &[
            ("trackers?", "array"),
            ("dry_run?", "boolean"),
            ("push?", "object"),
        ],
    )
    .mount(&[("push.trackers.*.writes.*", DRY_WRITE)])
    .short(&[write_short!("push.trackers.*.writes.*")]),
    json(
        &["issue push"],
        &[("dry_run", "boolean"), ("trackers", "array")],
    )
    .mount(&[("trackers.*.writes.*", DRY_WRITE)])
    .short(&[write_short!("trackers.*.writes.*")]),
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
            ("file_modes?", "array"),
            ("deleted?", "array"),
            ("file_mode_count?", "number"),
            ("deleted_count?", "number"),
        ],
    )
    .short(&[&[("file_modes", Trim::Drop), ("deleted", Trim::Drop)]]),
    json(
        &["worktree setup"],
        &[
            ("pid?", "number"),
            ("status?", "string"),
            ("log?", "string"),
        ],
    ),
    list(
        &["task list"],
        "tasks",
        &[
            ("id", "string"),
            ("objective", "string"),
            ("revision", "number"),
            ("status", "string"),
            ("updated_at", "string"),
        ],
    )
    .short(&[&[("tasks.*.objective", Trim::Cut)]]),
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
    )
    .short(&[&[("objective", Trim::Cut)]]),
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
    json(&["issue status"], &[("trackers", "array")]).mount(&[
        ("trackers.*", ISSUE_TRACKER),
        ("trackers.*", ISSUE_TRACKER_COUNTS),
    ]),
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
        &[
            ("checks", "object"),
            ("checks.pushed?", "object"),
            ("checks.landable?", "object"),
            ("status", "number"),
        ],
    )
    .mount(&[
        ("checks.pushed", PUSHED),
        ("checks.pushed.report.pr", PUSHED_PR),
        ("checks.landable", LANDABLE),
    ]),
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
        ],
    )
    .with(CHECK_RAN),
    json(
        &["check list"],
        &[
            ("count", "number"),
            ("checks", "array"),
            ("warnings", "array"),
        ],
    )
    .with(CHECK_ROW),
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
    )
    .with(CHECK_ROW),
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
    )
    .with(CHECK_ROW),
    lines(
        &["ci wait"],
        &[
            ("event", "string"),
            ("occurred_at", "string"),
            ("target?", "string"),
            ("status?", "string"),
            ("reason?", "string"),
            ("checks?", "array"),
            ("detail?", "string"),
            ("results?", "array"),
        ],
    )
    .with(CI_STATE_KEYS)
    .mount(&[("results.*", CI_STATE_KEYS), ("results.*", WAIT_RESULT)]),
    lines(
        &["ci watch"],
        &[
            ("event", "string"),
            ("occurred_at", "string"),
            ("target?", "string"),
            ("kind?", "string"),
            ("status?", "string"),
            ("draft?", "boolean"),
            ("head?", "string"),
            ("base?", "object"),
            ("base.branch?", "string"),
            ("base.sha?", "string"),
            ("title?", "string"),
            ("labels?", "array"),
            ("reviewers?", "array"),
            ("conflicting?", "boolean|null"),
            ("comments?", "number"),
            ("reviews?", "number"),
            ("checks?", "object|array"),
            ("checks.status?", "string"),
            ("checks.reason?", "string|null"),
            ("reason?", "string"),
            ("detail?", "string"),
            ("results?", "array"),
        ],
    )
    .with(CI_STATE_KEYS)
    .mount(&[("", WATCH_CHANGE), ("results.*", WATCH_RESULT)])
    .short(&[WATCH_COMMENT_SHORT, WATCH_BODY_SHORT]),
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
    )
    .mount(&[("fixes.*", DOCTOR_FIX)]),
    list(
        &["ps"],
        "agents",
        &[
            ("harness", "string"),
            ("pid", "number"),
            ("name", "string|null"),
            ("kind", "string|null"),
            ("status", "string|null"),
            ("status_secs", "number|null"),
            ("waiting_for", "string|null"),
            ("cwd", "string|null"),
            ("session", "string|null"),
            ("note", "string|null"),
        ],
    )
    .with(AGENT_SPEND_AND_PLACE),
    Shape {
        fields: &[("warnings", "array")],
        ..list(
            &["worktree list"],
            "worktrees",
            &[
                ("path", "string"),
                ("branch", "string|null"),
                ("head", "string"),
                ("locked", "boolean"),
                ("missing?", "boolean"),
                ("detached?", "boolean"),
                ("unborn?", "boolean"),
                ("modified?", "number"),
                ("untracked?", "number"),
                ("ignored?", "number"),
                ("default_branch?", "string|null"),
                ("ahead?", "number|null"),
                ("behind?", "number|null"),
                ("merged?", "boolean|null"),
                ("repository", "string"),
                ("agents", "array"),
                ("agents.*.pid", "number"),
                ("agents.*.name", "string|null"),
                ("agents.*.status", "string|null"),
                ("agents.*.session", "string|null"),
            ],
        )
    },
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
        mounts: &[],
        trim: &[],
    }
}

const fn lines(commands: &'static [&'static str], fields: &'static [Field]) -> Shape {
    Shape {
        commands,
        kind: Kind::Lines,
        fields,
        rows: None,
        also: &[],
        mounts: &[],
        trim: &[],
    }
}

const fn text(commands: &'static [&'static str]) -> Shape {
    Shape {
        commands,
        kind: Kind::Text,
        fields: &[],
        rows: None,
        also: &[],
        mounts: &[],
        trim: &[],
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
        mounts: &[],
        trim: &[],
    }
}

impl Shape {
    /// This shape with field lists mounted below paths of its output.
    const fn mount(mut self, mounts: &'static [(&'static str, &'static [Field])]) -> Self {
        self.mounts = mounts;
        self
    }

    /// This shape with the fields that short output drops or cuts.
    const fn short(mut self, trim: &'static [&'static [Rule]]) -> Self {
        self.trim = trim;
        self
    }

    /// This shape with the fields `also` shared with another one.
    const fn with(mut self, also: &'static [Field]) -> Self {
        self.also = also;
        self
    }

    /// How short output treats the field at `path`: `dropped` or `cut`, `None` when it prints
    /// whole. A drop rule on an object covers the fields below it; a cut rule covers its own path only.
    pub fn short_form(&self, path: &str) -> Option<&'static str> {
        let path = path.trim_end_matches('?');
        self.trim
            .iter()
            .flat_map(|rules| rules.iter())
            .find(|(at, how)| {
                path == *at || (*how == Trim::Drop && path.starts_with(&format!("{at}.")))
            })
            .map(|(_, how)| match how {
                Trim::Drop => "dropped",
                Trim::Cut => "cut",
            })
    }

    /// Every path of the output with its type: the top-level fields, the mounted lists, and the
    /// rows of a list as `<plural>.*.<field>`.
    pub fn paths(&self) -> Vec<(String, &'static str)> {
        let mut paths: Vec<(String, &'static str)> = Vec::new();
        let mut add = |prefix: &str, fields: &[Field]| {
            for (path, kind) in fields {
                paths.push((format!("{prefix}{path}"), *kind));
            }
        };
        add("", self.fields);
        match self.rows {
            Some((plural, rows)) => {
                add("", &[("count", "number")]);
                add("", &[(plural, "array")]);
                add(&format!("{plural}.*."), rows);
                add(&format!("{plural}.*."), self.also);
            }
            None => add("", self.also),
        }
        for (at, fields) in self.mounts {
            if at.is_empty() {
                add("", fields);
            } else {
                add(&format!("{at}."), fields);
            }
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
        .map(|(path, kind)| match found.short_form(path) {
            Some(form) => json!({"path": path, "type": kind, "needs_full": form}),
            None => json!({"path": path, "type": kind}),
        })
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
