use std::io::{IsTerminal, Write};
use std::sync::OnceLock;

use clap::ValueEnum;
use serde_json::{Value, json};

use super::error::{Error, ErrorKind, Result, ctx};

/// Exit status of a command given arguments it cannot use.
pub const USAGE: u8 = 2;

/// Exit status of a command that stopped on an error: a failed call, a missing thing, a refusal.
pub const RUNTIME_ERROR: u8 = 6;

/// Exit status when a wait passes its time limit before the awaited thing happens.
pub const TIMED_OUT: u8 = 3;

/// Exit status of a wait that SIGINT ended: 128 plus the signal.
pub const INTERRUPTED: u8 = 130;

/// Exit status of a wait that SIGTERM ended: 128 plus the signal.
pub const TERMINATED: u8 = 143;

pub enum Output {
    Json(Value),
    Text(String),
    /// Everything is already printed; exit with this status.
    Exit(u8),
    /// Print the inner output, then exit with this status.
    Report(Box<Output>, u8),
    /// Print the error to stderr (see [`report_error`]) and exit with this status.
    Failure(Error, u8),
}

impl Output {
    /// This output, then exit `code`; a zero code is a plain success.
    pub fn exiting(self, code: u8) -> Output {
        if code == 0 {
            self
        } else {
            Output::Report(Box::new(self), code)
        }
    }
}

/// `value` as indented JSON plus a newline, for output that is always indented.
pub fn pretty(value: &Value) -> Result<String> {
    let mut text = serde_json::to_string_pretty(value).map_err(ctx("serialize output"))?;
    text.push('\n');
    Ok(text)
}

/// Whether a destructive command acts (`--yes`) or only prints its plan.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Confirm {
    Yes,
    Plan,
}

impl Confirm {
    pub fn new(yes: bool) -> Self {
        if yes { Self::Yes } else { Self::Plan }
    }

    /// The report of a destructive command: `result` plus the `done` fields once it acted, else
    /// `result` as a plan whose `next` names `action`.
    pub fn report(self, mut result: Value, done: Value, action: &str) -> Value {
        if self == Self::Plan {
            return plan(result, action);
        }
        if let (Some(fields), Value::Object(found)) = (result.as_object_mut(), done) {
            fields.extend(found);
        }
        result
    }
}

/// The plan a destructive command prints without `--yes`: `plan: true`, what `body` lists as
/// going, and `next`, which names what `--yes` does. The command changes nothing and exits 0.
pub fn plan(body: Value, action: &str) -> Value {
    let mut plan = json!({ "plan": true });
    if let (Some(fields), Value::Object(found)) = (plan.as_object_mut(), body) {
        fields.extend(found);
        fields.insert("next".to_owned(), json!(format!("pass --yes to {action}")));
    }
    plan
}

/// How a command prints its result. `Text` and `Table` differ only in commands that have both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Format {
    Json,
    Table,
    #[value(alias = "prompt")]
    Text,
}

/// The `--format` or `--json` the user gave, and whether `--pick` is in use.
static CHOICE: OnceLock<(Option<Format>, bool)> = OnceLock::new();

/// Whether `--full` asked for the long text that output leaves out by default.
static FULL: OnceLock<bool> = OnceLock::new();

/// Records the output flags once, before the command runs. `--json` is `--format json`.
pub fn choose(format: Option<Format>, json: bool, picking: bool, full: bool) {
    let explicit = if json { Some(Format::Json) } else { format };
    let _ = CHOICE.set((explicit, picking));
    let _ = FULL.set(full);
}

/// Whether `--full` was given: bodies, request arguments and stored records print whole.
pub fn full() -> bool {
    FULL.get().copied().unwrap_or(false)
}

/// Width of a one-line summary: a longer line is cut and ends in `…`.
pub const SUMMARY_WIDTH: usize = 100;

/// The first non-empty line of `text`, trimmed and cut to [`SUMMARY_WIDTH`]; `None` for blank text.
pub fn summary(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(super::text::cut(line, SUMMARY_WIDTH, SUMMARY_WIDTH - 1))
}

/// What short output does to a long field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trim {
    /// Leave the field out.
    Drop,
    /// Replace the text with its [`summary`] and add the sibling `<field>_chars` with its length.
    Cut,
}

