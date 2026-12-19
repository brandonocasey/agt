//! The one shape of a JSON list: `{count, <plural>: [...]}`.

use serde_json::{Map, Value, json};

/// `{count, <plural>: items}`.
pub fn list(plural: &str, items: Vec<Value>) -> Value {
    let mut map = Map::new();
    map.insert("count".to_owned(), json!(items.len()));
    map.insert(plural.to_owned(), Value::Array(items));
    Value::Object(map)
}

/// How many rows a `--limit` allows: every row when there is no limit.
pub fn row_limit(limit: Option<u32>) -> usize {
    limit.map_or(usize::MAX, |limit| limit as usize)
}

/// A time in the one output form, RFC 3339 UTC with seconds; text that does not parse stays as
/// it was, an empty one becomes null.
pub fn time(stamp: &str) -> Value {
    if stamp.is_empty() {
        return Value::Null;
    }
    match super::clock::normalize(stamp) {
        Ok(text) => Value::String(text),
        Err(_) => Value::String(stamp.to_owned()),
    }
}

/// `value` with every time in the one form: a string under a key that ends `_at` becomes RFC 3339
/// UTC with seconds, and an empty one becomes null.
pub fn times(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, item)| match item {
                    Value::String(text) if key.ends_with("_at") => (key, time(&text)),
                    other => (key, times(other)),
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(times).collect()),
        other => other,
    }
}

/// Value parser of a comma-split list flag: an empty item (`a,,b`, `a,` or `''`) is a usage error.
pub fn non_blank_item(raw: &str) -> Result<String, String> {
    if raw.trim().is_empty() {
        return Err("empty item; give a value between commas".to_owned());
    }
    Ok(raw.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_carry_a_count() {
        let shaped = list("things", vec![json!(1), json!(2)]);
        assert_eq!(shaped, json!({"count": 2, "things": [1, 2]}));
    }

    #[test]
    fn an_empty_item_is_refused() {
        assert_eq!(non_blank_item(" a ").as_deref(), Ok("a"));
        assert!(non_blank_item("").is_err());
        assert!(non_blank_item("  ").is_err());
    }

    #[test]
    fn every_time_key_is_normalized() {
        let raw =
            json!({"a": [{"created_at": "2026-01-02T03:04:05.9Z", "updated_at": "", "x": ""}]});
        let want =
            json!({"a": [{"created_at": "2026-01-02T03:04:05Z", "updated_at": null, "x": ""}]});
        assert_eq!(times(raw), want);
    }

    #[test]
    fn times_have_seconds_and_missing_is_null() {
        assert_eq!(
            time("2026-01-02T03:04:05.678Z"),
            json!("2026-01-02T03:04:05Z")
        );
        assert_eq!(time(""), Value::Null);
        assert_eq!(
            time("2026-01-02T03:04:05+02:00"),
            json!("2026-01-02T01:04:05Z")
        );
    }
}
