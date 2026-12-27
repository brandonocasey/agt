//! `agt pr`: one GitHub/GitLab/Forgejo-neutral command for the PR/MR of the current repository:
//! show, list, create, edit, merge behind a head-sha guard, pause or restore auto-merge, and
//! upload images for a body. The forge comes from the tracker of the origin remote, or the one
//! `--remote` or a PR/MR URL names; writes are refused where `push` is `off`. With `--local`,
//! the PR is a local branch. Its merge moves the local default branch (`local.rs`). Output is
//! JSON.

mod forgejo;
mod gates;
mod github;
mod gitlab;
mod intent;
mod lifecycle;
mod local;
mod memo;
mod provider;
mod remote;
mod upload;

use std::path::PathBuf;

use clap::{Args, Subcommand, ValueEnum};
use serde_json::{Value, json};

use self::lifecycle::Step;
use self::local::Local;
use self::provider::{At, Filter, NewPr, Outcome, Provider};
use self::remote::Remote;
use crate::core::config::Config;
use crate::core::error::{Error, ErrorKind, Result, fail, usage};
use crate::core::output::{self, Output, TIMED_OUT};
use crate::core::shape;
use crate::core::text::argument_or_stdin;
use crate::core::waiting::{Options, Wait};
use crate::forge::auto::Offline;
use crate::forge::parse_pr;
use crate::forge::transport::preview;
use crate::git::Repo;
use crate::store::model::{Forge, ReviewState};

pub use self::gates::{Gates, Review};

/// Show, list, create, edit and merge the PRs/MRs of this repository, on GitHub, GitLab or
/// Forgejo. With `--local`, merge local branches into the local default branch.
#[derive(Args)]
#[command(after_help = "\
Examples:
  agt pr show                         # the PR/MR of the current branch, as JSON
  agt pr list --mine --state all      # your PRs/MRs, newest first
  agt pr create --title \"Fix login\" --draft
  agt pr merge 123 --sha 3aa6857 --method squash   # refused when the head is another commit")]
