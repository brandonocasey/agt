//! The private session index (`agents/tasks/session-index/index.json`, version 5) and the
//! `search` command built on it.

use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::core::clock;
use crate::core::error::{Result, ctx, fail};
use crate::core::json_keys::snake_case_keys;
use crate::core::local::{error_code, lock_file_or_busy, private_dir, tasks_dir, write_atomic};
use crate::core::output::Output;
use crate::core::text::bounded;
use crate::core::transcripts::Turn;
use crate::core::transcripts::json::head;

mod args;
mod discover;
mod scan;

pub use self::args::SearchArgs;

use self::discover::{Coverage, Unreadable, discover, unique};
use self::scan::{FileState, Stat, scan_file, visible_turns};

const INDEX_VERSION: u64 = 5;
/// Numbers from here up are Unix milliseconds, below it Unix seconds.
const EPOCH_MILLIS_FLOOR: f64 = 1e12;
const CONTEXT_TURNS: usize = 2;
const LOCK_WAIT: Duration = Duration::from_secs(5);
/// The longest session id or query accepted.
const MAX_ARGUMENT: usize = 16_384;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    version: u64,
    files: IndexMap<String, FileState>,
    #[serde(default)]
    coverage: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    updated_at: Option<String>,
}

impl Index {
    fn empty() -> Self {
        Self {
            version: INDEX_VERSION,
            files: IndexMap::new(),
            coverage: json!({}),
            updated_at: None,
        }
    }
}

/// A turn after duplicates across files are merged, with every file that holds it.
struct Merged {
    turn: Turn,
    sources: Vec<String>,
}

struct Indexed {
    updated_at: String,
    coverage: Coverage,
    turns: Vec<Merged>,
}

/// The index sits in the tasks directory, which agt creates private.
fn index_root() -> Result<PathBuf> {
    Ok(tasks_dir()?.join("session-index"))
}

fn index_file() -> Result<PathBuf> {
    Ok(index_root()?.join("index.json"))
}

/// A required argument: not empty and not longer than [`MAX_ARGUMENT`] bytes.
fn required<'a>(value: Option<&'a str>, name: &str) -> Result<&'a str> {
    let value = value.unwrap_or_default();
    bounded(value, name, MAX_ARGUMENT, false)?;
    Ok(value)
}

fn read_index() -> Result<Index> {
    let file = index_file()?;
    let raw = match fs::symlink_metadata(&file) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return fail("session index must not be a symbolic link");
        }
        Ok(_) => match fs::read_to_string(&file) {
            Ok(raw) => raw,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Index::empty()),
            Err(error) => return fail(format!("read {}: {error}", file.display())),
        },
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Index::empty()),
        Err(error) => return fail(format!("read {}: {error}", file.display())),
    };
    // An index that is not valid, or is from another version, is rebuilt from the sources.
    Ok(serde_json::from_str::<Index>(&raw)
        .ok()
        .filter(|index| index.version == INDEX_VERSION)
        .unwrap_or_else(Index::empty))
}

fn ensure_index_root() -> Result<PathBuf> {
    private_dir(&tasks_dir()?)?;
    let directory = index_root()?;
    if fs::symlink_metadata(&directory).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        return fail("session index directory must not be a symbolic link");
    }
    private_dir(&directory)?;
    Ok(directory)
}

fn write_index(index: &Index) -> Result<()> {
    let directory = ensure_index_root()?;
    let mut data = serde_json::to_string(index).map_err(ctx("serialize session index"))?;
    data.push('\n');
    write_atomic(
        &directory.join("index.json"),
        data.as_bytes(),
        false,
        || Ok(()),
    )
}

/// The absolute form of `path`, with `.` and `..` folded away and no symbolic links followed.
fn resolve_path(path: &str) -> String {
    let joined = if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let mut resolved = PathBuf::from("/");
    for component in joined.components() {
        match component {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(part) => resolved.push(part),
            _ => {}
        }
    }
    resolved.to_string_lossy().into_owned()
}

