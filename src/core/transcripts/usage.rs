//! Token usage of one response, and of the sessions in a `stream-json` log.

use std::collections::{HashMap, HashSet};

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

/// What one model used.
#[derive(Default)]
struct ModelTotal {
    /// The name in the request. Some gateways repeat it in the reply.
    requested: String,
    /// In the order of [`USAGE_KEYS`].
    tokens: [i64; 4],
    write_1h: i64,
    usd: f64,
    /// Whether the log does not know a part of the cost.
    unpriced: bool,
}

impl ModelTotal {
    fn add(&mut self, entry: &Value) {
        for (total, name) in self.tokens.iter_mut().zip(MODEL_USAGE_KEYS) {
            *total += count(entry, name);
        }
        self.write_1h += count(entry, "cacheCreationEphemeral1hInputTokens");
        // Claude Code guesses the cost of a model it does not know.
        let known = text(entry, "costBasis") != "unknown";
        let usd = get(entry, "costUSD").as_f64().filter(|_| known);
        self.usd += usd.unwrap_or_default();
        self.unpriced |= usd.is_none();
    }

    fn subtract(&mut self, usage: &Value) {
        for (total, used) in self.tokens.iter_mut().zip(tokens(usage)) {
            *total -= used;
        }
        self.write_1h -= count(get(usage, "cache_creation"), "ephemeral_1h_input_tokens");
    }

    /// Replaces the usage of `call`.
    fn apply_to(self, call: &mut Call) {
        let [input, written, read, output] = self.tokens;
        call.usage = json!({
            "input_tokens": input,
            "cache_creation_input_tokens": written,
            "cache_creation": {
                "ephemeral_5m_input_tokens": written - self.write_1h,
                "ephemeral_1h_input_tokens": self.write_1h,
            },
            "cache_read_input_tokens": read,
            "output_tokens": output,
            "speed": get(&call.usage, "speed"),
        });
        call.usd = (!self.unpriced).then_some(self.usd);
    }

    /// Makes `replies` add up to this total, which goes on the first one. The others keep their
    /// usage if the cost is not known. A price can depend on the size of one prompt.
    fn apply_to_all(mut self, mut replies: Replies) {
        for (_, call) in replies.iter_mut().skip(1) {
            if self.unpriced {
                self.subtract(&call.usage);
            } else {
                Self::default().apply_to(call);
            }
        }
        if let Some((_, first)) = replies.first_mut() {
            self.apply_to(first);
        }
    }
}

/// Calls with their ids.
type Replies<'a> = Vec<(&'a String, &'a mut Call)>;

/// Whether a reply of `model` can belong to `name`, which can miss the date.
fn is_same_model(name: &str, model: &str) -> bool {
    let Some(rest) = model.strip_prefix(name) else {
        return false;
    };
    let date = rest.replace('-', "");
    rest.is_empty() || (date.len() == 8 && date.bytes().all(|byte| byte.is_ascii_digit()))
}

/// What the `result` records of one session state.
#[derive(Default)]
struct SessionTotal {
    models: IndexMap<String, ModelTotal>,
    /// How many calls the log held before the last of these records.
    covered: usize,
    /// The id of that record.
    record: String,
}

impl SessionTotal {
    /// Makes `replies` add up to this total. Returns a call for each model without a reply, such
    /// as a web page summarizer.
    fn apply_to(self, mut replies: Replies, seen: &HashSet<String>) -> Vec<(String, Call)> {
        // An earlier file can have counted one of them. The others then keep their own usage.
        let is_counted = |replies: &Replies| replies.iter().any(|(id, _)| seen.contains(*id));
        let mut added = Vec::new();
        for (model, total) in self.models {
            let is_own =
                |call: &Call| is_same_model(&model, &call.model) || call.model == total.requested;
            let own: Replies = replies.extract_if(.., |(_, call)| is_own(call)).collect();
            if own.is_empty() {
                let id = key(&format!("{}/{model}", self.record).into());
                let mut call = Call {
                    model,
                    ..Call::default()
                };
                total.apply_to(&mut call);
                added.push((id, call));
            } else if !is_counted(&own) {
                total.apply_to_all(own);
            }
        }
        // The added calls can include these replies, under a name that only a gateway knows.
        if is_counted(&replies) {
            return Vec::new();
        }
        if !added.is_empty() {
            for (_, call) in replies {
                ModelTotal::default().apply_to(call);
            }
        }
        added
    }
}

/// What the sessions of a `stream-json` log used, by session id. A reply's own output tokens are a
/// placeholder there: <https://code.claude.com/docs/en/agent-sdk/cost-tracking>.
#[derive(Default)]
pub struct LogTotals(IndexMap<String, SessionTotal>);

impl LogTotals {
    /// Takes a `result` record, which ends a turn. The log held `calls` calls before it.
    pub fn take(&mut self, record: &Value, calls: usize) {
        let turn = object(record, "model_usage_since_last_result");
        // The docs only name this total. It includes the earlier runs of a resumed session.
        let running = object(record, "modelUsage");
        let is_running = turn.is_null();
        let models = if is_running { running } else { turn };
        // A crash can leave zeros.
        let is_used = |entry: &Value| MODEL_USAGE_KEYS.iter().any(|name| count(entry, name) > 0);
        let models = models.as_object().into_iter().flatten();
        let used: Vec<_> = models.filter(|(_, entry)| is_used(entry)).collect();
        if used.is_empty() {
            return;
        }
        let session = self.0.entry(text(record, "session_id").to_owned());
        let session = session.or_default();
        if is_running {
            session.models.clear();
        }
        for (name, entry) in used {
            // Replies name the model without a suffix such as `[1m]`.
            let requested = name.split('[').next().unwrap_or(name);
            let model = match text(entry, "canonicalModel") {
                "" => requested,
                model => model,
            };
            let total = session.models.entry(model.to_owned()).or_default();
            requested.clone_into(&mut total.requested);
            total.add(entry);
        }
        session.covered = calls;
        text(record, "uuid").clone_into(&mut session.record);
    }

    /// Makes the calls before each session's last record add up to its totals. Calls whose id is in
    /// `seen` were counted from an earlier file.
    pub fn apply_to(self, calls: &mut IndexMap<String, Call>, seen: &HashSet<String>) {
        let mut replies: HashMap<String, Replies> = HashMap::new();
        for (index, (id, call)) in calls.iter_mut().enumerate() {
            let total = self.0.get(&call.session);
            if total.is_some_and(|total| index < total.covered) {
                replies
                    .entry(call.session.clone())
                    .or_default()
                    .push((id, call));
            }
        }
        let mut added = Vec::new();
        for (session, total) in self.0 {
            let replies = replies.remove(&session).unwrap_or_default();
            added.extend(total.apply_to(replies, seen));
        }
        calls.extend(added);
    }
}
