//! `agt sessions` on fixture transcripts. `test/fixtures/sessions/generate.py` writes the
//! fixtures; groups that span files have equal examples and distinct counts, so the expected
//! output holds in any directory order.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use crate::support::{Env, OutputText};

const SINCE: &str = "2026-02-15";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("test/fixtures/sessions")
}

/// A report name and its flags as `agt sessions report` arguments: the name picks the section.
fn report_args<'a>(args: &[&'a str]) -> Vec<&'a str> {
    match args.split_first() {
        Some((name, rest))
            if [
                "cost",
                "time",
                "tools",
                "cache-gaps",
                "errors",
                "denials",
                "friction",
            ]
            .contains(name) =>
        {
            ["report", "--sections", name]
                .into_iter()
                .chain(rest.iter().copied())
                .collect()
        }
        _ => args.to_vec(),
    }
}

/// `agt sessions` in the isolated environment, reading fixtures by relative path.
fn bare(env: &Env, args: &[&str]) -> Command {
    let mut command = env.bin(&fixtures());
    command
        .env("AGT_PRICES", fixtures().join("prices.json"))
        .env("TZ", "UTC")
        .arg("sessions")
        .args(["--format", "text"])
        .args(report_args(args));
    command
}

fn sessions(env: &Env, args: &[&str]) -> Command {
    let mut command = bare(env, args);
    command.args(["--since", SINCE]);
    command
}

/// Exit code, stdout and stderr.
fn run(mut command: Command) -> (Option<i32>, String, String) {
    let output = command.output().expect("agt runs");
    (
        output.status.code(),
        output.stdout_text(),
        output.stderr_text(),
    )
}

/// Stdout of a run that must succeed.
fn stdout(command: Command) -> String {
    let (code, out, err) = run(command);
    assert_eq!(code, Some(0), "{err}");
    out
}

fn expected(name: &str) -> String {
    std::fs::read_to_string(fixtures().join("expected").join(format!("{name}.txt")))
        .expect("expected output exists")
}

#[test]
fn claude_reports_print_the_expected_tables() {
    let env = Env::new();
    for (args, name) in [
        ("cost", "cost"),
        ("cost --json", "cost_--json"),
        (
            "cost --by agent,model,project,session",
            "cost_--by_agent_model_project_session",
        ),
        (
            "cost --scratch --project repo",
            "cost_--scratch_--project_repo",
        ),
        ("cost --limit 2", "cost_--limit_2"),
        ("cost --by agent", "cost_--by_agent"),
        ("time", "time"),
        ("tools", "tools"),
        ("cache-gaps", "cache-gaps"),
        ("cache-gaps --gap 0.5", "cache-gaps_--gap_0_5"),
        ("errors", "errors"),
        ("denials", "denials"),
        ("friction", "friction"),
        ("friction --tsv --width 20", "friction_--tsv_--width_20"),
    ] {
        let mut args: Vec<&str> = args.split(' ').collect();
        args.extend(["--root", "projects"]);
        let mut actual = stdout(sessions(&env, &args));
        let mut wanted = expected(name);
        if name.contains("tsv") {
            // Rows follow the directory listing order, which differs between file systems.
            let sorted = |text: &str| {
                let mut lines: Vec<&str> = text.lines().collect();
                lines.sort_unstable();
                lines.join("\n")
            };
            (actual, wanted) = (sorted(&actual), sorted(&wanted));
        }
        assert_eq!(actual, wanted, "{name}");
    }
}

#[test]
fn scratch_projects_are_skipped_and_counted() {
    let env = Env::new();
    let (code, _, err) = run(sessions(&env, &["cost", "--root", "projects"]));
    assert_eq!(code, Some(0));
    assert_eq!(
        err,
        "(skipped 1 scratch transcripts; --scratch includes them)\n"
    );
    let root = env.path("roots");
    std::fs::create_dir_all(root.join("-tmp-probe")).unwrap();
    std::fs::write(root.join("-tmp-probe/run.jsonl"), "{}\n").unwrap();
    let mut named = bare(&env, &["cost", "--since", SINCE, "--root"]);
    named.arg(&root);
    let (code, _, err) = run(named);
    assert_eq!(code, Some(0));
    assert_eq!(
        err,
        "(skipped 1 scratch transcripts; --scratch includes them)\n"
    );
    // A transcript older than the start date is not read, so it is not counted.
    let mut late = bare(&env, &["cost", "--since", "2099-01-01", "--root"]);
    late.arg(&root);
    let (code, _, err) = run(late);
    assert_eq!(code, Some(0));
    assert_eq!(err, "");
    // Outside `--project`, it is not counted at all.
    let mut other = bare(
        &env,
        &["cost", "--since", SINCE, "--project", "repo", "--root"],
    );
    other.arg(&root);
    let (code, _, err) = run(other);
    assert_eq!(code, Some(0));
    assert_eq!(err, "");
}

#[test]
fn default_roots_follow_linked_claude_profiles() {
    let env = Env::new();
    let home = env.path("home");
    let profile = env.path("elsewhere");
    std::fs::create_dir_all(&profile).unwrap();
    let projects = fixtures().join("projects");
    std::os::unix::fs::symlink(&projects, profile.join("projects")).unwrap();
    std::os::unix::fs::symlink(&profile, home.join(".claudework")).unwrap();
    let out = stdout(sessions(&env, &["cost", "--harness", "claude"]));
    assert_eq!(out, expected("cost"));
}