fn timestamp_key(timestamp: &Value) -> String {
    if let Some(value) = epoch_number(timestamp) {
        let seconds = if value < EPOCH_MILLIS_FLOOR {
            value
        } else {
            value / 1_000.0
        };
        return format!("{}", seconds.floor());
    }
    match timestamp {
        Value::String(text) => {
            clock::parse(text).map_or_else(|_| text.clone(), |seconds| seconds.to_string())
        }
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// A timestamp written as a number or as a string of digits and `.`: Unix seconds or, from
/// 1e12 up, milliseconds.
fn epoch_number(timestamp: &Value) -> Option<f64> {
    match timestamp {
        Value::Number(number) => number.as_f64(),
        Value::String(text) if is_epoch_text(text) => text.parse().ok(),
        _ => None,
    }
}

/// Unix seconds, or from 1e12 up milliseconds, as milliseconds.
fn epoch_millis(value: f64) -> i128 {
    let millis = if value < EPOCH_MILLIS_FLOOR {
        value * 1_000.0
    } else {
        value
    };
    millis.round() as i128
}

/// Whether `text` is a number written out, digits and `.` only.
fn is_epoch_text(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
}

/// A transcript timestamp as `YYYY-MM-DDTHH:MM:SS.mmmZ`: numbers, also written as a string of
/// digits, are Unix seconds or, from 1e12 up, milliseconds. A value that is no timestamp is
/// returned as it is.
fn display_timestamp(timestamp: &Value) -> Value {
    let millis = epoch_number(timestamp).map(epoch_millis).or_else(|| {
        let micros = clock::parse_micros(timestamp.as_str()?)?;
        Some(micros.div_euclid(1_000))
    });
    let Some(millis) = millis else {
        return timestamp.clone();
    };
    let Ok(secs) = i64::try_from(millis.div_euclid(1_000)) else {
        return timestamp.clone();
    };
    json!(format!(
        "{}.{:03}Z",
        clock::format(secs).trim_end_matches('Z'),
        millis.rem_euclid(1_000)
    ))
}

fn event_key(turn: &Turn) -> Option<String> {
    let id = match &turn.event_id {
        Value::String(text) if !text.is_empty() => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    Some(format!(
        "{}:{id}",
        turn.session_id.as_deref().unwrap_or_default()
    ))
}

fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Merges turns seen in several files: by event id, else by session, role, second and text.
fn deduplicate(turns: Vec<Turn>) -> Vec<Merged> {
    let mut by_event: HashMap<String, usize> = HashMap::new();
    let mut by_content: HashMap<String, usize> = HashMap::new();
    let mut unique: Vec<Merged> = Vec::new();
    for turn in turns {
        let event = event_key(&turn);
        let content = format!(
            "{}:{}:{}:{}",
            turn.session_id.as_deref().unwrap_or_default(),
            turn.role,
            timestamp_key(&turn.timestamp),
            turn.text
        );
        let existing = event
            .as_ref()
            .and_then(|key| by_event.get(key))
            .or_else(|| by_content.get(&content))
            .copied();
        let Some(position) = existing else {
            let position = unique.len();
            if let Some(key) = event {
                by_event.insert(key, position);
            }
            by_content.insert(content, position);
            unique.push(Merged {
                sources: vec![turn.source.clone()],
                turn,
            });
            continue;
        };
        let merged = &mut unique[position];
        if !merged.sources.contains(&turn.source) {
            merged.sources.push(turn.source.clone());
        }
        let inherited = merged.turn.inherited && turn.inherited;
        if base_name(&merged.turn.source) == "history.jsonl"
            && base_name(&turn.source) != "history.jsonl"
        {
            merged.turn = turn;
        }
        merged.turn.inherited = inherited;
    }
    unique
}

fn index_sessions(options: &SearchArgs, session: Option<&str>) -> Result<Indexed> {
    let directory = ensure_index_root()?;
    let _lock = lock_file_or_busy(
        &directory.join(".flock"),
        Some(LOCK_WAIT),
        "session index is being updated; retry",
    )?;
    let mut index = if options.rebuild {
        Index::empty()
    } else {
        read_index()?
    };
    let discovered = discover(session)?;
    let mut coverage = discovered.coverage;
    let extra = options.file.as_deref().map(resolve_path);
    let paths = unique(extra.into_iter().chain(discovered.files));
    let present: std::collections::HashSet<&String> = paths.iter().collect();
    let gone: Vec<String> = index
        .files
        .keys()
        .filter(|file| !present.contains(file) && !Path::new(file).exists())
        .cloned()
        .collect();
    for file in gone {
        index.files.shift_remove(&file);
        coverage.removed_files += 1;
    }
    for file in &paths {
        let metadata = match fs::symlink_metadata(file) {
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
                index.files.shift_remove(file);
                coverage.unreadable.push(Unreadable {
                    source: file.clone(),
                    error: "not a regular non-symlink file".into(),
                });
                continue;
            }
            Ok(metadata) => metadata,
            Err(error) => {
                if error.kind() != ErrorKind::NotFound {
                    coverage.unreadable.push(Unreadable {
                        source: file.clone(),
                        error: error_code(&error),
                    });
                }
                continue;
            }
        };
        let stat = Stat::of(&metadata);
        let previous = index.files.get(file);
        if previous.is_some_and(|previous| {
            previous.dev == stat.dev
                && previous.ino == stat.ino
                && stat.size == previous.offset
                && stat.size == previous.size
                && stat.modified == previous.modified
                && stat.changed == previous.changed
        }) {
            coverage.indexed += 1;
            continue;
        }
        match scan_file(file, &stat, previous) {
            Ok(scanned) => {
                coverage.scanned_bytes += scanned.bytes;
                index.files.insert(file.clone(), scanned.state);
            }
            Err(error) => {
                coverage.unreadable.push(Unreadable {
                    source: file.clone(),
                    error: error.0,
                });
                continue;
            }
        }
        coverage.indexed += 1;
    }
    coverage.malformed_lines = index.files.values().map(|item| item.malformed).sum();
    coverage.oversized_lines = index.files.values().map(|item| item.oversized).sum();
    let turns: Vec<Turn> = index
        .files
        .iter()
        .flat_map(|(file, item)| visible_turns(file, item))
        .collect();
    let turns = deduplicate(turns);
    coverage.indexed_turns = Some(turns.len());
    coverage.human_turns = Some(
        turns
            .iter()
            .filter(|merged| merged.turn.role == "user" && !merged.turn.inherited)
            .count(),
    );
    coverage.inherited_turns = Some(turns.iter().filter(|merged| merged.turn.inherited).count());
    let updated_at = clock::now_iso_millis()?;
    index.coverage = serde_json::to_value(&coverage).map_err(ctx("serialize coverage"))?;
    index.updated_at = Some(updated_at.clone());
    write_index(&index)?;
    Ok(Indexed {
        updated_at,
        coverage,
        turns,
    })
}

/// The coverage as printed, with snake_case keys; the copy stored in the index keeps camelCase.
fn coverage_value(coverage: &Coverage) -> Result<Value> {
    serde_json::to_value(coverage)
        .map(snake_case_keys)
        .map_err(ctx("serialize coverage"))
}

/// The index coverage as `updated_at` and the coverage fields.
fn coverage_report(indexed: &Indexed) -> Result<Output> {
    let mut report = serde_json::Map::new();
    report.insert("updated_at".into(), json!(indexed.updated_at));
    if let Value::Object(coverage) = coverage_value(&indexed.coverage)? {
        report.extend(coverage);
    }
    Ok(Output::Json(Value::Object(report)))
}

fn matching<'a>(turns: &'a [Merged], session: &str) -> Vec<&'a Merged> {
    turns
        .iter()
        .filter(|merged| merged.turn.session_id.as_deref() == Some(session))
        .collect()
}

