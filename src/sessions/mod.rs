//! `agt sessions`: cost, time, tool, cache, error and friction reports from Claude Code and Codex
//! transcripts, and the search of what was typed in them.

mod agents;
mod events;
mod fmt;
mod hooks;
mod index;
pub mod live;
mod prices;
mod source;
mod spend;
mod timing;
mod tools;

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use clap::{Args, Subcommand, ValueEnum};
use serde_json::Value;

use crate::core::clock;
use crate::core::duration;
use crate::core::error::{Result, fail, usage};
use crate::core::harness::Harness;
use crate::core::local;
use crate::core::output::{self, Output};

/// Cost, time, tools, cache gaps, errors, friction, sub-agent spawns and hook context from Claude Code and Codex transcripts in
/// `~/.claude*/projects` and `~/.codex`. Prices are built in;
/// `$XDG_CONFIG_HOME/agt/model-prices.json` (override: `AGT_PRICES`) changes them per model. Scratch and probe projects
/// are skipped unless `--scratch` is given. `search` keeps a private index of the transcripts
/// to find sessions and what was typed in them.
#[derive(Args)]
#[command(after_help = "\
Examples:
  agt sessions report --days 7                        # cost, time, tools, cache gaps, errors, friction
  agt sessions report --sections cost --by project    # one table, grouped by project
  agt sessions search --query \"agt wait\" --limit 5   # what you typed, in any session
  agt sessions show SESSION_ID                        # the transcripts and turn count of one session
  agt sessions coverage                               # what the search index covers")]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print selected reports with one transcript scan.
    Report(ReportArgs),
    /// Search indexed human turns by text.
    Search(index::SearchArgs),
    /// Print the transcripts and turn count of one session.
    Show {
        /// The exact session id.
        #[arg(value_name = "SESSION")]
        session: String,
    },
    /// Print what the search index covers.
    Coverage,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Which {
    All,
    Claude,
    Codex,
}

impl Which {
    fn includes(self, harness: Harness) -> bool {
        matches!(
            (self, harness),
            (Self::All, _) | (Self::Claude, Harness::Claude) | (Self::Codex, Harness::Codex)
        )
    }
}

#[derive(Args)]
struct Common {
    /// Look back this many days.
    #[arg(long, default_value_t = 30)]
    days: i64,
    /// Start date, YYYY-MM-DD; overrides --days.
    #[arg(long)]
    since: Option<String>,
    /// Only projects whose directory name contains this text.
    #[arg(long)]
    project: Option<String>,
    /// Include scratch and probe projects.
    #[arg(long)]
    scratch: bool,
    /// Transcript root; repeat for several. Default: every Claude Code profile's
    /// `projects` and Codex's session directories.
    #[arg(long, value_name = "DIR")]
    root: Vec<String>,
    /// Rows per table.
    #[arg(long, default_value_t = 25)]
    limit: usize,
    /// Which harness's transcripts to read.
    #[arg(long, value_enum, default_value_t = Which::All)]
    harness: Which,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ErrorKind {
    Error,
    Denial,
}

#[derive(Clone, Copy, ValueEnum)]
enum Section {
    Cost,
    Time,
    Tools,
    CacheGaps,
    Errors,
    Denials,
    Friction,
    Agents,
    Hooks,
}

#[derive(Args)]
struct ReportArgs {
    #[command(flatten)]
    common: Common,
    /// Comma-separated reports to print, in this order: cost, time, tools, cache-gaps, errors,
    /// denials, friction, and the opt-in agents (spawns, shared file reads, repeated prompt lines)
    /// and hooks (context that hooks add).
    #[arg(
        long,
        value_enum,
        value_delimiter = ',',
        default_value = "cost,time,tools,cache-gaps,errors,denials,friction"
    )]
    sections: Vec<Section>,
    /// Cost and time grouping: agent, model, project, session, file, harness; comma separated
    /// or repeated.
    #[arg(long, value_delimiter = ',', value_parser = crate::core::shape::non_blank_item, default_value = "agent,model")]
    by: Vec<String>,
    /// Idle time that counts as a cache gap [default: 5m].
    /// Takes `90s`, `5m` or `1h`; a plain number is minutes.
    #[arg(long, value_parser = duration::parse_minutes)]
    gap: Option<Duration>,
    /// Print every user message in the friction report: date, project, session, text.
    #[arg(long)]
    tsv: bool,
    /// Friction TSV text width.
    #[arg(long, default_value_t = 300)]
    width: usize,
    /// Price these transcript or stream-json files instead of the roots.
    files: Vec<String>,
}

