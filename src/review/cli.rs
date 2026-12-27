use std::path::PathBuf;

use clap::{ArgGroup, Args, Subcommand, ValueEnum};

use crate::core::harness::Identity;
use crate::store::model::{
    CheckKind, Outcome, PassKind, Risk, Severity, Side, TaskType, ThreadType, Triage,
};

/// Which target a command works on, and the branch its merge-base is taken against.
#[derive(Args, Clone, Default)]
pub struct Selection {
    /// Use this stored target key instead of the current branch.
    #[arg(long, global = true, conflicts_with = "range")]
    pub target: Option<String>,
    /// Use a commit (`<rev>`) or a range (`<from>..<to>`) instead of the current branch.
    #[arg(long, global = true)]
    pub range: Option<String>,
    /// Branch the merge-base is taken against [default: origin/HEAD, then main or master].
    #[arg(long, global = true, value_name = "REF")]
    pub default_branch: Option<String>,
}

#[derive(Args)]
#[command(after_help = "\
Examples:
  agt review pass start --kind full --reviewers reviewers.json
  agt review comment --body 'Needs a test' --path src/lib.rs --line 12
  agt review list --open
  agt review resolve h1 --fixed abc1234
  agt review status")]
pub struct Cli {
    #[command(flatten)]
    pub selection: Selection,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Start or end a review run.
    Run {
        #[command(subcommand)]
        action: RunAction,
    },
    /// Start, end or abort a review pass inside a run.
    Pass {
        #[command(subcommand)]
        action: PassAction,
    },
    /// Move a reviewer finding to the killed list.
    Finding {
        #[command(subcommand)]
        action: FindingAction,
    },
    /// Open a new thread.
    Comment(CommentArgs),
    /// Add a comment to a thread.
    Reply(ReplyArgs),
    /// Rewrite a comment. `publish` sends the edit of a posted one.
    Edit(EditArgs),
    /// Delete a comment. `publish` sends the delete of a posted one;
    /// an unposted opener takes its thread along.
    Delete(DeleteArgs),
    /// Resolve, triage or reopen a thread.
    Resolve(ResolveArgs),
    /// Write one file with a change's diffs, changed functions and rules, for reviewers.
    Packet(PacketArgs),
    /// Print what a review of a PR/MR, branch, commit, range or the work tree needs to start.
    ///
    /// One JSON result: `outcome` (`ready`, `empty` or `skip`), the store flags, the range, a
    /// matching worktree, reviews and open threads, PR/MR facts, CI jobs, linked issues,
    /// changed paths, rule files and the packet. A fact that cannot be read is listed in
    /// `unknown`. It fetches commits and syncs the PR/MR into the local store. With
    /// `--packet-dir` it writes the packet of a `ready` review. It never posts, creates a
    /// worktree or runs checks.
    Setup(SetupArgs),
    /// List threads and killed findings.
    List(ListArgs),
    /// Show a thread, killed finding, run (`rv-xxxx`) or pass (`rv-xxxx.c1p0`).
    Show {
        /// What to show: a thread, killed finding, run or pass id.
        id: String,
    },
    /// Report what is reviewed at a head. Never writes, unless `--sync` imports the PR/MR first.
    Status(StatusArgs),
    /// Refresh every review already in the local store from its tracker, then publish them where
    /// `push` is `manual` or `auto` (with `off`, the default, work stays local). Never imports
    /// a new PR/MR on its own: `--pr` starts a review of one, `--remote` limits the refresh to
    /// one tracker.
    Sync(SyncArgs),
    /// Approve the head, then publish: the same as `publish --approve`.
    Approve(ApproveArgs),
    /// Only push: post local findings, replies, resolves and final records to an own PR/MR. Sends
    /// only when `push` is `manual` or `auto` for the tracker (`[pull_requests]`, `[sync]` or
    /// the `[[tracker]]` in the configuration); with `off`, the default, work stays local.
    Publish {
        /// Print every payload without posting anything. With `--approve` the approval is still
        /// recorded locally.
        #[arg(long)]
        dry_run: bool,
        /// Allow a PR/MR authored by someone else; `--only` then names the threads to post.
        #[arg(long)]
        not_own: bool,
        #[command(flatten)]
        scope: PublishScope,
        #[command(flatten)]
        approval: ApprovalArgs,
    },
}

