use clap::{Args, Subcommand, ValueEnum};

#[derive(Args)]
#[command(after_help = "\
Examples:
  agt issue create --title \"Login fails\" --body \"Steps to reproduce\" --add-label bug
  agt issue list --pending            # issues with queued changes
  agt issue comment 1 \"Fixed in the next release\"
  agt issue sync                      # pull, then push queued changes where `push` allows")]
pub struct Cli {
    /// Only this tracker: a git remote name, its key (`gh-github.com-owner-repo`) or `owner/repo`.
    #[arg(
        long,
        alias = "remote",
        global = true,
        value_name = "NAME|KEY|OWNER/REPO"
    )]
    pub tracker: Option<String>,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Pull what changed on every issue tracker (each with its `scope`, `involved` by default),
    /// then push queued changes to each tracker whose `push` is `manual` or `auto`. With `push`
    /// `off`, the default, only the pull happens and the changes stay local.
    Sync {
        /// Pull nothing and list the writes the push would send, as `push --dry-run` does.
        #[arg(long)]
        dry_run: bool,
    },
    /// List the local issues.
    List(ListArgs),
    /// Show one issue with its comments, links and queued changes.
    Show {
        /// `owner/repo#12`, `#12`, `12` or `local-xxxx`.
        key: String,
    },
    /// Per tracker: counts, queued changes, conflicts and errors. Never writes.
    Status,
    /// Link an issue to a PR/MR or a branch, locally; `--pr --comment` also queues a comment
    /// naming the PR/MR.
    Link(LinkArgs),
    /// Queue a comment, or with `--private` keep a note that is never sent.
    Comment {
        /// `owner/repo#12`, `#12`, `12` or `local-xxxx`.
        key: String,
        /// The comment; `-` reads stdin. Same as `--body`.
        #[arg(required_unless_present = "body", conflicts_with = "body")]
        text: Option<String>,
        /// The comment; `-` reads stdin.
        #[arg(long)]
        body: Option<String>,
        /// Keep it as a local note on the issue instead of queueing it.
        #[arg(long)]
        private: bool,
    },
    /// Queue a new issue.
    Create(CreateArgs),
    /// Queue changes to issue fields or its parent.
    Edit(EditArgs),
    /// Queue closing an issue: the same as `edit --state closed`.
    Close {
        /// `owner/repo#12`, `#12`, `12` or `local-xxxx`.
        key: String,
        /// Why it closed (GitHub only).
        #[arg(long, value_enum)]
        reason: Option<Reason>,
    },
    /// Queue reopening an issue: the same as `edit --state open`.
    Reopen {
        /// `owner/repo#12`, `#12`, `12` or `local-xxxx`.
        key: String,
    },
    /// Drop every queued, unpushed change of one issue; a never-pushed issue is removed. Local only.
    #[command(alias = "discard")]
    Delete {
        /// `owner/repo#12`, `#12`, `12` or `local-xxxx`.
        key: String,
        /// Confirm the delete. Without it, print what would be dropped and change nothing.
        #[arg(long)]
        yes: bool,
    },
    /// Only push: send queued changes to each tracker whose `push` is `manual` or `auto`
    /// (`[issues]`, `[sync]` or the `[[tracker]]`); with `off`, the default, they stay local.
    Push {
        /// List the writes without sending anything; `--full` adds each request's arguments and body.
        #[arg(long)]
        dry_run: bool,
        /// Send local values that conflict with a newer remote value.
        #[arg(long)]
        force: bool,
    },
}

impl Command {
    /// `close` and `reopen` as the `edit` they stand for.
    pub fn into_edit(self) -> Self {
        let (key, state, reason) = match self {
            Self::Close { key, reason } => (key, State::Closed, reason),
            Self::Reopen { key } => (key, State::Open, None),
            other => return other,
        };
        Self::Edit(EditArgs {
            key,
            state: Some(state),
            reason,
            ..EditArgs::default()
        })
    }
}

