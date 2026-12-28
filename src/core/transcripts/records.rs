//! A transcript's records as Claude Code writes them, whichever harness wrote the file, and
//! the API responses in them.

use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use indexmap::IndexMap;
use serde_json::Value;

use super::codex::Adapter;
use super::json::{display, get, key, object, text, truthy};
use super::locate::Transcript;
use super::usage::LogTotals;
use crate::core::harness::Harness;

/// One API response: its last record's usage and model, and how many tools it called.
/// In a `stream-json` log, only the sum of a model's calls is exact.
#[derive(Default)]
pub struct Call {
    pub usage: Value,
    pub model: String,
    pub tools: usize,
    /// What the log says this usage cost.
    pub usd: Option<f64>,
    /// The session in a `stream-json` log; empty in a transcript.
    pub(super) session: String,
}

/// Transcripts reach hundreds of megabytes, so they are read in large blocks.
const READ_BYTES: usize = 1 << 20;

fn lines(path: &Path, mut each: impl FnMut(&Value)) {
    let Ok(file) = File::open(path) else {
        return;
    };
    let mut reader = BufReader::with_capacity(READ_BYTES, file);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if let Ok(record) = serde_json::from_str::<Value>(&String::from_utf8_lossy(&line)) {
            each(&record);
        }
    }
}

impl Transcript {
    /// Calls `each` with every record, skipping those stamped before `since` (`YYYY-MM-DD`).
    /// Codex rollouts arrive as Claude Code records, without the history a fork replays from
    /// its parent.
    pub fn records(&self, since: &str, mut each: impl FnMut(&Value)) {
        let mut keep = |record: &Value| {
            let stamp = get(record, "timestamp");
            if since.is_empty() || stamp.as_str().is_none_or(|stamp| stamp >= since) {
                each(record);
            }
        };
        match self.harness {
            Harness::Claude => lines(&self.path, keep),
            Harness::Codex => {
                let mut adapter =
                    Adapter::new(self.path.to_string_lossy().into_owned(), self.scripted);
                lines(&self.path, |record| adapter.feed(record, &mut keep));
                adapter.finish(&mut keep);
            }
        }
    }

    /// One `Call` per API response. Transcripts write one record per content block, so tool
    /// calls are counted across records sharing the response id. Responses whose id is in `seen`
    /// were counted from an earlier file, such as those copied into a resumed session.
    pub fn api_calls(&self, since: &str, seen: &mut HashSet<String>) -> Vec<Call> {
        Self::calls_with(|each| self.records(since, each), seen)
    }

    /// API responses from already adapted records, preserving cross-file deduplication.
    pub fn calls_from_records(records: &[Value], seen: &mut HashSet<String>) -> Vec<Call> {
        Self::calls_with(|each| records.iter().for_each(each), seen)
    }

    fn calls_with(
        read: impl FnOnce(&mut dyn FnMut(&Value)),
        seen: &mut HashSet<String>,
    ) -> Vec<Call> {
        let mut responses = Responses::default();
        read(&mut |record| responses.take(record));
        responses.into_calls(seen)
    }
}

/// The API responses of the records taken so far, one per response id.
#[derive(Default)]
pub struct Responses {
    calls: IndexMap<String, Call>,
    tools: IndexMap<String, HashSet<String>>,
    anonymous: usize,
    totals: LogTotals,
}

impl Responses {
    /// Takes one record. A later record of the same response replaces its usage and model.
    pub fn take(&mut self, record: &Value) {
        if text(record, "type") == "result" {
            self.totals.take(record, self.calls.len());
            return;
        }
        let message = object(record, "message");
        if text(record, "type") != "assistant"
            || !truthy(get(message, "usage"))
            || text(message, "model") == "<synthetic>"
        {
            return;
        }
        let id = get(message, "id");
        let name = if truthy(id) {
            key(id)
        } else {
            self.anonymous += 1;
            format!("a{}", self.anonymous)
        };
        let model = message.get("model").map_or_else(|| "?".into(), display);
        self.calls.insert(
            name.clone(),
            Call {
                usage: get(message, "usage").clone(),
                model,
                session: text(record, "session_id").to_owned(),
                ..Call::default()
            },
        );
        let used = self.tools.entry(name).or_default();
        if let Some(blocks) = get(message, "content").as_array() {
            for block in blocks {
                if text(block, "type") == "tool_use" {
                    used.insert(key(get(block, "id")));
                }
            }
        }
    }

    /// Responses already in `seen` were counted from an earlier file and are left out. The others
    /// join `seen`.
    pub fn into_calls(self, seen: &mut HashSet<String>) -> Vec<Call> {
        let Self {
            mut calls,
            tools,
            totals,
            ..
        } = self;
        totals.apply_to(&mut calls, seen);
        calls
            .into_iter()
            .filter(|(name, _)| {
                // Only string ids are shared between files.
                !name.starts_with('s') || seen.insert(name.clone())
            })
            .map(|(name, mut call)| {
                call.tools = tools.get(&name).map_or(0, HashSet::len);
                call
            })
            .collect()
    }

    /// The count of records taken without a response id. Each response's id, model and usage.
    /// Tool counts are not kept.
    pub fn parts(&self) -> (usize, impl Iterator<Item = (&str, &str, &Value)>) {
        let calls = self
            .calls
            .iter()
            .map(|(name, call)| (name.as_str(), call.model.as_str(), &call.usage));
        (self.anonymous, calls)
    }

    /// Responses continuing from [`Responses::parts`]; their tool counts are zero.
    pub fn restored(
        anonymous: usize,
        calls: impl Iterator<Item = (String, String, Value)>,
    ) -> Self {
        let mut responses = Self {
            anonymous,
            ..Self::default()
        };
        for (name, model, usage) in calls {
            responses.tools.insert(name.clone(), HashSet::new());
            responses.calls.insert(
                name,
                Call {
                    usage,
                    model,
                    ..Call::default()
                },
            );
        }
        responses
    }
}