#[test]
fn default_roots_include_the_claude_config_dir() {
    let env = Env::new();
    let profile = env.path("relocated");
    std::fs::create_dir_all(&profile).unwrap();
    std::os::unix::fs::symlink(fixtures().join("projects"), profile.join("projects")).unwrap();
    let mut command = sessions(&env, &["cost", "--harness", "claude"]);
    command.env("CLAUDE_CONFIG_DIR", &profile);
    assert_eq!(stdout(command), expected("cost"));
}

#[test]
fn codex_rollouts_read_as_calls_tools_and_messages() {
    let env = Env::new();
    assert_eq!(
        stdout(sessions(
            &env,
            &["cost", "--by", "harness,agent,model", "--root", "codex"]
        )),
        concat!(
            "Total $0.01 since 2026-02-15\n",
            "harness  agent     model            calls    in  write  read  out   USD     %  write%  read%  out%\n",
            "-------  --------  ---------------  -----  ----  -----  ----  ---  ----  ----  ------  -----  ----\n",
            "codex    main      gpt-test-1           2  1.4k      0  1.6k  150  0.01  81.0       0     16    29\n",
            "codex    explorer  gpt-test-1-mini      1   500      0     0   20  0.00  19.0       0      0    17\n",
        )
    );
    let out = stdout(sessions(&env, &["errors", "--root", "codex"]));
    assert!(
        out.contains("Bash: Script failed  cd /repo && cargo test"),
        "{out}"
    );
    // Sessions are labelled by the random end of their UUIDv7 thread id.
    assert_eq!(
        stdout(sessions(&env, &["friction", "--tsv", "--root", "codex"])),
        "2026-03-05\t-repo-app\t00000001\tdid you run it\n"
    );
}

#[test]
fn codex_cache_misses_forks_exits_and_exec_prompts() {
    let env = Env::new();
    let gaps = stdout(sessions(&env, &["cache-gaps", "--root", "codex-cases"]));
    assert!(
        gaps.starts_with(
            "Gaps over 5 min: 1; cache expired in 1; rewritten 100.0k tokens, about $0.20"
        ),
        "{gaps}"
    );
    // The fork's replayed calls, turn context and prompt were billed and typed in its parent;
    // only its own turn counts.
    let cost = stdout(sessions(
        &env,
        &["cost", "--by", "session", "--root", "codex-cases"],
    ));
    assert!(cost.contains("\n0000bbbb      1    1.0k"), "{cost}");
    let errors = stdout(sessions(&env, &["errors", "--root", "codex-cases"]));
    // Claude Code's "Exit code N" form, with the first output line; an exit line inside the
    // output of a command that exited 0 is not a failure.
    // Both of Codex's exit forms count, and so does a failed command inside an `exec` script.
    assert!(errors.starts_with("3 total in 2 sessions"), "{errors}");
    assert!(
        errors.contains("apply_patch: Exit code # | Operation not permitted"),
        "{errors}"
    );
    assert!(
        errors.contains("Bash: Exit code # | FAIL src/a.test.ts"),
        "{errors}"
    );
    assert!(
        errors.contains("Bash: Exit code # | boom ") && errors.contains("  make check\n"),
        "{errors}"
    );
    // A built-in subagent is grouped under its parent's session.
    let agents = stdout(sessions(
        &env,
        &["cost", "--by", "session,agent", "--root", "codex-cases"],
    ));
    assert!(agents.contains("\n0000cccc  guardian"), "{agents}");
    assert_eq!(
        stdout(sessions(
            &env,
            &["friction", "--tsv", "--root", "codex-cases"]
        )),
        ""
    );
}

#[test]
fn harness_picks_one_side_of_a_mixed_scan() {
    let env = Env::new();
    let both = ["--root", "projects", "--root", "codex"];
    let mut args = vec!["cost", "--harness", "claude"];
    args.extend(both);
    assert_eq!(stdout(sessions(&env, &args)), expected("cost"));
    let mut args = vec!["cost", "--by", "harness", "--harness", "codex"];
    args.extend(both);
    let out = stdout(sessions(&env, &args));
    assert!(
        out.contains("\ncodex        3") && !out.contains("claude"),
        "{out}"
    );
}

#[test]
fn reports_need_a_home_directory() {
    let env = Env::new();
    let mut command = sessions(&env, &["cost"]);
    command.env_remove("HOME");
    let (code, _, err) = run(command);
    assert_eq!(code, Some(6));
    assert!(err.contains("HOME is not set"), "{err}");
}

#[test]
fn bad_input_fails_with_a_reason() {
    let env = Env::new();
    let (code, _, err) = run(sessions(
        &env,
        &["cost", "--by", "colour", "--root", "projects"],
    ));
    assert_eq!(code, Some(2));
    assert!(err.contains("--by takes agent, model"), "{err}");
    let (code, _, err) = run(bare(&env, &["cost", "--since", "2026-02-30"]));
    assert_eq!(code, Some(2));
    assert!(err.contains("--since needs YYYY-MM-DD"), "{err}");
    let (code, _, err) = run(sessions(&env, &["cost", "/nonexistent/run.jsonl"]));
    assert_eq!(code, Some(6));
    assert!(err.contains("read /nonexistent/run.jsonl"), "{err}");
    let (code, _, err) = run(sessions(&env, &["cost", "projects"]));
    assert_eq!(code, Some(2));
    assert!(
        err.contains("not a file; --root takes a directory"),
        "{err}"
    );
    let broken = env.path("broken-prices.json");
    std::fs::write(&broken, "not json").unwrap();
    let mut invalid = sessions(&env, &["cost", "--root", "projects"]);
    invalid.env("AGT_PRICES", &broken);
    let (code, _, err) = run(invalid);
    assert_eq!(code, Some(6));
    assert!(
        err.contains(&format!("cannot read prices from {}", broken.display())),
        "{err}"
    );
    let missing = env.path("no-such-prices.json");
    let mut named = sessions(&env, &["cost", "--root", "projects"]);
    named.env("AGT_PRICES", &missing);
    let (code, _, err) = run(named);
    assert_eq!(code, Some(6));
    assert!(
        err.contains(&format!("cannot read prices from {}", missing.display())),
        "{err}"
    );
}