#[derive(Args, Default)]
pub struct ListArgs {
    /// Default `open`, or `all` with `--text`, `--pr`, `--branch`, `--title` or `--parent`.
    #[arg(long, value_enum)]
    pub state: Option<StateFilter>,
    /// Only issues with every label given; comma separated or repeated.
    #[arg(long, value_name = "LABEL", value_delimiter = ',', value_parser = crate::core::shape::non_blank_item)]
    pub label: Vec<String>,
    /// Only issues assigned to every login given; comma separated or repeated.
    #[arg(long, value_name = "LOGIN", value_delimiter = ',', value_parser = crate::core::shape::non_blank_item)]
    pub assignee: Vec<String>,
    /// Only issues opened by this login.
    #[arg(long)]
    pub author: Option<String>,
    /// Return at most this many issues.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    pub limit: Option<u32>,
    /// Only direct children of this issue; includes closed children unless --state says otherwise.
    #[arg(long, value_name = "KEY")]
    pub parent: Option<String>,
    /// Only issues with queued changes.
    #[arg(long)]
    pub pending: bool,
    /// Only issues whose title, body, comments or notes contain the text; adds `matched`.
    #[arg(long)]
    pub text: Option<String>,
    /// Only issues linked to this PR/MR number or URL; adds `via`. With `--branch` or
    /// `--title`, an issue that matches any of the three is kept.
    #[arg(long)]
    pub pr: Option<String>,
    /// Only issues tied to this branch name; adds `via`.
    #[arg(long)]
    pub branch: Option<String>,
    /// The PR/MR title: only issues its references such as `#12` name; adds `via`.
    #[arg(long)]
    pub title: Option<String>,
}

#[derive(Clone, Copy, ValueEnum, PartialEq, Eq)]
pub enum StateFilter {
    Open,
    Closed,
    All,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum State {
    Open,
    Closed,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Reason {
    Completed,
    NotPlanned,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::NotPlanned => "not_planned",
        }
    }
}

#[derive(Args)]
pub struct LinkArgs {
    /// `owner/repo#12`, `#12`, `12` or `local-xxxx`.
    pub key: String,
    /// The PR/MR number or URL to link.
    #[arg(long, group = "target")]
    pub pr: Option<String>,
    /// The branch name to link.
    #[arg(long, group = "target")]
    pub branch: Option<String>,
    /// With `--pr`: also queue the comment `Linked: <url>`, once per PR/MR.
    #[arg(long)]
    pub comment: bool,
}

#[derive(Args)]
pub struct CreateArgs {
    /// Create a child of this issue, in the same tracker. GitLab children become Tasks.
    #[arg(long, value_name = "KEY")]
    pub parent: Option<String>,
    /// The issue title.
    #[arg(long)]
    pub title: String,
    /// The body; `-` reads stdin.
    #[arg(long, default_value = "")]
    pub body: String,
    #[command(flatten)]
    pub lists: Lists,
}

/// The label and assignee additions `create` and `edit` share.
#[derive(Args, Default)]
pub struct Lists {
    /// A label to add; comma separated or repeated.
    #[arg(
        long = "add-label",
        alias = "label",
        value_name = "LABEL",
        value_delimiter = ',',
        value_parser = crate::core::shape::non_blank_item
    )]
    pub add_labels: Vec<String>,
    /// A login to assign; comma separated or repeated.
    #[arg(
        long = "add-assignee",
        alias = "assignee",
        value_name = "LOGIN",
        value_delimiter = ',',
        value_parser = crate::core::shape::non_blank_item
    )]
    pub add_assignees: Vec<String>,
}

#[derive(Args, Default)]
pub struct EditArgs {
    /// `owner/repo#12`, `#12`, `12` or `local-xxxx`.
    pub key: String,
    /// Set or replace the parent issue, in the same tracker.
    #[arg(long, value_name = "KEY", conflicts_with = "remove_parent")]
    pub parent: Option<String>,
    /// Remove the parent relationship.
    #[arg(long)]
    pub remove_parent: bool,
    /// The new title.
    #[arg(long)]
    pub title: Option<String>,
    /// The body; `-` reads stdin.
    #[arg(long)]
    pub body: Option<String>,
    /// Open or close the issue.
    #[arg(long, value_enum)]
    pub state: Option<State>,
    /// Why it closed (GitHub only); needs `--state closed`.
    #[arg(long, value_enum, requires = "state")]
    pub reason: Option<Reason>,
    #[command(flatten)]
    pub lists: Lists,
    /// A label to remove; comma separated or repeated.
    #[arg(long = "remove-label", value_name = "LABEL", value_delimiter = ',', value_parser = crate::core::shape::non_blank_item)]
    pub remove_labels: Vec<String>,
    /// A login to unassign; comma separated or repeated. Removals apply first, so one call can
    /// swap a single assignee.
    #[arg(long = "remove-assignee", value_name = "LOGIN", value_delimiter = ',', value_parser = crate::core::shape::non_blank_item)]
    pub remove_assignees: Vec<String>,
}
