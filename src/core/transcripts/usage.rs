//! Token usage of one response, and of the sessions in a `stream-json` log.

use std::collections::{HashMap, HashSet};

use indexmap::{IndexMap, IndexSet};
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

/// The same keys in a `modelUsage` entry, then the cache writes that last an hour.
const MODEL_USAGE_KEYS: [&str; 5] = [
    "inputTokens",
    "cacheCreationInputTokens",
    "cacheReadInputTokens",
    "outputTokens",
    "cacheCreationEphemeral1hInputTokens",
];

/// The tokens of a response's `usage`, in the order of [`USAGE_KEYS`].
pub fn tokens(usage: &Value) -> [i64; 4] {
    USAGE_KEYS.map(|key| count(usage, key))
}

/// The context a response read: its input, cache write and cache read tokens.
pub fn context(usage: &Value) -> i64 {
    tokens(usage)[..3].iter().sum()
}

/// The tokens of a response's `usage`, in the order of [`MODEL_USAGE_KEYS`].
fn all_tokens(usage: &Value) -> [i64; 5] {
    let [input, written, read, output] = tokens(usage);
    let write_1h = count(get(usage, "cache_creation"), "ephemeral_1h_input_tokens");
    [input, written, read, output, write_1h]
}

/// What one model used.
#[derive(Default)]
struct ModelTotal {
    /// The names in the requests. Some gateways repeat them in the replies.
    requested: IndexSet<String>,
    /// In the order of [`MODEL_USAGE_KEYS`].
    tokens: [i64; 5],
    usd: f64,
    /// Whether the log does not know a part of the cost.
    unpriced: bool,
}

impl ModelTotal {
    fn add(&mut self, entry: &Value) {
        for (total, name) in self.tokens.iter_mut().zip(MODEL_USAGE_KEYS) {
            *total += count(entry, name);
        }
        // Claude Code guesses the cost of a model it does not know.
        let known = text(entry, "costBasis") != "unknown";
        let usd = get(entry, "costUSD").as_f64().filter(|_| known);
        self.usd += usd.unwrap_or_default();
        self.unpriced |= usd.is_none();
    }

    /// Replaces the usage of `call`.
    fn apply_to(self, call: &mut Call) {
        let [input, written, read, output, write_1h] = self.tokens;
        call.usage = json!({
            "input_tokens": input,
            "cache_creation_input_tokens": written,
            "cache_creation": {
                "ephemeral_5m_input_tokens": written - write_1h,
                "ephemeral_1h_input_tokens": write_1h,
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
        // The total misses killed replies whose session went on in the same log.
        self.unpriced |= !can_include(self.tokens, &replies);
        let missing = without(self.tokens, &replies);
        let Some(((_, first), others)) = replies.split_first_mut() else {
            return;
        };
        if self.unpriced {
            self.tokens = all_tokens(&first.usage);
            for (tokens, missing) in self.tokens.iter_mut().zip(missing) {
                *tokens += missing.max(0);
            }
        } else {
            for (_, call) in others {
                Self::default().apply_to(call);
            }
        }
        self.apply_to(first);
    }
}

/// Calls with their ids.
type Replies<'a> = Vec<(&'a String, &'a mut Call)>;

/// `tokens` without the usage of `replies`.
fn without(mut tokens: [i64; 5], replies: &Replies) -> [i64; 5] {
    for (_, call) in replies {
        for (left, own) in tokens.iter_mut().zip(all_tokens(&call.usage)) {
            *left -= own;
        }
    }
    tokens
}

/// Whether `tokens` can include `replies`. Only the first three counts of a reply are exact.
fn can_include(tokens: [i64; 5], replies: &Replies) -> bool {
    without(tokens, replies)[..3].iter().all(|left| *left >= 0)
}

/// `model` without a suffix such as `[1m]`. Replies usually leave it out.
fn without_suffix(model: &str) -> &str {
    model.split('[').next().unwrap_or(model)
}

/// `model` without a date at its end, such as `-20250929`.
fn undated(model: &str) -> &str {
    let is_date = |end: &str| end.len() == 8 && end.bytes().all(|byte| byte.is_ascii_digit());
    let name = model.rsplit_once('-').filter(|(_, end)| is_date(end));
    name.map_or(model, |(name, _)| name)
}

/// What the `result` records of one session state.
#[derive(Default)]
struct SessionTotal {
    /// By the public name of the model, without its date.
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
        let mut added_tokens = [0; 5];
        for (name, total) in self.models {
            let is_own = |call: &Call| {
                let model = without_suffix(&call.model);
                undated(model) == name || total.requested.contains(model)
            };
            let own: Replies = replies.extract_if(.., |(_, call)| is_own(call)).collect();
            if own.is_empty() {
                for (sum, tokens) in added_tokens.iter_mut().zip(total.tokens) {
                    *sum += tokens;
                }
                let model = total.requested.first().cloned().unwrap_or(name);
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
        if !can_include(added_tokens, &replies) {
            return added;
        }
        if is_counted(&replies) {
            return Vec::new();
        }
        for (_, call) in replies {
            ModelTotal::default().apply_to(call);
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
            let requested = without_suffix(name);
            let model = match text(entry, "canonicalModel") {
                "" => requested,
                model => model,
            };
            let total = session.models.entry(undated(model).to_owned());
            let total = total.or_default();
            total.requested.insert(requested.to_owned());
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
