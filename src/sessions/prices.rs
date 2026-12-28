//! Per-model USD rates: a built-in table with `<config>/agt/model-prices.json` (override: `AGT_PRICES`)
//! laid over it. The file is described in `docs/reference.md`.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::core::error::{Error, Result};
use crate::core::local;
use crate::core::transcripts::Call;
use crate::core::transcripts::json::{count, get, text};
use crate::core::transcripts::usage::tokens;

pub struct Prices {
    /// The user's file; searched first.
    user: Map<String, Value>,
    built_in: Map<String, Value>,
}

/// Cost of a cache write, a cache read and an output token, relative to an input token.
/// These estimate shares of a cost; per-model prices are not used.
pub const WRITE_WEIGHT: f64 = 2.0;
pub const READ_WEIGHT: f64 = 0.1;
pub const OUTPUT_WEIGHT: f64 = 5.0;

/// USD for one response, split by what was billed.
#[derive(Clone, Copy, Default)]
pub struct Parts {
    pub input: f64,
    pub write: f64,
    pub read: f64,
    pub output: f64,
}

impl Parts {
    /// The parts in the order input, write, read, output.
    pub fn values(self) -> [f64; 4] {
        [self.input, self.write, self.read, self.output]
    }

    pub fn total(self) -> f64 {
        self.values().iter().fold(0.0, |sum, value| sum + value)
    }

    /// The parts relative to an input token, for a model without rates.
    fn weighted(usage: &Value) -> Self {
        let [input, written, read, output] = tokens(usage).map(|count| count as f64);
        Self {
            input,
            write: written * WRITE_WEIGHT,
            read: read * READ_WEIGHT,
            output: output * OUTPUT_WEIGHT,
        }
    }

    /// Scales the parts to a total of `usd`.
    fn of_total(self, usd: f64) -> Self {
        let sum = self.total();
        if sum == 0.0 {
            return self;
        }
        let factor = usd / sum;
        Self {
            input: self.input * factor,
            write: self.write * factor,
            read: self.read * factor,
            output: self.output * factor,
        }
    }
}

/// The built-in table, from the file next to this one.
const BUILT_IN: &str = include_str!("model-prices.json");

/// The file `AGT_PRICES` names, else the optional one in agt's config directory.
/// The flag is true for the named file, which has to exist.
fn path() -> Result<(PathBuf, bool)> {
    if let Some(path) = std::env::var_os("AGT_PRICES").filter(|path| !path.is_empty()) {
        return Ok((PathBuf::from(path), true));
    }
    Ok((local::agt_config_file("model-prices.json")?, false))
}

fn failed(path: &Path, reason: &str) -> Error {
    Error::new(format!(
        "cannot read prices from {}: {reason} (docs/reference.md describes the file)",
        path.display()
    ))
}

/// The `models` object of a prices file.
fn models_of(raw: &str) -> std::result::Result<Map<String, Value>, String> {
    let value: Value = serde_json::from_str(raw).map_err(|error| error.to_string())?;
    match value.get("models") {
        Some(Value::Object(models)) => Ok(models.clone()),
        _ => Err("no \"models\" object".into()),
    }
}

/// Whether the rest of a model's name starts with a version such as `-6`. A date has more digits.
fn adds_version(rest: &str) -> bool {
    let number = rest.split('-').nth(1).unwrap_or_default();
    (1..=2).contains(&number.len()) && number.bytes().all(|byte| byte.is_ascii_digit())
}

fn rate(rates: &Value, key: &str) -> f64 {
    get(rates, key).as_f64().unwrap_or_default()
}

