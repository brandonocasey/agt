use std::path::PathBuf;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use clap_complete::Shell;

use crate::branch;
use crate::check;
use crate::ci;
use crate::cleanup;
use crate::config;
use crate::core::error::{Result, ctx, usage};
use crate::core::help;
use crate::core::output::{self, Format, Output, pick};
use crate::core::shape;
use crate::doctor;
use crate::issue;
use crate::pr;
use crate::review;
use crate::schema;
use crate::secrets;
use crate::sessions;
use crate::task;
use crate::wait;
use crate::worktree;

mod complete;
mod review_setup;
mod status;

/// Tools for coding agents.
#[derive(Parser)]
#[command(name = "agt", version, about)]
pub struct Cli {
    #[command(flatten)]
    offline: crate::forge::auto::Offline,
    /// Run as if started in DIR, like `git -C`. Relative path arguments are taken from it.
    #[arg(short = 'C', long, global = true, value_name = "DIR")]
    directory: Option<PathBuf>,
    /// Print only this field of a JSON result: a dotted path such as `run` or `thread.id`.
    /// Strings print raw, numbers and booleans as text, objects and arrays as compact JSON.
    /// Name several paths, comma separated, to print one line each.
    /// `*` maps the rest of a path over an array (`issues.*.key`). `--pick` fails on a command that prints text.
    #[arg(long, global = true, value_name = "PATH")]
    pick: Option<String>,
    /// How to print the result: `json`, `table` or `text`. Left out, a pipe gets JSON; a terminal
    /// gets the table where one exists. A command with no text form always prints JSON.
    #[arg(long, global = true, value_enum, value_name = "FORMAT")]
    format: Option<Format>,
    /// Same as `--format json`.
    #[arg(long, global = true)]
    json: bool,
    /// Print long text whole: bodies, request arguments and stored records.
    /// By default a command prints counts, ids, titles and one-line summaries.
    /// A JSON result that left something out carries `"trimmed": true`.
    /// `agt schema` marks the fields that need `--full`.
    #[arg(long, global = true)]
    full: bool,
    /// The subcommands named on the command line, such as `issue push`.
    #[arg(skip)]
    command_path: String,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Local PR/MR-style review threads.
    Review(Box<review::cli::Cli>),
    /// What was tested, where, and what came up: QA checks and threads beside the review.
    Qa(Box<review::cli::QaCli>),
    /// Review and QA state, and the PR/MR, checks, pushed and landable state, of a PR/MR, worktree or branch; every open PR/MR with `--all`.
    Status(Box<review::cli::StatusCli>),
    /// Durable task records.
    Task(task::cli::Cli),
    /// Pushed and landable checks for a branch (`check`).
    Branch(branch::Cli),
    /// Cached test and lint runs: skip a command that already passed on the same git tree.
    Check(check::Cli),
    /// Wait for PR, MR, commit and run checks, list failures, read job logs, retry jobs.
    Ci(ci::Cli),
    /// Local issues with optional GitHub, GitLab and Forgejo sync.
    Issue(issue::Cli),
    /// Delete stale reviews, issues, tasks, locks and backups across every repository.
    Cleanup(cleanup::Cli),
    /// GitHub, GitLab or Forgejo PRs/MRs, or local branches with `--local`. Commands: show,
    /// list, create, edit, close, reopen, comment, ready, merge (behind a head-sha guard), pause auto-merge, upload images.
    Pr(pr::Cli),
    /// Cost, context, tool, cache, error and friction reports from agent transcripts, and search of what you typed.
    Sessions(sessions::Cli),
    /// Claude Code sessions and Codex processes running now: status, directory, branch, model, context, cost.
    Ps(sessions::live::Cli),
    /// Worktrees: create, prepare, port, list, remove after a backup, restore.
    Worktree(worktree::Cli),
    /// Scan for leaked credentials without printing them.
    ///
    /// Reads tracked and unignored text files (binary files are skipped). Prints `path:line rule`
    /// per hit (`--json`: `{count, findings}` with path, line, rule), never the matched text. Exit 0 when clean,
    /// 1 on any match, 6 on an error. A line containing `agt-secrets: allow` is skipped.
    Secrets(secrets::Cli),
    /// The settings agt reads and whether its config files are valid: show, check.
    Config(config::Cli),
    /// The JSON shape a command prints: each field's path and type.
    Schema(schema::Cli),
    /// Check that this host and repository are set up for agt. Changes nothing unless `--fix --yes` is given; exit 0 ok or warnings only, 1 a check failed.
    Doctor(doctor::Cli),
    /// Wait for a path, file text, process or check, up to `--timeout` seconds (exit 3). With no condition, sleep `--timeout` seconds.
    Wait(wait::Cli),
    /// Print a completion script for a shell (bash, zsh, fish, elvish or powershell) to stdout.
    ///
    /// Needs no repository and no network. Load it from the shell's startup file, such as
    /// `source <(agt completions zsh)` in zsh.
    Completions {
        /// The shell to generate the script for.
        #[arg(required_unless_present = "list", conflicts_with = "list")]
        shell: Option<Shell>,
        /// Print the live values the script completes, one per line, instead of a script.
        #[arg(long, value_enum)]
        list: Option<complete::Kind>,
    },
}