impl Command {
    /// The command that does the same work: `approve` is `publish --approve` and `run start`
    /// is `pass start --kind full`.
    pub fn canonical(self) -> Self {
        match self {
            Self::Approve(ApproveArgs {
                dry_run,
                not_own,
                scope,
                details,
            }) => Self::Publish {
                dry_run,
                not_own,
                scope,
                approval: ApprovalArgs {
                    approve: true,
                    details,
                },
            },
            Self::Run {
                action: RunAction::Start(start),
            } => Self::Pass {
                action: PassAction::Start {
                    run: None,
                    kind: PassKind::Full,
                    start,
                },
            },
            other => other,
        }
    }
}

/// The flags of `sync`, for `agt review` and `agt qa`.
#[derive(Args)]
pub struct SyncArgs {
    /// Sync this PR/MR (number or URL), starting a local review if there is none [default:
    /// every stored review].
    #[arg(long)]
    pub pr: Option<String>,
    /// Tracker to use: a git remote name or `host/repo`. Plain `sync` refreshes every stored
    /// review; `--remote` limits it to that tracker's. With `--pr` the default is the
    /// tracker of `origin`.
    #[arg(long)]
    pub remote: Option<String>,
    /// Pull nothing and print every payload the push would post, as `publish --dry-run` does.
    #[arg(long)]
    pub dry_run: bool,
}

/// The threads of which PR/MR `publish` posts.
#[derive(Args)]
pub struct PublishScope {
    /// Post only these thread ids (comma-separated) and their replies and resolves.
    #[arg(long, value_delimiter = ',', value_parser = crate::core::shape::non_blank_item)]
    pub only: Vec<String>,
    /// PR/MR number or URL [default: the PR/MR whose head is the current branch].
    #[arg(long)]
    pub pr: Option<String>,
    /// Tracker to use: a git remote name or `host/repo` [default: the tracker of `origin`].
    #[arg(long)]
    pub remote: Option<String>,
}

/// Which target a status report covers and how it prints.
#[derive(Args)]
pub struct ReportArgs {
    /// A PR/MR (`12`, `#12`, `!12` or its URL), a worktree (directory name or path) or a branch
    /// [default: the current branch].
    #[arg(value_name = "PR|BRANCH|PATH")]
    pub name: Option<String>,
    /// List every open PR/MR, and local targets with no PR/MR, instead of one target.
    #[arg(long)]
    pub all: bool,
    /// With `--all`: list at most this many PRs/MRs, oldest first.
    #[arg(long, value_name = "N", requires = "all", value_parser = clap::value_parser!(u32).range(1..))]
    pub limit: Option<u32>,
}

/// What a status report evaluates and how it prints.
#[derive(Args)]
pub struct StatusArgs {
    /// Commit to evaluate instead of the current head and work tree. Any commit works, even
    /// on a branch target.
    #[arg(long)]
    pub head: Option<String>,
    /// Print only the review NAME's view of the head, such as `code` or `writing`.
    /// It lists `reviewed`, `reviews_at_head`, `last_reviewed_head`, `review_from` and
    /// `unreviewed_commits`.
    #[arg(long, value_name = "NAME", conflicts_with = "all")]
    pub review: Option<String>,
    #[command(flatten)]
    pub sync: SyncFirst,
    #[command(flatten)]
    pub report: ReportArgs,
}

/// `agt status`: review and QA state of a PR/MR, worktree or branch, or of every open PR/MR.
#[derive(Args)]
#[command(after_help = "\
Examples:
  agt status
  agt status 12
  agt status --all
  agt status --sync --json")]
pub struct StatusCli {
    #[command(flatten)]
    pub selection: Selection,
    #[command(flatten)]
    pub status: StatusArgs,
}

/// Import the PR/MR before a read, so the report is not stale.
#[derive(Args)]
pub struct SyncFirst {
    /// Pull the PR/MR of this branch (or `--pr`) first; unlike `sync`, this may start a review.
    #[arg(long)]
    pub sync: bool,
    /// With `--sync`, the PR/MR number or URL [default: the PR/MR whose head is the branch].
    #[arg(long, requires = "sync", value_name = "PR")]
    pub pr: Option<String>,
    /// With `--sync`, the tracker: a git remote name or `host/repo` [default: the tracker of
    /// `origin`].
    #[arg(long, requires = "sync", value_name = "REMOTE")]
    pub remote: Option<String>,
}