/// A dotted path (`*` maps an array, as in `--pick`) and what short output does there.
pub type Rule = (&'static str, Trim);

/// The `ci watch` change lines of a comment or review cut their `body`.
pub const WATCH_COMMENT_SHORT: &[Rule] = &[("body", Trim::Cut)];

/// The `ci watch` change line of a body edit cuts its `from` and `to` text.
pub const WATCH_BODY_SHORT: &[Rule] = &[("from", Trim::Cut), ("to", Trim::Cut)];

/// What short output leaves out of a status: the per-commit list, runs and tree ids. `run end`
/// leaves them out with `--full` too.
pub const STATUS_SHORT: &[Rule] = &[
    ("commits", Trim::Drop),
    ("runs", Trim::Drop),
    ("head_tree", Trim::Drop),
    ("worktree.tree", Trim::Drop),
];

/// What short output leaves out of a `qa status`: the per-commit list and the QA runs. `qa run
/// end` leaves them out with `--full` too.
pub const QA_STATUS_SHORT: &[Rule] = &[("commits", Trim::Drop), ("qa_runs", Trim::Drop)];

/// Applies `rules` to `value` whether or not `--full` was given, and does not mark the value.
pub fn leave_out(value: &mut Value, rules: &[Rule]) {
    for (path, how) in rules {
        let keys: Vec<&str> = path.split('.').collect();
        trim_at(value, &keys, *how);
    }
}

/// Applies `rules` to `value` unless `--full` was given. A JSON object that lost anything gets
/// `"trimmed": true`.
pub fn shorten(value: &mut Value, rules: &[Rule]) {
    if full() {
        return;
    }
    let mut changed = false;
    for (path, how) in rules {
        let keys: Vec<&str> = path.split('.').collect();
        changed |= trim_at(value, &keys, *how);
    }
    if let (true, Some(fields)) = (changed, value.as_object_mut()) {
        fields.insert("trimmed".to_owned(), json!(true));
    }
}

fn trim_at(value: &mut Value, keys: &[&str], how: Trim) -> bool {
    let Some((key, rest)) = keys.split_first() else {
        return false;
    };
    match value {
        Value::Array(items) if *key == "*" => items
            .iter_mut()
            .map(|item| trim_at(item, rest, how))
            .fold(false, |changed, one| changed | one),
        Value::Object(map) if rest.is_empty() => match how {
            Trim::Drop => map.remove(*key).is_some(),
            Trim::Cut => cut_field(map, key),
        },
        Value::Object(map) => map
            .get_mut(*key)
            .is_some_and(|next| trim_at(next, rest, how)),
        _ => false,
    }
}

/// Replaces the text at `key` (or each text of a list of texts) with its summary where that is
/// shorter, and records the length of the original text, or the sum over every text of a list.
fn cut_field(map: &mut serde_json::Map<String, Value>, key: &str) -> bool {
    let (cut, chars) = match map.get(key) {
        Some(Value::String(text)) => match short_text(text) {
            Some(short) => (json!(short), text.chars().count()),
            None => return false,
        },
        Some(Value::Array(items)) => {
            let chars = items
                .iter()
                .filter_map(Value::as_str)
                .map(|text| text.chars().count())
                .sum();
            let cut: Vec<Value> = items
                .iter()
                .map(|item| match item.as_str().and_then(short_text) {
                    Some(short) => json!(short),
                    None => item.clone(),
                })
                .collect();
            if &cut == items {
                return false;
            }
            (json!(cut), chars)
        }
        _ => return false,
    };
    map.insert(key.to_owned(), cut);
    map.insert(format!("{key}_chars"), json!(chars));
    true
}

/// The summary of `text` when it leaves something out: more lines, more characters, or a
/// blank text longer than a summary.
fn short_text(text: &str) -> Option<String> {
    let short = summary(text).unwrap_or_default();
    (short != text.trim() || (short.is_empty() && text.chars().count() > SUMMARY_WIDTH))
        .then_some(short)
}

/// The format the user asked for, `None` when they left it to the terminal check.
pub fn explicit_format() -> Option<Format> {
    CHOICE.get().and_then(|(explicit, _)| *explicit)
}

/// The format to print: the explicit one.
/// Otherwise JSON for `--pick` or a pipe, and a table at a terminal.
pub fn format() -> Format {
    let picking = CHOICE.get().is_some_and(|(_, picking)| *picking);
    explicit_format().unwrap_or(if picking || !std::io::stdout().is_terminal() {
        Format::Json
    } else {
        Format::Table
    })
}

/// Whether errors and results go out as JSON.
pub fn json_mode() -> bool {
    format() == Format::Json
}

/// Whether the error line is JSON: the explicit format decides, else whether stdout is piped.
/// `--pick` does not change it, so a terminal keeps the plain line.
fn error_is_json(explicit: Option<Format>, stdout_is_terminal: bool) -> bool {
    explicit.map_or(!stdout_is_terminal, |format| format == Format::Json)
}

/// The error line on stderr: one JSON object in JSON mode, `agt: error: <message>` otherwise.
pub fn report_error(error: &Error) {
    if error_is_json(explicit_format(), std::io::stdout().is_terminal()) {
        let line = json!({"error": {"kind": error.kind.name(), "message": error.message}});
        eprintln!("{line}");
    } else {
        eprintln!("agt: error: {error}");
    }
}

/// Finds the value that `keys` names in `value`.
/// A number indexes an array, and `*` maps the rest over an array.
fn lookup(value: &Value, keys: &[&str]) -> Option<Value> {
    let Some((key, rest)) = keys.split_first() else {
        return Some(value.clone());
    };
    match value {
        Value::Array(items) if *key == "*" => items
            .iter()
            .map(|item| lookup(item, rest))
            .collect::<Option<Vec<_>>>()
            .map(Value::Array),
        Value::Array(items) => lookup(items.get(key.parse::<usize>().ok()?)?, rest),
        Value::Object(map) => lookup(map.get(*key)?, rest),
        _ => None,
    }
}

fn pick_value(value: &Value, path: &str) -> Result<String> {
    let keys: Vec<&str> = path.split('.').collect();
    let Some(found) = lookup(value, &keys) else {
        let keys = match value {
            Value::Object(map) => {
                let keys: Vec<&str> = map.keys().map(String::as_str).collect();
                format!("top-level keys: {}", keys.join(", "))
            }
            _ => "the output is not an object".to_owned(),
        };
        let hint = if value.get("trimmed") == Some(&Value::Bool(true)) {
            "; the short output left out long fields, add --full to include them"
        } else {
            ""
        };
        return Err(Error::of(
            ErrorKind::NotFound,
            format!("--pick {path} not found; {keys}{hint}"),
        ));
    };
    Ok(match found {
        Value::String(text) => format!("{text}\n"),
        other => format!("{other}\n"),
    })
}

/// Whether the text at `keys` was cut: the object that holds it has a `<key>_chars` sibling.
fn is_cut(value: &Value, keys: &[&str]) -> bool {
    let Some((key, rest)) = keys.split_first() else {
        return false;
    };
    match value {
        Value::Array(items) if *key == "*" => items.iter().any(|item| is_cut(item, rest)),
        Value::Array(items) => key
            .parse::<usize>()
            .ok()
            .and_then(|index| items.get(index))
            .is_some_and(|item| is_cut(item, rest)),
        Value::Object(map) if rest.is_empty() => map.contains_key(&format!("{key}_chars")),
        Value::Object(map) => map.get(*key).is_some_and(|next| {
            let item_of_cut_list = rest.len() == 1
                && map.contains_key(&format!("{key}_chars"))
                && next
                    .as_array()
                    .is_some_and(|items| items.iter().all(Value::is_string));
            item_of_cut_list || is_cut(next, rest)
        }),
        _ => false,
    }
}

/// One line per comma-separated path in `paths`, in order. A path that picks a cut text prints
/// its summary, and one note on stderr says so.
fn pick_values(value: &Value, paths: &str) -> Result<String> {
    let text = paths
        .split(',')
        .map(|path| pick_value(value, path.trim()))
        .collect::<Result<String>>()?;
    let cut = paths
        .split(',')
        .any(|path| is_cut(value, &path.trim().split('.').collect::<Vec<_>>()));
    if cut {
        eprintln!("agt: note: --pick printed a cut summary; add --full for the whole text");
    }
    Ok(text)
}

/// Reduces `output` to the value at each path of `paths` (comma separated).
/// Output that is not JSON fails with status 6. A missing path also fails with 6 and prints the whole output.
pub fn pick(output: Output, paths: &str) -> Output {
    if let Output::Report(inner, code) = output {
        return match pick(*inner, paths) {
            failure @ (Output::Failure(..) | Output::Report(..)) => failure,
            picked => Output::Report(Box::new(picked), code),
        };
    }
    let picked = match &output {
        Output::Json(value) => pick_values(value, paths),
        // Some commands render their JSON document to text first.
        Output::Text(text) => match serde_json::from_str::<Value>(text) {
            Ok(value @ (Value::Object(_) | Value::Array(_))) => pick_values(&value, paths),
            _ => {
                return Output::Failure(
                    Error::new("--pick needs JSON output, and this command printed text"),
                    RUNTIME_ERROR,
                );
            }
        },
        _ => return output,
    };
    match picked {
        Ok(text) => Output::Text(text),
        Err(error) => {
            report_error(&error);
            output.exiting(RUNTIME_ERROR)
        }
    }
}

pub fn print(output: Output) -> Result<()> {
    let text = match output {
        // Pretty for a person at a terminal; compact for agents and scripts, which pay per byte.
        Output::Json(value) => {
            let mut text = if std::io::stdout().is_terminal() {
                serde_json::to_string_pretty(&value)
            } else {
                serde_json::to_string(&value)
            }
            .map_err(ctx("serialize output"))?;
            text.push('\n');
            text
        }
        Output::Text(text) => text,
        Output::Report(inner, _) => return print(*inner),
        Output::Exit(_) | Output::Failure(..) => return Ok(()),
    };
    write_stdout(text.as_bytes()).map(drop)
}

/// Returns `false` when the reader closed the pipe, such as `head` stopping early.
pub fn write_stdout(bytes: &[u8]) -> Result<bool> {
    let mut out = std::io::stdout().lock();
    match out.write_all(bytes).and_then(|()| out.flush()) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(false),
        Err(error) => Err(ctx("write stdout")(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shorten_drops_and_cuts_and_marks_the_output() {
        let long = "x".repeat(150);
        let mut value = json!({"rows": [{"body": long, "args": ["a"], "id": 1}]});
        shorten(
            &mut value,
            &[("rows.*.body", Trim::Cut), ("rows.*.args", Trim::Drop)],
        );
        let row = &value["rows"][0];
        assert_eq!(
            row["body"].as_str().map(|text| text.chars().count()),
            Some(SUMMARY_WIDTH)
        );
        assert_eq!(row["body_chars"], 150);
        assert!(row.get("args").is_none());
        assert_eq!(value["trimmed"], true);
    }

    #[test]
    fn shorten_leaves_short_text_and_unmatched_output_alone() {
        let mut value = json!({"title": "short", "rows": []});
        shorten(
            &mut value,
            &[("title", Trim::Cut), ("rows.*.args", Trim::Drop)],
        );
        assert_eq!(value, json!({"title": "short", "rows": []}));
    }

    #[test]
    fn shorten_counts_every_text_of_a_list() {
        let long = "y".repeat(150);
        let mut value = json!({"tests": ["short", long, "mid"]});
        shorten(&mut value, &[("tests", Trim::Cut)]);
        assert_eq!(value["tests_chars"], 5 + 150 + 3);
        assert_eq!(value["tests"][0], "short");
        assert_eq!(value["tests"][2], "mid");
        assert_eq!(value["trimmed"], true);
    }

    #[test]
    fn shorten_cuts_a_long_blank_text() {
        let mut value = json!({"note": " ".repeat(300)});
        shorten(&mut value, &[("note", Trim::Cut)]);
        assert_eq!(value["note"], "");
        assert_eq!(value["note_chars"], 300);
    }

    #[test]
    fn is_cut_finds_the_sibling_length_through_a_list() {
        let value = json!({"rows": [{"id": 1}, {"body": "x", "body_chars": 400}]});
        assert!(is_cut(&value, &["rows", "*", "body"]));
        assert!(!is_cut(&value, &["rows", "*", "id"]));
    }

    #[test]
    fn is_cut_follows_a_numeric_index_to_that_item_only() {
        let value = json!({"rows": [{"id": 1}, {"body": "x", "body_chars": 400}]});
        assert!(is_cut(&value, &["rows", "1", "body"]));
        assert!(!is_cut(&value, &["rows", "0", "body"]));
        assert!(!is_cut(&value, &["rows", "9", "body"]));
    }

    #[test]
    fn is_cut_covers_an_item_of_a_cut_list_of_texts() {
        let value = json!({"checks": [{"evidence": ["a", "b"], "evidence_chars": 400}]});
        assert!(is_cut(&value, &["checks", "0", "evidence", "0"]));
        assert!(is_cut(&value, &["checks", "*", "evidence", "*"]));
        assert!(!is_cut(&value, &["checks", "0", "evidence", "0", "x"]));
        let whole = json!({"checks": [{"evidence": ["a"]}]});
        assert!(!is_cut(&whole, &["checks", "0", "evidence", "0"]));
    }

    #[test]
    fn short_text_leaves_a_line_that_fits_whole_however_many_newlines_follow() {
        let line = "x".repeat(95);
        assert_eq!(short_text(&format!("{line}{}", "\n".repeat(6))), None);
        assert_eq!(short_text(&format!("{}\n", "y".repeat(100))), None);
    }

    #[test]
    fn leave_out_drops_without_marking() {
        let mut value = json!({"commits": [1], "worktree": {"tree": "t", "dirty": false}});
        leave_out(&mut value, STATUS_SHORT);
        assert_eq!(value, json!({"worktree": {"dirty": false}}));
    }

    #[test]
    fn summary_takes_the_first_non_empty_line() {
        assert_eq!(summary("\n  first \nsecond").as_deref(), Some("first"));
        assert_eq!(summary("  \n"), None);
    }

    #[test]
    fn error_line_is_json_for_json_format_or_a_pipe_only() {
        assert!(error_is_json(None, false));
        assert!(!error_is_json(None, true));
        assert!(error_is_json(Some(Format::Json), true));
        assert!(!error_is_json(Some(Format::Table), false));
        assert!(!error_is_json(Some(Format::Text), false));
    }
}