#[test]
fn prices_are_built_in_and_the_agt_config_directory_overrides_them_per_model() {
    let env = Env::new();
    let args = ["cost", "--root", "projects"];
    let wanted = run(sessions(&env, &args));
    assert_eq!(wanted.0, Some(0));
    let fixture = std::fs::read(fixtures().join("prices.json")).unwrap();
    let default_prices = |env: &Env| {
        let mut command = sessions(env, &args);
        command.env_remove("AGT_PRICES");
        run(command)
    };

    let (code, built_in, err) = default_prices(&env);
    assert_eq!(code, Some(0), "{err}");
    assert!(built_in.contains("claude-opus-4-8"), "{built_in}");
    assert!(
        built_in.contains("Unpriced models (add them to the price file): claude-mystery-1: 1"),
        "known models are priced and only the unknown one is not: {built_in}"
    );
    assert_ne!(
        built_in, wanted.1,
        "the built-in rates differ from the fixture's"
    );

    let older = env.path("home/.config/agents");
    std::fs::create_dir_all(&older).unwrap();
    std::fs::write(older.join("model-prices.json"), &fixture).unwrap();
    let (code, older_read, err) = default_prices(&env);
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(older_read, built_in, "the older location is not read");

    let current = env.path("config/agt");
    std::fs::create_dir_all(&current).unwrap();
    std::fs::write(current.join("model-prices.json"), "{}").unwrap();
    let (code, _, err) = default_prices(&env);
    assert_eq!(code, Some(6));
    assert!(
        err.contains("cannot read prices from") && err.contains("config/agt/model-prices.json"),
        "{err}"
    );

    std::fs::write(
        current.join("model-prices.json"),
        r#"{"models": {"claude-mystery-1": {"input": 1, "output": 2}}}"#,
    )
    .unwrap();
    let (code, one_more, err) = default_prices(&env);
    assert_eq!(code, Some(0), "{err}");
    assert!(!one_more.contains("Unpriced"), "{one_more}");
    assert!(one_more.contains("claude-sonnet-4-6"), "{one_more}");

    std::fs::write(current.join("model-prices.json"), &fixture).unwrap();
    assert_eq!(default_prices(&env), wanted);
}

#[test]
fn a_user_family_key_overrides_a_more_specific_built_in_key() {
    let env = Env::new();
    let root = env.path("family-roots");
    std::fs::create_dir_all(root.join("-repo-f")).unwrap();
    std::fs::write(
        root.join("-repo-f/ffffffff-6666.jsonl"),
        [
            r#"{"type": "user", "timestamp": "2026-03-01T10:00:00.000Z", "message": {"role": "user", "content": "hi"}}"#,
            r#"{"type": "assistant", "timestamp": "2026-03-01T10:00:05.000Z", "message": {"id": "m1", "model": "claude-sonnet-4-6", "usage": {"input_tokens": 1000000, "output_tokens": 500000}, "content": []}}"#,
        ]
        .join("\n"),
    )
    .unwrap();
    let prices = env.path("family-prices.json");
    std::fs::write(
        &prices,
        r#"{"models": {"claude-sonnet-4": {"input": 100, "output": 200}}}"#,
    )
    .unwrap();
    let mut command = bare(
        &env,
        &[
            "report",
            "--sections",
            "cost",
            "--json",
            "--since",
            SINCE,
            "--root",
        ],
    );
    command.arg(&root).env("AGT_PRICES", &prices);
    let json: serde_json::Value = serde_json::from_str(&stdout(command)).unwrap();
    let text = json.to_string();
    // 1M input at 100 plus 0.5M output at 200 is 200 USD. The built-in rates would give 10.5.
    assert!(text.contains("\"usd\":200.0"), "{text}");
}

const OPUS: &str = "claude-opus-5-6";
const HAIKU: &str = "claude-haiku-5-5";

/// A reply as a `stream-json` log holds it. Its one output token is a placeholder.
fn reply(id: &str, model: &str, input: i64) -> Value {
    json!({"type": "assistant", "session_id": "one", "message": {
        "id": id, "model": model, "content": [],
        "usage": {"input_tokens": input, "output_tokens": 1},
    }})
}

/// What a `result` record says one model used.
fn used(model: &str, input: i64, output: i64, usd: f64) -> Value {
    json!({model: {"inputTokens": input, "outputTokens": output, "costUSD": usd}})
}

/// The record that ends a turn, with what the turn used and the running total.
fn result(turn: &Value, running: &Value) -> Value {
    let mut record = running_only(running);
    record["model_usage_since_last_result"] = turn.clone();
    record
}

