//! Pull request JSON as the hosts print it. Fixtures give only the fields they need.

use serde_json::{Value, json};

/// `defaults` with each field of `fields` set over it.
pub fn overlay(mut defaults: Value, fields: &Value) -> Value {
    for (key, value) in fields.as_object().expect("fields is an object") {
        defaults[key] = value.clone();
    }
    defaults
}

/// An open GitHub pull request of `acme/app` from `topic` into `main`.
/// It has the shape `gh pr list --json` prints, with `fields` set over the defaults.
pub fn github_pull(number: u64, fields: Value) -> Value {
    overlay(
        json!({
            "number": number,
            "url": format!("https://github.com/acme/app/pull/{number}"),
            "title": "t",
            "state": "OPEN",
            "mergedAt": null,
            "closedAt": null,
            "baseRefName": "main",
            "headRefName": "topic",
            "headRefOid": "abc",
            "isCrossRepository": false,
        }),
        &fields,
    )
}

/// An open Forgejo pull request of `acme/app` into `main`.
/// It has the shape the pull request routes print, with `fields` set over the defaults.
/// A `head` in `fields` replaces the whole `head` object.
pub fn forgejo_pull(number: u64, fields: Value) -> Value {
    overlay(
        json!({
            "number": number,
            "html_url": format!("https://codeberg.org/acme/app/pulls/{number}"),
            "title": format!("Title of {number}"),
            "state": "open",
            "merged": false,
            "merged_at": null,
            "closed_at": null,
            "base": {"ref": "main", "repo": {"full_name": "acme/app"}},
            "head": {"ref": "topic", "sha": "abc"},
        }),
        &fields,
    )
}