impl Prices {
    /// Loads the built-in table and the user's file (see [`path`]), which is searched first.
    /// A missing default file leaves only the built-in table. An unreadable or invalid file,
    /// or a missing `AGT_PRICES` one, is an error.
    pub fn load() -> Result<Self> {
        let built_in = models_of(BUILT_IN)
            .map_err(|reason| Error::new(format!("built-in prices: {reason}")))?;
        let (path, named) = path()?;
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == ErrorKind::NotFound && !named => {
                return Ok(Self {
                    user: Map::new(),
                    built_in,
                });
            }
            Err(error) => return Err(failed(&path, &error.to_string())),
        };
        let user = models_of(&raw).map_err(|reason| failed(&path, &reason))?;
        Ok(Self { user, built_in })
    }

    /// The entry with the longest name that equals `model` or prefixes it before a `-`.
    fn longest<'a>(models: &'a Map<String, Value>, model: &str) -> Option<(&'a String, &'a Value)> {
        let mut best: Option<(&String, &Value)> = None;
        for (name, rates) in models {
            let fits = model == name
                || model
                    .strip_prefix(name.as_str())
                    .is_some_and(|rest| rest.starts_with('-'));
            if fits && best.is_none_or(|(chosen, _)| name.len() > chosen.len()) {
                best = Some((name, rates));
            }
        }
        best
    }

    /// Uses the user's rates for `model` when a key matches, else the built-in ones.
    /// A user key for a model family beats a more specific built-in key.
    fn rates(&self, model: &str) -> Option<&Value> {
        if let Some((_, rates)) = Self::longest(&self.user, model) {
            return Some(rates);
        }
        let (name, rates) = Self::longest(&self.built_in, model)?;
        (!adds_version(&model[name.len()..])).then_some(rates)
    }

    /// Like [`Self::usd`] for one call. If its log states the cost, the rates only split it.
    pub fn call_usd(&self, call: &Call) -> Option<Parts> {
        let parts = self.usd(&call.model, &call.usage);
        let Some(usd) = call.usd else {
            return parts;
        };
        let parts = parts.unwrap_or_else(|| Parts::weighted(&call.usage));
        Some(parts.of_total(usd))
    }

    /// USD parts of `usage`, or `None` for a model neither table prices.
    pub fn usd(&self, model: &str, usage: &Value) -> Option<Parts> {
        let base = self.rates(model)?;
        let [input, written, read, output] = tokens(usage).map(|count| count as f64);
        let over = get(base, "over");
        let rates = if base.get("over").is_some()
            && input + written + read > get(over, "prompt_tokens").as_f64().unwrap_or_default()
        {
            over
        } else {
            base
        };
        let split = get(usage, "cache_creation");
        let (five, hour) = (
            get(split, "ephemeral_5m_input_tokens"),
            get(split, "ephemeral_1h_input_tokens"),
        );
        let (five, hour) = if five.is_null() && hour.is_null() {
            (written, 0.0)
        } else {
            (
                count(split, "ephemeral_5m_input_tokens") as f64,
                count(split, "ephemeral_1h_input_tokens") as f64,
            )
        };
        let multiplier = if text(usage, "speed") == "fast" {
            base.get("fast_multiplier")
                .and_then(Value::as_f64)
                .unwrap_or(1.0)
        } else {
            1.0
        };
        let scale = multiplier / 1e6;
        Some(Parts {
            input: input * rate(rates, "input") * scale,
            write: (five * rate(rates, "write_5m") + hour * rate(rates, "write_1h")) * scale,
            read: read * rate(rates, "read") * scale,
            output: output * rate(rates, "output") * scale,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_table_prices_a_known_model() {
        let models = models_of(BUILT_IN).unwrap();
        assert!(models.contains_key("claude-opus-4-8"));
        let prices = Prices {
            user: Map::new(),
            built_in: models,
        };
        let usage = serde_json::json!({"input_tokens": 1_000_000});
        let parts = prices.usd("claude-opus-4-8-20260101", &usage).unwrap();
        assert!((parts.input - 5.0).abs() < 1e-9);
        assert!(prices.usd("no-such-model", &usage).is_none());
    }

    #[test]
    fn a_built_in_price_covers_dates_but_no_other_version() {
        let prices = Prices {
            user: Map::new(),
            built_in: models_of(r#"{"models": {"claude-opus-5": {"input": 5}}}"#).unwrap(),
        };
        let usage = serde_json::json!({"input_tokens": 1_000_000});
        for (model, priced) in [
            ("claude-opus-5", true),
            ("claude-opus-5-20260101", true),
            ("claude-opus-5-2026-01-01", true),
            ("claude-opus-5-6", false),
            ("claude-opus-5-10-20260101", false),
        ] {
            assert_eq!(prices.usd(model, &usage).is_some(), priced, "{model}");
        }
    }
}