/// The record that ends a turn, as older versions of Claude Code write it.
fn running_only(total: &Value) -> Value {
    json!({"type": "result", "session_id": "one", "uuid": "last", "modelUsage": total})
}

/// `record` in another session.
fn in_session(id: &str, mut record: Value) -> Value {
    record["session_id"] = json!(id);
    record
}

/// The cost report of `records`, written as one file each, with the built-in prices.
fn cost_report(env: &Env, files: &[&[Value]]) -> Command {
    let mut command = bare(env, &["cost", "--by", "model", "--json"]);
    command.env_remove("AGT_PRICES");
    for (n, records) in files.iter().enumerate() {
        let path = env.path(&format!("log-{n}.jsonl"));
        let lines: Vec<String> = records.iter().map(Value::to_string).collect();
        std::fs::write(&path, lines.join("\n")).unwrap();
        command.arg(path);
    }
    command
}

/// Each row as `model: calls, input tokens, output tokens, USD`.
fn cost_rows(command: Command) -> Vec<String> {
    let report: Value = serde_json::from_str(&stdout(command)).unwrap();
    let rows = report["rows"].as_array().unwrap().iter();
    rows.map(|row| {
        let numbers =
            ["calls", "input_tokens", "output_tokens", "usd"].map(|name| row[name].to_string());
        format!("{}: {}", row["model"].as_str().unwrap(), numbers.join(", "))
    })
    .collect()
}

/// A name, the records of one log, and the rows of its cost report.
type CostCase<'a> = (&'a str, Vec<Value>, Vec<&'a str>);

fn assert_costs(cases: &[CostCase]) {
    let env = Env::new();
    for (name, records, wanted) in cases {
        assert_eq!(cost_rows(cost_report(&env, &[records])), *wanted, "{name}");
    }
}

// Per million tokens, Opus 5.6 costs 4 USD (input) and 20 USD (output).
fn first_turn() -> Value {
    used(OPUS, 100, 3000, 0.0604)
}

fn second_turn() -> Value {
    used(OPUS, 200, 2000, 0.0408)
}

#[test]
fn tool_shares_of_a_stream_json_log_use_its_result_records() {
    let env = Env::new();
    let shares = |name: &str, output: i64, end: Option<Value>| {
        let mut call = reply("m1", OPUS, 100);
        call["message"]["usage"]["output_tokens"] = json!(output);
        call["message"]["content"] = json!([
            {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "git status"}},
        ]);
        let answer = json!({"type": "user", "session_id": "one", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t1", "content": "clean ".repeat(200)},
        ]}});
        let records: Vec<String> = [Some(call), Some(answer), end]
            .into_iter()
            .flatten()
            .map(|record| record.to_string())
            .collect();
        let path = env.path(name);
        std::fs::write(&path, records.join("\n")).unwrap();
        let mut command = bare(&env, &["tools"]);
        command.arg(path);
        stdout(command)
    };
    let turn = first_turn();
    let transcript = shares("transcript.jsonl", 3000, None);
    let log = shares("log.jsonl", 1, Some(result(&turn, &turn)));
    assert_eq!(log, transcript);
    assert!(log.contains("Bash:git status"), "{log}");
}

#[test]
fn a_stream_json_log_costs_what_its_result_records_say() {
    let (first, second) = (first_turn(), second_turn());
    let both = used(OPUS, 300, 5000, 0.1012);
    // Prompts above 100,000 tokens cost more, so the totals alone do not give Haiku's price.
    let haiku = used(HAIKU, 150_010, 3000, 0.0785);
    let side_call = json!({OPUS: first[OPUS], HAIKU: used(HAIKU, 500, 100, 0.0001)[HAIKU]});
    let free = used(OPUS, 100, 3000, 0.0);
    let new_model = used("claude-next", 100, 3000, 0.5);
    assert_costs(&[
        (
            "two prices for one model",
            vec![
                reply("m1", HAIKU, 150_000),
                reply("m2", HAIKU, 10),
                result(&haiku, &haiku),
            ],
            vec!["claude-haiku-5-5: 2, 150010, 3000, 0.0785"],
        ),
        (
            "two turns",
            vec![
                reply("m1", OPUS, 100),
                result(&first, &first),
                reply("m2", OPUS, 200),
                result(&second, &both),
            ],
            vec!["claude-opus-5-6: 2, 300, 5000, 0.1012"],
        ),
        (
            "a resumed session, whose running total holds its earlier runs",
            vec![reply("m2", OPUS, 200), result(&second, &both)],
            vec!["claude-opus-5-6: 1, 200, 2000, 0.0408"],
        ),
        (
            "running totals only",
            vec![
                reply("m1", OPUS, 100),
                running_only(&first),
                reply("m2", OPUS, 200),
                running_only(&both),
            ],
            vec!["claude-opus-5-6: 2, 300, 5000, 0.1012"],
        ),
        (
            "running totals that start over in a second session",
            vec![
                reply("m1", OPUS, 100),
                running_only(&first),
                in_session("two", reply("m2", OPUS, 200)),
                in_session("two", running_only(&second)),
            ],
            vec!["claude-opus-5-6: 2, 300, 5000, 0.1012"],
        ),
        (
            "a model without a reply in the log",
            vec![reply("m1", OPUS, 100), result(&side_call, &side_call)],
            vec![
                "claude-opus-5-6: 1, 100, 3000, 0.0604",
                "claude-haiku-5-5: 1, 500, 100, 0.0001",
            ],
        ),
        (
            "a model that costs nothing here",
            vec![reply("m1", OPUS, 100), result(&free, &free)],
            vec!["claude-opus-5-6: 1, 100, 3000, 0.0"],
        ),
        (
            "a model that no price table knows",
            vec![
                reply("m1", "claude-next", 100),
                result(&new_model, &new_model),
            ],
            vec!["claude-next: 1, 100, 3000, 0.5"],
        ),
    ]);
}

