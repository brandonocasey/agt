use std::fs;

use serde_json::json;

use super::*;
use crate::sessions::source::{Needs, load, scoped};

const HOME: &str = "/home/al";

fn write(path: &Path, records: &[Value]) {
    fs::create_dir_all(path.parent().expect("parent")).expect("create directory");
    let lines: Vec<String> = records.iter().map(Value::to_string).collect();
    fs::write(path, lines.join("\n") + "\n").expect("write transcript");
}

fn call(id: &str, name: &str, input: Value) -> Value {
    json!({"type": "assistant", "message": {"id": format!("m{id}"), "content": [
            {"type": "tool_use", "id": id, "name": name, "input": input}]}})
}

fn result(id: &str, size: usize) -> Value {
    json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": id, "content": "x".repeat(size)}]}})
}

fn render(root: &Path) -> String {
    let scope = scoped(root);
    let mut report = Agents::new();
    for transcript in load(
        &scope,
        Needs {
            agents: true,
            ..Needs::default()
        },
    ) {
        report.feed(&transcript);
    }
    report.render(&scope)
}

const LINE: &str = "Check   the  failing   test and report the root cause only";

#[test]
fn claude_spawns_overlap_and_repeated_lines() {
    let dir = tempfile::tempdir().expect("temporary root");
    let project = dir.path().join("-repo");
    let prompt = format!(
        "{LINE}\nshort\nunique line number {} that is long enough",
        1
    );
    let mut main = Vec::new();
    for (index, id) in ["t1", "t2", "t3"].into_iter().enumerate() {
        let prompt = prompt.replace("number 1", &format!("number {index}"));
        main.push(call(
            id,
            "Agent",
            json!({"subagent_type": "worker", "prompt": prompt}),
        ));
        main.push(result(id, 400));
    }
    main.push(call(
        "r1",
        "Read",
        json!({"file_path": "/home/al/src/a.rs"}),
    ));
    main.push(result("r1", 4000));
    main.push(call(
        "r2",
        "Bash",
        json!({"command": "cd /x && cat /home/al/src/b.rs"}),
    ));
    main.push(result("r2", 2000));
    main.push(call(
        "r3",
        "Read",
        json!({"file_path": "/home/al/src/only-parent.rs"}),
    ));
    main.push(result("r3", 800));
    write(&project.join("11111111-aaaa.jsonl"), &main);
    write(
        &project.join("11111111-aaaa/subagents/agent-a1.jsonl"),
        &[
            call("s1", "Read", json!({"file_path": "/home/al/src/a.rs"})),
            result("s1", 4000),
            call(
                "s2",
                "Bash",
                json!({"command": "sed -n '1,20p' ~/src/b.rs"}),
            ),
            result("s2", 2000),
        ],
    );
    fs::write(
        project.join("11111111-aaaa/subagents/agent-a1.meta.json"),
        r#"{"agentType":"worker"}"#,
    )
    .expect("write meta");
    let out = render(dir.path());
    assert!(out.contains("claude: sub-agent spawns"), "{out}");
    let spawn_row = out
        .lines()
        .find(|line| line.starts_with("worker"))
        .expect("worker row");
    assert!(spawn_row.split_whitespace().nth(1) == Some("3"), "{out}");
    // 400 characters come back from each spawn: 100 tokens.
    assert!(spawn_row.contains("100"), "{out}");
    assert!(
        out.contains("overlap: 2 files read by both a parent and its sub-agents in 1 sessions"),
        "{out}"
    );
    assert!(out.contains("~/src/a.rs"), "{out}");
    assert!(!out.contains("only-parent"), "{out}");
    // Paid once: the 4000 and 2000 character reads each repeat once.
    assert!(out.contains("about 1.5k duplicate tokens"), "{out}");
    assert!(
        out.contains("repeated prompt lines: 1 lines of 40+ characters in 3+ spawn prompts"),
        "{out}"
    );
    assert!(
        out.contains("Check the failing test and report the root cause only"),
        "{out}"
    );
    assert!(!out.contains("unique line"), "{out}");
}

#[test]
fn background_claude_results_come_back_as_notifications() {
    let dir = tempfile::tempdir().expect("temporary root");
    let notice = format!(
        "<task-notification>\n<tool-use-id>t1</tool-use-id>\n{}",
        "y".repeat(800)
    );
    write(
        &dir.path().join("-repo/22222222-aaaa.jsonl"),
        &[
            call(
                "t1",
                "Agent",
                json!({"subagent_type": "worker", "prompt": "go"}),
            ),
            result("t1", 40),
            json!({"type": "attachment", "attachment": {"type": "queued_command", "prompt": notice}}),
        ],
    );
    let out = render(dir.path());
    let row = out
        .lines()
        .find(|line| line.starts_with("worker"))
        .expect("row");
    // The acknowledgement and the notification both reach the parent.
    assert!(row.contains("222"), "{out}");
}