#[derive(Subcommand)]
pub enum RunAction {
    /// Start a run and its first full pass: the same as `pass start --kind full` without `--run`.
    Start(StartArgs),
    /// End a run, record patch-ids for committed work and prune old targets.
    End {
        /// The run to end [default: the target's only open run].
        #[arg(long)]
        run: Option<String>,
        /// Reveal findings the blind reviewers agreed with, for the final record.
        #[arg(long, requires = "reveal_disagree")]
        reveal_agree: Option<u32>,
        /// Reveal findings the blind reviewers disagreed with, for the final record.
        #[arg(long, requires = "reveal_agree")]
        reveal_disagree: Option<u32>,
        /// Repaired head of a range or commit target: a descendant of its end [default: the end].
        #[arg(long)]
        head: Option<String>,
        /// What the main session spent, as a JSON array of `{"role", "tokens",
        /// "duration_ms", "tool_uses"}` (roles such as `fix`, `manual`, `main`), from a file
        /// or `-` for stdin.
        #[arg(long, value_name = "FILE")]
        usage: Option<PathBuf>,
    },
}

/// What a pass records about its review: the flags of `pass start` and `run start` that do not
/// name the run or the kind.
#[derive(Args)]
pub struct StartArgs {
    /// Commit the reviewed delta starts at [default: merge-base for full, previous pass head otherwise].
    #[arg(long, value_name = "COMMIT", alias = "base")]
    pub since: Option<String>,
    /// JSON array of reviewers, from a file or `-` for stdin.
    #[arg(long, value_name = "FILE")]
    pub reviewers: Option<PathBuf>,
    /// Reviewed head of a range or commit target, such as a fix: a descendant of its end
    /// [default: the end].
    #[arg(long)]
    pub head: Option<String>,
    /// Kind of work under review (run-level: the pass that starts the run sets it; a later
    /// pass may repeat it, never change it).
    #[arg(long, value_enum)]
    pub task_type: Option<TaskType>,
    /// Risk tier of the reviewed head; stored on this pass, since a new head can change it.
    #[arg(long, value_enum)]
    pub risk: Option<Risk>,
    /// Model that implemented the work, such as `claude-sonnet-5-5` (run-level, like
    /// `--task-type`).
    #[arg(long, value_name = "MODEL")]
    pub implementer: Option<String>,
    /// A related issue on the host (`owner/repo#12`, `#12` or `12`) the summary names
    /// (run-level, like `--task-type`).
    #[arg(long, value_name = "ISSUE")]
    pub issue: Option<String>,
    /// Review the pass belongs to: a lowercase letter, then lowercase letters, digits or
    /// hyphens.
    /// The top-level status fields count `code` only; see `status --review`.
    #[arg(long, value_name = "NAME")]
    pub review: Option<String>,
    /// A commit of the target's range this pass counts as reviewed; comma separated or repeated.
    #[arg(long, value_name = "SHA", value_delimiter = ',', value_parser = crate::core::shape::non_blank_item)]
    pub cover: Vec<String>,
    /// Print which of the requested commits earlier passes already reviewed, and start
    /// nothing.
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Subcommand)]
pub enum PassAction {
    /// Start a pass and record what it reviews. A full pass without `--run` starts the run too.
    Start {
        /// Run to add the pass to [default for `--kind full`: a new run].
        #[arg(long)]
        run: Option<String>,
        /// What the pass covers: `full` starts a run; the others continue it.
        #[arg(long, value_enum)]
        kind: PassKind,
        #[command(flatten)]
        start: StartArgs,
    },
    /// Delete the open pass of a run, such as one started on the wrong range; it counts for
    /// nothing. A run left without passes is removed too.
    Abort {
        /// The run [default: the target's only open run].
        #[arg(long)]
        run: Option<String>,
        /// The open pass [default: the run's open pass].
        #[arg(long)]
        pass: Option<String>,
        /// Confirm. Without it, print the plan and change nothing.
        #[arg(long)]
        yes: bool,
    },
    /// End a pass.
    End {
        /// The run [default: the target's only open run].
        #[arg(long)]
        run: Option<String>,
        /// The pass to end, such as `rv-7k2m.c1p0`.
        #[arg(long)]
        pass: String,
        /// Freeze the pass's findings (blind review lock).
        #[arg(long)]
        lock: bool,
        /// Add these findings first: JSON from a file or `-` for stdin, an array or
        /// `{"findings": [...], "usage": [...]}`; each finding names its `reviewer` or takes
        /// `--reviewer`.
        #[arg(long, value_name = "FILE")]
        findings: Option<PathBuf>,
        /// Reviewer of findings that name none.
        #[arg(long, requires = "findings")]
        reviewer: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum FindingAction {
    /// Move a surviving finding to its pass's killed list (allowed on a locked pass).
    Kill {
        /// The finding to kill, such as `rv-7k2m.c1p0.f3`.
        id: String,
        /// Why it is not a real finding.
        #[arg(long)]
        reason: String,
        /// Confirm. Without it, print the plan and change nothing.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Args)]
pub struct AuthorArgs {
    /// Human author login [default: git user.name].
    #[arg(long)]
    pub author: Option<String>,
    /// A stored reviewer, as `<run>.<pass>.<reviewer>` (`rv-7k2m.c1p0.r1`) or a bare id that
    /// one open pass has. It fills model, effort, harness and session.
    #[arg(long, value_name = "ID")]
    pub reviewer: Option<String>,
    #[command(flatten)]
    pub identity: Identity,
}

impl AuthorArgs {
    /// Whether any author flag is given.
    pub fn is_set(&self) -> bool {
        self.author.is_some() || self.names_agent()
    }

    /// Whether any agent flag is given.
    pub fn names_agent(&self) -> bool {
        self.reviewer.is_some() || self.identity != Identity::default()
    }
}

#[derive(Args)]
pub struct CommentArgs {
    /// Comment text, or `-` for stdin.
    #[arg(long)]
    pub body: String,
    /// What kind of thread this is.
    #[arg(long = "type", value_enum, default_value = "comment")]
    pub kind: ThreadType,
    /// How serious it is.
    #[arg(long, value_enum)]
    pub severity: Option<Severity>,
    /// File the thread is anchored to; omit for a general comment.
    #[arg(long)]
    pub path: Option<String>,
    /// Line in the new version of the file.
    #[arg(long)]
    pub line: Option<u32>,
    /// Line in the old version of the file, for a deleted line.
    #[arg(long)]
    pub old_line: Option<u32>,
    /// Which side of the diff the line is on.
    #[arg(long, value_enum)]
    pub side: Option<Side>,
    /// First line of a multi-line range ending at the line.
    #[arg(long)]
    pub start_line: Option<u32>,
    /// Commit the line numbers refer to [default: HEAD, or the work tree when dirty].
    #[arg(long)]
    pub commit: Option<String>,
    /// A related issue on the host (`owner/repo#12`, `#12` or `12`) the posted text names.
    #[arg(long, value_name = "ISSUE")]
    pub issue: Option<String>,
    #[command(flatten)]
    pub author: AuthorArgs,
}

#[derive(Args)]
pub struct QaCommentArgs {
    #[command(flatten)]
    pub comment: CommentArgs,
    /// Check the comment is about, as `qa-xxxx.k1`.
    #[arg(long, value_name = "CHECK")]
    pub check: Option<String>,
}

#[derive(Args)]
pub struct ReplyArgs {
    /// Thread to reply to, such as `h1`.
    pub id: String,
    /// Reply text, or `-` for stdin.
    #[arg(long)]
    pub body: String,
    /// Keep the reply in the store only; `publish` never posts it.
    #[arg(long)]
    pub local: bool,
    #[command(flatten)]
    pub author: AuthorArgs,
}

#[derive(Args)]
pub struct EditArgs {
    /// Comment to change, such as `h1/c2`. One imported from the host is read-only.
    pub id: String,
    /// New text, or `-` for stdin.
    #[arg(long)]
    pub body: String,
}

#[derive(Args)]
pub struct DeleteArgs {
    /// Comment to remove, such as `h1/c2`. One imported from the host is read-only.
    pub id: String,
    /// Confirm the delete. Without it, print the plan and change nothing.
    #[arg(long)]
    pub yes: bool,
    /// Same as `--yes`.
    #[arg(long, hide = true)]
    pub force: bool,
}

#[derive(Args)]
#[command(group = ArgGroup::new("outcome")
    .args(["fixed", "not_fixed", "rejected", "stale", "answered", "issue", "triage"]))]
pub struct ResolveArgs {
    /// Threads to change, all in one write.
    #[arg(required = true)]
    pub ids: Vec<String>,
    /// Fixed in this commit: triage `fixed`, resolution `fixed <sha>`, and a reply
    /// "✅ Fixed in <sha> <subject>." linking the commit unless `--reply` gives other text.
    #[arg(long, value_name = "SHA")]
    pub fixed: Option<String>,
    /// A fix check found it not fixed: reopen with `not fixed: <reason>` and a reply
    /// "❌ Not fixed: <reason>." unless `--reply` gives other text.
    #[arg(long, value_name = "REASON")]
    pub not_fixed: Option<String>,
    /// Won't fix (wrong, or not worth it): resolve with `rejected: <reason>` and a
    /// reply "🚫 Won't fix: <reason>." unless `--reply` gives other text.
    #[arg(long, value_name = "REASON")]
    pub rejected: Option<String>,
    /// Left for a follow-up issue on the host (`owner/repo#12`, `#12` or `12`): resolve with
    /// `moved to <issue>` and a reply "📋 Moved to <issue>." unless `--reply` gives other text.
    #[arg(long, value_name = "ISSUE")]
    pub issue: Option<String>,
    /// The code the thread names is gone: triage `stale`, resolve, and reply
    /// "➖ No longer applies: the code changed." unless `--reply` gives other text.
    #[arg(long)]
    pub stale: bool,
    /// Resolve as answered, with the reply "💬 Answered above." unless `--reply` gives other text.
    #[arg(long)]
    pub answered: bool,
    /// Only record the triage: `valid` or `question` (a question holds the thread).
    #[arg(long, value_enum)]
    pub triage: Option<Verdict>,
    /// Also add this reply to each thread, or `-` for stdin.
    #[arg(long)]
    pub reply: Option<String>,
    #[command(flatten)]
    pub author: AuthorArgs,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Verdict {
    Valid,
    Question,
}

impl From<Verdict> for Triage {
    fn from(verdict: Verdict) -> Self {
        match verdict {
            Verdict::Valid => Self::Valid,
            Verdict::Question => Self::Question,
        }
    }
}

/// `publish --approve`: record an approval of the head, then publish it with the rest.
#[derive(Args)]
pub struct ApprovalArgs {
    /// Approve the head first: record an approval (reused for the same head), then publish.
    /// It posts no comment, except as `--formal` says; the summary headline shows it. Refused
    /// while a bug, requirement or question is open.
    #[arg(long)]
    pub approve: bool,
    /// With `--approve`: how the approval reads and who approves.
    #[command(flatten)]
    pub details: ApprovalDetails,
}

/// What an approval says and who gives it.
#[derive(Args)]
pub struct ApprovalDetails {
    /// Also submit the host's approval (GitHub and Forgejo APPROVE review, GitLab
    /// approve). GitHub and Forgejo block approval of your own PR. There it posts a COMMENT review
    /// with the approval text instead. When GitLab blocks approval, it posts the text as a comment.
    #[arg(long)]
    pub formal: bool,
    /// The approval text kept in the store and posted only in that COMMENT
    /// review or comment, or `-` for stdin [default: "Approved at <sha>."].
    #[arg(long)]
    pub body: Option<String>,
    #[command(flatten)]
    pub author: AuthorArgs,
}

impl ApprovalDetails {
    /// Whether any flag of an approval is given.
    pub fn is_set(&self) -> bool {
        self.formal || self.body.is_some() || self.author.is_set()
    }
}

/// `approve`: `publish --approve`, with the approval flags.
#[derive(Args)]
pub struct ApproveArgs {
    /// Print every payload without posting anything. The approval is still recorded locally.
    #[arg(long)]
    pub dry_run: bool,
    /// Allow a PR/MR authored by someone else; `--only` then names the threads to post.
    #[arg(long)]
    pub not_own: bool,
    #[command(flatten)]
    pub scope: PublishScope,
    #[command(flatten)]
    pub details: ApprovalDetails,
}

#[derive(Args)]
pub struct SetupArgs {
    /// A PR/MR number or URL, a branch, a commit or a range `<a>..<b>` [default: the work tree
    /// when it is dirty, else the current branch]. A branch whose head is the head of your open
    /// PR/MR is that PR/MR.
    #[arg(value_name = "TARGET")]
    pub subject: Option<String>,
    /// Write the review packet as `<DIR>/packet-<short head>.md`.
    #[arg(long, value_name = "DIR")]
    pub packet_dir: Option<PathBuf>,
    /// Report `skip` for your own PR/MR that is reviewed, with no unreviewed commit and no open
    /// thread.
    #[arg(long)]
    pub skip_reviewed: bool,
}

#[derive(Args)]
pub struct PacketArgs {
    /// `<a>..<b>` or `<a>...<b>` [default: the work tree against HEAD, with untracked files].
    // Not `range`: clap would share the value with the global `--range`.
    #[arg(value_name = "RANGE")]
    pub revisions: Option<String>,
    /// The file to write; an existing one is replaced.
    #[arg(long, value_name = "PATH")]
    pub output: PathBuf,
    /// Cut context, then diffs, largest first, to fit. The header, index and rules are never cut.
    #[arg(long, value_name = "BYTES", default_value_t = 200_000)]
    pub max_bytes: usize,
}

#[derive(Args)]
pub struct ListArgs {
    /// Show at most this many threads.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    pub limit: Option<u32>,
    /// Only open threads, as `status` counts them: unresolved, still on the host, and not
    /// another person's general comment.
    #[arg(long)]
    pub open: bool,
    /// Only findings of this run.
    #[arg(long)]
    pub run: Option<String>,
    /// Only findings of this cycle of `--run`.
    #[arg(long, requires = "run")]
    pub cycle: Option<u32>,
    /// Map anchors to this commit, such as a fix after a range's end [default: the target's
    /// head].
    #[arg(long)]
    pub head: Option<String>,
    #[command(flatten)]
    pub sync: SyncFirst,
}

/// `agt qa`: what was tested, where, and what came up, stored with the review threads.
#[derive(Args)]
#[command(after_help = "\
Examples:
  agt qa run start --env os=macos
  agt qa check --name 'login with an expired password' --outcome fail
  agt qa finding --check qa-7k2m.k1 --type bug --severity high --body 'No error shown'
  agt qa status")]
pub struct QaCli {
    #[command(flatten)]
    pub selection: Selection,
    #[command(subcommand)]
    pub command: QaCommand,
}

#[derive(Subcommand)]
pub enum QaCommand {
    /// Start or end a QA run.
    Run {
        #[command(subcommand)]
        action: QaRunAction,
    },
    /// Record one tested scenario and its outcome at the current state.
    Check(CheckArgs),
    /// Open a thread for something a check found.
    Finding(QaFindingArgs),
    /// Add a QA comment, as `agt review comment` does; `--check` ties it to a check.
    Comment(QaCommentArgs),
    /// Reply to a thread as QA, as `agt review reply` does.
    Reply(ReplyArgs),
    /// Rewrite a QA comment's text, as `agt review edit` does.
    Edit(EditArgs),
    /// Delete a QA comment, as `agt review delete` does.
    Delete(DeleteArgs),
    /// Resolve, triage or reopen a QA thread, as `agt review resolve` does.
    Resolve(ResolveArgs),
    /// List the latest outcome of every check and the QA threads.
    List(QaListArgs),
    /// Show a QA run (`qa-xxxx`), check (`qa-xxxx.k1`) or thread.
    Show {
        /// What to show: a QA run, check or thread id.
        id: String,
    },
    /// Report the latest outcome of each check at a head and whether QA can approve. Never writes.
    Status {
        /// Commit to evaluate instead of the current head and work tree.
        #[arg(long)]
        head: Option<String>,
        #[command(flatten)]
        sync: SyncFirst,
        #[command(flatten)]
        report: ReportArgs,
    },
    /// Refresh the stored reviews from their tracker, then publish, as `agt review sync` does.
    Sync(SyncArgs),
    /// Approve the head for QA. Refused with no checks, a failing, blocked or stale check, or an
    /// open bug, requirement or question found by a check. Sends no host approval.
    Approve,
    /// Post local QA and review items to an own PR/MR, as `agt review publish` does.
    Publish {
        /// Print every payload without posting anything.
        #[arg(long)]
        dry_run: bool,
        /// Allow a PR/MR authored by someone else; `--only` then names the threads to post. The
        /// summary, with its QA section, is never posted there.
        #[arg(long)]
        not_own: bool,
        #[command(flatten)]
        scope: PublishScope,
    },
}

/// What `qa list` shows.
#[derive(Args)]
pub struct QaListArgs {
    /// Show at most this many threads.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    pub limit: Option<u32>,
    /// Only open threads, as `status` counts them.
    #[arg(long)]
    pub open: bool,
    /// Only the checks and threads of this QA run.
    #[arg(long, value_name = "RUN")]
    pub run: Option<String>,
}

#[derive(Subcommand)]
pub enum QaRunAction {
    /// Start a QA run; prints its id.
    Start {
        /// Environment fact every check of the run shares, as `key=value` (repeatable).
        #[arg(long, value_name = "KEY=VALUE")]
        env: Vec<String>,
        /// Who tests [default: git user.name].
        #[command(flatten)]
        tester: AuthorArgs,
        /// Model that implemented the work under test, such as `claude-sonnet-5-5`.
        #[arg(long, value_name = "MODEL")]
        implementer: Option<String>,
        /// 1 is the first QA after the implementer handed back; 2 and up retest after fixes.
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
        round: Option<u32>,
        /// A related issue on the host (`owner/repo#12`, `#12` or `12`) the summary names.
        #[arg(long, value_name = "ISSUE")]
        issue: Option<String>,
    },
    /// End a QA run.
    End {
        /// The run to end [default: the target's only open QA run].
        #[arg(long)]
        run: Option<String>,
        /// What the session spent, as a JSON array of `{"role", "tokens", "duration_ms",
        /// "tool_uses"}`, from a file or `-` for stdin.
        #[arg(long, value_name = "FILE")]
        usage: Option<PathBuf>,
    },
}

#[derive(Args)]
pub struct CheckArgs {
    /// The QA run [default: the target's only open QA run].
    #[arg(long)]
    pub run: Option<String>,
    /// What was tested, such as `login with an expired password`. A later check of the same
    /// name replaces this one.
    #[arg(long)]
    pub name: String,
    /// What happened when the check ran.
    #[arg(long, value_enum)]
    pub outcome: Outcome,
    /// How the check was run.
    #[arg(long, value_enum, default_value = "manual")]
    pub kind: CheckKind,
    /// The steps taken, or `-` for stdin.
    #[arg(long)]
    pub steps: Option<String>,
    /// The command an automated check ran.
    #[arg(long)]
    pub command: Option<String>,
    /// Environment fact that adds to or overrides the run's, as `key=value` (repeatable).
    #[arg(long, value_name = "KEY=VALUE")]
    pub env: Vec<String>,
    /// Screenshot or log path, or URL (repeatable). Only URLs are posted.
    #[arg(long)]
    pub evidence: Vec<String>,
    /// A note on the check, such as what was tried.
    #[arg(long)]
    pub note: Option<String>,
    /// A related issue on the host (`owner/repo#12`, `#12` or `12`) the summary names.
    #[arg(long, value_name = "ISSUE")]
    pub issue: Option<String>,
}

#[derive(Args)]
pub struct QaFindingArgs {
    /// The check that found it, such as `qa-7k2m.k1`.
    #[arg(long)]
    pub check: String,
    /// What kind of finding this is.
    #[arg(long = "type", value_enum)]
    pub kind: ThreadType,
    /// Required for a bug.
    #[arg(long, value_enum)]
    pub severity: Option<Severity>,
    /// What happened, or `-` for stdin.
    #[arg(long)]
    pub body: String,
    /// A related issue on the host (`owner/repo#12`, `#12` or `12`) the posted text names.
    #[arg(long, value_name = "ISSUE")]
    pub issue: Option<String>,
    /// Who found it [default: the run's tester].
    #[command(flatten)]
    pub author: AuthorArgs,
}