#[test]
fn replies_that_no_result_record_covers_keep_their_own_usage() {
    let (first, second) = (first_turn(), second_turn());
    let crash = || running_only(&json!({}));
    let zeroed = used(OPUS, 0, 0, 0.0);
    let other_model = json!({
        "claude-sonnet-4-5": used("claude-sonnet-4-5", 200, 2000, 0.0306)["claude-sonnet-4-5"],
        HAIKU: used(HAIKU, 500, 100, 0.0001)[HAIKU],
    });
    // The second reply adds 200 input tokens and its placeholder: 0.00082 USD.
    let with_second_reply = "claude-opus-5-6: 2, 300, 3001, 0.0612";
    assert_costs(&[
        (
            "a crash in the only turn",
            vec![reply("m1", OPUS, 100), result(&zeroed, &zeroed)],
            vec!["claude-opus-5-6: 1, 100, 1, 0.0004"],
        ),
        (
            "a crash before the first reply",
            vec![result(&zeroed, &zeroed)],
            vec![],
        ),
        (
            "a crash in the second turn",
            vec![
                reply("m1", OPUS, 100),
                result(&first, &first),
                reply("m2", OPUS, 200),
                crash(),
            ],
            vec![with_second_reply],
        ),
        (
            "a crash in the second turn, with running totals only",
            vec![
                reply("m1", OPUS, 100),
                running_only(&first),
                reply("m2", OPUS, 200),
                crash(),
            ],
            vec![with_second_reply],
        ),
        (
            "a run that was killed in its second turn",
            vec![
                reply("m1", OPUS, 100),
                result(&first, &first),
                reply("m2", OPUS, 200),
            ],
            vec![with_second_reply],
        ),
        (
            // Its input is not in the record's cost: 0.0012 input and 0.04 output.
            "a run that was killed and went on in the same log",
            vec![
                reply("m1", OPUS, 100),
                reply("m2", OPUS, 200),
                result(&second, &second),
            ],
            vec!["claude-opus-5-6: 2, 300, 2000, 0.0412"],
        ),
        (
            "a run that was killed and went on with another model",
            vec![
                reply("m1", OPUS, 10_000),
                reply("m2", "claude-sonnet-4-5-20250929", 200),
                result(&other_model, &other_model),
            ],
            vec![
                "claude-opus-5-6: 1, 10000, 1, 0.04",
                "claude-sonnet-4-5-20250929: 1, 200, 2000, 0.0306",
                "claude-haiku-5-5: 1, 500, 100, 0.0001",
            ],
        ),
        (
            "a reply of a model that the record leaves out",
            vec![
                reply("m1", OPUS, 100),
                reply("m2", HAIKU, 10_000),
                result(&first, &first),
            ],
            vec![
                "claude-opus-5-6: 1, 100, 3000, 0.0604",
                "claude-haiku-5-5: 1, 10000, 1, 0.001",
            ],
        ),
        (
            "a run that was killed before another session in the same log",
            vec![
                reply("m1", OPUS, 100),
                in_session("two", reply("m2", OPUS, 200)),
                in_session("two", result(&second, &second)),
            ],
            vec!["claude-opus-5-6: 2, 300, 2001, 0.0412"],
        ),
    ]);
}

