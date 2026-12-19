//! `agt ps`: the Claude Code sessions and Codex processes running now.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Args, ValueEnum};
use serde::Serialize;
use serde_json::{Value, json};

use super::fmt::{grouped, round, table, tok};
use super::prices::Prices;
use super::spend::{SessionCost, session_cost};
use crate::core::agents::{self, CodexProc};
use crate::core::clock;
use crate::core::error::{Result, ctx, usage};
use crate::core::harness::Harness;
use crate::core::local;
use crate::core::output::{self, Output, TIMED_OUT, write_stdout};
use crate::core::parallel::{parallel, workers};
use crate::core::transcripts::json::{SHORT_ID, head};
use crate::core::transcripts::{codex_sessions, session_files};
use crate::core::waiting::{self, Wait};
use crate::git::Repo;

/// One row per running Claude Code session (a record in `~/.claude*/sessions` whose process
/// still runs) and per running `codex` process. Sorted busy first, then longest in status.
/// Status is as Claude Code wrote it (`busy`, `idle`, `shell` or `waiting`). A Codex process
/// gets a session only when a rollout in `~/.codex/sessions` names its directory and
/// changed after it started; otherwise `note` says why not. Cost is USD so far, or `null` when
/// no model of the session is priced. A matched Codex session is `busy` while its
/// rollout's last `task_started` has no later `task_complete` or `turn_aborted`, else `idle`.
///
/// `--watch` polls and prints one JSON line per event: `initial` (the agents now running), a
/// `change` for each `blocked` (a Claude Code session has been `waiting` for 60 seconds; once per
/// waiting stretch), `cleared` (a blocked session left `waiting`, `reason` `answered`, or a new
/// waiting stretch replaced it, `reason` `new_prompt`) and `ended` (a session's process is gone).
/// A `final` line ends the watch: exit 0 when `--until` matched, 3 when `--timeout` passed.
#[derive(Args)]
pub struct Cli {
    /// Print events when a session is blocked, cleared or ended, until interrupted, a
    /// `--until` condition holds or `--timeout` passes.
    #[arg(long)]
    watch: bool,
    /// Stop with exit 0 when one of these changes happens; comma separated or repeated.
    #[arg(long, value_enum, value_delimiter = ',', requires = "watch")]
    until: Vec<Change>,
    #[command(flatten)]
    wait: waiting::Options,
    /// Show at most this many agents.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..), conflicts_with = "watch")]
    limit: Option<u32>,
    /// Stop after this many polls.
    #[arg(long, hide = true, requires = "watch")]
    max_polls: Option<u64>,
}

/// What happened to a session that `--watch` reports.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Change {
    Blocked,
    Cleared,
    Ended,
}

impl Change {
    fn name(self) -> &'static str {
        match self {
            Self::Blocked => "blocked",
            Self::Cleared => "cleared",
            Self::Ended => "ended",
        }
    }
}

/// One running agent.
#[derive(Clone, Serialize)]
struct Row {
    harness: &'static str,
    pid: i32,
    name: Option<String>,
    kind: Option<String>,
    status: Option<String>,
    status_secs: Option<i64>,
    waiting_for: Option<String>,
    cwd: Option<PathBuf>,
    session: Option<String>,
    note: Option<String>,
    /// Present when cost and place were asked for.
    #[serde(flatten)]
    spend: Option<Spend>,
    #[serde(flatten)]
    place: Option<Place>,
}

/// What a session's transcripts say it cost; all `null` when they cannot be priced.
#[derive(Clone, Default, Serialize)]
struct Spend {
    model: Option<String>,
    context_tokens: Option<i64>,
    usd: Option<f64>,
    unpriced_calls: Option<i64>,
}

/// Where a session works: its repository's main checkout, the branch, and the linked worktree.
#[derive(Clone, Default, Serialize)]
struct Place {
    repository: Option<PathBuf>,
    branch: Option<String>,
    worktree: Option<PathBuf>,
}

