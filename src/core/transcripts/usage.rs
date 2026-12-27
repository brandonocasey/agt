//! Token usage of one response, and of a whole run in a `stream-json` log.

use std::collections::HashMap;

use indexmap::IndexMap;
use serde_json::{Value, json};

use super::json::{count, get, key, object, text};
use super::records::Call;

/// The usage keys of a response, in the order input, cache write, cache read, output.
pub const USAGE_KEYS: [&str; 4] = [
    "input_tokens",
    "cache_creation_input_tokens",
    "cache_read_input_tokens",
    "output_tokens",
];

/// The same keys in a `modelUsage` entry.
const MODEL_USAGE_KEYS: [&str; 4] = [
    "inputTokens",
    "cacheCreationInputTokens",
    "cacheReadInputTokens",
    "outputTokens",
];

/// The tokens of a response's `usage`, in the order of [`USAGE_KEYS`].
pub fn tokens(usage: &Value) -> [i64; 4] {
    USAGE_KEYS.map(|key| count(usage, key))
}

/// The context a response read: its input, cache write and cache read tokens.
pub fn context(usage: &Value) -> i64 {
    tokens(usage)[..3].iter().sum()
}

/// What one model used in a run.
#[derive(Default)]
struct ModelTotal {
    /// In the order of [`USAGE_KEYS`].
    tokens: [i64; 4],
    write_1h: i64,
    usd: f64,
}

impl ModelTotal {
    fn add(&mut self, entry: &Value) {
        for (total, name) in self.tokens.iter_mut().zip(MODEL_USAGE_KEYS) {
            *total += count(entry, name);
        }
        self.write_1h += count(entry, "cacheCreationEphemeral1hInputTokens");
        // Claude Code guesses the cost of a model it does not know.
        if text(entry, "costBasis") != "unknown" {
            self.usd += get(entry, "costUSD").as_f64().unwrap_or_default();
        }
    }

    /// One call to `model` with all of this usage.
    fn into_call(self, model: String, speed: Value) -> Call {
        let [input, written, read, output] = self.tokens;
        Call {
            usage: json!({
                "input_tokens": input,
                "cache_creation_input_tokens": written,
                "cache_creation": {
                    "ephemeral_5m_input_tokens": written - self.write_1h,
                    "ephemeral_1h_input_tokens": self.write_1h,
                },
                "cache_read_input_tokens": read,
                "output_tokens": output,
                "speed": speed,
            }),
            model,
            tools: 0,
            usd: (self.usd > 0.0).then_some(self.usd),
        }
    }
}

/// What a run used by model. In a `stream-json` log, a reply's own output tokens are a placeholder:
/// <https://code.claude.com/docs/en/agent-sdk/cost-tracking>.
#[derive(Default)]
pub struct RunTotals {
    models: IndexMap<String, ModelTotal>,
    /// The id of the last `result` record.
    last_record: String,
}

impl RunTotals {
    /// Takes a `result` record, which ends a turn.
    pub fn take(&mut self, record: &Value) {
        // `modelUsage` is a running total that includes a resumed session's earlier runs.
        // The turn's own usage is exact but undocumented, so the total is the fallback.
        let mut entries = object(record, "model_usage_since_last_result");
        if entries.is_null() {
            self.models.clear();
            entries = object(record, "modelUsage");
        }
        for (model, entry) in entries.as_object().into_iter().flatten() {
            // Replies name the model without a suffix such as `[1m]`.
            let name = model.split('[').next().unwrap_or(model);
            self.models.entry(name.to_owned()).or_default().add(entry);
        }
        self.last_record = text(record, "uuid").to_owned();
    }

    /// Moves all that a model used to its first call.
    /// Adds a call for a model without a reply, such as a web page summarizer.
    pub fn apply(mut self, calls: &mut IndexMap<String, Call>) {
        if !self.cover(calls) {
            return;
        }
        for call in calls.values_mut() {
            let total = self.models.shift_remove(&call.model).unwrap_or_default();
            *call = total.into_call(call.model.clone(), get(&call.usage, "speed").clone());
        }
        for (model, total) in self.models {
            let id = key(&format!("{}/{model}", self.last_record).into());
            calls.insert(id, total.into_call(model, Value::Null));
        }
    }

    /// Whether the totals hold at least the context that `calls` read. A crash can leave zeros in a
    /// `result` record.
    fn cover(&self, calls: &IndexMap<String, Call>) -> bool {
        let contexts = self.models.iter().map(|(model, total)| {
            let context: i64 = total.tokens[..3].iter().sum();
            (model.as_str(), context)
        });
        let mut left: HashMap<&str, i64> = contexts.collect();
        for call in calls.values() {
            let Some(left) = left.get_mut(call.model.as_str()) else {
                return false;
            };
            *left -= context(&call.usage);
            if *left < 0 {
                return false;
            }
        }
        true
    }
}