#[test]
fn a_result_record_can_name_a_model_differently_than_its_reply() {
    const DATED: &str = "claude-sonnet-4-5-20250929";
    const PROVIDER: &str = "us.anthropic.claude-opus-5-6-v1";
    let one_turn =
        |replied: &str, total: &Value| vec![reply("m1", replied, 100), result(total, total)];
    // Per million tokens, Sonnet 4.5 costs 3 USD (input) and 15 USD (output).
    let long_context = used("claude-sonnet-4-5-20250929[1m]", 100, 3000, 0.0453);
    let undated = used("claude-sonnet-4-5", 100, 3000, 0.0453);
    let with_side_call = json!({
        DATED: used(DATED, 1000, 0, 0.003)[DATED],
        "claude-sonnet-4-5": undated["claude-sonnet-4-5"],
    });
    let mut provider = used(PROVIDER, 100, 3000, 0.0604);
    provider[PROVIDER]["canonicalModel"] = json!(OPUS);
    let mut both_names = json!({
        PROVIDER: provider[PROVIDER],
        OPUS: used(OPUS, 200, 2000, 0.0408)[OPUS],
    });
    both_names[OPUS]["canonicalModel"] = json!(OPUS);
    let mut no_reply = json!({
        OPUS: first_turn()[OPUS],
        "claude-sonnet-4-5-20250929[1m]": long_context["claude-sonnet-4-5-20250929[1m]"],
    });
    no_reply["claude-sonnet-4-5-20250929[1m]"]["canonicalModel"] = json!("claude-sonnet-4-5");
    let alias = used("my-gateway-model", 100, 3000, 0.0604);
    let versions = json!({
        "claude-opus-5": used("claude-opus-5", 200, 1000, 0.026)["claude-opus-5"],
        OPUS: first_turn()[OPUS],
    });
    assert_costs(&[
        (
            "a suffix",
            one_turn(DATED, &long_context),
            vec!["claude-sonnet-4-5-20250929: 1, 100, 3000, 0.0453"],
        ),
        (
            "a suffix, also in the reply",
            one_turn("claude-sonnet-4-5-20250929[1m]", &long_context),
            vec!["claude-sonnet-4-5-20250929[1m]: 1, 100, 3000, 0.0453"],
        ),
        (
            "no date",
            one_turn(DATED, &undated),
            vec!["claude-sonnet-4-5-20250929: 1, 100, 3000, 0.0453"],
        ),
        (
            "no date, next to a side call that has one",
            one_turn(DATED, &with_side_call),
            vec!["claude-sonnet-4-5-20250929: 1, 1100, 3000, 0.0483"],
        ),
        (
            "the name of a provider",
            one_turn(OPUS, &provider),
            vec!["claude-opus-5-6: 1, 100, 3000, 0.0604"],
        ),
        (
            "the name of a provider, also in the reply",
            one_turn(PROVIDER, &provider),
            vec!["us.anthropic.claude-opus-5-6-v1: 1, 100, 3000, 0.0604"],
        ),
        (
            "the name of a provider next to the public one",
            vec![
                reply("m1", PROVIDER, 100),
                reply("m2", OPUS, 200),
                result(&both_names, &both_names),
            ],
            vec![
                "us.anthropic.claude-opus-5-6-v1: 1, 300, 5000, 0.1012",
                "claude-opus-5-6: 1, 0, 0, 0.0",
            ],
        ),
        (
            "a date next to a public name, without a reply",
            one_turn(OPUS, &no_reply),
            vec![
                "claude-opus-5-6: 1, 100, 3000, 0.0604",
                "claude-sonnet-4-5-20250929: 1, 100, 3000, 0.0453",
            ],
        ),
        (
            "a name that only a gateway knows",
            one_turn(OPUS, &alias),
            vec![
                "my-gateway-model: 1, 100, 3000, 0.0604",
                "claude-opus-5-6: 1, 0, 0, 0.0",
            ],
        ),
        (
            "another version is another model",
            vec![
                reply("m1", OPUS, 100),
                reply("m2", "claude-opus-5", 200),
                result(&versions, &versions),
            ],
            vec![
                "claude-opus-5-6: 1, 100, 3000, 0.0604",
                "claude-opus-5: 1, 200, 1000, 0.026",
            ],
        ),
    ]);
}

#[test]
fn a_cost_that_claude_code_guessed_comes_from_the_price_tables() {
    let mut long_run = used(HAIKU, 120_000, 3000, 9.0);
    long_run[HAIKU]["costBasis"] = json!("unknown");
    let mut writes = used(OPUS, 100, 3000, 9.0);
    writes[OPUS]["costBasis"] = json!("unknown");
    writes[OPUS]["cacheCreationInputTokens"] = json!(3000);
    writes[OPUS]["cacheCreationEphemeral1hInputTokens"] = json!(1000);
    let mut writes_1h = reply("m2", OPUS, 0);
    writes_1h["message"]["usage"]["cache_creation_input_tokens"] = json!(1000);
    writes_1h["message"]["usage"]["cache_creation"] =
        json!({"ephemeral_5m_input_tokens": 0, "ephemeral_1h_input_tokens": 1000});
    assert_costs(&[
        (
            // 0.0004 input, 0.06 output, 0.01 for 5-minute and 0.008 for 1-hour cache writes.
            "cache writes",
            vec![reply("m1", OPUS, 100), result(&writes, &writes)],
            vec!["claude-opus-5-6: 1, 100, 3000, 0.0784"],
        ),
        (
            "cache writes of a second reply",
            vec![reply("m1", OPUS, 100), writes_1h, result(&writes, &writes)],
            vec!["claude-opus-5-6: 2, 100, 3000, 0.0784"],
        ),
        (
            // Only prompts above 100,000 tokens cost more: 0.012 input and 0.0015 output.
            "short prompts in a long run",
            vec![
                reply("m1", HAIKU, 60_000),
                reply("m2", HAIKU, 60_000),
                result(&long_run, &long_run),
            ],
            vec!["claude-haiku-5-5: 2, 120000, 3000, 0.0135"],
        ),
    ]);
}

#[test]
fn a_session_in_a_log_and_a_transcript_is_counted_once() {
    let env = Env::new();
    let mut transcript = [reply("m1", OPUS, 100)];
    transcript[0]["message"]["usage"]["output_tokens"] = json!(3000);
    let first = "claude-opus-5-6: 1, 100, 3000, 0.0604";

    let totals = json!({
        OPUS: first_turn()[OPUS],
        HAIKU: used(HAIKU, 500, 100, 0.0001)[HAIKU],
    });
    let log = [reply("m1", OPUS, 100), result(&totals, &totals)];
    for files in [[&log[..], &transcript], [&transcript, &log], [&log, &log]] {
        let wanted = [first, "claude-haiku-5-5: 1, 500, 100, 0.0001"];
        assert_eq!(cost_rows(cost_report(&env, &files)), wanted, "{files:?}");
    }

    let both = used(OPUS, 300, 5000, 0.1012);
    let with_subagent = [
        reply("m1", OPUS, 100),
        reply("m2", OPUS, 200),
        result(&both, &both),
    ];
    let rows = cost_rows(cost_report(&env, &[&transcript, &with_subagent]));
    assert_eq!(rows, ["claude-opus-5-6: 2, 300, 3001, 0.0612"]);

    let alias = used("my-gateway-model", 100, 3000, 0.0604);
    let through_gateway = [reply("m1", OPUS, 100), result(&alias, &alias)];
    let rows = cost_rows(cost_report(&env, &[&transcript, &through_gateway]));
    assert_eq!(rows, [first]);
}