/// `search --session ID` without a query: where the session lives.
fn resolve(indexed: &Indexed, session: &str) -> Result<Output> {
    let turns = matching(&indexed.turns, session);
    let Some(first) = turns.first() else {
        eprintln!(
            "{}",
            json!({ "coverage": coverage_value(&indexed.coverage)? })
        );
        return fail(format!("session {session} was not found"));
    };
    let sources = unique(turns.iter().flat_map(|merged| merged.sources.clone()));
    Ok(Output::Json(json!({
        "session_id": session,
        "host": first.turn.host,
        "sources": sources,
        "source_type": first.turn.source_type,
        "turns": turns.len(),
        "coverage": coverage_value(&indexed.coverage)?,
    })))
}

pub fn search(args: &SearchArgs) -> Result<Output> {
    let session = match args.session.as_deref() {
        Some(session) => Some(required(Some(session), "session")?),
        None => None,
    };
    let query = match args.text() {
        Some(query) => Some(required(Some(query), "query")?.to_lowercase()),
        None => None,
    };
    let limit = usize::from(args.limit);
    let indexed = index_sessions(args, session)?;
    let Some(query) = query else {
        return match session {
            Some(session) => resolve(&indexed, session),
            None => coverage_report(&indexed),
        };
    };
    let turns: Vec<&Merged> = match args.session.as_deref() {
        Some(session) => matching(&indexed.turns, session),
        None => indexed
            .turns
            .iter()
            .filter(|merged| !merged.turn.inherited)
            .collect(),
    };
    let mut results = Vec::new();
    for position in (0..turns.len()).rev() {
        if results.len() >= limit {
            break;
        }
        let merged = turns[position];
        let turn = &merged.turn;
        let lowered = turn.text.to_lowercase();
        if turn.role != "user" {
            continue;
        }
        let Some(found) = lowered.find(&query) else {
            continue;
        };
        let mut neighbours: Vec<usize> = (0..turns.len())
            .filter(|index| {
                turns[*index].turn.session_id == turn.session_id
                    && turns[*index].turn.source == turn.source
            })
            .collect();
        neighbours.sort_by_key(|index| turns[*index].turn.offset);
        let at = neighbours
            .iter()
            .position(|index| *index == position)
            .unwrap_or_default();
        let context: Vec<Value> = neighbours
            [at.saturating_sub(CONTEXT_TURNS)..(at + CONTEXT_TURNS + 1).min(neighbours.len())]
            .iter()
            .map(|index| {
                let item = &turns[*index].turn;
                json!({
                    "role": item.role,
                    "text": head(&item.text, 500),
                    "timestamp": display_timestamp(&item.timestamp),
                    "offset": item.offset,
                })
            })
            .collect();
        let start = lowered[..found].chars().count().saturating_sub(160);
        results.push(json!({
            "source": turn.source,
            "sources": merged.sources,
            "source_type": turn.source_type,
            "host": turn.host,
            "session_id": turn.session_id,
            "timestamp": display_timestamp(&turn.timestamp),
            "role": turn.role,
            "text": turn.text.chars().skip(start).take(500).collect::<String>(),
            "offset": turn.offset,
            "inherited": turn.inherited,
            "context": context,
        }));
    }
    eprintln!(
        "{}",
        json!({ "coverage": coverage_value(&indexed.coverage)? })
    );
    Ok(Output::Json(Value::Array(results)))
}
