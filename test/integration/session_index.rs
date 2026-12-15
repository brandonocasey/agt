//! `agt sessions search`: the private session index and what it finds.

use std::fs;
use std::os::unix::fs::symlink;

use serde_json::{Value, json};

use crate::support::OutputText;
use crate::task::{Task, assert_snake_case_keys, lines, mode, sources, texts, user};

/// The index manifest.
fn manifest(task: &Task) -> Value {
    let text = fs::read_to_string(task.tasks().join("session-index/manifest.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// Every stored shard, found by the source path it records.
fn shards(task: &Task) -> Vec<Value> {
    fs::read_dir(task.tasks().join("session-index/shards"))
        .unwrap()
        .map(|entry| {
            let text = fs::read_to_string(entry.unwrap().path()).unwrap();
            serde_json::from_str(&text).unwrap()
        })
        .collect()
}

/// The stored state of `source`.
fn stored(task: &Task, source: &str) -> Value {
    shards(task)
        .into_iter()
        .find(|shard| shard["path"] == source)
        .unwrap_or_else(|| panic!("no shard for {source}"))["state"]
        .clone()
}

#[test]
fn indexes_metadata_ids_and_searches_human_turns_with_bounded_context() {
    let task = Task::sessions();
    let source = task.file("history.jsonl");
    let item = |role: &str, kind: &str, text: &str| {
        json!({"type": "response_item", "payload": {"type": "message", "role": role,
            "content": [{"type": kind, "text": text}]}})
    };
    task.write(
        &source,
        &lines(&[
            json!({"type": "session_meta", "payload": {"id": "codex-session"}}),
            item("developer", "input_text", "needle injected AGENTS"),
            json!({"type": "response_item", "payload": {"type": "function_call_output", "output": "needle tool output"}}),
            item("user", "input_text", "# AGENTS.md instructions\nneedle injected"),
            item("user", "input_text", "needle codex request"),
            item("assistant", "output_text", "codex reply"),
            json!({"type": "user", "isMeta": true, "sessionId": "ignored", "message": {"role": "user", "content": "needle injected skill"}}),
            json!({"type": "user", "sessionId": "claude-user", "message": {"role": "user", "content": [{"type": "text", "text": "needle claude request"}]}}),
            json!({"type": "assistant", "sessionId": "claude-user", "message": {"role": "assistant", "content": [{"type": "text", "text": "claude reply"}, {"type": "tool_use", "name": "ignored"}]}}),
        ]),
    );
    let file = source.to_str().unwrap();
    let results = task.run(&[
        "search", "--query", "needle", "--file", file, "--limit", "3",
    ]);
    assert_eq!(results.as_array().unwrap().len(), 2);
    assert_eq!(
        texts(&results),
        ["needle claude request", "needle codex request"]
    );
    assert_eq!(results[1]["session_id"], "codex-session");
    let roles: Vec<&str> = results[1]["context"]
        .as_array()
        .unwrap()
        .iter()
        .map(|turn| turn["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["user", "assistant"]);
    let resolved = task.run(&["search", "--session", "codex-session", "--file", file]);
    assert_eq!(resolved["sources"][0], file);
    let excessive = task.fail(&[
        "search", "--query", "needle", "--file", file, "--limit", "1001",
    ]);
    assert!(excessive.contains("1001 is not in 1..=1000"), "{excessive}");
}

#[test]
fn the_limit_goes_up_to_a_thousand_results() {
    let task = Task::sessions();
    let source = task.file("many.jsonl");
    let entries: Vec<Value> = (0..150)
        .map(|number| user("many", &format!("needle {number}")))
        .collect();
    task.write(&source, &lines(&entries));
    let file = source.to_str().unwrap();
    let search = |limit: &str| {
        task.run(&["search", "needle", "--file", file, "--limit", limit])
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(search("1000"), 150);
    assert_eq!(search("120"), 120);
    assert_eq!(search("1"), 1);
}

#[test]
fn the_query_is_an_argument_or_a_flag_but_not_both() {
    let task = Task::sessions();
    let source = task.file("query.jsonl");
    task.write(&source, &lines(&[user("query", "PUBS-3410 is the ticket")]));
    let file = source.to_str().unwrap();
    let positional = task.run(&["search", "pubs-3410", "--file", file]);
    let flag = task.run(&["search", "--query", "pubs-3410", "--file", file]);
    assert_eq!(texts(&positional), ["PUBS-3410 is the ticket"]);
    assert_eq!(positional, flag);
    let both = task.raw(&["search", "pubs-3410", "--query", "ticket", "--file", file]);
    let error = both.stderr_text();
    assert_eq!(both.status.code(), Some(2), "{error}");
    assert!(error.contains("cannot be used with"), "{error}");
}

#[test]
fn printed_timestamps_are_one_rfc_3339_format_and_the_index_keeps_the_original() {
    let task = Task::sessions();
    let source = task.file("stamps.jsonl");
    let at = |kind: &str, stamp: Value, text: &str| {
        json!({"type": kind, "sessionId": "stamps", "timestamp": stamp,
            "message": {"role": kind, "content": text}})
    };
    task.write(
        &source,
        &lines(&[
            at("user", json!(1_767_225_600), "needle seconds"),
            at("assistant", json!(1_767_225_601_500_i64), "millis reply"),
            at("user", json!("2026-01-01T02:00:02+02:00"), "needle offset"),
            at(
                "assistant",
                json!("2026-01-01T00:00:03.250Z"),
                "string reply",
            ),
            at("assistant", json!("1767225604"), "digits reply"),
        ]),
    );
    let file = source.to_str().unwrap();
    let results = task.run(&["search", "needle", "--file", file]);
    assert_eq!(results[0]["timestamp"], "2026-01-01T00:00:02.000Z");
    assert_eq!(results[1]["timestamp"], "2026-01-01T00:00:00.000Z");
    let context: Vec<&Value> = results[0]["context"]
        .as_array()
        .unwrap()
        .iter()
        .map(|turn| &turn["timestamp"])
        .collect();
    assert_eq!(
        context,
        [
            "2026-01-01T00:00:00.000Z",
            "2026-01-01T00:00:01.500Z",
            "2026-01-01T00:00:02.000Z",
            "2026-01-01T00:00:03.250Z",
            "2026-01-01T00:00:04.000Z"
        ]
    );
    let stored = &stored(&task, file)["turns"];
    assert_eq!(stored[0]["timestamp"], 1_767_225_600);
    assert_eq!(stored[2]["timestamp"], "2026-01-01T02:00:02+02:00");
}

#[test]
fn user_turns_of_subagents_are_not_human_turns() {
    let task = Task::sessions();
    let claude = task
        .home()
        .join(".claude/projects/p/main/subagents/agent-a1.jsonl");
    let sidechain = |kind: &str, text: &str| {
        json!({"type": kind, "isSidechain": true, "agentId": "a1", "sessionId": "main",
            "message": {"role": kind, "content": text}})
    };
    task.write(
        &claude,
        &lines(&[
            sidechain("user", "needle prompt from the parent"),
            sidechain("assistant", "needle sub-agent reply"),
        ]),
    );
    let main = task.home().join(".claude/projects/p/main.jsonl");
    task.write(&main, &lines(&[user("main", "needle typed by a person")]));
    let rollout = task
        .home()
        .join(".codex/sessions/2026/03/05/rollout-spawned.jsonl");
    let spawned = json!({"type": "session_meta", "payload": {"id": "spawned", "source":
        {"subagent": {"thread_spawn": {"parent_thread_id": "parent", "agent_role": "explorer"}}}}});
    let message = |text: &str| {
        json!({"type": "response_item", "payload": {"type": "message", "role": "user",
            "content": [{"type": "input_text", "text": text}]}})
    };
    task.write(&rollout, &lines(&[spawned, message("needle codex prompt")]));
    let builtin = task
        .home()
        .join(".codex/sessions/2026/03/05/rollout-guardian.jsonl");
    let guardian = json!({"type": "session_meta", "payload": {"id": "guardian",
        "parent_thread_id": "parent", "source": {"subagent": {"other": "guardian"}}}});
    task.write(
        &builtin,
        &lines(&[guardian, message("needle guardian prompt")]),
    );

    let results = task.run(&["search", "needle"]);
    assert_eq!(texts(&results), ["needle typed by a person"]);
    assert_eq!(task.run(&["search"])["human_turns"], 1);

    // The scan continues from the stored state, which knows the rollout is a subagent's.
    let mut appended = fs::read_to_string(&rollout).unwrap();
    appended.push_str(&lines(&[message("needle second prompt")]));
    fs::write(&rollout, appended).unwrap();
    assert_eq!(task.run(&["search", "needle"]).as_array().unwrap().len(), 1);
}

#[test]
fn a_later_session_meta_does_not_make_a_subagent_rollout_human() {
    let task = Task::sessions();
    let rollout = task.file("resumed-subagent.jsonl");
    let meta = |source: Value| json!({"type": "session_meta", "payload": {"id": "child", "source": source}});
    let message = json!({"type": "response_item", "payload": {"type": "message", "role": "user",
        "content": [{"type": "input_text", "text": "needle prompt from the parent"}]}});
    task.write(
        &rollout,
        &lines(&[
            meta(json!({"subagent": {"thread_spawn": {"parent_thread_id": "parent"}}})),
            meta(json!("exec")),
            message,
        ]),
    );
    let results = task.run(&["search", "needle", "--file", rollout.to_str().unwrap()]);
    assert_eq!(texts(&results), Vec::<&str>::new());
}

#[test]
fn a_subagent_prompt_on_a_final_line_without_a_newline_is_not_a_human_turn() {
    let task = Task::sessions();
    let rollout = task.file("unterminated-subagent.jsonl");
    let spawned = json!({"type": "session_meta", "payload": {"id": "spawned", "source":
        {"subagent": {"thread_spawn": {"parent_thread_id": "parent"}}}}});
    let message = json!({"type": "response_item", "payload": {"type": "message", "role": "user",
        "content": [{"type": "input_text", "text": "needle prompt from the parent"}]}});
    task.write(&rollout, &format!("{}{message}", lines(&[spawned])));
    let results = task.run(&["search", "needle", "--file", rollout.to_str().unwrap()]);
    assert_eq!(texts(&results), Vec::<&str>::new());
}

#[test]
fn one_prompt_with_the_same_instant_written_three_ways_is_one_result() {
    for other in [
        json!(1_767_225_604_500_i64),
        json!("2026-01-01T00:00:04.500Z"),
    ] {
        let task = Task::sessions();
        let directory = task.home().join(".claude/projects/test");
        let row = |stamp: Value| {
            lines(&[
                json!({"type": "user", "sessionId": "dedup", "timestamp": stamp,
                "message": {"role": "user", "content": "needle once"}}),
            ])
        };
        task.write(&directory.join("a.jsonl"), &row(json!("1767225604500")));
        task.write(&directory.join("b.jsonl"), &row(other.clone()));
        let results = task.run(&["search", "needle"]);
        assert_eq!(texts(&results), ["needle once"], "{other}");
        assert_eq!(
            results[0]["sources"].as_array().unwrap().len(),
            2,
            "{other}"
        );
    }
}

#[test]
fn a_subagent_keeps_the_human_turns_it_inherits_from_its_parent() {
    let task = Task::sessions();
    let rollout = task.file("forked-subagent.jsonl");
    let message = |ordinal: i64, text: &str| {
        json!({"type": "response_item", "ordinal": ordinal, "payload": {"type": "message",
            "role": "user", "content": [{"type": "input_text", "text": text}]}})
    };
    let meta = json!({"type": "session_meta", "payload": {"id": "child", "forked_from_id": "parent",
        "subagent_history_start_ordinal": 1,
        "source": {"subagent": {"thread_spawn": {"parent_thread_id": "parent"}}}}});
    task.write(
        &rollout,
        &lines(&[
            meta,
            message(0, "needle typed in parent"),
            message(1, "needle prompt"),
        ]),
    );
    let results = task.run(&[
        "search",
        "needle",
        "--session",
        "child",
        "--file",
        rollout.to_str().unwrap(),
    ]);
    assert_eq!(texts(&results), ["needle typed in parent"]);
    assert_eq!(results[0]["inherited"], true);
}

#[test]
fn discovers_old_claude_history_archive_and_alternate_profiles() {
    let task = Task::sessions();
    let home = task.home();
    let files = [
        home.join(".claude/history.jsonl"),
        home.join(".claude/archives/old.jsonl"),
        home.join(".claude-work/projects/team/session.jsonl"),
    ];
    for (index, file) in files.iter().enumerate() {
        let entry = if index == 0 {
            json!({"display": format!("archive needle {index}"), "sessionId": format!("claude-{index}")})
        } else {
            user(
                &format!("claude-{index}"),
                &format!("archive needle {index}"),
            )
        };
        task.write(file, &lines(&[entry]));
    }
    let results = task.run(&["search", "--query", "archive needle"]);
    let mut sessions: Vec<&str> = results
        .as_array()
        .unwrap()
        .iter()
        .map(|result| result["session_id"].as_str().unwrap())
        .collect();
    sessions.sort_unstable();
    assert_eq!(sessions, ["claude-0", "claude-1", "claude-2"]);
}

#[test]
fn filters_injected_and_inherited_duplicate_events_from_index_counts() {
    let task = Task::sessions();
    let (first, second) = (task.file("first.jsonl"), task.file("second.jsonl"));
    let duplicate = json!({"type": "user", "sessionId": "shared", "timestamp": 1_767_225_600,
        "message": {"role": "user", "content": "human needle"}});
    let mut transcript = duplicate.clone();
    transcript["timestamp"] = json!("2026-01-01T00:00:00.000Z");
    let meta = json!({"type": "user", "isMeta": true, "sessionId": "shared", "message": {"role": "user", "content": "meta needle"}});
    task.write(&first, &lines(&[duplicate, meta]));
    task.write(&second, &lines(&[transcript]));
    task.run(&["search", "--file", first.to_str().unwrap()]);
    let stats = task.run(&["search", "--file", second.to_str().unwrap()]);
    assert_eq!(stats["human_turns"], 1);
    let results = task.run(&[
        "search",
        "--query",
        "needle",
        "--file",
        second.to_str().unwrap(),
    ]);
    assert_eq!(results.as_array().unwrap().len(), 1);
    assert_eq!(
        sources(&results[0]),
        [first.to_str().unwrap(), second.to_str().unwrap()]
    );
}

#[test]
fn incrementally_handles_append_truncation_malformed_lines_and_private_modes() {
    let task = Task::sessions();
    let source = task.file("changing.jsonl");
    let file = source.to_str().unwrap();
    task.write(
        &source,
        &format!("{}\n{{bad}}\n", user("one", "first needle")),
    );
    assert_eq!(task.run(&["search", "--file", file])["malformed_lines"], 1);
    let mut appended = fs::read_to_string(&source).unwrap();
    appended.push_str(&format!("{}\n", user("one", "second needle")));
    fs::write(&source, appended).unwrap();
    let both = task.run(&["search", "--query", "needle", "--file", file]);
    assert_eq!(both.as_array().unwrap().len(), 2);
    let replacement = format!("replacement needle {}", "x".repeat(300));
    fs::write(&source, lines(&[user("two", &replacement)])).unwrap();
    let replaced = task.run(&["search", "--query", "needle", "--file", file]);
    assert_eq!(replaced[0]["session_id"], "two");
    assert_eq!(replaced.as_array().unwrap().len(), 1);
    let index = task.tasks().join("session-index/manifest.json");
    assert_eq!(mode(index.parent().unwrap()), 0o700);
    assert_eq!(mode(&index), 0o600);
    let shard_dir = task.tasks().join("session-index/shards");
    assert_eq!(mode(&shard_dir), 0o700);
    for shard in fs::read_dir(&shard_dir).unwrap() {
        assert_eq!(mode(&shard.unwrap().path()), 0o600);
    }
    assert_eq!(task.run(&["search", "--file", file])["indexed_turns"], 1);
}

#[test]
fn removes_deleted_and_rotated_source_contributions_without_stale_provenance() {
    let task = Task::sessions();
    let directory = task.home().join(".codex/sessions");
    let (first, second) = (
        directory.join("first.jsonl"),
        directory.join("second.jsonl"),
    );
    let entry = json!({"type": "user", "sessionId": "shared", "timestamp": 1_700_000_000,
        "message": {"role": "user", "content": "shared needle"}});
    task.write(&first, &lines(std::slice::from_ref(&entry)));
    task.write(&second, &lines(std::slice::from_ref(&entry)));
    let result = &task.run(&["search", "--query", "shared needle"])[0];
    assert_eq!(
        sources(result),
        [first.to_str().unwrap(), second.to_str().unwrap()]
    );
    fs::remove_file(&second).unwrap();
    fs::rename(&first, &second).unwrap();
    let mut replacement = entry;
    replacement["message"]["content"] = json!("replacement text");
    fs::write(&first, lines(&[replacement])).unwrap();
    let result = &task.run(&["search", "--query", "shared needle"])[0];
    assert_eq!(result["sources"], json!([second.to_str().unwrap()]));
}

#[test]
fn detects_same_size_rewrites_outside_the_prefix() {
    let task = Task::sessions();
    let source = task.file("same-size.jsonl");
    let file = source.to_str().unwrap();
    let entry = |word: &str| lines(&[user("rewrite", &format!("{} {word}", "p".repeat(5_000)))]);
    task.write(&source, &entry("alpha"));
    let count = |word: &str| {
        task.run(&["search", "--query", word, "--file", file])
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(count("alpha"), 1);
    fs::write(&source, entry("bravo")).unwrap();
    let future = std::time::SystemTime::now() + std::time::Duration::from_secs(2);
    fs::File::options()
        .write(true)
        .open(&source)
        .unwrap()
        .set_modified(future)
        .unwrap();
    assert_eq!(count("alpha"), 0);
    assert_eq!(count("bravo"), 1);
}

#[test]
fn finds_an_exact_session_among_other_transcripts() {
    let task = Task::sessions();
    let directory = task.home().join(".codex/sessions");
    for index in 0..4 {
        task.write(
            &directory.join(format!("a-{index}.jsonl")),
            &lines(&[user(&format!("other-{index}"), "other")]),
        );
    }
    let target = directory.join("z-hidden.jsonl");
    let message = json!({"type": "response_item", "payload": {"type": "message", "role": "user",
        "content": [{"type": "input_text", "text": "target request"}]}});
    task.write(
        &target,
        &lines(&[
            json!({"type": "session_meta", "payload": {"id": "target-session"}}),
            message,
        ]),
    );
    let resolved = task.run(&["search", "--session", "target-session"]);
    assert_eq!(resolved["sources"], json!([target.to_str().unwrap()]));
    assert_eq!(resolved["turns"], 1);
}

#[test]
fn every_search_form_prints_compact_snake_case_while_the_index_stays_camel_case() {
    let task = Task::sessions();
    let source = task.file("shape.jsonl");
    task.write(
        &source,
        &lines(&[user("shape", "needle one"), user("shape", "needle two")]),
    );
    let file = source.to_str().unwrap();
    let forms: [&[&str]; 3] = [
        &["search", "--file", file],
        &["search", "--file", file, "--session", "shape"],
        &["search", "--file", file, "--query", "needle"],
    ];
    for args in forms {
        let output = task.raw(args);
        assert!(output.status.success(), "{args:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        assert_eq!(text.trim_end().lines().count(), 1, "{args:?}: {text}");
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_snake_case_keys(&value);
        let error: Value = serde_json::from_slice(&output.stderr).unwrap_or(Value::Null);
        assert_snake_case_keys(&error);
    }
    let found = task.run(&["search", "--file", file, "--query", "needle"]);
    assert_eq!(found[0]["session_id"], "shape");
    assert!(found[0]["source_type"].is_string());
    let index = format!("{}{:?}", manifest(&task), shards(&task));
    assert!(index.contains("sessionId"), "{index}");
    assert!(!index.contains("session_id"), "{index}");
}

#[test]
fn reports_coverage_for_zero_search_results() {
    let task = Task::sessions();
    let output = task.raw(&["search", "--query", "absent"]);
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!([])
    );
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert!(error["coverage"]["discovered"].is_number());
}

#[test]
fn excludes_inherited_fork_turns_from_human_effort_but_resolves_them() {
    let task = Task::sessions();
    let source = task.file("fork.jsonl");
    let file = source.to_str().unwrap();
    let message = |ordinal: u32, text: &str| {
        json!({"ordinal": ordinal, "type": "response_item", "payload": {"type": "message",
            "role": "user", "content": [{"type": "input_text", "text": text}]}})
    };
    task.write(
        &source,
        &lines(&[
            json!({"type": "session_meta", "payload": {"id": "fork-id", "forked_from_id": "parent-id", "subagent_history_start_ordinal": 2}}),
            message(1, "inherited request"),
            message(2, "new fork request"),
        ]),
    );
    let stats = task.run(&["search", "--file", file]);
    assert_eq!(stats["human_turns"], 1);
    assert_eq!(stats["inherited_turns"], 1);
    assert_eq!(
        task.run(&["search", "--session", "fork-id", "--file", file])["turns"],
        2
    );
    let hidden = task.run(&["search", "--query", "inherited", "--file", file]);
    assert_eq!(hidden.as_array().unwrap().len(), 0);
    let explicit = task.run(&["search", "--query", "inherited", "--session", "fork-id"]);
    assert_eq!(explicit.as_array().unwrap().len(), 1);
    assert_eq!(explicit[0]["inherited"], true);
}

#[test]
fn skips_an_oversized_line_and_indexes_the_lines_after_it() {
    let task = Task::sessions();
    let source = task.file("oversized.jsonl");
    let file = source.to_str().unwrap();
    task.write(
        &source,
        &lines(&[
            user("large", &"x".repeat(3_000_000)),
            user("after", "after needle"),
        ]),
    );
    let coverage = task.run(&["search", "--file", file]);
    assert_eq!(coverage["oversized_lines"], 1);
    let found = task.run(&["search", "--query", "after needle", "--file", file]);
    assert_eq!(found.as_array().unwrap().len(), 1);
}

#[test]
fn refuses_a_symbolic_link_session_index_directory() {
    let task = Task::sessions();
    let target = task.file("index-target");
    fs::create_dir_all(task.tasks()).unwrap();
    fs::create_dir(&target).unwrap();
    symlink(&target, task.tasks().join("session-index")).unwrap();
    let error = task.fail(&["search"]);
    assert!(error.contains("must not be a symbolic link"), "{error}");
}

#[test]
fn refuses_a_symbolic_link_manifest_or_shard() {
    let task = Task::sessions();
    let source = task.file("linked.jsonl");
    task.write(&source, &lines(&[user("one", "needle")]));
    task.run(&["search", "--file", source.to_str().unwrap()]);
    let root = task.tasks().join("session-index");
    let target = task.file("elsewhere.json");
    fs::write(&target, "{}").unwrap();
    for name in ["manifest.json", "shards/*"] {
        let path = if name == "manifest.json" {
            root.join(name)
        } else {
            fs::read_dir(root.join("shards"))
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path()
        };
        let kept = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        symlink(&target, &path).unwrap();
        let error = task.fail(&["search", "--file", source.to_str().unwrap()]);
        assert!(
            error.contains("must not be a symbolic link"),
            "{name}: {error}"
        );
        fs::remove_file(&path).unwrap();
        fs::write(&path, kept).unwrap();
    }
}

#[test]
fn valid_eof_records_stay_visible_and_partial_utf8_appends_do_not_duplicate_them() {
    let task = Task::sessions();
    let source = task.file("eof.jsonl");
    let file = source.to_str().unwrap();
    let record = |text: &str| user("eof", text).to_string();
    let count = || {
        task.run(&["search", "--query", "needle", "--file", file])
            .as_array()
            .unwrap()
            .len()
    };
    fs::write(&source, record("needle caf\u{e9}")).unwrap();
    assert_eq!(count(), 1);
    assert_eq!(task.run(&["search", "--file", file])["scanned_bytes"], 0);
    let second = record("needle second");
    let mut text = fs::read_to_string(&source).unwrap();
    text.push('\n');
    text.push_str(&second[..second.len() - 2]);
    fs::write(&source, &text).unwrap();
    assert_eq!(count(), 1);
    text.push_str("}}");
    fs::write(&source, &text).unwrap();
    assert_eq!(count(), 2);
    let first = record("needle caf\u{e9}");
    fs::write(&source, format!("{first}\n{second}")).unwrap();
    let complete = task.run(&["search", "--query", "needle", "--file", file]);
    assert_eq!(complete.as_array().unwrap().len(), 2);
    assert_eq!(complete[0]["offset"], first.len() + 1);
    fs::write(&source, format!("{first}\n{second}\n")).unwrap();
    assert_eq!(count(), 2);
}

#[test]
fn deleting_one_duplicate_removes_only_its_provenance() {
    let task = Task::sessions();
    let directory = task.home().join(".claude/projects/test");
    let (a, b) = (directory.join("a.jsonl"), directory.join("b.jsonl"));
    let row = lines(&[
        json!({"uuid": "shared", "type": "user", "sessionId": "dedup",
        "message": {"role": "user", "content": "needle duplicate"}}),
    ]);
    task.write(&a, &row);
    task.write(&b, &row);
    assert_eq!(
        task.run(&["search", "--query", "needle"])[0]["sources"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    fs::remove_file(&b).unwrap();
    assert_eq!(
        task.run(&["search", "--query", "needle"])[0]["sources"],
        json!([a.to_str().unwrap()])
    );
}

#[test]
fn a_growing_rewrite_near_the_old_tail_rebuilds_the_source() {
    let task = Task::sessions();
    let source = task.file("rewrite.jsonl");
    let file = source.to_str().unwrap();
    let prelude = format!("{}\n", json!({"type": "meta", "padding": "x".repeat(5000)}));
    let row = |text: &str| format!("{}\n", user("rewrite", text));
    task.write(&source, &format!("{prelude}{}", row("old needle")));
    task.run(&["search", "--file", file]);
    fs::write(
        &source,
        format!("{prelude}{}", row("replacement needle that is longer")),
    )
    .unwrap();
    let found = task.run(&["search", "--query", "needle", "--file", file]);
    assert_eq!(texts(&found), ["replacement needle that is longer"]);
    assert_eq!(
        task.run(&["search", "--rebuild", "--file", file])["human_turns"],
        1
    );
}

#[test]
fn history_duplicates_use_ordered_transcript_context_and_show_the_matched_text() {
    let task = Task::sessions();
    let text = format!("{}needle prototype", "x".repeat(700));
    task.write(
        &task.home().join(".claude/history.jsonl"),
        &lines(&[json!({"display": text, "sessionId": "context", "timestamp": 1000})]),
    );
    let transcript = task.home().join(".claude/projects/test/context.jsonl");
    let turn = |kind: &str, at: u32, content: &str| {
        json!({"type": kind, "sessionId": "context", "timestamp": at,
            "message": {"role": kind, "content": content}})
    };
    task.write(
        &transcript,
        &lines(&[
            turn("assistant", 999, "before response"),
            turn("user", 1000, &text),
            turn("assistant", 1001, "after response"),
        ]),
    );
    let result = &task.run(&["search", "--query", "needle"])[0];
    assert_eq!(result["source"], transcript.to_str().unwrap());
    assert!(
        result["text"]
            .as_str()
            .unwrap()
            .contains("needle prototype")
    );
    let roles: Vec<&str> = result["context"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["assistant", "user", "assistant"]);
}

#[test]
fn the_index_file_keeps_its_format() {
    let task = Task::sessions();
    let source = task.file("format.jsonl");
    task.write(&source, &lines(&[user("fmt", "needle")]));
    task.run(&["search", "--file", source.to_str().unwrap()]);
    let index = manifest(&task);
    assert_eq!(index["version"], 6);
    assert_eq!(index["files"], json!([source.to_str().unwrap()]));
    let entry = &stored(&task, source.to_str().unwrap());
    for key in [
        "dev",
        "ino",
        "size",
        "offset",
        "sessionId",
        "forkedFrom",
        "historyStart",
        "subagent",
        "malformed",
        "oversized",
        "skipLine",
        "partial",
        "prefix",
        "tailHash",
        "modified",
        "changed",
        "turns",
    ] {
        assert!(entry.get(key).is_some(), "missing {key}");
    }
    let turn = &entry["turns"][0];
    for key in [
        "source",
        "sourceType",
        "host",
        "sessionId",
        "timestamp",
        "role",
        "text",
        "offset",
        "lineBytes",
        "eventId",
        "inherited",
    ] {
        assert!(turn.get(key).is_some(), "missing turn {key}");
    }
    assert!(index["coverage"]["indexedTurns"].is_number());
    assert!(index["updatedAt"].is_string());
}

/// The inode and modification time of every file in `directory`, by name.
fn stamps(directory: &std::path::Path) -> std::collections::BTreeMap<String, (u64, i64, i64)> {
    use std::os::unix::fs::MetadataExt;
    fs::read_dir(directory)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let meta = entry.metadata().unwrap();
            (
                entry.file_name().to_string_lossy().into_owned(),
                (meta.ino(), meta.mtime(), meta.mtime_nsec()),
            )
        })
        .collect()
}

#[test]
fn changing_one_transcript_rewrites_its_shard_and_the_manifest_only() {
    let task = Task::sessions();
    let directory = task.home().join(".codex/sessions");
    let (first, second) = (directory.join("a.jsonl"), directory.join("b.jsonl"));
    task.write(&first, &lines(&[user("one", "needle one")]));
    task.write(&second, &lines(&[user("two", "needle two")]));
    task.run(&["search", "--query", "needle"]);
    let root = task.tasks().join("session-index");
    let (shards_before, root_before) = (stamps(&root.join("shards")), stamps(&root));
    assert_eq!(shards_before.len(), 2);

    task.write(
        &first,
        &lines(&[user("one", "needle one"), user("one", "needle more")]),
    );
    let found = task.run(&["search", "--query", "needle"]);
    assert_eq!(found.as_array().unwrap().len(), 3);
    let shards_after = stamps(&root.join("shards"));
    let rewritten: Vec<&String> = shards_after
        .iter()
        .filter(|(name, stamp)| shards_before.get(*name) != Some(*stamp))
        .map(|(name, _)| name)
        .collect();
    assert_eq!(rewritten.len(), 1, "{rewritten:?}");
    let shard: Value =
        serde_json::from_str(&fs::read_to_string(root.join("shards").join(rewritten[0])).unwrap())
            .unwrap();
    assert_eq!(shard["path"], first.to_str().unwrap());
    let root_after = stamps(&root);
    assert_ne!(root_before["manifest.json"], root_after["manifest.json"]);
}

#[test]
fn a_deleted_source_loses_its_shard_and_the_old_single_file_index_is_removed() {
    let task = Task::sessions();
    let directory = task.home().join(".codex/sessions");
    let (first, second) = (directory.join("a.jsonl"), directory.join("b.jsonl"));
    task.write(&first, &lines(&[user("one", "needle one")]));
    task.write(&second, &lines(&[user("two", "needle two")]));
    let root = task.tasks().join("session-index");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("index.json"), "{\"version\":5,\"files\":{}}").unwrap();
    task.run(&["search", "--query", "needle"]);
    assert!(!root.join("index.json").exists());
    assert_eq!(shards(&task).len(), 2);

    fs::remove_file(&second).unwrap();
    let found = task.run(&["search", "--query", "needle"]);
    assert_eq!(found.as_array().unwrap().len(), 1);
    let left = shards(&task);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["path"], first.to_str().unwrap());
    assert_eq!(manifest(&task)["files"], json!([first.to_str().unwrap()]));
}

#[test]
fn input_errors_fail_with_a_reason() {
    let task = Task::sessions();
    let usage = |args: &[&str], reason: &str| {
        let output = task.raw(args);
        let error = output.stderr_text();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {error}");
        assert!(error.contains(reason), "{args:?}: {error}");
    };
    usage(&["search", "--session"], "a value is required");
    usage(
        &["search", "--query", "x", "--limit", "0"],
        "0 is not in 1..=1000",
    );
    usage(
        &["search", "--max-files", "0"],
        "unexpected argument '--max-files'",
    );
    usage(&["search", "one", "two"], "unexpected argument 'two'");
    usage(&["resolve"], "unrecognized subcommand 'resolve'");
    assert!(
        task.fail(&["search", "--query", ""])
            .contains("query must not be empty")
    );
    assert!(
        task.fail(&["search", "--session", "nope-id"])
            .contains("session nope-id was not found")
    );
}