#[test]
fn a_users_price_applies_when_the_log_does_not_know_the_cost() {
    let env = Env::new();
    let prices = env.path("own-prices.json");
    let mut fast = reply("m1", OPUS, 100);
    fast["message"]["usage"]["speed"] = json!("fast");
    let own = json!({"input": 100, "output": 200});
    let free = json!({"input": 0, "output": 0});
    let stated = used(OPUS, 100, 3000, 0.0604);
    let mut guessed = stated.clone();
    guessed[OPUS]["costBasis"] = json!("unknown");
    for (rates, total, usd) in [
        (&own, &stated, 0.0604),
        (&own, &guessed, 0.61),
        (&free, &stated, 0.0),
    ] {
        std::fs::write(&prices, json!({"models": {OPUS: rates}}).to_string()).unwrap();
        let mut command = cost_report(&env, &[&[fast.clone(), result(total, total)]]);
        command.env("AGT_PRICES", &prices);
        let report: Value = serde_json::from_str(&stdout(command)).unwrap();
        assert_eq!(report["rows"][0]["usd"], usd, "{rates} {total}");
        assert_eq!(report["fast_calls"], 1);
    }
}

/// Links the fixture transcripts into the isolated home as Claude Code and Codex keep them.
fn link_transcripts(env: &Env) {
    let home = env.path("home");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    std::os::unix::fs::symlink(fixtures().join("projects"), home.join(".claude/projects")).unwrap();
    std::os::unix::fs::symlink(fixtures().join("codex"), home.join(".codex/sessions")).unwrap();
    std::os::unix::fs::symlink(
        fixtures().join("codex-cases"),
        home.join(".codex/archived_sessions"),
    )
    .unwrap();
}

#[test]
fn one_session_prices_with_its_subagents() {
    let env = Env::new();
    link_transcripts(&env);
    let by_session = |root: &str| {
        let json: serde_json::Value = serde_json::from_str(&stdout(sessions(
            &env,
            &["cost", "--by", "session", "--json", "--root", root],
        )))
        .unwrap();
        json["rows"].as_array().unwrap().clone()
    };
    // A Claude Code session's subagents are grouped under it.
    let claude = by_session("projects");
    let main = claude
        .iter()
        .find(|row| row["session"] == "aaaaaaaa")
        .expect("session row");
    assert_eq!(main["calls"], 10);
    // A Codex thread, and a built-in subagent's rollout that names only its parent thread.
    let codex = by_session("codex");
    let thread = codex
        .iter()
        .find(|row| row["session"] == "00000001")
        .expect("codex row");
    assert_eq!(thread["calls"], 3);
    let cases = by_session("codex-cases");
    let parent = cases
        .iter()
        .find(|row| row["session"] == "0000cccc")
        .expect("parent row");
    assert_eq!(parent["calls"], 2);
    assert_eq!(parent["input_tokens"], 15);
    assert_eq!(parent["output_tokens"], 2);
}