#[test]
fn notifications_count_when_hooks_are_selected_too() {
    let dir = tempfile::tempdir().expect("temporary root");
    let notice = format!(
        "<task-notification>\n<tool-use-id>t1</tool-use-id>\n{}",
        "y".repeat(800)
    );
    write(
        &dir.path().join("-repo/22222222-aaaa.jsonl"),
        &[
            call(
                "t1",
                "Agent",
                json!({"subagent_type": "worker", "prompt": "go"}),
            ),
            result("t1", 40),
            json!({"type": "attachment", "attachment": {"type": "queued_command", "prompt": notice}}),
        ],
    );
    let scope = scoped(dir.path());
    let mut report = Agents::new();
    for transcript in load(
        &scope,
        Needs {
            agents: true,
            hooks: true,
            ..Needs::default()
        },
    ) {
        report.feed(&transcript);
    }
    let out = report.render(&scope);
    let row = out
        .lines()
        .find(|line| line.starts_with("worker"))
        .expect("row");
    assert!(row.contains("222"), "{out}");
}

#[test]
fn older_codex_spawns_from_exec_scripts_count_from_the_children() {
    let dir = tempfile::tempdir().expect("temporary root");
    let parent = "019f0000-0000-7000-8000-00000000aaaa";
    let exec = json!({"type": "response_item", "payload": {"type": "custom_tool_call",
            "name": "exec", "call_id": "c1",
            "input": "const r = await tools.multi_agent_v1__spawn_agent({message: \"go\"});"}});
    write(
        &dir.path().join("sessions/2026/03/01/rollout-parent.jsonl"),
        &rollout(parent, json!("cli"), &[exec]),
    );
    for (child, role) in [
        ("019f0000-0000-7000-8000-00000000bbbb", "reviewer"),
        ("019f0000-0000-7000-8000-00000000cccc", "reviewer"),
    ] {
        write(
            &dir.path()
                .join(format!("sessions/2026/03/01/rollout-{child}.jsonl")),
            &rollout(
                child,
                json!({"subagent": {"thread_spawn": {"parent_thread_id": parent,
                        "depth": 1, "agent_path": null, "agent_role": role}}}),
                &[],
            ),
        );
    }
    // A newer session's spawn has a readable prompt; the children above have none.
    let spawn = json!({"type": "response_item", "payload": {"type": "function_call",
            "name": "spawn_agent", "call_id": "c2",
            "arguments": json!({"agent_type": "reviewer", "message": "x".repeat(400)}).to_string()}});
    write(
        &dir.path().join("sessions/2026/03/01/rollout-newer.jsonl"),
        &rollout(
            "019f0000-0000-7000-8000-00000000dddd",
            json!("cli"),
            &[spawn],
        ),
    );
    let out = render(dir.path());
    let row = out
        .lines()
        .find(|line| line.starts_with("reviewer"))
        .expect("row");
    let cells: Vec<&str> = row.split_whitespace().collect();
    // Columns: agent, spawns, prompt tok, avg; the average skips spawns with no prompt.
    assert_eq!(cells[1], "3", "{out}");
    assert_eq!(cells[3], "100", "{out}");
}

#[test]
fn a_nested_child_of_an_exec_script_counts_once() {
    let dir = tempfile::tempdir().expect("temporary root");
    let root = "019f0000-0000-7000-8000-00000000aaaa";
    let child = "019f0000-0000-7000-8000-00000000bbbb";
    let grandchild = "019f0000-0000-7000-8000-00000000cccc";
    let exec = json!({"type": "response_item", "payload": {"type": "custom_tool_call",
            "name": "exec", "call_id": "c1",
            "input": "await tools.multi_agent_v1__spawn_agent({message: \"go\"});"}});
    let rollouts = [
        (root, json!("cli"), vec![exec.clone()]),
        (
            child,
            json!({"subagent": {"thread_spawn": {"parent_thread_id": root, "depth": 1,
                    "agent_path": null, "agent_role": "explorer"}}}),
            vec![exec],
        ),
        (
            grandchild,
            json!({"subagent": {"thread_spawn": {"parent_thread_id": child, "depth": 2,
                    "agent_path": null, "agent_role": "worker"}}}),
            Vec::new(),
        ),
    ];
    for (id, source, records) in rollouts {
        write(
            &dir.path()
                .join(format!("sessions/2026/03/01/rollout-{id}.jsonl")),
            &rollout(id, source, &records),
        );
    }
    let out = render(dir.path());
    let spawns = |name: &str| {
        out.lines()
            .find(|line| line.starts_with(name))
            .and_then(|line| line.split_whitespace().nth(1))
            .map(str::to_owned)
    };
    assert_eq!(spawns("explorer").as_deref(), Some("1"), "{out}");
    assert_eq!(spawns("worker").as_deref(), Some("1"), "{out}");
}

