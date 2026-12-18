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

/// The items of a list flag given comma separated, repeated or both. A comma inside `()` or
/// `[]` stays in the item, so a job named `test (a, b)` survives; empty items are dropped.
pub fn split_list(values: &[String]) -> Vec<String> {
    let mut items = Vec::new();
    for value in values {
        let mut depth = 0_u32;
        let mut current = String::new();
        for ch in value.chars() {
            match ch {
                '(' | '[' => depth += 1,
                ')' | ']' => depth = depth.saturating_sub(1),
                ',' if depth == 0 => {
                    items.push(std::mem::take(&mut current));
                    continue;
                }
                _ => {}
            }
            current.push(ch);
        }
        items.push(current);
    }
    items
        .into_iter()
        .map(|item| item.trim().to_owned())
        .filter(|item| !item.is_empty())
        .collect()
}

/// The `KEY=VALUE` items of a flag given comma separated, repeated or both. A piece with no `=`
/// continues the value before it, so `browsers=a,b` stays one item.
pub fn split_facts(values: &[String]) -> Vec<String> {
    let mut items: Vec<String> = Vec::new();
    for value in values {
        for (index, piece) in value.split(',').enumerate() {
            match items.last_mut() {
                Some(last) if index > 0 && !piece.contains('=') => {
                    last.push(',');
                    last.push_str(piece);
                }
                _ => items.push(piece.to_owned()),
            }
        }
    }
    items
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
    fn list_flags_split_on_commas_outside_brackets() {
        let given = vec!["a, b".to_owned(), "test (x, y),c".to_owned()];
        assert_eq!(split_list(&given), ["a", "b", "test (x, y)", "c"]);
    }

    #[test]
    fn facts_split_on_commas_before_a_new_key() {
        let given = vec!["os=mac,browsers=a,b".to_owned(), "x=1".to_owned()];
        assert_eq!(split_facts(&given), ["os=mac", "browsers=a,b", "x=1"]);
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