#[test]
fn combined_reports_match_standalone_sections() {
    let env = Env::new();
    for root in ["projects", "codex"] {
        let sections = [
            ("cost", "Cost"),
            ("time", "Time"),
            ("tools", "Tools"),
            ("cache-gaps", "Cache gaps"),
            ("errors", "Errors"),
            ("denials", "Denials"),
            ("friction", "Friction"),
        ];
        let wanted = sections
            .iter()
            .map(|(command, heading)| {
                format!(
                    "{heading}:\n{}",
                    stdout(sessions(&env, &[command, "--root", root]))
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(stdout(sessions(&env, &["report", "--root", root])), wanted);
        let selected = stdout(sessions(
            &env,
            &[
                "report",
                "--sections",
                "denials,cost",
                "--root",
                root,
                "--project",
                "repo",
                "--limit",
                "2",
                "--by",
                "harness,model",
            ],
        ));
        let denials = stdout(sessions(
            &env,
            &[
                "denials",
                "--root",
                root,
                "--project",
                "repo",
                "--limit",
                "2",
            ],
        ));
        let cost = stdout(sessions(
            &env,
            &[
                "cost",
                "--root",
                root,
                "--project",
                "repo",
                "--limit",
                "2",
                "--by",
                "harness,model",
            ],
        ));
        assert_eq!(selected, format!("Denials:\n{denials}\nCost:\n{cost}"));
    }
}

#[test]
fn errors_and_denials_sections_split_the_failures() {
    let env = Env::new();
    let report = |args: &[&str]| {
        let mut command = sessions(&env, args);
        command.args(["--root", "projects"]);
        stdout(command)
    };
    let both = report(&["report", "--sections", "errors,denials"]);
    let errors = report(&["errors"]);
    let denials = report(&["denials"]);
    assert_eq!(both, format!("Errors:\n{errors}\nDenials:\n{denials}"));
    assert!(denials.contains("auto mode"), "{denials}");
    assert!(errors.contains("Exit code"), "{errors}");
    assert_ne!(errors, denials);
}

#[test]
fn selected_reports_do_not_require_unused_prices() {
    let env = Env::new();
    let mut command = sessions(
        &env,
        &[
            "report",
            "--sections",
            "tools,errors,denials,friction",
            "--root",
            "projects",
        ],
    );
    command.env("AGT_PRICES", "/nonexistent/prices.json");
    let actual = stdout(command);
    let wanted = [
        ("tools", "Tools"),
        ("errors", "Errors"),
        ("denials", "Denials"),
        ("friction", "Friction"),
    ]
    .into_iter()
    .map(|(name, heading)| format!("{heading}:\n{}", expected(name)))
    .collect::<Vec<_>>()
    .join("\n");
    assert_eq!(actual, wanted);
}

#[test]
fn time_splits_model_tool_and_your_waits() {
    let env = Env::new();
    let root = env.path("time-roots");
    std::fs::create_dir_all(root.join("-repo-t")).unwrap();
    // A Codex response is stamped at its first item, here a developer message before the
    // prompt; it ends at the tool call, 4 s after the prompt, and the tool runs 2 s.
    std::fs::write(
        root.join("rollout-2026-03-07T10-00-00-0199dddd-0000-7000-8000-00000000dddd.jsonl"),
        [
            r#"{"timestamp":"2026-03-07T10:00:00.000Z","type":"session_meta","payload":{"id":"0199dddd-0000-7000-8000-00000000dddd","cwd":"/repo/t","source":"cli"}}"#,
            r#"{"timestamp":"2026-03-07T10:00:00.000Z","type":"turn_context","payload":{"model":"gpt-test-1"}}"#,
            r#"{"timestamp":"2026-03-07T10:00:00.000Z","type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"rules"}]}}"#,
            r#"{"timestamp":"2026-03-07T10:00:01.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"go"}]}}"#,
            r#"{"timestamp":"2026-03-07T10:00:02.000Z","type":"response_item","payload":{"type":"reasoning"}}"#,
            r#"{"timestamp":"2026-03-07T10:00:05.000Z","type":"response_item","payload":{"type":"custom_tool_call","call_id":"c1","name":"apply_patch","input":"x"}}"#,
            r#"{"timestamp":"2026-03-07T10:00:07.000Z","type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"c1","output":"ok"}}"#,
            r#"{"timestamp":"2026-03-07T10:00:07.500Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":10,"output_tokens":1},"last_token_usage":{"input_tokens":10,"output_tokens":1}}}}"#,
        ]
        .join("\n"),
    )
    .unwrap();
    // A question answered after 10 min is a wait on you; a task notification starts no wait,
    // and a record stamped back in time adds nothing.
    let assistant = |at: &str, id: &str, content: &str| {
        format!(
            r#"{{"type":"assistant","timestamp":"2026-03-07T{at}.000Z","message":{{"id":"{id}","model":"claude-opus-4-8","usage":{{"input_tokens":1,"output_tokens":1}},"content":[{content}]}}}}"#
        )
    };
    let result = |at: &str, id: &str| {
        format!(
            r#"{{"type":"user","timestamp":"2026-03-07T{at}.000Z","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"{id}","content":"ok"}}]}}}}"#
        )
    };
    let user = |at: &str, text: &str, meta: bool| {
        format!(
            r#"{{"type":"user","timestamp":"2026-03-07T{at}.000Z","isMeta":{meta},"message":{{"role":"user","content":"{text}"}}}}"#
        )
    };
    std::fs::write(
        root.join("-repo-t/eeeeeeee-6666.jsonl"),
        [
            user("11:00:00", "go", false),
            assistant(
                "11:00:04",
                "a1",
                r#"{"type":"tool_use","id":"t1","name":"AskUserQuestion","input":{}}"#,
            ),
            result("11:10:04", "t1"),
            assistant(
                "11:10:06",
                "a2",
                r#"{"type":"tool_use","id":"t2","name":"Bash","input":{"command":"command -v rg"}}"#,
            ),
            result("11:10:09", "t2"),
            assistant("11:10:10", "a3", r#"{"type":"text","text":"done"}"#),
            user("11:20:00", "<task-notification>done</task-notification>", true),
            user("11:21:00", "next", false),
            // A slash command's caveat is written just before the command, stamped after it.
            r#"{"type":"user","timestamp":"2026-03-07T11:21:10.022Z","isMeta":true,"message":{"role":"user","content":"<local-command-caveat>x</local-command-caveat>"}}"#.to_owned(),
            user("11:21:10", "<command-name>/context</command-name>", false),
            user("11:20:30", "<task-notification>late</task-notification>", true),
            user("11:21:30", "again", false),
        ]
        .join("\n"),
    )
    .unwrap();
    let time = |harness: &str| {
        let mut command = bare(
            &env,
            &[
                "report",
                "--sections",
                "time",
                "--since",
                SINCE,
                "--harness",
                harness,
                "--root",
            ],
        );
        command.arg(&root);
        stdout(command)
    };
    let codex = time("codex");
    assert!(
        codex.starts_with(
            "Active 6s since 2026-02-15: model 4s (67%), tools 2s (33%); waiting on you 0s\n"
        ),
        "{codex}"
    );
    let claude = time("claude");
    assert!(
        claude.starts_with(
            "Active 10s since 2026-02-15: model 7s (70%), tools 3s (30%); waiting on you 11m30s\n"
        ),
        "{claude}"
    );
    assert!(claude.contains("\nBash:command "), "{claude}");
    assert!(!claude.contains("AskUserQuestion"), "{claude}");
}