enum Report {
    Cost(spend::Cost, bool),
    Time(timing::Time),
    Tools(tools::Tools),
    CacheGaps(tools::CacheGaps),
    Failures(events::Failures),
    Friction(events::Friction, bool, usize),
    Agents(agents::Agents),
    Hooks(hooks::Hooks),
}

impl Report {
    fn needs(&self, needs: &mut source::Needs) {
        match self {
            Self::Cost(..) => needs.calls = true,
            Self::Time(_) => needs.time = true,
            Self::Tools(_) => needs.tools = true,
            Self::CacheGaps(_) => needs.gaps = true,
            Self::Failures(_) => needs.failures = true,
            Self::Friction(..) => needs.friction = true,
            Self::Agents(_) => needs.agents = true,
            Self::Hooks(_) => needs.hooks = true,
        }
    }

    fn feed(&mut self, transcript: &source::Loaded) {
        match self {
            Self::Cost(report, _) => report.feed(transcript),
            Self::Time(report) => report.feed(transcript),
            Self::Tools(report) => report.feed(transcript),
            Self::CacheGaps(report) => report.feed(transcript),
            Self::Failures(report) => report.feed(transcript),
            Self::Friction(report, _, _) => report.feed(transcript),
            Self::Agents(report) => report.feed(transcript),
            Self::Hooks(report) => report.feed(transcript),
        }
    }

    fn render(self, scope: &Scope) -> Result<String> {
        match self {
            Self::Cost(report, json) => report.render(scope, json),
            Self::Time(report) => Ok(report.render(scope)),
            Self::Tools(report) => Ok(report.render(scope)),
            Self::CacheGaps(report) => Ok(report.render(scope)),
            Self::Failures(report) => Ok(report.render(scope)),
            Self::Friction(report, tsv, width) => Ok(report.render(scope, tsv, width)),
            Self::Agents(report) => Ok(report.render(scope)),
            Self::Hooks(report) => Ok(report.render(scope)),
        }
    }
}

/// What a report reads.
pub struct Scope {
    /// The start date as given or computed, `YYYY-MM-DD`.
    pub since: String,
    /// Records stamped before this are skipped; empty for explicit files.
    pub since_iso: String,
    /// Files last changed before this local midnight are skipped.
    pub cutoff: f64,
    pub project: Option<String>,
    pub scratch: bool,
    pub roots: Vec<String>,
    pub files: Vec<String>,
    pub limit: usize,
    pub harness: Which,
    pub home: PathBuf,
}

fn scope(common: Common, files: Vec<String>) -> Result<Scope> {
    let home = local::home()?;
    let since = match common.since {
        Some(since) => since,
        None => clock::days_back(clock::now_secs()?, common.days),
    };
    let Some(cutoff) = clock::local_midnight(&since) else {
        return usage("--since needs YYYY-MM-DD");
    };
    // A file that cannot be read must not price as nothing.
    for file in &files {
        match std::fs::metadata(file) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => return usage(format!("read {file}: not a file; --root takes a directory")),
            Err(error) => return fail(format!("read {file}: {error}")),
        }
    }
    Ok(Scope {
        // Stream-json files from `claude -p` have no timestamps, so explicit files skip the
        // date filter.
        since_iso: if files.is_empty() {
            since.clone()
        } else {
            String::new()
        },
        since,
        cutoff,
        project: common.project.filter(|project| !project.is_empty()),
        scratch: common.scratch,
        roots: common.root,
        files,
        limit: common.limit,
        harness: common.harness,
        home,
    })
}

/// The price table, read the first time a section needs it.
fn shared(prices: &mut Option<Rc<prices::Prices>>) -> Result<Rc<prices::Prices>> {
    if let Some(loaded) = prices {
        return Ok(Rc::clone(loaded));
    }
    let loaded = Rc::new(prices::Prices::load()?);
    Ok(Rc::clone(prices.insert(loaded)))
}