/// What the local auto-merge asks of the check and review domains. `pr` MUST NOT import them.
struct DomainGates;

impl pr::Gates for DomainGates {
    fn checked(&self, head: &str) -> Result<bool> {
        check::passed_at(head)
    }

    fn review(&self, branch: &str, head: &str, target: &str) -> Result<pr::Review> {
        let found = review::commands::branch_review(branch, head, target)?;
        Ok(pr::Review {
            reviewed: found.reviewed,
            unreviewed: found.unreviewed,
            blocking: found.blocking,
            approved: found.approved,
        })
    }
}

pub fn run(cli: Cli) -> Result<Output> {
    output::choose(cli.format, cli.json, cli.pick.is_some(), cli.full);
    cli.offline.install();
    crate::core::cwd::record_start();
    if let Some(directory) = &cli.directory {
        std::env::set_current_dir(directory)
            .map_err(ctx(format!("cannot change to {}", directory.display())))?;
    }
    let rules = schema::find(&cli.command_path).map_or(&[][..], |shape| shape.trim);
    let output = short(shaped(dispatch(cli.command)?), rules);
    Ok(match &cli.pick {
        Some(path) => pick(output, path),
        None => output,
    })
}

/// The command tree with the examples, exit codes and hidden flags of [`help::finish`].
pub fn command() -> clap::Command {
    help::finish(Cli::command())
}

/// Parses `args` against [`command`].
pub fn try_parse<I, T>(args: I) -> std::result::Result<Cli, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let mut matches = command().try_get_matches_from(args)?;
    let mut names = Vec::new();
    let mut level = &matches;
    while let Some((name, next)) = level.subcommand() {
        names.push(name.to_owned());
        level = next;
    }
    let mut cli = Cli::from_arg_matches_mut(&mut matches)?;
    cli.command_path = names.join(" ");
    Ok(cli)
}

/// `output` with the long fields of `rules` dropped or cut (see [`output::shorten`]).
fn short(output: Output, rules: &[&[output::Rule]]) -> Output {
    match output {
        Output::Json(mut value) => {
            for group in rules {
                output::shorten(&mut value, group);
            }
            Output::Json(value)
        }
        Output::Report(inner, code) => Output::Report(Box::new(short(*inner, rules)), code),
        other => other,
    }
}

/// `output` with every time key in the one form (see [`shape::times`]).
fn shaped(output: Output) -> Output {
    match output {
        Output::Json(value) => Output::Json(shape::times(value)),
        Output::Report(inner, code) => Output::Report(Box::new(shaped(*inner)), code),
        other => other,
    }
}

/// The completion script of every command `agt` has, for `shell`, with the live-value hooks.
fn completion_script(shell: Shell) -> Result<String> {
    let mut script = Vec::new();
    clap_complete::generate(shell, &mut command(), "agt", &mut script);
    let mut text = String::from_utf8(script).map_err(ctx("read the completion script"))?;
    text.push_str(&complete::wrapper(shell));
    Ok(text)
}