pub fn run(cli: Cli) -> Result<Output> {
    if cli.watch {
        return watch(&cli).map(Output::Exit);
    }
    if cli.wait.given() {
        return usage("--timeout and --interval need --watch");
    }
    let now = clock::now_secs()?;
    let home = local::home()?;
    let mut costs = Costs::default();
    let mut rows = claude_rows(now, Some((&home, &mut costs)));
    let codex = agents::codex_procs();
    let mut shared: HashMap<PathBuf, usize> = HashMap::new();
    for proc in &codex {
        if let Some(cwd) = &proc.cwd {
            *shared.entry(cwd.clone()).or_default() += 1;
        }
    }
    for proc in codex {
        let mut row = codex_row(
            &proc,
            shared.get(proc.cwd.as_deref().unwrap_or(Path::new(""))),
            now,
            &home,
        );
        row.spend = Some(costs.spend(row.session.as_deref(), &home));
        rows.push(row);
    }
    let places = parallel(&rows, workers(), |row| row.cwd.as_deref().map(place));
    for (row, place) in rows.iter_mut().zip(places) {
        row.place = place;
    }
    rows.sort_by_key(|row| {
        (
            row.status.as_deref() != Some("busy"),
            std::cmp::Reverse(row.status_secs),
        )
    });
    rows.truncate(crate::core::shape::row_limit(cli.limit));
    if output::json_mode() {
        let rows = rows.iter().map(|row| json!(row)).collect();
        return Ok(Output::Json(crate::core::shape::list("agents", rows)));
    }
    Ok(Output::Text(render(&rows, &home)))
}

/// One row per live Claude Code session; with the `home` directory, cost is added.
fn claude_rows(now: i64, mut detail: Option<(&Path, &mut Costs)>) -> Vec<Row> {
    let mut rows = Vec::new();
    for live in agents::live() {
        let record = &live.record;
        let text = |key: &str| record.get(key).and_then(Value::as_str).map(str::to_owned);
        let since = record.get("statusUpdatedAt").and_then(Value::as_i64);
        let session = text("sessionId");
        rows.push(Row {
            harness: Harness::Claude.id(),
            pid: live.pid,
            name: text("name"),
            kind: text("kind"),
            status: text("status"),
            status_secs: since.map(|millis| (now - millis / 1000).max(0)),
            waiting_for: text("waitingFor"),
            cwd: Some(live.cwd.clone()),
            spend: detail
                .as_mut()
                .map(|(home, costs)| costs.spend(session.as_deref(), home)),
            place: None,
            session,
            note: None,
        });
    }
    rows
}

fn codex_row(proc: &CodexProc, same_cwd: Option<&usize>, now: i64, home: &Path) -> Row {
    let mut row = Row {
        harness: Harness::Codex.id(),
        pid: proc.proc.pid,
        name: None,
        kind: None,
        status: None,
        status_secs: None,
        waiting_for: None,
        cwd: proc.cwd.clone(),
        session: None,
        note: None,
        spend: None,
        place: None,
    };
    row.note = match &proc.cwd {
        None => Some("the process's working directory cannot be read on this platform".to_owned()),
        Some(_) if same_cwd.is_some_and(|count| *count > 1) => {
            Some("several codex processes share this directory".to_owned())
        }
        Some(cwd) => {
            match codex_sessions(home, cwd, proc.proc.start)
                .into_iter()
                .next()
            {
                Some(session) => {
                    if let Some(file) = session_files(home, &session).first() {
                        let (status, since) = codex_status(&file.path);
                        row.status = Some(status.to_owned());
                        row.status_secs = since.map(|at| (now - at).max(0));
                    }
                    row.session = Some(session);
                    None
                }
                None => Some(
                    "no rollout for this directory changed since the process started".to_owned(),
                ),
            }
        }
    };
    row
}

/// How much of a rollout's end is searched for its last turn event.
const ROLLOUT_TAIL: u64 = 256 * 1024;

/// `busy` or `idle` from the end of a Codex rollout, and the Unix seconds of the event that
/// decided it. A tail without a turn event is `idle` since an unknown time.
fn codex_status(path: &Path) -> (&'static str, Option<i64>) {
    let mut tail = Vec::new();
    if let Ok(mut file) = File::open(path)
        && let Ok(len) = file.metadata().map(|meta| meta.len())
        && file
            .seek(SeekFrom::Start(len.saturating_sub(ROLLOUT_TAIL)))
            .is_ok()
    {
        let _ = file.take(ROLLOUT_TAIL).read_to_end(&mut tail);
    }
    for line in tail.split(|byte| *byte == b'\n').rev() {
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if record["type"] != "event_msg" {
            continue;
        }
        let busy = match record["payload"]["type"].as_str() {
            Some("task_started") => true,
            Some("task_complete" | "turn_aborted") => false,
            _ => continue,
        };
        let at = record["timestamp"]
            .as_str()
            .and_then(|stamp| clock::parse(stamp).ok());
        return (if busy { "busy" } else { "idle" }, at);
    }
    ("idle", None)
}