/// What the section reports read from the command line.
struct SectionOptions {
    by: String,
    gap: Option<Duration>,
    tsv: bool,
    width: usize,
    json: bool,
}

/// The heading and the report for one section.
fn build_section(
    section: Section,
    options: &SectionOptions,
    prices: &mut Option<Rc<prices::Prices>>,
) -> Result<(&'static str, Report)> {
    Ok(match section {
        Section::Cost => (
            "Cost",
            Report::Cost(
                spend::Cost::new(&options.by, shared(prices)?)?,
                options.json,
            ),
        ),
        Section::Time => ("Time", Report::Time(timing::Time::new(&options.by)?)),
        Section::Tools => ("Tools", Report::Tools(tools::Tools::new())),
        Section::CacheGaps => (
            "Cache gaps",
            Report::CacheGaps(tools::CacheGaps::new(options.gap, shared(prices)?)?),
        ),
        Section::Errors => (
            "Errors",
            Report::Failures(events::Failures::new(ErrorKind::Error)),
        ),
        Section::Denials => (
            "Denials",
            Report::Failures(events::Failures::new(ErrorKind::Denial)),
        ),
        Section::Friction => (
            "Friction",
            Report::Friction(events::Friction::new(), options.tsv, options.width),
        ),
        Section::Agents => ("Agents", Report::Agents(agents::Agents::new())),
        Section::Hooks => ("Hooks", Report::Hooks(hooks::Hooks::new())),
    })
}

/// Runs the selected sections over one transcript scan.
/// As text, one section prints bare and several print under their headings.
/// As JSON, a lone cost section prints its rows.
/// Any other output is an object by section name.
fn report(args: ReportArgs) -> Result<Output> {
    let scope = scope(args.common, args.files)?;
    let options = SectionOptions {
        by: args.by.join(","),
        gap: args.gap,
        tsv: args.tsv,
        width: args.width,
        // `--tsv` asks for the friction text, so it keeps the text form.
        json: output::json_mode() && !args.tsv,
    };
    let json = options.json;
    let mut prices = None;
    let mut reports = args
        .sections
        .into_iter()
        .map(|section| build_section(section, &options, &mut prices))
        .collect::<Result<Vec<_>>>()?;
    let mut needs = source::Needs::default();
    for (_, report) in &reports {
        report.needs(&mut needs);
    }
    for transcript in source::load(&scope, needs) {
        for (_, report) in &mut reports {
            report.feed(&transcript);
        }
    }
    let bare = reports.len() == 1;
    let parts = reports
        .into_iter()
        .map(|(heading, report)| Ok((heading, report.render(&scope)?)))
        .collect::<Result<Vec<_>>>()?;
    Ok(if json {
        json_sections(parts, bare)
    } else {
        text_sections(parts, bare)
    })
}

/// The rendered sections as text, under their headings unless there is only one.
fn text_sections(parts: Vec<(&str, String)>, bare: bool) -> Output {
    let texts: Vec<String> = parts
        .into_iter()
        .map(|(heading, text)| {
            if bare {
                text
            } else {
                format!("{heading}:\n{text}")
            }
        })
        .collect();
    Output::Text(texts.join("\n"))
}

/// The rendered sections as an object by section name; a lone cost section prints its rows.
/// Only cost has JSON rows. Other sections appear as their table text.
fn json_sections(parts: Vec<(&str, String)>, bare: bool) -> Output {
    let mut sections = serde_json::Map::new();
    for (heading, text) in parts {
        if bare && heading == "Cost" {
            return Output::Text(text);
        }
        let value = match serde_json::from_str::<Value>(&text) {
            Ok(rows) if heading == "Cost" => rows,
            _ => Value::String(text),
        };
        sections.insert(heading.to_lowercase().replace(' ', "-"), value);
    }
    Output::Json(Value::Object(sections))
}

pub fn run(cli: Cli) -> Result<Output> {
    match cli.command {
        Command::Report(args) => report(args),
        Command::Search(args) => index::search(&args),
        Command::Show { session } => index::search(&index::SearchArgs::session(session)),
        Command::Coverage => index::search(&index::SearchArgs::coverage()),
    }
}