fn completions(shell: Option<Shell>, list: Option<complete::Kind>) -> Result<Output> {
    if let Some(kind) = list {
        let values = kind.values()?;
        return Ok(Output::Text(
            values.iter().map(|value| format!("{value}\n")).collect(),
        ));
    }
    let Some(shell) = shell else {
        return usage("completions needs a shell or --list");
    };
    completion_script(shell).map(Output::Text)
}

fn dispatch(command: Command) -> Result<Output> {
    match command {
        Command::Review(args) => match &args.command {
            review::cli::Command::Setup(setup) => review_setup::run(&args.selection, setup),
            _ => review::commands::run(*args),
        },
        Command::Qa(args) => review::commands::run_qa(*args),
        Command::Status(args) => {
            let subject = status::Subject::of(&args);
            let selection = args.selection.clone();
            Ok(status::with_forge(
                review::commands::run_status(*args)?,
                &subject,
                selection,
            ))
        }
        Command::Task(args) => task::cli::run(args),
        Command::Branch(args) => branch::run(args),
        Command::Check(args) => check::run(args),
        Command::Ci(args) => ci::run(args),
        Command::Issue(args) => issue::run(args),
        Command::Pr(args) => {
            let (output, merged) = pr::run(args, &DomainGates)?;
            Ok(match merged {
                Some(text) => issue::close_fixed(output, &text),
                None => output,
            })
        }
        Command::Cleanup(args) => cleanup::run(args),
        Command::Sessions(args) => sessions::run(args),
        Command::Ps(args) => sessions::live::run(args),
        Command::Worktree(args) => worktree::run(args),
        Command::Secrets(args) => secrets::run(args),
        Command::Doctor(args) => doctor::run(args, &completion_script),
        Command::Config(args) => config::run(args),
        Command::Schema(args) => schema::run(args),
        Command::Wait(args) => wait::run(args),
        Command::Completions { shell, list } => completions(shell, list),
    }
}

#[cfg(test)]
mod tests {
    use super::try_parse;

    /// Parses `line` and reports its error text.
    fn parses(line: &str) -> Result<(), String> {
        let args = std::iter::once("agt").chain(line.split_whitespace());
        try_parse(args)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// D1: each old verb, flag and argument form still parses, hidden from the help.
    #[test]
    fn every_old_name_still_parses() {
        let old = [
            "pr view 12",
            "pr update 12 --title t",
            "task update fix --revision 1",
            "issue discard local-ab12cd",
            "worktree remove feat/x",
            "worktree backups rm abc123",
            "worktree backups abc123",
            "worktree backups",
            "worktree trust --list",
            "worktree trust --remove",
            "worktree create feat/x --base main",
            "cleanup --count",
            "cleanup --only reviews",
            "cleanup --only reviews --only issues",
            "ci retry 5 --all",
            "review pass start --kind full --base HEAD",
            "sessions search --query hello",
            "sessions search --session abc",
            "issue --remote origin list",
            "issue comment local-ab12cd hello",
            "ci wait 123",
            "ci wait pipeline:123",
            "ci failures 123",
            "pr merge 12 --sha 3aa6857",
        ];
        for line in old {
            assert_eq!(parses(line), Ok(()), "{line}");
        }
    }

    #[test]
    fn the_new_names_parse() {
        let new = [
            "pr show 12",
            "pr edit 12 --title t",
            "pr list --state closed --limit 5",
            "task edit fix --revision 1",
            "issue delete local-ab12cd",
            "issue comment local-ab12cd --body hello",
            "worktree delete feat/x",
            "worktree backups delete abc123",
            "worktree backups show abc123",
            "worktree backups list --limit 3",
            "worktree trust list",
            "worktree trust remove feat/x",
            "worktree create feat/x --from main",
            "cleanup count",
            "cleanup --kind reviews,issues",
            "ci retry 5 --all-jobs",
            "review pass start --kind full --since HEAD",
            "sessions show abc",
            "sessions coverage",
            "issue --tracker origin list",
        ];
        for line in new {
            assert_eq!(parses(line), Ok(()), "{line}");
        }
    }

    #[test]
    fn a_negative_ci_limit_is_a_usage_error() {
        assert!(parses("ci failures 5 --limit -1").is_err());
        assert!(parses("ci failures 5 --limit 0").is_err());
    }
}