/// Seconds a session must have been waiting before it is blocked.
const BLOCKED_AFTER: i64 = 60;

/// What `--watch` remembers of one Claude Code session between polls.
struct Seen {
    row: Row,
    blocked: bool,
    /// Unix seconds the current status began, when the record says.
    since: Option<i64>,
}

/// Polls until `--until` matches, `--timeout` passes or the reader closes the pipe, and returns the
/// exit status. Without either flag it runs until interrupted.
fn watch(cli: &Cli) -> Result<u8> {
    let mut seen: HashMap<i32, Seen> = HashMap::new();
    let wait = cli.wait.or(Wait::COMMAND);
    let limit = (!cli.until.is_empty() || cli.wait.timeout().is_some()).then_some(wait.timeout);
    let started = clock::now_secs()?;
    let mut polls = 0;
    loop {
        let now = clock::now_secs()?;
        let rows = claude_rows(now, None);
        let events = poll(&mut seen, rows, now, agents::exists);
        let mut lines = Vec::new();
        if polls == 0 {
            lines.push(snapshot_event("initial", &seen, now));
        }
        lines.extend(events.iter().map(Event::to_json));
        for line in &lines {
            if !emit(line)? {
                return Ok(0);
            }
        }
        polls += 1;
        let elapsed = Duration::from_secs(u64::try_from(now - started).unwrap_or(0));
        let timed_out = limit.is_some_and(|limit| elapsed >= limit);
        if let Some((reason, code)) = stop(cli, &events, timed_out, polls) {
            let mut last = snapshot_event("final", &seen, now);
            last["reason"] = json!(reason);
            emit(&last)?;
            return Ok(code);
        }
        let left = limit.map_or(wait.interval, |limit| wait.interval.min(limit - elapsed));
        clock::sleep(left);
    }
}

/// Why `--watch` ends after this poll, with its exit status; `None` to poll again.
fn stop(cli: &Cli, events: &[Event], timed_out: bool, polls: u64) -> Option<(&'static str, u8)> {
    let matched = events
        .iter()
        .any(|event| cli.until.iter().any(|want| want.name() == event.kind));
    if matched {
        Some(("matched", 0))
    } else if timed_out {
        Some(("timeout", TIMED_OUT))
    } else if cli.max_polls.is_some_and(|max| polls >= max) {
        Some(("max_polls", 0))
    } else {
        None
    }
}

/// The `initial` or `final` event: the sessions `--watch` has seen running, by pid.
fn snapshot_event(event: &str, seen: &HashMap<i32, Seen>, now: i64) -> Value {
    let mut rows: Vec<&Row> = seen.values().map(|state| &state.row).collect();
    rows.sort_by_key(|row| row.pid);
    json!({
        "event": event,
        "occurred_at": clock::format(now),
        "count": rows.len(),
        "agents": rows,
    })
}

/// The events one poll produces from the rows now running and what the last polls saw.
/// `exists` says whether a pid still runs.
fn poll(
    seen: &mut HashMap<i32, Seen>,
    mut rows: Vec<Row>,
    now: i64,
    exists: impl Fn(i32) -> bool,
) -> Vec<Event> {
    let mut events = Vec::new();
    // A session missing from one poll while its process runs keeps its previous state.
    let gone = |pid: &i32| !exists(*pid);
    for (pid, old) in &*seen {
        if !rows.iter().any(|row| row.pid == *pid) && gone(pid) {
            events.push(Event::of("ended", &old.row, now, None));
        }
    }
    seen.retain(|pid, _| rows.iter().any(|row| row.pid == *pid) || !gone(pid));
    for row in rows.drain(..) {
        let pid = row.pid;
        let waiting = row.status.as_deref() == Some("waiting");
        let since = row.status_secs.map(|secs| now - secs);
        let mut blocked = seen.get(&pid).is_some_and(|old| old.blocked);
        // A new waiting stretch behind a blocked one ends the old stretch and starts afresh.
        if blocked
            && waiting
            && let Some(old) = seen.get(&pid)
            && old.since.is_some()
            && since.is_some()
            && old.since != since
        {
            events.push(Event::of("cleared", &old.row, now, Some("new_prompt")));
            blocked = false;
        }
        let now_blocked =
            waiting && (blocked || row.status_secs.is_some_and(|secs| secs >= BLOCKED_AFTER));
        if now_blocked && !blocked {
            events.push(Event::of("blocked", &row, now, None));
        } else if blocked && !waiting {
            events.push(Event::of("cleared", &row, now, Some("answered")));
        }
        seen.insert(
            pid,
            Seen {
                row,
                blocked: now_blocked,
                since,
            },
        );
    }
    events
}

