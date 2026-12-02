use serde_json::json;

use super::*;

#[test]
fn keys_are_renamed_at_every_depth() {
    let value = json!({
        "updatedAt": 1,
        "plain": [{"parentPr": null, "id": "x"}],
        "already_snake": {"sourceType": "a", "kept_as_is": 2},
        "values": "stayCamel",
    });
    assert_eq!(
        snake_case_keys(value),
        json!({
            "updated_at": 1,
            "plain": [{"parent_pr": null, "id": "x"}],
            "already_snake": {"source_type": "a", "kept_as_is": 2},
            "values": "stayCamel",
        })
    );
}
