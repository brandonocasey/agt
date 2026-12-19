//! `agt qa`: checks, their staleness, QA findings, the QA approval and the QA part of the
//! summary that `publish` posts and `sync` reads back.

use std::process::Output;

use serde_json::Value;

use crate::support::forge::github::{self, Github};
use crate::support::forge::{Call, Comment, FakeService, Remote};
use crate::support::scenario::{Review, Setup, write_text};
use crate::support::{Env, OutputText, numbered};

/// The edit of the QA summary comment, which `accept_nth` answers with id 802.
const PATCH_QA_SUMMARY: [&str; 6] = [
    "api",
    "--method",
    "PATCH",
    "repos/me/repo/issues/comments/802",
    "--input",
    "-",
];

fn exec(env: &Env, args: &[&str]) -> Output {
    env.bin(&env.repo).arg("qa").args(args).output().unwrap()
}

fn qa(env: &Env, args: &[&str]) -> Value {
    let output = exec(env, args);
    assert!(
        output.status.success(),
        "agt qa {args:?} failed: {}",
        output.stderr_text()
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[track_caller]
fn qa_fail(env: &Env, args: &[&str]) -> String {
    let output = exec(env, args);
    assert_eq!(output.status.code(), Some(6), "agt qa {args:?} should fail");
    String::from_utf8(output.stderr).unwrap()
}

/// Like `qa_fail`, for a command line agt rejects: exit 2.
#[track_caller]
fn qa_usage_fail(env: &Env, args: &[&str]) -> String {
    let output = exec(env, args);
    assert_eq!(
        output.status.code(),
        Some(2),
        "agt qa {args:?} should exit 2"
    );
    String::from_utf8(output.stderr).unwrap()
}

fn start(env: &Env, extra: &[&str]) -> String {
    let mut args = vec!["run", "start"];
    args.extend(extra);
    qa(env, &args)["run"].as_str().unwrap().to_owned()
}

fn check(env: &Env, run: &str, name: &str, outcome: &str, extra: &[&str]) -> String {
    let mut args = vec!["check", "--run", run, "--name", name, "--outcome", outcome];
    args.extend(extra);
    qa(env, &args)["check"]["id"].as_str().unwrap().to_owned()
}

fn changed_branch() -> Env {
    let env = Env::with_branch().offline();
    env.write("a.txt", &numbered(10, &[(3, "three")]));
    env.commit_all("change");
    env
}

#[test]
fn the_latest_check_of_a_name_counts_until_the_content_changes() {
    let env = changed_branch();
    let run = start(&env, &["--env", "browser=firefox", "--env", "os=linux"]);
    let login = check(
        &env,
        &run,
        "login",
        "pass",
        &[
            "--env",
            "browser=chrome",
            "--evidence",
            "https://example.com/1.png",
            "--evidence",
            "shot.png",
        ],
    );
    assert_eq!(login, format!("{run}.k1"));
    check(&env, &run, "logout", "fail", &[]);

    let status = qa(&env, &["status"]);
    assert_eq!(status["qa"]["pass"], 1);
    assert_eq!(status["qa"]["fail"], 1);
    assert_eq!(status["qa"]["approvable"], false);
    let checks = status["qa"]["checks"].as_array().unwrap();
    assert_eq!(
        checks[0]["env"],
        serde_json::json!(["os=linux", "browser=chrome"])
    );
    assert!(
        status["qa"]["blockers"][0]
            .as_str()
            .unwrap()
            .contains("fail: logout"),
        "{status}"
    );

    let retest = check(&env, &run, "logout", "pass", &[]);
    let status = qa(&env, &["status"]);
    assert_eq!(status["qa"]["checks"][1]["id"], retest.as_str());
    assert_eq!(status["qa"]["approvable"], true, "{status}");

    // New content makes both checks stale; a dirty work tree does too, in both statuses.
    env.write("a.txt", &numbered(10, &[(3, "four")]));
    let status = qa(&env, &["status"]);
    assert_eq!(status["qa"]["stale"], 2);
    assert_eq!(status["qa"]["approvable"], false);
    assert_eq!(env.run(&["status"])["qa"], status["qa"]);
    // `--head` evaluates the commit, never the work tree.
    let at_head = qa(&env, &["status", "--head", "HEAD"]);
    assert_eq!(at_head["qa"]["stale"], 0);
    assert_eq!(env.run(&["status", "--head", "HEAD"])["qa"], at_head["qa"]);
    assert!(qa_fail(&env, &["approve"]).contains("uncommitted"));
    env.commit_all("more");
    assert!(qa_fail(&env, &["approve"]).contains("is stale: login"));
}

#[test]
fn an_open_finding_blocks_approval_until_resolved() {
    let env = changed_branch();
    let run = start(&env, &["--model", "m1", "--harness", "claude-code"]);
    let k1 = check(&env, &run, "checkout", "pass", &[]);
    assert!(
        qa_usage_fail(
            &env,
            &["finding", "--check", &k1, "--type", "bug", "--body", "x"]
        )
        .contains("severity")
    );
    let thread = qa(
        &env,
        &[
            "finding",
            "--check",
            &k1,
            "--type",
            "bug",
            "--severity",
            "high",
            "--body",
            "The total ignores the coupon.",
        ],
    )["thread"]
        .clone();
    let id = thread["id"].as_str().unwrap().to_owned();
    assert_eq!(thread["check"], k1.as_str());
    // The finder defaults to the run's tester, tied to the QA run.
    assert_eq!(thread["comments"][0]["author"]["run"], run.as_str());

    assert!(qa_fail(&env, &["approve"]).contains(&format!("{id} is open")));
    // The review sees the QA thread as open too, but never counts a check as a review.
    let review = env.run(&["status"]);
    assert_eq!(review["open_threads"][0]["id"], id.as_str());
    assert_eq!(review["reviewed"], false);
    assert_eq!(review["qa"]["open_threads"][0], id.as_str());

    env.run(&["resolve", &id, "--rejected", "works as designed"]);
    let approved = qa(&env, &["approve"]);
    assert_eq!(approved["approved"]["run"], run.as_str());
    assert_eq!(qa(&env, &["status"])["qa"]["approved"], true);
    assert_eq!(qa(&env, &["list"])["threads"][0]["open"], false);
}

#[test]
fn qa_comments_are_edited_and_deleted_and_stay_qa() {
    let env = changed_branch();
    let run = start(&env, &["--model", "m1", "--harness", "claude-code"]);
    let k1 = check(&env, &run, "checkout", "pass", &[]);
    let opened = qa(
        &env,
        &["comment", "--check", &k1, "--body", "Is it capped?"],
    )["thread"]
        .clone();
    let id = opened["id"].as_str().unwrap().to_owned();
    qa(&env, &["reply", &id, "--body", "Yes, at 50."]);

    let edited = qa(
        &env,
        &["edit", &format!("{id}/c2"), "--body", "Yes, at 60."],
    )["thread"]
        .clone();
    assert_eq!(edited["comments"][1]["body"], "Yes, at 60.");
    assert_eq!(edited["comments"][1]["qa"], true);
    let plan = qa(&env, &["delete", &format!("{id}/c2")]);
    assert_eq!(plan["plan"], true, "{plan}");
    let deleted = qa(&env, &["delete", "--yes", &format!("{id}/c2")]);
    assert_eq!(deleted["thread_removed"], false);
    let deleted = qa(&env, &["delete", "--force", &format!("{id}/c1")]);
    assert_eq!(deleted["thread_removed"], true);
    assert_eq!(qa(&env, &["list"])["threads"], serde_json::json!([]));
}

#[test]
fn qa_comments_and_replies_are_marked_as_qa() {
    let env = changed_branch();
    let run = start(&env, &["--model", "m1", "--harness", "claude-code"]);
    let k1 = check(&env, &run, "checkout", "pass", &[]);
    let thread = qa(
        &env,
        &[
            "comment",
            "--check",
            &k1,
            "--type",
            "question",
            "--body",
            "Is the coupon capped?",
        ],
    )["thread"]
        .clone();
    let id = thread["id"].as_str().unwrap().to_owned();
    assert_eq!(thread["check"], k1.as_str());
    assert_eq!(thread["comments"][0]["qa"], true);
    assert_eq!(thread["comments"][0]["author"]["run"], run.as_str());
    assert!(
        qa_fail(&env, &["comment", "--check", "qa-zzzz.k9", "--body", "x"]).contains("not found")
    );

    // Without a check it is a plain QA thread; the reply is QA's too.
    let general = qa(&env, &["comment", "--body", "Looks fine."])["thread"].clone();
    assert!(general["check"].is_null());
    assert_eq!(general["comments"][0]["qa"], true);
    let replied = qa(&env, &["reply", &id, "--body", "Yes, at 50."])["thread"].clone();
    assert_eq!(replied["comments"][1]["qa"], true);

    // A review reply on the same thread is not marked.
    let reviewed = env.run(&["reply", &id, "--body", "Thanks."])["thread"].clone();
    assert!(reviewed["comments"][2].get("qa").is_none());
    let plain = env.run(&["comment", "--body", "Review note."])["thread"].clone();
    assert!(plain["comments"][0].get("qa").is_none());

    // A finding is QA's as well.
    let found = qa(
        &env,
        &[
            "finding", "--check", &k1, "--type", "comment", "--body", "Odd.",
        ],
    )["thread"]
        .clone();
    assert_eq!(found["comments"][0]["qa"], true);
}

#[test]
fn resolve_default_replies_name_the_outcome() {
    let env = changed_branch();
    let ids: Vec<String> = ["a", "b", "c", "d"]
        .iter()
        .map(|body| {
            env.run(&["comment", "--body", body])["thread"]["id"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    let last = |value: &Value| {
        value["thread"]["comments"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["body"]
            .clone()
    };
    assert_eq!(
        last(&env.run(&["resolve", &ids[0], "--stale"])),
        "➖ No longer applies: the code changed."
    );
    assert_eq!(
        last(&env.run(&["resolve", &ids[1], "--answered"])),
        "💬 Answered above."
    );
    assert_eq!(
        last(&env.run(&["resolve", &ids[2], "--rejected", "By design."])),
        "🚫 Won't fix: By design."
    );
    // A bare resolve still names its outcome; a verdict only records the triage.
    assert_eq!(last(&env.run(&["resolve", &ids[3]])), "✅ Resolved.");
    let verdict = env.run(&["resolve", &ids[3], "--triage", "valid"]);
    assert_eq!(last(&verdict), "✅ Resolved.");
}

#[test]
fn an_env_value_keeps_its_commas() {
    let env = changed_branch();
    let run = start(&env, &[]);
    check(&env, &run, "login", "pass", &["--env", "browsers=a,b"]);
    let status = qa(&env, &["status"]);
    assert_eq!(
        status["qa"]["checks"][0]["env"],
        serde_json::json!(["browsers=a,b"])
    );
}

#[test]
fn show_finds_qa_runs_and_checks_and_ended_runs_take_no_checks() {
    let env = changed_branch();
    let run = start(&env, &["--env", "device=pixel"]);
    assert!(qa_usage_fail(&env, &["run", "start", "--env", "novalue"]).contains("key=value"));
    let k1 = check(&env, &run, "share", "skipped", &["--steps", "tap share"]);
    let shown = qa(&env, &["show", &k1]);
    assert_eq!(shown["kind"], "check");
    assert_eq!(shown["check"]["steps"], "tap share");
    assert_eq!(shown["env"], serde_json::json!(["device=pixel"]));
    let ended = qa(&env, &["run", "end", "--run", &run]);
    assert!(ended["run"]["ended_at"].is_string());
    assert_eq!(ended["status"]["qa"]["skipped"], 1);
    assert_eq!(qa(&env, &["show", &run])["kind"], "qa-run");
    assert!(
        qa_fail(
            &env,
            &["check", "--run", &run, "--name", "x", "--outcome", "pass"]
        )
        .contains("already ended")
    );
}

#[test]
fn run_is_optional_when_the_target_has_one_open_run() {
    let env = changed_branch();
    let first = start(&env, &[]);
    // The only open run takes the check and the end.
    let checked = qa(&env, &["check", "--name", "one", "--outcome", "pass"]);
    assert!(checked["id"].as_str().unwrap().starts_with(&first));
    let second = start(&env, &[]);
    for args in [
        vec!["check", "--name", "two", "--outcome", "pass"],
        vec!["run", "end"],
    ] {
        let error = qa_usage_fail(&env, &args);
        assert!(error.contains("--run is needed"), "{error}");
        assert!(error.contains("2 open QA runs"), "{error}");
        assert!(error.contains(&first) && error.contains(&second), "{error}");
    }
    qa(&env, &["run", "end", "--run", &first]);
    // One run is open again.
    let ended = qa(&env, &["run", "end"]);
    assert_eq!(ended["id"], second.as_str());
    let error = qa_usage_fail(&env, &["run", "end"]);
    assert!(error.contains("0 open QA runs: none"), "{error}");
}

#[test]
fn a_long_run_id_is_cut_in_the_not_found_error() {
    let env = changed_branch();
    start(&env, &[]);
    let long = format!("{{\"run\":\"{}\"}}", "x".repeat(300));
    let error = qa_fail(&env, &["run", "end", "--run", &long]);
    assert!(error.contains("not found"), "{error}");
    assert!(error.len() < 250, "{} bytes: {error}", error.len());
    assert!(!error.contains(&"x".repeat(100)), "{error}");
}

#[test]
fn every_writing_command_prints_the_id_it_made_or_changed() {
    let env = changed_branch();
    let started = qa(&env, &["run", "start"]);
    let run = started["id"].as_str().unwrap().to_owned();
    assert_eq!(started["run"], run.as_str());
    let checked = qa(&env, &["check", "--name", "a", "--outcome", "pass"]);
    let k1 = checked["id"].as_str().unwrap().to_owned();
    assert_eq!(checked["check"]["id"], k1.as_str());
    let found = qa(
        &env,
        &[
            "finding", "--check", &k1, "--type", "question", "--body", "why",
        ],
    );
    let thread = found["id"].as_str().unwrap().to_owned();
    assert_eq!(found["thread"]["id"], thread.as_str());
    let reply = qa(&env, &["reply", &thread, "--body", "because"]);
    assert_eq!(reply["id"], thread.as_str());
    let resolved = env.run(&["resolve", &thread, "--rejected", "fine"]);
    assert_eq!(resolved["id"], thread.as_str());
    let other = qa(
        &env,
        &[
            "finding", "--check", &k1, "--type", "question", "--body", "how",
        ],
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let many = env.run(&["resolve", &thread, &other, "--rejected", "fine"]);
    assert_eq!(many["ids"], serde_json::json!([thread, other]));
    assert!(many["threads"].is_array());
    assert_eq!(qa(&env, &["approve"])["id"], run.as_str());
    let ended = qa(&env, &["run", "end"]);
    assert_eq!(ended["id"], run.as_str());
    assert_eq!(ended["run"]["id"], run.as_str(), "the run object stays");
    let commented = env.run(&["comment", "--author", "al", "--body", "hi"]);
    assert_eq!(commented["id"], commented["thread"]["id"]);
    let edited = env.run(&[
        "edit",
        commented["thread"]["comments"][0]["id"].as_str().unwrap(),
        "--body",
        "hello",
    ]);
    assert_eq!(edited["id"], commented["thread"]["comments"][0]["id"]);
}

#[test]
fn pick_prints_one_field_of_the_json_result() {
    let env = changed_branch();
    let output = exec(&env, &["run", "start", "--pick", "id"]);
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let run = text.trim_end().to_owned();
    assert!(run.starts_with("qa-"), "{text}");
    assert_eq!(text, format!("{run}\n"), "a string prints raw");
    let picked = |args: &[&str]| {
        let output = exec(&env, args);
        assert!(output.status.success(), "{args:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    // The flag also works before the command, and for other documents.
    let listed = picked(&["--pick", "runs.0.id", "list"]);
    assert_eq!(listed.trim_end(), run);
    assert_eq!(picked(&["list", "--pick", "checks"]), "[]\n");
    let target = picked(&["list", "--pick", "runs.0"]);
    assert!(
        target.starts_with('{') && target.ends_with("}\n"),
        "{target}"
    );
    assert_eq!(
        target.matches('\n').count(),
        1,
        "compact JSON is one line: {target}"
    );
    let flag = picked(&["status", "--pick", "qa.approved"]);
    assert_eq!(flag, "false\n");
    // Several paths print one line each. `*` maps the rest over an array.
    assert_eq!(
        picked(&["list", "--pick", "checks,runs.0.id"]),
        format!("[]\n{run}\n")
    );
    assert_eq!(
        picked(&["list", "--pick", "runs.*.id"]),
        format!("[\"{run}\"]\n")
    );
    let unmapped = exec(&env, &["list", "--pick", "runs.*.no_such_key"]);
    assert_eq!(unmapped.status.code(), Some(6));
    // A miss prints the whole result, then exits 6.
    let started = exec(&env, &["run", "start", "--pick", "no.such.field"]);
    assert_eq!(started.status.code(), Some(6));
    let error = String::from_utf8(started.stderr).unwrap();
    assert!(error.contains("no.such.field"), "{error}");
    assert!(error.contains("top-level keys: "), "{error}");
    let document: Value = serde_json::from_slice(&started.stdout).unwrap();
    assert!(
        document["id"].as_str().unwrap().starts_with("qa-"),
        "{document}"
    );
    let listed = exec(&env, &["list", "--pick", "runs.9.id"]);
    assert_eq!(listed.status.code(), Some(6));
    let document: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert!(document["runs"].is_array(), "{document}");
    let error = String::from_utf8(listed.stderr).unwrap();
    assert!(error.contains("runs.9.id"), "{error}");
}

/// A review run with no findings, linked to PR 42, then an ended QA run with one failing check
/// and, with `finding`, a bug it found. `before_end` runs just before the QA run ends.
fn published_setup(svc: &Github, finding: bool, before_end: impl FnOnce(&Env)) -> (Setup, String) {
    let setup = Setup::branch(
        svc.origin(),
        &Review {
            reviewers: r#"[{"model":"m1","effort":"xhigh","harness":"codex"}]"#,
            findings: "[]",
        },
        false,
        false,
    );
    svc.link(&setup);
    let env = &setup.env;
    let run = start(env, &[]);
    let k1 = check(
        env,
        &run,
        "pay with a card",
        "fail",
        &[
            "--evidence",
            "https://example.com/log",
            "--evidence",
            "local.log",
        ],
    );
    if finding {
        qa(
            env,
            &[
                "finding",
                "--check",
                &k1,
                "--type",
                "bug",
                "--severity",
                "high",
                "--body",
                "Payment hangs. The spinner never stops.",
            ],
        );
    }
    before_end(env);
    qa(env, &["run", "end", "--run", &run]);
    (setup, run)
}

/// A failed check no thread explains is an item of its own, with its evidence; the headline
/// counts it and the table keeps the whole result.
#[test]
fn a_failed_check_no_thread_explains_is_left_to_fix() {
    let svc = Github::new();
    let (setup, _) = published_setup(&svc, false, |_| {});
    let dry = qa(&setup.env, &["publish", "--pr", "42", "--dry-run"]);
    let summary = write_text(&dry, "body", "qa-record");
    assert!(
        summary.starts_with(&format!("**⚠️ 1 to fix** at `{}`\n\n", &setup.head[..7])),
        "{summary}"
    );
    assert!(
        summary
            .contains("1. 🧪 **pay with a card failed.** · [evidence](https://example.com/log)\n"),
        "{summary}"
    );
    assert!(
        summary.contains("<details><summary>1 🧪 QA check</summary>"),
        "{summary}"
    );
    assert!(
        summary.contains(
            "| pay with a card | ❌ fail |  | [1](https://example.com/log) 1 not uploaded |"
        ),
        "{summary}"
    );
    assert!(
        summary.contains("> <sub>agt ") && summary.contains(" · 🧪 QA · "),
        "{summary}"
    );
}

/// A passing check and a QA approval of the head make the headline say so.
#[test]
fn a_qa_approval_of_the_head_shows_in_the_headline() {
    let svc = Github::new();
    let (setup, _) = published_setup(&svc, false, |_| {});
    let env = &setup.env;
    let again = start(env, &[]);
    check(env, &again, "pay with a card", "pass", &[]);
    qa(env, &["run", "end", "--run", &again]);
    let dry = qa(env, &["publish", "--pr", "42", "--dry-run"]);
    let summary = write_text(&dry, "body", "qa-record");
    assert!(
        summary.starts_with(&format!(
            "**✅ Nothing to fix** at `{}`\n",
            &setup.head[..7]
        )),
        "{summary}"
    );
    qa(env, &["approve"]);
    let dry = qa(env, &["publish", "--pr", "42", "--dry-run"]);
    let summary = write_text(&dry, "body", "qa-record");
    assert!(
        summary.starts_with(&format!(
            "**✅ Nothing to fix** at `{}` · 🧪 QA approved\n",
            &setup.head[..7]
        )),
        "{summary}"
    );
    // A QA approval shows in the QA summary only.
    let review = write_text(&dry, "body", "review-record");
    assert!(!review.contains("QA approved"), "{review}");
}

/// A QA finding with no diff line goes in the review body on someone else's PR, and its
/// footer names the check beside the model.
#[test]
fn a_qa_finding_in_a_review_body_names_its_check_in_the_footer() {
    let svc = Github::new();
    let setup = Setup::branch(
        svc.origin(),
        &Review {
            reviewers: r#"[{"model":"m1","effort":"xhigh","harness":"codex"}]"#,
            findings: "[]",
        },
        false,
        false,
    );
    let env = &setup.env;
    svc.sync(&setup, &Remote::by("alice"));
    env.pull(&["sync", "--pr", "42"]);
    let run = start(env, &["--model", "m1", "--harness", "claude-code"]);
    let k1 = check(env, &run, "pay with a card", "fail", &[]);
    let thread = qa(
        env,
        &[
            "finding",
            "--check",
            &k1,
            "--type",
            "bug",
            "--severity",
            "high",
            "--body",
            "Payment hangs.",
        ],
    )["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let dry = qa(
        env,
        &[
            "publish",
            "--pr",
            "42",
            "--not-own",
            "--only",
            &thread,
            "--dry-run",
        ],
    );
    let review = dry["writes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|write| write["kind"] == "review")
        .unwrap_or_else(|| panic!("{dry}"));
    let body = review["input"]["body"].as_str().unwrap();
    assert!(
        body.starts_with(
            "**🐛 bug (high)**\n\nPayment hangs.\n\n> <sub>🧪 agt QA · pay with a card · m1</sub>"
        ),
        "{body}"
    );
}

/// Review and QA summaries are separate comments, each posted once and edited in place.
/// Neither holds the other's text or records.
#[test]
fn review_and_qa_runs_get_separate_summary_comments() {
    let svc = Github::new();
    let (setup, run) = published_setup(&svc, false, |_| {});
    let env = &setup.env;
    let dry = qa(env, &["publish", "--pr", "42", "--dry-run"]);
    let review = write_text(&dry, "body", "review-record");
    let tested = write_text(&dry, "body", "qa-record");
    assert!(review.contains("agent-review id=summary "), "{review}");
    assert!(
        !review.contains("qa-record") && !review.contains("QA check"),
        "{review}"
    );
    assert!(tested.contains("agent-review id=qa-summary "), "{tested}");
    assert!(
        !tested.contains("review-record") && !tested.contains("closed finding"),
        "{tested}"
    );

    svc.accept_nth(env, Call::PostNote, 1, 801);
    svc.accept_nth(env, Call::PostNote, 2, 802);
    env.respond(
        &PATCH_QA_SUMMARY,
        r#"{"id":802,"html_url":"https://github.com/me/repo/pull/42#issuecomment-802"}"#,
    );
    let published = exec(env, &["publish", "--pr", "42"]);
    assert!(published.status.success(), "{}", published.stderr_text());
    assert_eq!(svc.count(env, Call::PostNote), 2);
    let review_id = env.run(&["show", &setup.run])["run"]["record"]["remote_id"].clone();
    let qa_id = qa(env, &["show", &run])["run"]["record"]["remote_id"].clone();
    assert!(
        review_id.is_string() && qa_id.is_string(),
        "{review_id} {qa_id}"
    );
    assert_ne!(review_id, qa_id);

    // A later QA run changes the QA summary, which is edited where it is.
    let again = start(env, &[]);
    check(env, &again, "pay with a card", "pass", &[]);
    qa(env, &["run", "end", "--run", &again]);
    assert!(exec(env, &["publish", "--pr", "42"]).status.success());
    assert_eq!(svc.count(env, Call::PostNote), 2);
    assert_eq!(
        qa(env, &["show", &again])["run"]["record"]["remote_id"],
        qa_id
    );
    assert_eq!(
        env.run(&["show", &setup.run])["run"]["record"]["remote_id"],
        review_id
    );
}

/// Moves QA run `run`'s record into comment `remote`, with `parts` as its parts. Review and QA
/// runs shared that comment in an older agt.
fn share_summary_comment(env: &Env, run: &str, remote: &str, parts: Value) {
    let path = std::fs::read_dir(env.state())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.extension().is_some_and(|ext| ext == "json")
                && !path.file_name().unwrap().to_string_lossy().starts_with('.')
        })
        .unwrap();
    let mut target: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let qa_run = target["qa_runs"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|candidate| candidate["id"] == run)
        .unwrap();
    let record = &mut qa_run["record"];
    record["remote_id"] = remote.into();
    if !parts.is_null() {
        record["parts"] = parts;
    }
    let sent = record["sent"]
        .as_str()
        .unwrap()
        .replace("id=qa-summary", "id=summary");
    record["sent"] = sent.into();
    std::fs::write(&path, serde_json::to_vec(&target).unwrap()).unwrap();
}

/// A QA record that shares the review summary's comment moves to its own QA summary. The review
/// summary keeps the comment and its parts.
#[test]
fn a_qa_record_in_the_shared_summary_moves_to_its_own_comment() {
    let svc = Github::new();
    let (setup, run) = published_setup(&svc, false, |_| {});
    let env = &setup.env;
    svc.accept_nth(env, Call::PostNote, 1, 801);
    svc.accept_nth(env, Call::PostNote, 2, 802);
    svc.accept_nth(env, Call::PostNote, 3, 803);
    assert!(exec(env, &["publish", "--pr", "42"]).status.success());
    share_summary_comment(
        env,
        &run,
        "801",
        serde_json::json!([{"post": "posted", "sent": "x", "remote_id": "900", "url": null}]),
    );
    assert!(exec(env, &["publish", "--pr", "42"]).status.success());
    assert_eq!(svc.count(env, Call::PostNote), 3);
    let record = &qa(env, &["show", &run])["run"]["record"];
    assert_eq!(record["remote_id"], "803", "{record}");
    // The parts stay with the review summary.
    assert!(record["parts"].is_null(), "{record}");
    assert_eq!(
        env.run(&["show", &setup.run])["run"]["record"]["remote_id"],
        "801"
    );
}

/// A QA record alone in the shared comment keeps that comment. The comment becomes the QA
/// summary, edited in place.
#[test]
fn a_qa_record_alone_in_the_shared_summary_keeps_its_comment() {
    let svc = Github::new();
    let (setup, run) = published_setup(&svc, false, |_| {});
    let env = &setup.env;
    svc.accept_nth(env, Call::PostNote, 1, 801);
    svc.accept_nth(env, Call::PostNote, 2, 802);
    env.respond(
        &[
            "api",
            "--method",
            "PATCH",
            "repos/me/repo/issues/comments/777",
            "--input",
            "-",
        ],
        r#"{"id":777,"html_url":"https://github.com/me/repo/pull/42#issuecomment-777"}"#,
    );
    assert!(exec(env, &["publish", "--pr", "42"]).status.success());
    share_summary_comment(env, &run, "777", Value::Null);
    let again = start(env, &[]);
    check(env, &again, "pay with a card", "pass", &[]);
    qa(env, &["run", "end", "--run", &again]);
    assert!(exec(env, &["publish", "--pr", "42"]).status.success());
    assert_eq!(svc.count(env, Call::PostNote), 2);
    let record = &qa(env, &["show", &again])["run"]["record"];
    assert_eq!(record["remote_id"], "777", "{record}");
    let sent = record["sent"].as_str().unwrap();
    assert!(sent.contains("agent-review id=qa-summary "), "{sent}");
}

#[test]
fn publish_adds_a_qa_section_to_the_summary() {
    let svc = Github::new();
    let (setup, run) = published_setup(&svc, true, |_| {});
    let dry = qa(&setup.env, &["publish", "--pr", "42", "--dry-run"]);
    assert_eq!(
        qa(
            &setup.env,
            &["publish", "--pr", "42", "--dry-run", "--not-own"]
        )["writes"],
        dry["writes"]
    );
    // A QA finding has no place in the diff; GitHub cannot resolve a general comment, so the
    // summary lists it with its whole text.
    let skipped = dry["skipped"].as_array().unwrap();
    assert!(
        skipped.iter().any(|skip| skip["reason"]
            == "listed in the summary: a general comment here cannot be resolved"),
        "{dry}"
    );
    assert!(
        !dry["writes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|write| write["kind"] == "thread"),
        "{dry}"
    );
    let summary = write_text(&dry, "body", "qa-record");
    assert!(summary.starts_with("**⚠️ 1 to fix** at `"), "{summary}");
    assert!(
        summary.contains("1. 🧪 **Payment hangs.** · High · QA: pay with a card · whole PR\n"),
        "{summary}"
    );
    assert!(
        summary.contains("\n   > Payment hangs. The spinner never stops."),
        "{summary}"
    );
    assert!(summary.contains("1 🧪 QA check</summary>"), "{summary}");
    assert!(
        summary.contains("| 🧪 QA check | Result | Where | Evidence |"),
        "{summary}"
    );
    assert!(
        summary.contains(
            "| pay with a card | ❌ fail |  | [1](https://example.com/log) 1 not uploaded |"
        ),
        "{summary}"
    );
    assert!(!summary.contains("local.log"), "{summary}");
    assert!(
        summary.contains(&format!(
            "<!-- qa-record v1 id={run} head={} -->",
            setup.head
        )),
        "{summary}"
    );
}

#[test]
fn sync_claims_the_qa_record_of_its_own_summary() {
    let svc = Github::new();
    let (setup, _) = published_setup(&svc, false, |_| {});
    let env = &setup.env;
    svc.accept_nth(env, Call::PostNote, 1, 801);
    svc.accept_nth(env, Call::PostNote, 2, 802);
    assert!(exec(env, &["publish", "--pr", "42"]).status.success());
    // A later QA run edits the QA summary, and the edit's response is lost.
    let run = start(env, &[]);
    check(env, &run, "pay with a card", "pass", &[]);
    qa(env, &["run", "end", "--run", &run]);
    env.fail_call(&PATCH_QA_SUMMARY);
    exec(env, &["publish", "--pr", "42"]);
    let record = &qa(env, &["show", &run])["run"]["record"];
    assert_eq!(record["post"], "posting", "{record}");
    let sent = record["sent"].as_str().unwrap().to_owned();

    let mut remote = Remote::new();
    remote.general("802", Comment::new(802, "me", &sent));
    svc.sync(&setup, &remote);
    env.pull(&["sync", "--pr", "42"]);
    let record = &qa(env, &["show", &run])["run"]["record"];
    assert_eq!(record["post"], "posted", "{record}");
    assert_eq!(record["remote_id"], "802");
    let list = env.run(&["list"]);
    assert!(
        !list["threads"]
            .as_array()
            .unwrap()
            .iter()
            .any(|thread| thread["comments"][0]["body"]
                .as_str()
                .is_some_and(|body| body.contains("Agent QA"))),
        "the summary is not imported as a thread: {list}"
    );
}

/// The automatic publish of an ended QA run posts and counts the findings of its checks, also
/// those of a human tester, which carry no agent run.
#[test]
fn auto_publish_of_a_qa_run_carries_its_human_findings() {
    let svc = Github::new();
    let (setup, run) = published_setup(&svc, true, |env| {
        env.write_config("[sync]\npush = \"auto\"\n");
        github::pulls(env, "me/repo", r#"[{"number":42,"state":"open"}]"#);
        svc.accept(env, Call::PostNote, 802);
    });
    let env = &setup.env;
    let tester = &qa(env, &["show", &run])["run"]["tester"];
    assert_eq!(tester["kind"], "human", "{tester}");
    let inputs: Vec<String> = env
        .forge_inputs()
        .into_iter()
        .map(|(_, input)| input)
        .collect();
    assert!(
        inputs.iter().any(|input| input.contains("Payment hangs.")),
        "{inputs:?}"
    );
    let record = inputs
        .iter()
        .find(|input| input.contains("qa-record v1"))
        .unwrap_or_else(|| panic!("no QA record posted: {inputs:?}"));
    assert!(record.contains("⚠️ 1 to fix"), "{record}");
    assert!(record.contains("Payment hangs."), "{record}");
    assert!(!record.contains("✅ Nothing to fix"), "{record}");
}

/// A target whose branch is gone has no head; both statuses still show its QA state.
#[test]
fn a_headless_target_still_reports_qa() {
    let env = changed_branch();
    env.git(&["switch", "-q", "-c", "gone"]);
    let run = start(&env, &[]);
    check(&env, &run, "login", "pass", &[]);
    let key = qa(&env, &["status"])["target"].as_str().unwrap().to_owned();
    env.git(&["switch", "-q", "feat"]);
    env.git(&["branch", "-q", "-D", "gone"]);
    let review = env.run(&["--target", &key, "status"]);
    assert_eq!(review["head"], Value::Null, "{review}");
    assert_eq!(review["qa"], qa(&env, &["--target", &key, "status"])["qa"]);
    assert_eq!(review["qa"]["stale"], 1, "{review}");
}

/// Line count of all text the fixture below posts, hidden markers included, as measured on a
/// GitHub dry run.
const FIXTURE_POSTED_LINES: usize = 59;

#[test]
fn published_text_is_short_and_actionable_findings_are_threads() {
    let svc = Github::new();
    let setup = Setup::branch(
        svc.origin(),
        &Review {
            reviewers: r#"[{"model":"m1","effort":"xhigh","harness":"codex"}]"#,
            findings: r#"[
  {"type":"bug","severity":"high","path":"a.txt","line":3,"scenario":"Bug one. Details about the failure that are long enough to matter for the reader here."},
  {"type":"bug","severity":"low","path":"a.txt","line":4,"scenario":"Bug two. More details."},
  {"type":"nit","path":"a.txt","line":5,"scenario":"Nit three. Rename it."},
  {"type":"question","path":"a.txt","line":6,"scenario":"Why four? Explain."},
  {"type":"nit","scenario":"General five. Whole PR remark."}
]"#,
        },
        false,
        false,
    );
    svc.link(&setup);
    let env = &setup.env;
    let run = start(env, &[]);
    check(env, &run, "login works", "pass", &["--note", "fine"]);
    check(env, &run, "logout works", "pass", &[]);
    let failed = check(
        env,
        &run,
        "pay with a card",
        "fail",
        &["--evidence", "https://example.com/log"],
    );
    qa(
        env,
        &[
            "finding",
            "--check",
            &failed,
            "--type",
            "bug",
            "--severity",
            "high",
            "--body",
            "Payment hangs. The spinner never stops.",
        ],
    );
    qa(env, &["run", "end", "--run", &run]);
    let dry = qa(env, &["publish", "--pr", "42", "--dry-run"]);

    // The four in-diff findings are review comments, which the host lets a person resolve; the
    // two it cannot resolve are not posted as comments and live in the summary.
    let writes = dry["writes"].as_array().unwrap();
    let kinds: Vec<&str> = writes
        .iter()
        .map(|write| write["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["review", "summary", "summary"], "{dry}");
    assert_eq!(writes[0]["input"]["comments"].as_array().unwrap().len(), 4);

    let mut texts = vec![writes[0]["input"]["body"].as_str().unwrap().to_owned()];
    for comment in writes[0]["input"]["comments"].as_array().unwrap() {
        texts.push(comment["body"].as_str().unwrap().to_owned());
    }
    texts.push(writes[1]["input"]["body"].as_str().unwrap().to_owned());
    texts.push(writes[2]["input"]["body"].as_str().unwrap().to_owned());
    let lines: usize = texts.iter().map(|text| text.lines().count()).sum();
    assert!(
        lines <= FIXTURE_POSTED_LINES,
        "{lines} lines:\n{}",
        texts.join("\n=====\n")
    );

    let summary = write_text(&dry, "body", "review-record");
    assert!(
        summary.contains(
            "\n1. 🐛 **Bug one.** · High · `a.txt:3`\n2. 🐛 **Bug two.** · Low · `a.txt:4`\n"
        ),
        "{summary}"
    );
    assert!(
        summary.contains(
            "5. ✏️ **General five.** · whole PR\n   > General five. Whole PR remark.\n\n"
        ),
        "{summary}"
    );
}

/// A QA run with a failing check and a bug found by it; returns the run and the thread ids.
fn run_with_a_finding(env: &Env) -> (String, String) {
    let run = start(env, &[]);
    let k1 = check(env, &run, "login", "fail", &[]);
    let found = qa(
        env,
        &[
            "finding",
            "--check",
            &k1,
            "--type",
            "bug",
            "--severity",
            "low",
            "--body",
            "No error",
        ],
    );
    (run, found["id"].as_str().unwrap().to_owned())
}

#[test]
fn qa_resolve_resolves_a_qa_thread_with_a_qa_reply() {
    let env = changed_branch();
    let (_, thread) = run_with_a_finding(&env);
    let resolved = qa(
        &env,
        &["resolve", &thread, "--rejected", "works as designed"],
    );
    assert_eq!(resolved["thread"]["resolved"], true, "{resolved}");
    let reply = resolved["thread"]["comments"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(reply["qa"], true, "{reply}");
    let refused = qa_usage_fail(
        &env,
        &[
            "resolve",
            &thread,
            "--answered",
            "--reviewer",
            "rv-aaaa.c1p0.r1",
        ],
    );
    assert!(refused.contains("--reviewer"), "{refused}");
}

#[test]
fn qa_list_filters_by_open_and_run() {
    let env = changed_branch();
    let (first, thread) = run_with_a_finding(&env);
    let second = start(&env, &[]);
    check(&env, &second, "logout", "pass", &[]);
    let by_run = qa(&env, &["list", "--run", &second]);
    assert_eq!(by_run["runs"].as_array().unwrap().len(), 1, "{by_run}");
    assert_eq!(by_run["checks"].as_array().unwrap().len(), 1, "{by_run}");
    assert_eq!(by_run["count"], 0, "{by_run}");
    let first_run = qa(&env, &["list", "--run", &first]);
    assert_eq!(first_run["count"], 1, "{first_run}");
    assert_eq!(qa(&env, &["list", "--open"])["count"], 1);
    qa(&env, &["resolve", &thread, "--answered"]);
    assert_eq!(qa(&env, &["list", "--open"])["count"], 0);
    assert_eq!(qa(&env, &["list"])["count"], 1);
    let missing = qa_fail(&env, &["list", "--run", "qa-zzzz"]);
    assert!(missing.contains("qa-zzzz"), "{missing}");
}

#[test]
fn qa_list_prints_text_when_asked() {
    let env = changed_branch();
    run_with_a_finding(&env);
    let output = exec(&env, &["--format", "text", "list"]);
    let text = output.stdout_text();
    assert!(text.contains("QA checks for"), "{text}");
    assert!(text.contains("login"), "{text}");
    assert!(text.contains("QA threads for"), "{text}");
}

#[test]
fn qa_status_full_adds_commits_and_runs() {
    let env = changed_branch();
    run_with_a_finding(&env);
    let brief = qa(&env, &["status"]);
    assert!(brief.get("commits").is_none(), "{brief}");
    let full = qa(&env, &["status", "--full"]);
    assert_eq!(full["commits"][0]["subject"], "change", "{full}");
    assert_eq!(full["commits"][0]["tested"], true, "{full}");
    assert_eq!(full["qa_runs"].as_array().unwrap().len(), 1, "{full}");
}

#[test]
fn qa_status_sync_is_refused_offline_and_needs_a_sync_for_pr() {
    let env = changed_branch();
    let refused = qa_fail(&env, &["status", "--sync"]);
    assert!(refused.contains("offline"), "{refused}");
    qa_usage_fail(&env, &["status", "--pr", "12"]);
}

#[test]
fn qa_sync_dry_run_pulls_nothing_and_writes_nothing() {
    let env = Env::with_branch();
    let out = qa(&env, &["sync", "--dry-run"]);
    assert_eq!(out["dry_run"], true, "{out}");
    assert_eq!(out["push"]["published"], serde_json::json!([]), "{out}");
}

#[test]
fn qa_list_without_a_target_honors_an_explicit_text_format() {
    let env = Env::with_branch();
    let out = exec(&env, &["--format", "text", "list"]);
    assert!(out.status.success(), "{}", out.stderr_text());
    let text = out.stdout_text();
    assert!(text.starts_with("QA checks for "), "{text}");
    assert!(text.contains("- none"), "{text}");
}