/// A session and what happened to it, as a `--watch` `change` line.
struct Event {
    row: Row,
    kind: &'static str,
    occurred_at: String,
    reason: Option<&'static str>,
}

impl Event {
    fn of(kind: &'static str, row: &Row, now: i64, reason: Option<&'static str>) -> Self {
        Self {
            row: row.clone(),
            kind,
            occurred_at: clock::format(now),
            reason,
        }
    }

    fn to_json(&self) -> Value {
        let mut line = json!({
            "event": "change",
            "kind": self.kind,
            "occurred_at": self.occurred_at,
            "pid": self.row.pid,
            "agent": self.row,
        });
        if let Some(reason) = self.reason {
            line["reason"] = json!(reason);
        }
        line
    }
}

/// Prints one event line; `false` when the reader closed the pipe and `--watch` should stop.
fn emit(event: &Value) -> Result<bool> {
    let mut line = serde_json::to_string(event).map_err(ctx("encode event"))?;
    line.push('\n');
    write_stdout(line.as_bytes())
}

/// The price table, loaded when a session with transcripts first needs it. `warned` is set
/// after the first failure to read the table or the transcripts is reported.
#[derive(Default)]
struct Costs {
    prices: Option<std::result::Result<Prices, String>>,
    warned: bool,
}

impl Costs {
    /// The model, context tokens and cost from the session's transcripts. When they or the price
    /// file cannot be read the cost stays `null` and the first such failure is warned about.
    fn spend(&mut self, session: Option<&str>, home: &Path) -> Spend {
        let found = session
            .map(|session| session_files(home, session))
            .unwrap_or_default();
        if found.is_empty() {
            return Spend::default();
        }
        let prices = self
            .prices
            .get_or_insert_with(|| Prices::load().map_err(|error| error.message));
        let spend = match prices {
            Ok(prices) => Ok(into_spend(session_cost(found, prices))),
            Err(error) => Err(error.clone()),
        };
        spend.unwrap_or_else(|error| {
            if !self.warned {
                eprintln!("warning: cost left unpriced: {error}");
                self.warned = true;
            }
            Spend::default()
        })
    }
}

fn into_spend(cost: SessionCost) -> Spend {
    let mut spend = Spend::default();
    if let Some((model, context)) = cost.last {
        spend.model = Some(model);
        spend.context_tokens = Some(context);
    }
    spend.unpriced_calls = Some(cost.unpriced_calls);
    if cost.unpriced_calls < cost.calls {
        spend.usd = Some(round(cost.usd, 4));
    }
    spend
}

/// The repository's main checkout, the branch, and the linked worktree when `cwd` is in one.
fn place(cwd: &Path) -> Place {
    let mut place = Place::default();
    if !cwd.is_dir() {
        return place;
    }
    let repo = Repo::at(cwd);
    let Some(paths) = repo
        .git_opt(&[
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
        ])
        .ok()
        .flatten()
    else {
        return place;
    };
    let mut lines = paths.lines();
    let (Some(top), Some(common)) = (lines.next(), lines.next()) else {
        return place;
    };
    let common = Path::new(common);
    let main = match common.file_name() {
        Some(name) if name == ".git" => common.parent().unwrap_or(common),
        _ => Path::new(top),
    };
    place.repository = Some(main.to_owned());
    if main != Path::new(top) {
        place.worktree = Some(PathBuf::from(top));
    }
    place.branch = repo.current_branch().ok().flatten();
    place
}