#[test]
fn a_nested_child_counts_once() {
    let dir = tempfile::tempdir().expect("temporary root");
    let root = "019f0000-0000-7000-8000-00000000aaaa";
    let child = "019f0000-0000-7000-8000-00000000bbbb";
    let grandchild = "019f0000-0000-7000-8000-00000000cccc";
    let spawn = |id: &str, kind: &str, task: &str, path: &str| {
        vec![
            json!({"type": "response_item", "payload": {"type": "function_call",
                    "name": "spawn_agent", "call_id": id,
                    "arguments": json!({"task_name": task, "agent_type": kind}).to_string()}}),
            json!({"type": "response_item", "payload": {"type": "function_call_output",
                    "call_id": id, "output": json!({"task_name": path}).to_string()}}),
        ]
    };
    let rollouts = [
        (root, json!("cli"), spawn("c1", "explorer", "a", "/root/a")),
        (
            child,
            json!({"subagent": {"thread_spawn": {"parent_thread_id": root, "depth": 1,
                    "agent_path": "/root/a", "agent_role": "explorer"}}}),
            spawn("c2", "worker", "b", "/root/a/b"),
        ),
        (
            grandchild,
            json!({"subagent": {"thread_spawn": {"parent_thread_id": child, "depth": 2,
                    "agent_path": "/root/a/b", "agent_role": "worker"}}}),
            Vec::new(),
        ),
    ];
    for (id, source, records) in rollouts {
        write(
            &dir.path()
                .join(format!("sessions/2026/03/01/rollout-{id}.jsonl")),
            &rollout(id, source, &records),
        );
    }
    let out = render(dir.path());
    let spawns = |name: &str| {
        out.lines()
            .find(|line| line.starts_with(name))
            .and_then(|line| line.split_whitespace().nth(1))
            .map(str::to_owned)
    };
    assert_eq!(spawns("explorer").as_deref(), Some("1"), "{out}");
    assert_eq!(spawns("worker").as_deref(), Some("1"), "{out}");
}

#[test]
fn a_failed_spawn_does_not_take_its_retry_reply() {
    let dir = tempfile::tempdir().expect("temporary root");
    let parent = "019f0000-0000-7000-8000-00000000aaaa";
    let call = |id: &str, kind: &str| {
        json!({"type": "response_item", "payload": {"type": "function_call",
                "name": "spawn_agent", "call_id": id,
                "arguments": json!({"task_name": "critic", "agent_type": kind}).to_string()}})
    };
    let output = |id: &str, body: String| {
        json!({"type": "response_item", "payload": {"type": "function_call_output",
                "call_id": id, "output": body}})
    };
    let records = [
        call("c1", "alpha"),
        output("c1", "agent thread limit reached".into()),
        call("c2", "beta"),
        output("c2", json!({"task_name": "/root/critic"}).to_string()),
        json!({"type": "response_item", "payload": {"type": "agent_message",
                "author": "/root/critic", "recipient": "/root",
                "content": [{"type": "input_text", "text": "x".repeat(400)}]}}),
    ];
    write(
        &dir.path().join("sessions/2026/03/01/rollout-parent.jsonl"),
        &rollout(parent, json!("cli"), &records),
    );
    let out = render(dir.path());
    let cells = |name: &str| -> Vec<String> {
        out.lines()
            .find(|line| line.starts_with(name))
            .map(|line| line.split_whitespace().map(str::to_owned).collect())
            .unwrap_or_default()
    };
    // Columns: agent, spawns, prompt tok, avg, max, result tok.
    assert_eq!(cells("beta")[5], "100", "{out}");
    assert_eq!(cells("alpha")[5], "0", "{out}");
}