pub struct Cli {
    /// Tracker to use: a git remote name or `host/repo` [default: the repository of a PR/MR
    /// URL, else the tracker of `origin`].
    #[arg(long, global = true)]
    remote: Option<String>,
    /// A local branch is the PR, addressed by its name. It merges into the local default
    /// branch. No tracker, network or push is involved. Never chosen automatically. `show` and
    /// `list` read local refs. `merge` takes `--method rebase` or none (fast-forward only). It
    /// never deletes a branch or work tree. `create`, `edit` and `upload` have nothing to
    /// store.
    #[arg(long, global = true, conflicts_with = "remote")]
    local: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum How {
    Merge,
    Squash,
    Rebase,
}

impl How {
    fn named(name: &str) -> Option<Self> {
        Self::from_str(name, true).ok()
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum State {
    Open,
    Merged,
    /// Closed without merging.
    Closed,
    All,
}

/// The flags of `create`.
#[derive(Args)]
struct CreateArgs {
    /// The PR/MR title.
    #[arg(long)]
    title: String,
    /// The body; `-` reads stdin.
    #[arg(long, default_value = "")]
    body: String,
    /// Target branch; default: the repository's default branch.
    #[arg(long)]
    base: Option<String>,
    /// Open it as a draft.
    #[arg(long)]
    draft: bool,
    #[command(flatten)]
    preview: DryRun,
}

/// The dry run of a command that writes to the forge.
#[derive(Args)]
struct DryRun {
    /// Print the requests it would send and send nothing. Checks that read the host still run.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum Switch {
    On,
    Off,
}

#[derive(Subcommand)]
enum Command {
    #[command(alias = "view")]
    /// One PR/MR as JSON: number, url, title, state (open, merged, closed), draft, head and base
    /// branch, head sha, author, labels, auto_merge (on, off, or unknown where the forge does not say) with its method, merge
    /// queue or train state, mergeable and conflicts.
    ///
    /// `mergeable` is mergeable, conflicting, blocked (checks, approvals, discussions, draft or
    /// behind: see `merge_state`) or unknown (the forge has not computed it yet).
    ///
    /// <NUMBER> is 12, #12, !12 or a PR/MR URL; without it, the PR/MR of --branch or of the
    /// current branch (an open one first, else the newest).
    Show {
        /// The PR/MR: 12, #12, !12 or a PR/MR URL [default: the current branch's].
        #[arg(value_name = "PR")]
        number: Option<String>,
        /// Head branch to look up instead of the current branch.
        #[arg(long, conflicts_with = "number")]
        branch: Option<String>,
    },
    /// PRs/MRs as `{count, prs: [...]}` of the `show` fields, newest first (at most `--limit`).
    ///
    /// `--author` and `--label` are sent to the host, so the rows are the newest that match.
    List {
        /// Only those you authored.
        #[arg(long, conflicts_with = "author")]
        mine: bool,
        /// Only those this user opened, by login (case does not matter).
        #[arg(long, value_name = "USER", value_parser = login)]
        author: Option<String>,
        /// Only those with this label; comma separated or repeated, and each MUST be on it. Case does not matter.
        #[arg(long, value_name = "LABEL", value_delimiter = ',', value_parser = crate::core::shape::non_blank_item)]
        label: Vec<String>,
        /// Only this head branch.
        #[arg(long)]
        branch: Option<String>,
        /// Which PRs/MRs: open, merged, closed (without merging) or all.
        #[arg(long, value_enum, default_value = "open")]
        state: State,
        /// Return at most this many (1 to 100).
        #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u32).range(1..=100))]
        limit: u32,
    },
    /// Open a PR/MR for the current branch, which must be pushed. Fails, printing it, when one
    /// is open already.
    Create(CreateArgs),
    #[command(alias = "update")]
    /// Change a PR/MR's title, body, labels, draft state or base branch; prints it afterwards.
    Edit {
        /// The PR/MR: 12, #12, !12 or a PR/MR URL.
        #[arg(value_name = "PR")]
        number: String,
        /// The new title.
        #[arg(long)]
        title: Option<String>,
        /// The body; `-` reads stdin.
        #[arg(long)]
        body: Option<String>,
        /// Target branch to merge into instead of the current one.
        #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
        base: Option<String>,
        /// A label to add; comma separated or repeated.
        #[arg(long = "add-label", value_name = "LABEL", value_delimiter = ',', value_parser = crate::core::shape::non_blank_item)]
        add_label: Vec<String>,
        /// A label to remove; comma separated or repeated.
        #[arg(long = "remove-label", value_name = "LABEL", value_delimiter = ',', value_parser = crate::core::shape::non_blank_item)]
        remove_label: Vec<String>,
        /// Convert to a draft; `--draft=false` marks it ready for review.
        #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true", value_name = "BOOL")]
        draft: Option<bool>,
        #[command(flatten)]
        preview: DryRun,
    },
    /// Close a PR/MR without merging it; prints it afterwards.
    ///
    /// One that is closed already is left as it is. A merged one is refused.
    Close {
        /// The PR/MR: 12, #12, !12 or a PR/MR URL.
        #[arg(value_name = "PR")]
        number: String,
        #[command(flatten)]
        preview: DryRun,
    },
    /// Open a closed PR/MR again; prints it afterwards.
    ///
    /// One that is open already is left as it is. A merged one is refused.
    Reopen {
        /// The PR/MR: 12, #12, !12 or a PR/MR URL.
        #[arg(value_name = "PR")]
        number: String,
        #[command(flatten)]
        preview: DryRun,
    },
    /// Post a comment on a PR/MR; prints `{number, url, commented}`.
    Comment {
        /// The PR/MR: 12, #12, !12 or a PR/MR URL.
        #[arg(value_name = "PR")]
        number: String,
        /// The comment; `-` reads stdin.
        #[arg(long)]
        body: String,
        #[command(flatten)]
        preview: DryRun,
    },
    /// Mark a draft PR/MR as ready for review; prints it afterwards.
    ///
    /// One that is not a draft is left as it is. Same as `edit --draft=false`.
    Ready {
        /// The PR/MR: 12, #12, !12 or a PR/MR URL.
        #[arg(value_name = "PR")]
        number: String,
        #[command(flatten)]
        preview: DryRun,
    },
    /// Host images on the forge and print JSON with each one's `file`, `url` and `markdown`;
    /// paste the Markdown into the body of `create` or `edit`.
    ///
    /// Takes png, jpg, jpeg, gif, webp and svg files. GitHub (github.com only) needs a user
    /// token, not an app or installation token. The images belong to the repository, not to a
    /// PR/MR. Forgejo is refused: it attaches an image only to an existing issue or comment.
    Upload {
        /// An image file to host.
        #[arg(required = true, value_name = "FILE")]
        files: Vec<PathBuf>,
        #[command(flatten)]
        preview: DryRun,
    },
    /// Merge only while the head is --sha (the forge enforces it too). Never deletes the branch
    /// or bypasses protections.
    ///
    /// With --auto, merge when checks pass; GitHub needs --method unless auto-merge was on, and
    /// merges a PR that can merge now at once, as gh does, unless its base requires a merge
    /// queue (then auto-merge queues it).
    /// Without --auto, a GitHub PR whose base requires a merge queue is added to the queue
    /// through auto-merge, so it needs --method too. GitLab cannot rebase on merge.
    ///
    /// With --local, <NUMBER> is the branch name. Without --auto it merges at once. With --auto
    /// it records an intent and polls every --interval (5 seconds), up to --timeout (270 seconds). It merges when four
    /// gates pass at the head. Checks: an `agt check run` pass for the tree. Review: no
    /// unreviewed commit and no open blocking finding. Approval: one at exactly the head. Lands:
    /// the branch can land. A gate that still fails exits 3, naming it. The intent is kept.
    ///
    /// When this call merges the PR/MR, each local issue that its title or body names after a
    /// closing keyword (`Fixes local-ab12cd`; one keyword per key) is closed and listed as
    /// `closed_issues`. Auto-merge that merges later closes nothing.
    Merge {
        /// The PR/MR: 12, #12, !12 or a PR/MR URL (with --local, the branch name).
        #[arg(value_name = "PR")]
        number: String,
        /// The head commit reviewed; the merge is refused when the PR/MR head differs.
        #[arg(long)]
        sha: String,
        /// How to merge: merge, squash or rebase.
        #[arg(long, value_enum)]
        method: Option<How>,
        /// Merge when checks pass instead of now.
        #[arg(long)]
        auto: bool,
        /// With `--local`, how long and how often the wait for the gates looks.
        #[command(flatten)]
        waiting: Options,
        #[command(flatten)]
        preview: DryRun,
    },
    /// Pause or restore auto-merge. `off` records the method it disables; `on` re-enables it
    /// with the same method (state: `agents/pr/auto-merge.json`). A queued PR/MR is refused.
    ///
    /// With --local, `off` clears the branch's intent and stops its waiting call (state:
    /// `agents/pr/local-auto-merge.json`). `on` waits on the gates as `merge --auto` does. It
    /// exits 3 when one still fails.
    AutoMerge {
        /// `on` re-enables auto-merge, `off` pauses it.
        #[arg(value_enum)]
        switch: Switch,
        /// The PR/MR: 12, #12, !12 or a PR/MR URL (with --local, the branch name).
        #[arg(value_name = "PR")]
        number: String,
        /// For `on`: the head to merge; default: the current head.
        #[arg(long)]
        sha: Option<String>,
        /// With `--local` and `on`, how long and how often the wait for the gates looks.
        #[command(flatten)]
        waiting: Options,
        #[command(flatten)]
        preview: DryRun,
    },
}

impl Command {
    /// The `--timeout` and `--interval` given; only the local auto-merge waits.
    fn waiting(&self) -> Options {
        match self {
            Self::Merge { waiting, .. } | Self::AutoMerge { waiting, .. } => *waiting,
            _ => Options::default(),
        }
    }

    fn dry_run(&self) -> bool {
        match self {
            Self::Create(CreateArgs { preview, .. })
            | Self::Edit { preview, .. }
            | Self::Upload { preview, .. }
            | Self::Merge { preview, .. }
            | Self::AutoMerge { preview, .. }
            | Self::Close { preview, .. }
            | Self::Reopen { preview, .. }
            | Self::Comment { preview, .. }
            | Self::Ready { preview, .. } => preview.dry_run,
            Self::Show { .. } | Self::List { .. } => false,
        }
    }
}

#[derive(Default, PartialEq)]
pub struct Changes {
    pub title: Option<String>,
    pub body: Option<String>,
    pub add_labels: Vec<String>,
    pub remove_labels: Vec<String>,
    /// `Some(true)` converts to a draft, `Some(false)` marks it ready.
    pub draft: Option<bool>,
    pub base: Option<String>,
}

impl Changes {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The labels `current` has after the removals and then the additions, each once; `None`
    /// when there is nothing to add or remove.
    pub fn merged_labels<'a>(&'a self, current: &'a [String]) -> Option<Vec<&'a String>> {
        if self.add_labels.is_empty() && self.remove_labels.is_empty() {
            return None;
        }
        let mut labels: Vec<&String> = current
            .iter()
            .filter(|label| !self.remove_labels.contains(label))
            .collect();
        for label in &self.add_labels {
            if !labels.contains(&label) {
                labels.push(label);
            }
        }
        Some(labels)
    }
}

/// What a provider keeps from reading a PR/MR for a later merge. The shared flow never looks
/// inside.
pub enum Native {
    Github {
        /// The base branch requires a merge queue.
        merge_queue: bool,
    },
    Gitlab {
        /// The MR squashes on merge.
        squash: bool,
    },
    /// The host keeps nothing: Forgejo, and the local provider.
    None,
}

/// A PR/MR as every subcommand reports it.
pub struct Pr {
    /// The forge's node id: GitHub's GraphQL id, GitLab's iid.
    pub id: String,
    pub number: Option<u64>,
    pub url: Option<String>,
    pub title: String,
    /// Not part of the JSON output; `merge` hands it on so issues it fixes can close.
    pub body: String,
    pub state: ReviewState,
    pub draft: bool,
    pub head_branch: String,
    pub base_branch: String,
    pub head_sha: String,
    pub author: String,
    pub labels: Vec<String>,
    /// The method auto-merge will use, when it is on.
    pub auto_merge: Option<String>,
    /// The host says whether auto-merge is on; Forgejo does not, so `auto_merge` is `None`
    /// whatever its state.
    pub auto_merge_known: bool,
    /// The merge queue or train state, when queued.
    pub queue: Option<String>,
    pub mergeable: String,
    pub merge_state: String,
    pub conflicts: bool,
    /// The head branch lives in this repository (not a fork).
    pub same_repo: bool,
    pub native: Native,
}

/// Value parser of `--author`: a login has no whitespace, which a host search would read as
/// another term.
fn login(raw: &str) -> std::result::Result<String, String> {
    if raw.is_empty() || raw.contains(char::is_whitespace) {
        return Err("a login is not empty and has no whitespace".to_owned());
    }
    Ok(raw.to_owned())
}

impl Pr {
    /// Whether `author` is none or the login that opened this PR/MR, and every one of `labels`
    /// is on it. Case does not matter for either.
    fn matches(&self, author: Option<&str>, labels: &[String]) -> bool {
        let by = author.is_none_or(|login| self.author.eq_ignore_ascii_case(login));
        let has = |label: &String| {
            self.labels
                .iter()
                .any(|own| own.eq_ignore_ascii_case(label))
        };
        by && labels.iter().all(has)
    }

    /// The number a forge request names; a forge PR/MR always has one.
    fn forge_number(&self) -> u64 {
        self.number.unwrap_or_default()
    }

    fn at(&self) -> At {
        match self.number {
            Some(number) => At::Number(number),
            None => At::Branch(self.head_branch.clone()),
        }
    }

    fn json(&self) -> Value {
        json!({
            "number": self.number,
            "url": self.url,
            "title": self.title,
            "state": self.state.as_str(),
            "draft": self.draft,
            "head_branch": self.head_branch,
            "base_branch": self.base_branch,
            "head_sha": self.head_sha,
            "author": self.author,
            "labels": self.labels,
            "auto_merge": match (self.auto_merge_known, self.auto_merge.is_some()) {
                (false, _) => "unknown",
                (true, true) => "on",
                (true, false) => "off",
            },
            "auto_merge_method": self.auto_merge,
            "queue": self.queue,
            "mergeable": self.mergeable,
            "merge_state": self.merge_state,
            "conflicts": self.conflicts,
        })
    }
}

/// The PR/MR `given` names, as `pr show` prints it, plus `squash`. That is `yes` when the PR/MR
/// itself says it merges by squash, else `unknown`.
pub fn facts(given: &str, gates: &dyn Gates) -> Result<Value> {
    let (repo, cli) = shown_cli(given)?;
    let provider = provider(&repo, &cli, gates)?;
    let pr = provider.view(&provider.at(given)?)?;
    let squash = pr.auto_merge.as_deref() == Some("squash")
        || matches!(pr.native, Native::Gitlab { squash: true });
    let mut facts = pr.json();
    facts["squash"] = json!(if squash { "yes" } else { "unknown" });
    Ok(facts)
}

/// Whether the repository of the PR/MR `given` merges by squash: `yes`, `no` or `unknown`.
pub fn repository_squash(given: &str, gates: &dyn Gates) -> Result<&'static str> {
    let (repo, cli) = shown_cli(given)?;
    provider(&repo, &cli, gates)?.repository_squash()
}

/// The repository and the arguments of `pr show <given>`.
fn shown_cli(given: &str) -> Result<(Repo, Cli)> {
    Offline::current().forbid("agt pr")?;
    let cli = Cli {
        remote: None,
        local: false,
        command: Command::Show {
            number: Some(given.to_owned()),
            branch: None,
        },
    };
    Ok((Repo::discover()?, cli))
}

/// The local provider for `--local`, else the provider for the selected tracker's forge.
fn provider<'a>(repo: &'a Repo, cli: &Cli, gates: &'a dyn Gates) -> Result<Box<dyn Provider + 'a>> {
    if cli.local {
        return Ok(Box::new(Local::new(
            repo,
            gates,
            cli.command.waiting().or(Wait::local_merge()),
        )?));
    }
    let config = Config::load_for_repo(repo)?;
    let given = match &cli.command {
        Command::Edit { number, .. }
        | Command::Merge { number, .. }
        | Command::AutoMerge { number, .. }
        | Command::Close { number, .. }
        | Command::Reopen { number, .. }
        | Command::Comment { number, .. }
        | Command::Ready { number, .. } => Some(number.as_str()),
        Command::Show { number, .. } => number.as_deref(),
        Command::List { .. } | Command::Create(_) | Command::Upload { .. } => None,
    };
    let pr_ref = given.map(parse_pr).transpose()?;
    let remote = Remote::connect(repo, &config, cli.remote.as_deref(), pr_ref.as_ref())?;
    Ok(match remote.origin.forge {
        Forge::Github => Box::new(github::Github(remote)),
        Forge::Gitlab => Box::new(gitlab::Gitlab(remote)),
        Forge::Forgejo => Box::new(forgejo::Forgejo(remote)),
    })
}

fn branch_of(repo: &Repo, branch: Option<String>) -> Result<String> {
    match branch {
        Some(branch) => Ok(branch),
        None => repo
            .current_branch()?
            .ok_or_else(|| Error::usage("HEAD is detached; pass --branch or a number")),
    }
}

/// Fails unless `pr` is open and its head is `sha`.
fn guard(pr: &Pr, sha: &str) -> Result<()> {
    if pr.state != ReviewState::Open {
        return fail(format!("{} is {}, not open", pr.at(), pr.state.as_str()));
    }
    if sha.len() < 7 || !pr.head_sha.starts_with(sha) {
        return fail(format!(
            "{} head is {}, not {sha}; inspect it again before merging",
            pr.at(),
            pr.head_sha
        ));
    }
    Ok(())
}

fn not_queued(pr: &Pr) -> Result<()> {
    match &pr.queue {
        Some(queue) => fail(format!(
            "{} is in a merge queue or train ({queue}); leave it untouched and do not push to its branch",
            pr.at()
        )),
        None => Ok(()),
    }
}

/// Runs the command; `gates` answers what the local auto-merge asks of other domains. Also
/// returns the title and body of a PR/MR that this call merged.
pub fn run(cli: Cli, gates: &dyn Gates) -> Result<(Output, Option<String>)> {
    if !cli.local {
        Offline::current().forbid("agt pr")?;
    }
    if cli.command.dry_run() {
        if cli.local {
            return usage("--dry-run previews forge requests; --local sends none");
        }
        preview::start();
    }
    if cli.command.waiting().given() && !cli.local {
        return usage("--timeout and --interval wait on a local auto-merge; use them with --local");
    }
    let repo = Repo::discover()?;
    let provider = provider(&repo, &cli, gates)?;
    let mut merged_text = None;
    let output = execute(&*provider, &repo, cli.command, &mut merged_text)?;
    Ok((output, merged_text))
}

fn execute(
    provider: &dyn Provider,
    repo: &Repo,
    command: Command,
    merged_text: &mut Option<String>,
) -> Result<Output> {
    let shown = |pr: Pr| Ok(Output::Json(pr.json()));
    match command {
        Command::Show {
            number: given,
            branch,
        } => {
            if let Some(given) = given {
                return shown(provider.view(&provider.at(&given)?)?);
            }
            let branch = branch_of(repo, branch)?;
            let Some(found) = provider.of_branch(&branch)? else {
                return Err(Error::of(
                    ErrorKind::NotFound,
                    format!("no PR/MR for branch {branch} in {}", provider.place()),
                ));
            };
            shown(provider.view(&found.at())?)
        }
        Command::List {
            mine,
            author,
            label,
            branch,
            state,
            limit,
        } => {
            let found = provider.list(&Filter {
                mine,
                author: author.as_deref(),
                labels: &label,
                ..Filter::on(branch.as_deref(), state)
            })?;
            let rows = found
                .iter()
                .filter(|pr| pr.matches(author.as_deref(), &label))
                .take(limit as usize)
                .map(Pr::json)
                .collect();
            Ok(Output::Json(shape::list("prs", rows)))
        }
        Command::Create(args) => create(provider, repo, args),
        Command::Upload { files, .. } => {
            no_text(provider, "upload")?;
            upload::run(provider, &files)
        }
        Command::Edit {
            number: given,
            title,
            body,
            base,
            add_label,
            remove_label,
            draft,
            ..
        } => {
            let changes = Changes {
                title,
                body,
                add_labels: add_label,
                remove_labels: remove_label,
                draft,
                base,
            };
            update(provider, &given, changes)
        }
        Command::Merge {
            number: given,
            sha,
            method,
            auto,
            ..
        } => {
            writable(provider, "agt pr merge")?;
            let at = provider.at(&given)?;
            let current = provider.view(&at)?;
            guard(&current, &sha)?;
            if current.draft {
                return fail(format!("{at} is a draft; mark it ready first"));
            }
            let outcome = if auto {
                provider.enable_auto(&current, &current.head_sha, method)
            } else {
                provider.merge(&current, &current.head_sha, method)
            };
            if preview::active() {
                return previewed(outcome);
            }
            let outcome = outcome?;
            let after = provider.view(&at)?;
            if after.state == ReviewState::Merged {
                *merged_text = Some(provider.merged_text(&current, &after));
            }
            settle(outcome, after.json())
        }
        Command::Close { number, .. } => lifecycle::set_state(provider, &number, Step::Close),
        Command::Reopen { number, .. } => lifecycle::set_state(provider, &number, Step::Reopen),
        Command::Comment { number, body, .. } => lifecycle::comment(provider, &number, &body),
        Command::Ready { number, .. } => lifecycle::ready(provider, &number),
        Command::AutoMerge {
            switch,
            number: given,
            sha,
            ..
        } => {
            writable(provider, "agt pr auto-merge")?;
            let at = provider.at(&given)?;
            let current = provider.view(&at)?;
            not_queued(&current)?;
            let acted = match switch {
                Switch::Off => {
                    pause(provider, &current, &at).map(|changed| (changed, Outcome::Done))
                }
                Switch::On => restore(provider, &current, &at, sha.as_deref()),
            };
            if preview::active() {
                return previewed(acted);
            }
            let (changed, outcome) = acted?;
            let now = provider.view(&at)?;
            let on = now.auto_merge.is_some();
            let readable = now.auto_merge_known;
            // Turning auto-merge on merges at once when the checks already passed.
            let merged =
                matches!(switch, Switch::On) && changed && now.state == ReviewState::Merged;
            if merged {
                *merged_text = Some(provider.merged_text(&current, &now));
            }
            if readable && changed && !merged && on == matches!(switch, Switch::Off) {
                return fail(format!(
                    "auto-merge is still {} on {at} after the change",
                    if on { "on" } else { "off" }
                ));
            }
            if matches!(switch, Switch::On) && readable {
                provider.forget(&at)?;
            }
            settle(
                outcome,
                json!({"changed": changed, "merged": merged, "pr": now.json()}),
            )
        }
    }
}

/// `create`: opens a PR/MR for the current branch, or with `--dry-run` prints the request.
fn create(provider: &dyn Provider, repo: &Repo, args: CreateArgs) -> Result<Output> {
    let CreateArgs {
        title,
        body,
        base,
        draft,
        ..
    } = args;
    writable(provider, "agt pr create")?;
    no_text(provider, "create")?;
    let body = argument_or_stdin(&body, "body")?;
    let branch = branch_of(repo, None)?;
    if let Some(open) = provider
        .list(&Filter::on(Some(&branch), State::Open))?
        .into_iter()
        .find(|pr| pr.same_repo)
    {
        output::print(Output::Json(open.json()))?;
        return fail(format!(
            "branch {branch} already has {}: {}",
            open.forge_number(),
            open.url.as_deref().unwrap_or_default()
        ));
    }
    let base = match base {
        Some(base) => base,
        None => {
            let full = repo.find_default_branch(None)?.ok_or_else(|| {
                Error::usage("cannot find the default branch; pass --base <branch>")
            })?;
            crate::git::branch_name(&full).to_owned()
        }
    };
    let made = provider.create(&NewPr {
        head: &branch,
        base: &base,
        title: &title,
        body: &body,
        draft,
    });
    if preview::active() {
        return previewed(made);
    }
    Ok(Output::Json(provider.view(&made?)?.json()))
}

/// Applies `changes` to the PR/MR `given` names and prints it as it reads afterwards.
fn update(provider: &dyn Provider, given: &str, mut changes: Changes) -> Result<Output> {
    writable(provider, "agt pr edit")?;
    no_text(provider, "edit")?;
    if changes.is_empty() {
        return usage(
            "nothing to update: pass --title, --body, --base, --add-label, --remove-label or --draft",
        );
    }
    let at = provider.at(given)?;
    let current = provider.view(&at)?;
    // Forgejo reports success for a merged PR, saves the other fields, and keeps its base.
    if changes.base.is_some() && current.state == ReviewState::Merged {
        return fail(format!("{at} is merged; its base cannot change"));
    }
    changes.body = changes
        .body
        .map(|text| argument_or_stdin(&text, "body"))
        .transpose()?;
    let written = provider.update(&current, &changes);
    if preview::active() {
        return previewed(written);
    }
    written?;
    Ok(Output::Json(provider.view(&at)?.json()))
}

/// Refuses `what` where writes are switched off. A dry run writes nothing, so it is allowed.
fn writable(provider: &dyn Provider, what: &str) -> Result<()> {
    if preview::active() {
        return Ok(());
    }
    provider.allow_write(what)
}

/// The dry-run report of a write step; see [`preview::report`].
fn previewed<T>(written: Result<T>) -> Result<Output> {
    Ok(Output::Json(preview::report(written)?))
}

/// Fails for a provider with nothing to store a title, body or label in.
fn no_text(provider: &dyn Provider, what: &str) -> Result<()> {
    match provider.capabilities().no_text {
        Some(why) => fail(format!("agt pr {what} is not available: {why}")),
        None => Ok(()),
    }
}

/// Turns auto-merge off after recording its method; false when it was off already.
fn pause(provider: &dyn Provider, pr: &Pr, at: &At) -> Result<bool> {
    let before = provider.recorded(at)?;
    let Some(method) = provider.auto_method(pr, before.as_deref()) else {
        return Ok(false);
    };
    provider.record(at, &method)?;
    if provider.disable_auto(pr)? {
        return Ok(true);
    }
    // Nothing was scheduled: drop the record this call made, not one an earlier pause left.
    if before.is_none() {
        provider.forget(at)?;
    }
    Ok(false)
}

/// Turns auto-merge back on with the recorded method; false when it is on already.
fn restore(
    provider: &dyn Provider,
    pr: &Pr,
    at: &At,
    sha: Option<&str>,
) -> Result<(bool, Outcome)> {
    if pr.auto_merge.is_some() && !provider.capabilities().resumes_auto_merge {
        return Ok((false, Outcome::Done));
    }
    let Some(method) = provider.recorded(at)? else {
        return fail(format!(
            "no paused auto-merge is recorded for {at}; enable it with `{}`",
            provider.enable_auto_command(at, pr)
        ));
    };
    let sha = sha.unwrap_or(&pr.head_sha);
    guard(pr, sha)?;
    let outcome = provider.enable_auto(pr, &pr.head_sha, How::named(&method))?;
    Ok((true, outcome))
}

/// Prints `shown`. A timed-out wait for gates fails with the gate names and the timeout
/// status. The auto-merge the provider left is kept.
fn settle(outcome: Outcome, shown: Value) -> Result<Output> {
    let Outcome::Pending(gates) = outcome else {
        return Ok(Output::Json(shown));
    };
    output::print(Output::Json(shown))?;
    let waiting = gates.join("; ");
    Ok(Output::Failure(
        Error::of(
            ErrorKind::Timeout,
            format!(
                "not merged yet, waiting on: {waiting}\nthe auto-merge is kept: run the command or `auto-merge on` again to keep waiting"
            ),
        ),
        TIMED_OUT,
    ))
}