fn render(rows: &[Row], home: &Path) -> String {
    if rows.is_empty() {
        return "No agents are running.\n".into();
    }
    let cell = |value: Option<&str>| value.unwrap_or("-").to_owned();
    let table_rows: Vec<Vec<String>> = rows
        .iter()
        .map(|row| {
            let spend = row.spend.clone().unwrap_or_default();
            let place = row
                .place
                .as_ref()
                .and_then(|place| place.worktree.as_deref())
                .or(row.cwd.as_deref())
                .and_then(Path::to_str)
                .unwrap_or("-");
            let usd = match (spend.usd, spend.unpriced_calls) {
                (Some(usd), Some(0)) => grouped(usd, 2),
                (Some(usd), _) => format!("{}+", grouped(usd, 2)),
                (None, Some(_)) => "unpriced".into(),
                (None, None) => "-".into(),
            };
            vec![
                row.harness.to_owned(),
                row.pid.to_string(),
                cell(row.name.as_deref()),
                cell(row.status.as_deref()),
                row.status_secs.map_or("-".into(), clock::age),
                cell(row.place.as_ref().and_then(|place| place.branch.as_deref())),
                local::tilde(place, home),
                cell(spend.model.as_deref()),
                spend
                    .context_tokens
                    .map_or("-".into(), |tokens| tok(tokens as f64)),
                usd,
                head(&cell(row.session.as_deref()), SHORT_ID).to_owned(),
            ]
        })
        .collect();
    let mut out = String::new();
    table(
        &mut out,
        &[
            "agent", "pid", "name", "status", "for", "branch", "dir", "model", "ctx", "USD",
            "session",
        ],
        &table_rows,
    );
    for row in rows {
        if let Some(note) = &row.note {
            out.push_str(&format!("pid {}: {note}\n", row.pid));
        }
        if let Some(waiting) = &row.waiting_for {
            out.push_str(&format!("pid {} waits for: {waiting}\n", row.pid));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> Row {
        Row {
            harness: Harness::Claude.id(),
            pid: 7,
            name: None,
            kind: None,
            status: Some("waiting".into()),
            status_secs: Some(3),
            waiting_for: None,
            cwd: Some(PathBuf::from("/w")),
            session: Some("abc".into()),
            note: None,
            spend: None,
            place: None,
        }
    }

    #[test]
    fn rows_and_events_keep_their_json_field_order() {
        let mut full = row();
        full.spend = Some(Spend::default());
        full.place = Some(Place::default());
        let keys =
            |value: &Value| -> Vec<String> { value.as_object().unwrap().keys().cloned().collect() };
        assert_eq!(
            keys(&json!(full)).join(","),
            "harness,pid,name,kind,status,status_secs,waiting_for,cwd,session,note,\
             model,context_tokens,usd,unpriced_calls,repository,branch,worktree"
        );
        let cleared = Event::of("cleared", &row(), 0, Some("answered"));
        assert_eq!(
            keys(&cleared.to_json()).join(","),
            "event,kind,occurred_at,pid,agent,reason"
        );
        let blocked = Event::of("blocked", &row(), 0, None);
        assert!(blocked.to_json().get("reason").is_none());
    }

    fn waiting(secs: i64) -> Row {
        let mut waiting = row();
        waiting.status_secs = Some(secs);
        waiting
    }

    fn kinds(events: &[Event]) -> Vec<&'static str> {
        events.iter().map(|event| event.kind).collect()
    }

    #[test]
    fn a_session_is_blocked_once_per_waiting_stretch_and_cleared_when_answered() {
        let mut seen = HashMap::new();
        assert!(poll(&mut seen, vec![waiting(10)], 1000, |_| true).is_empty());
        let events = poll(&mut seen, vec![waiting(70)], 1060, |_| true);
        assert_eq!(kinds(&events), ["blocked"]);
        assert!(poll(&mut seen, vec![waiting(100)], 1090, |_| true).is_empty());
        let mut idle = row();
        idle.status = Some("idle".into());
        let events = poll(&mut seen, vec![idle], 1120, |_| true);
        assert_eq!(kinds(&events), ["cleared"]);
        assert_eq!(events[0].reason, Some("answered"));
    }

    #[test]
    fn a_new_waiting_stretch_behind_a_blocked_one_clears_it_and_blocks_afresh() {
        let mut seen = HashMap::new();
        poll(&mut seen, vec![waiting(100)], 1000, |_| true);
        // Waiting 20s at +30 started after the old stretch began: a new prompt.
        let events = poll(&mut seen, vec![waiting(20)], 1030, |_| true);
        assert_eq!(kinds(&events), ["cleared"]);
        assert_eq!(events[0].reason, Some("new_prompt"));
        let events = poll(&mut seen, vec![waiting(80)], 1090, |_| true);
        assert_eq!(kinds(&events), ["blocked"]);
    }

    #[test]
    fn a_session_ends_only_when_its_process_is_gone() {
        let mut seen = HashMap::new();
        poll(&mut seen, vec![waiting(100)], 1000, |_| true);
        // Its record is missing from one poll but the process runs: no event, state kept.
        assert!(poll(&mut seen, Vec::new(), 1030, |_| true).is_empty());
        assert!(seen.contains_key(&7));
        let events = poll(&mut seen, Vec::new(), 1060, |_| false);
        assert_eq!(kinds(&events), ["ended"]);
        assert!(seen.is_empty());
    }
}