#[test]
fn tied_agent_rows_keep_a_stable_order() {
    let dir = tempfile::tempdir().expect("temporary root");
    // Exec-script sessions whose children all have prompt 0: only the tie-break orders them.
    let roles = [
        "worker", "explorer", "tester", "cheap", "consult", "reviewer",
    ];
    for (n, role) in roles.iter().enumerate() {
        let parent = format!("019f0000-0000-7000-8000-0000000010{n:02}");
        let child = format!("019f0000-0000-7000-8000-0000000020{n:02}");
        write(
            &dir.path()
                .join(format!("sessions/2026/03/01/rollout-{parent}.jsonl")),
            &rollout(&parent, json!("cli"), &[]),
        );
        write(
            &dir.path()
                .join(format!("sessions/2026/03/01/rollout-{child}.jsonl")),
            &rollout(
                &child,
                json!({"subagent": {"thread_spawn": {"parent_thread_id": parent,
                        "agent_path": null, "agent_role": role}}}),
                &[],
            ),
        );
    }
    let out = render(dir.path());
    let order: Vec<&str> = out
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| roles.contains(name))
        .collect();
    let mut sorted = roles.to_vec();
    sorted.sort_unstable();
    assert_eq!(order, sorted, "{out}");
}

#[test]
fn replies_match_the_spawn_by_full_agent_path() {
    let dir = tempfile::tempdir().expect("temporary root");
    let parent = "019f0000-0000-7000-8000-00000000aaaa";
    let spawn = |id: &str, kind: &str, task: &str, path: &str| {
        vec![
            json!({"type": "response_item", "payload": {"type": "function_call",
                    "name": "spawn_agent", "call_id": id,
                    "arguments": json!({"task_name": task, "agent_type": kind}).to_string()}}),
            json!({"type": "response_item", "payload": {"type": "function_call_output",
                    "call_id": id, "output": json!({"task_name": path}).to_string()}}),
        ]
    };
    // Two spawns share a task name at different depths; the reply is the second's.
    let mut records = spawn("c1", "alpha", "audit", "/root/audit");
    records.extend(spawn("c2", "beta", "audit", "/root/team/audit"));
    records.push(
        json!({"type": "response_item", "payload": {"type": "agent_message",
            "author": "/root/team/audit", "recipient": "/root",
            "content": [{"type": "input_text", "text": "x".repeat(400)}]}}),
    );
    write(
        &dir.path().join("sessions/2026/03/01/rollout-parent.jsonl"),
        &rollout(parent, json!("cli"), &records),
    );
    let out = render(dir.path());
    let cells = |name: &str| -> Vec<String> {
        out.lines()
            .find(|line| line.starts_with(name))
            .map(|line| line.split_whitespace().map(str::to_owned).collect())
            .unwrap_or_default()
    };
    // Columns: agent, spawns, prompt tok, avg, max, result tok.
    assert_eq!(cells("beta")[5], "100", "{out}");
    assert_eq!(cells("alpha")[5], "0", "{out}");
}

fn rollout(id: &str, source: Value, records: &[Value]) -> Vec<Value> {
    let mut all = vec![
        json!({"type": "session_meta", "timestamp": "2026-03-01T00:00:00Z",
            "payload": {"id": id, "cwd": "/home/al/repo", "source": source}}),
    ];
    all.extend(records.iter().cloned());
    all
}

fn shell(id: &str, command: &str, size: usize) -> Vec<Value> {
    vec![
        json!({"type": "response_item", "payload": {"type": "function_call",
                "name": "exec_command", "call_id": id,
                "arguments": json!({"cmd": command}).to_string()}}),
        json!({"type": "response_item", "payload": {"type": "function_call_output",
                "call_id": id, "output": "z".repeat(size)}}),
        json!({"type": "event_msg", "payload": {"type": "token_count", "info": null}}),
    ]
}

#[test]
fn codex_child_rollouts_pair_with_the_parents_spawn() {
    let dir = tempfile::tempdir().expect("temporary root");
    let parent = "019f0000-0000-7000-8000-00000000aaaa";
    let child = "019f0000-0000-7000-8000-00000000bbbb";
    let mut records = vec![
        json!({"type": "response_item", "payload": {"type": "function_call",
                "name": "spawn_agent", "call_id": "c1",
                "arguments": json!({"task_name": "audit", "message": "g".repeat(0), "agent_type": "reviewer"}).to_string()}}),
        json!({"type": "response_item", "payload": {"type": "function_call_output",
                "call_id": "c1", "output": "{\"task_name\":\"/root/audit\"}"}}),
        json!({"type": "event_msg", "payload": {"type": "token_count", "info": null}}),
    ];
    records.extend(shell("c2", "cat /home/al/src/a.rs", 4000));
    records.push(
        json!({"type": "response_item", "payload": {"type": "agent_message",
            "author": "/root/audit", "recipient": "/root",
            "content": [{"type": "input_text", "text": "x".repeat(400)}]}}),
    );
    // The parent's own message to a child is not a reply.
    records.push(
        json!({"type": "response_item", "payload": {"type": "agent_message",
            "author": "/root", "recipient": "/root/audit",
            "content": [{"type": "input_text", "text": "x".repeat(4000)}]}}),
    );
    write(
        &dir.path().join("sessions/2026/03/01/rollout-parent.jsonl"),
        &rollout(parent, json!("cli"), &records),
    );
    write(
        &dir.path().join("sessions/2026/03/01/rollout-child.jsonl"),
        &rollout(
            child,
            json!({"subagent": {"thread_spawn": {"parent_thread_id": parent,
                    "agent_path": "/root/audit", "agent_role": "reviewer"}}}),
            &shell("d1", "cat /home/al/src/a.rs", 4000),
        ),
    );
    let out = render(dir.path());
    assert!(out.contains("codex: sub-agent spawns"), "{out}");
    let row = out
        .lines()
        .find(|line| line.starts_with("reviewer"))
        .expect("row");
    assert!(row.split_whitespace().nth(1) == Some("1"), "{out}");
    assert!(row.contains("100"), "{out}");
    assert!(
        out.contains("overlap: 1 files read by both a parent and its sub-agents in 1 sessions"),
        "{out}"
    );
    assert!(out.contains("~/src/a.rs"), "{out}");
    assert!(out.contains("claude: no sub-agent spawns"), "{out}");
}

#[test]
fn older_codex_replies_name_the_child_by_thread_id() {
    let dir = tempfile::tempdir().expect("temporary root");
    let parent = "019f0000-0000-7000-8000-00000000aaaa";
    let child = "019f0000-0000-7000-8000-00000000bbbb";
    let note = format!(
        "<subagent_notification>\n{}\n</subagent_notification>",
        json!({"agent_path": child, "status": {"completed": "w".repeat(400)}})
    );
    let mut records = vec![
        json!({"type": "response_item", "payload": {"type": "function_call",
            "name": "spawn_agent", "call_id": "c1",
            "arguments": json!({"task_name": "audit", "message": "hi"}).to_string()}}),
    ];
    records.push(json!({"type": "event_msg", "payload": {"type": "token_count", "info": null}}));
    records.push(
        json!({"type": "response_item", "payload": {"type": "message", "role": "user",
            "content": [{"type": "input_text", "text": note}]}}),
    );
    write(
        &dir.path().join("sessions/2026/03/01/rollout-parent.jsonl"),
        &rollout(parent, json!("cli"), &records),
    );
    write(
        &dir.path().join("sessions/2026/03/01/rollout-child.jsonl"),
        &rollout(
            child,
            json!({"subagent": {"thread_spawn": {"parent_thread_id": parent,
                    "agent_path": "/root/audit", "agent_role": null}}}),
            &[],
        ),
    );
    let out = render(dir.path());
    let row = out
        .lines()
        .find(|line| line.starts_with("default"))
        .expect("row");
    assert!(row.split_whitespace().nth(1) == Some("1"), "{out}");
    assert!(!row.contains(" 0  0  0"), "{out}");
}

#[test]
fn single_file_shell_reads_name_their_path() {
    let home = Path::new(HOME);
    for (command, path) in [
        ("cat /a/b.rs", Some("/a/b.rs")),
        ("cat ~/b.rs", Some("/home/al/b.rs")),
        ("head -n 20 /a/b.rs", Some("/a/b.rs")),
        ("tail -50 '/a/b.rs'", Some("/a/b.rs")),
        ("sed -n '1,40p' /a/b.rs", Some("/a/b.rs")),
        ("cd /x && rg -n foo /a/b.rs", Some("/a/b.rs")),
        ("cat a.rs", None),
        ("cat /a/b.rs /a/c.rs", None),
        ("cat /a/b.rs | head", None),
        ("sed -i 's/a/b/' /a/b.rs", None),
        ("rg foo /a/src", None),
        ("ls /a/b.rs", None),
    ] {
        assert_eq!(shell_read(command, home).as_deref(), path, "{command}");
    }
}

#[test]
fn prompt_lines_are_trimmed_collapsed_and_counted_once() {
    let lines = long_lines(&format!("  {LINE}  \n{LINE}\nshort line\n"));
    assert_eq!(
        lines,
        ["Check the failing test and report the root cause only"]
    );
}
