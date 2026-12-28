//! `agt ci log` and `agt ci retry`. A fake gh/glab/tea answers the exact calls the commands make.

use std::process::Output;

use serde_json::Value;

use crate::support::forge::argv::{gh_get, gh_raw, glab_get, tea_bodyless, tea_get};
use crate::support::forge::forgejo;
use crate::support::{Env, OutputText, args, strs};

const GITLAB_JOB: &str = "https://gitlab.example.test/group/sub/project/-/jobs/9";
const GITHUB_JOB: &str = "https://github.com/owner/repo/actions/runs/55/job/9";
const GITHUB_JOBS_URL: &str = "https://github.com/owner/repo/actions/runs/55/jobs/9";
const GITHUB_RUN: &str = "https://github.com/owner/repo/actions/runs/55";
const FORGEJO_JOB: &str = "https://codeberg.org/o/r/actions/runs/4/jobs/1";
const GITLAB_TRACE: &str = "projects/group%2Fsub%2Fproject/jobs/9/trace";
const GITHUB_LOG: &str = "repos/owner/repo/actions/jobs/9/logs";

fn in_repo(origin: &str) -> Env {
    let env = Env::new();
    env.git(&["remote", "add", "origin", origin]);
    env
}

fn ci(env: &Env, command: &[&str]) -> Output {
    env.bin(&env.repo).arg("ci").args(command).output().unwrap()
}

/// A log of the lines `line 1` to `line <count>`.
fn lines(count: usize) -> String {
    (1..=count).map(|n| format!("line {n}\n")).collect()
}

fn respond(env: &Env, request: &[String], body: &str) {
    env.respond(&strs(request), body);
}

fn gitlab_post(path: &str) -> Vec<String> {
    args(&["api", "-X", "POST", path])
}

fn github_post(path: &str) -> Vec<String> {
    args(&["api", "--method", "POST", path])
}

fn posts(env: &Env) -> Vec<String> {
    env.forge_calls()
        .into_iter()
        .filter(|call| call.contains("POST"))
        .collect()
}

#[test]
fn log_prints_the_last_200_lines_of_a_gitlab_job_url_by_default() {
    let env = Env::new();
    respond(&env, &glab_get(GITLAB_TRACE), &lines(250));
    let output = ci(&env, &["log", GITLAB_JOB]);
    assert!(output.status.success(), "{}", output.stderr_text());
    assert_eq!(
        output.stdout_text(),
        lines(250)
            .split_inclusive('\n')
            .skip(50)
            .collect::<String>()
    );
    let calls = env.forge_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].starts_with("gitlab.example.test\t"), "{calls:?}");
}

#[test]
fn log_tail_limits_the_lines_and_a_short_log_prints_whole() {
    let env = Env::new();
    respond(&env, &glab_get(GITLAB_TRACE), &lines(10));
    let output = ci(&env, &["log", GITLAB_JOB, "--tail", "3"]);
    assert_eq!(output.stdout_text(), "line 8\nline 9\nline 10\n");
    let output = ci(&env, &["log", GITLAB_JOB, "--tail", "50"]);
    assert_eq!(output.stdout_text(), lines(10));
    respond(
        &env,
        &glab_get("projects/group%2Fsub%2Fproject/jobs/8/trace"),
        "",
    );
    let output = ci(
        &env,
        &[
            "log",
            "https://gitlab.example.test/group/sub/project/-/jobs/8",
        ],
    );
    assert!(output.status.success(), "{}", output.stderr_text());
    assert_eq!(output.stdout_text(), "");
    respond(&env, &glab_get(GITLAB_TRACE), "line 1\n\n");
    let output = ci(&env, &["log", GITLAB_JOB, "--tail", "1"]);
    assert_eq!(output.stdout_text(), "");
    let output = ci(&env, &["log", GITLAB_JOB, "--tail", "0"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        output.stderr_text().contains("at least 1"),
        "{}",
        output.stderr_text()
    );
}

/// 300 lines with an error on lines 4, 6 and 20, far above the last 200.
fn log_with_errors() -> String {
    (1..=300)
        .map(|n| match n {
            4 | 6 | 20 => format!("error {n}\n"),
            _ => format!("line {n}\n"),
        })
        .collect()
}

#[test]
fn log_match_searches_the_whole_log_and_numbers_its_lines() {
    let env = Env::new();
    respond(&env, &glab_get(GITLAB_TRACE), &log_with_errors());
    for (options, expected) in [
        (
            &["--match", "^error"][..],
            "4:error 4\n6:error 6\n20:error 20\n",
        ),
        (
            &["--match", "^error", "--context", "1"],
            "3-line 3\n4:error 4\n5-line 5\n6:error 6\n7-line 7\n--\n19-line 19\n20:error 20\n21-line 21\n",
        ),
        (
            &["--match", "^line (1|300)$", "--context", "1"],
            "1:line 1\n2-line 2\n--\n299-line 299\n300:line 300\n",
        ),
        (&["--match", "(?i)ERROR 20"], "20:error 20\n"),
    ] {
        let output = ci(&env, &[&["log", GITLAB_JOB], options].concat());
        assert!(output.status.success(), "{}", output.stderr_text());
        assert_eq!(output.stdout_text(), expected, "{options:?}");
        assert_eq!(output.stderr_text(), "", "{options:?}");
    }
    let everything = usize::MAX.to_string();
    let output = ci(
        &env,
        &[
            "log",
            GITLAB_JOB,
            "--match",
            "error 4",
            "--context",
            &everything,
            "--tail",
            "300",
        ],
    );
    assert_eq!(output.stdout_text().lines().count(), 300);
}

#[test]
fn log_match_says_when_it_leaves_lines_out_or_finds_none() {
    let env = Env::new();
    respond(&env, &glab_get(GITLAB_TRACE), &log_with_errors());
    let output = ci(
        &env,
        &["log", GITLAB_JOB, "--match", "error", "--tail", "2"],
    );
    assert!(output.status.success(), "{}", output.stderr_text());
    assert_eq!(output.stdout_text(), "6:error 6\n20:error 20\n");
    assert!(
        output.stderr_text().contains("last 2 of 3"),
        "{}",
        output.stderr_text()
    );
    let output = ci(&env, &["log", GITLAB_JOB, "--match", "ERROR"]);
    assert!(output.status.success(), "{}", output.stderr_text());
    assert_eq!(output.stdout_text(), "");
    assert!(
        output.stderr_text().contains("no line"),
        "{}",
        output.stderr_text()
    );
}

#[test]
fn log_refuses_a_broken_pattern_and_context_without_one() {
    let env = Env::new();
    for options in [&["--match", "("][..], &["--context", "2"]] {
        let output = ci(&env, &[&["log", GITLAB_JOB], options].concat());
        assert_eq!(output.status.code(), Some(2), "{options:?}");
    }
    assert!(env.forge_calls().is_empty());
}

#[test]
fn log_reads_a_gitlab_job_id_in_the_current_repositorys_tracker() {
    let env = in_repo("https://gitlab.com/g/p.git");
    respond(&env, &glab_get("projects/g%2Fp/jobs/9/trace"), &lines(4));
    let output = ci(&env, &["log", "9", "--tail", "2"]);
    assert!(output.status.success(), "{}", output.stderr_text());
    assert_eq!(output.stdout_text(), "line 3\nline 4\n");
}

#[test]
fn log_reads_a_github_job_by_url_and_by_id() {
    let env = Env::new();
    respond(&env, &gh_raw(GITHUB_LOG), &lines(6));
    let output = ci(&env, &["log", GITHUB_JOB, "--tail", "2"]);
    assert!(output.status.success(), "{}", output.stderr_text());
    assert_eq!(output.stdout_text(), "line 5\nline 6\n");
    let env = in_repo("https://github.com/owner/repo.git");
    respond(&env, &gh_raw(GITHUB_LOG), &lines(6));
    let output = ci(&env, &["log", "9", "--tail", "1"]);
    assert_eq!(output.stdout_text(), "line 6\n");
}

/// A log with escapes and lone carriage returns, as a runner prints.
const COLORED_LOG: &str = "\u{1b}[31;1merror\u{1b}[0m: build failed\r\n\u{1b}]0;title\u{7}next\u{1b}[2K\ttabbed\n\u{1b}]8;;https://x.test\u{1b}\\link\u{1b}]8;;\u{1b}\\\nbell\u{7}end\nsection_end:1:a\r\u{1b}[0Ksection_start:2:b\r\u{1b}[0KHeader\n";
const CLEAN_LOG: &str = "error: build failed\nnext\ttabbed\nlink\nbellend\nsection_end:1:a\nsection_start:2:b\nHeader\n";

#[test]
fn log_prints_a_colored_log_without_escape_sequences() {
    let env = Env::new();
    respond(&env, &glab_get(GITLAB_TRACE), COLORED_LOG);
    let output = ci(&env, &["log", GITLAB_JOB]);
    assert!(output.status.success(), "{}", output.stderr_text());
    assert_eq!(output.stdout_text(), CLEAN_LOG);
    let output = ci(&env, &["log", GITLAB_JOB, "--tail", "3"]);
    assert_eq!(
        output.stdout_text(),
        "section_end:1:a\nsection_start:2:b\nHeader\n"
    );
    let env = Env::new();
    respond(&env, &gh_raw(GITHUB_LOG), COLORED_LOG);
    let output = ci(&env, &["log", GITHUB_JOB]);
    assert!(output.status.success(), "{}", output.stderr_text());
    assert_eq!(output.stdout_text(), CLEAN_LOG);
    let calls = env.forge_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].contains("--allow-escape-sequences"), "{calls:?}");
}

#[test]
fn log_reads_a_github_job_with_a_gh_that_rejects_the_escape_flag() {
    let env = Env::new();
    env.fail_call_with(
        &strs(&gh_raw(GITHUB_LOG)),
        "unknown flag: --allow-escape-sequences",
    );
    respond(&env, &gh_get(GITHUB_LOG), COLORED_LOG);
    let output = ci(&env, &["log", GITHUB_JOB]);
    assert!(output.status.success(), "{}", output.stderr_text());
    assert_eq!(output.stdout_text(), CLEAN_LOG);
    let calls = env.forge_calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls[0].contains("--allow-escape-sequences"), "{calls:?}");
    assert!(!calls[1].contains("--allow-escape-sequences"), "{calls:?}");
}

#[test]
fn a_refused_login_names_the_login_command_for_the_host() {
    let env = Env::new();
    env.fail_call_with(
        &strs(&glab_get(GITLAB_TRACE)),
        "glab: 401 Unauthorized (HTTP 401)",
    );
    let output = ci(&env, &["log", GITLAB_JOB]);
    assert!(
        output
            .stderr_text()
            .contains("glab auth login --hostname gitlab.example.test"),
        "{}",
        output.stderr_text()
    );
    env.fail_call_with(
        &strs(&gh_raw(GITHUB_LOG)),
        "gh: Requires authentication (HTTP 401)",
    );
    let output = ci(&env, &["log", GITHUB_JOB]);
    assert!(
        output
            .stderr_text()
            .contains("gh auth login --hostname github.com"),
        "{}",
        output.stderr_text()
    );
    env.fail_call_with(&strs(&gh_raw(GITHUB_LOG)), "gh: Server Error (HTTP 500)");
    let output = ci(&env, &["log", GITHUB_JOB]);
    assert!(
        !output.stderr_text().contains("auth login"),
        "{}",
        output.stderr_text()
    );
}

#[test]
fn a_missing_forge_tool_says_where_to_install_it() {
    let env = Env::new();
    let output = env
        .bin(&env.repo)
        .args(["ci", "log", GITHUB_JOB])
        .env("AGT_GH_BIN", env.path("no-such-gh"))
        .output()
        .unwrap();
    assert!(
        output
            .stderr_text()
            .contains("install gh from https://cli.github.com"),
        "{}",
        output.stderr_text()
    );
}

#[test]
fn log_of_an_unknown_job_exits_2_and_says_so() {
    let env = Env::new();
    env.fail_call_with(
        &strs(&glab_get(GITLAB_TRACE)),
        "glab: 404 Not Found (HTTP 404)",
    );
    let output = ci(&env, &["log", GITLAB_JOB]);
    assert_eq!(output.status.code(), Some(6));
    assert!(
        output
            .stderr_text()
            .contains("job 9 not found in gitlab.example.test/group/sub/project"),
        "{}",
        output.stderr_text()
    );
    env.fail_call_with(&strs(&gh_raw(GITHUB_LOG)), "gh: Not Found (HTTP 404)");
    let output = ci(&env, &["log", GITHUB_JOB]);
    assert_eq!(output.status.code(), Some(6));
    assert!(
        output
            .stderr_text()
            .contains("job 9 not found in github.com/owner/repo (or has no log)"),
        "{}",
        output.stderr_text()
    );
    assert!(output.stdout_text().is_empty());
}

#[test]
fn log_reads_a_forgejo_job_by_url_relative_link_run_index_and_id() {
    let env = in_repo("https://codeberg.org/o/r.git");
    forgejo::logins(&env);
    respond(
        &env,
        &tea_get("repos/o/r/actions/runs"),
        r#"{"total_count":1,"workflow_runs":[{"id":4621,"index_in_repo":4,"status":"failure"}]}"#,
    );
    respond(
        &env,
        &tea_get("repos/o/r/actions/runs/4621/jobs"),
        r#"[{"id":8070,"run_id":4621,"name":"lint","html_url":"https://codeberg.org/o/r/actions/runs/4/jobs/0/attempt/1","status":"success"},{"id":8071,"run_id":4621,"name":"check","html_url":"https://codeberg.org/o/r/actions/runs/4/jobs/1/attempt/1","status":"failure"}]"#,
    );
    respond(
        &env,
        &tea_get("repos/o/r/actions/jobs/8071/logs"),
        &lines(6),
    );

    for argv in [
        vec!["log", FORGEJO_JOB, "--tail", "2"],
        vec!["log", "/o/r/actions/runs/4/jobs/1", "--tail", "2"],
        vec!["log", "4/1", "--tail", "2"],
        vec!["log", "4", "1", "--tail", "2"],
        vec!["log", "8071", "--tail", "2"],
    ] {
        let output = ci(&env, &argv);
        assert!(
            output.status.success(),
            "{argv:?}: {}",
            output.stderr_text()
        );
        assert_eq!(output.stdout_text(), "line 5\nline 6\n", "{argv:?}");
    }

    // A Forgejo run URL without a job index is still rejected as a run, not a job.
    let output = ci(&env, &["log", "https://codeberg.org/o/r/actions/runs/4"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        output.stderr_text().contains("takes a job, not a run"),
        "{}",
        output.stderr_text()
    );
}

#[test]
fn log_takes_a_job_not_a_run_or_anything_else() {
    let env = Env::new();
    for bad in [GITHUB_RUN, "build", "-1"] {
        let output = ci(&env, &["log", bad]);
        assert_eq!(output.status.code(), Some(2), "{bad}");
    }
    let output = ci(&env, &["log", GITHUB_RUN]);
    assert!(
        output.stderr_text().contains("takes a job, not a run"),
        "{}",
        output.stderr_text()
    );
    assert!(env.forge_calls().is_empty());
}

/// Actions URLs that are no target. Nothing may be sent for them.
const BAD_ACTIONS_URLS: [&str; 8] = [
    "https://github.com/owner/repo/actions/runs/55/workflow",
    "https://github.com/owner/repo/actions/runs/55/job/9/extra",
    "https://github.com/owner/repo/actions/runs/55/attempts/x",
    "https://github.com/owner/repo/actions/runs/55/attempts/2/extra",
    "https://github.com/owner/repo/actions/runs/55/job/99999999999999999999",
    "https://github.com/owner/repo/actions/runs/0",
    "https://github.com/owner/repo/actions/runs/0/job/9",
    "https://github.com/owner/repo/actions/runs/55/job/0",
];

#[test]
fn log_and_retry_take_a_github_jobs_url_as_a_job() {
    let env = Env::new();
    respond(&env, &gh_raw(GITHUB_LOG), &lines(3));
    let output = ci(&env, &["log", GITHUB_JOBS_URL]);
    assert!(output.status.success(), "{}", output.stderr_text());
    assert_eq!(output.stdout_text(), lines(3));
    respond(
        &env,
        &github_post("repos/owner/repo/actions/jobs/9/rerun"),
        "{}",
    );
    let output = ci(&env, &["retry", GITHUB_JOBS_URL]);
    assert!(output.status.success(), "{}", output.stderr_text());
    let done: Value = serde_json::from_str(&output.stdout_text()).unwrap();
    assert_eq!(
        (done["retried"].as_str(), done["id"].as_u64()),
        (Some("job"), Some(9))
    );
}

#[test]
fn an_unknown_job_url_lists_the_accepted_shapes() {
    let env = Env::new();
    for command in ["log", "retry"] {
        let output = ci(&env, &[command, "https://github.com/owner/repo/runs/9"]);
        assert_eq!(output.status.code(), Some(2), "{command}");
        let message = output.stderr_text();
        for shape in [
            "https://github.com/OWNER/REPO/actions/runs/N/job/ID",
            "https://github.com/OWNER/REPO/actions/runs/N/jobs/ID",
            "https://HOST/GROUP/PROJECT/-/jobs/ID",
            "https://HOST/OWNER/REPO/actions/runs/N/jobs/INDEX (Forgejo)",
            "RUN/INDEX (Forgejo)",
        ] {
            assert!(message.contains(shape), "{command}: {message}");
        }
    }
    assert!(env.forge_calls().is_empty());
}

#[test]
fn retry_and_log_reject_an_actions_url_with_a_trailing_path_and_send_nothing() {
    let env = in_repo("https://github.com/owner/repo.git");
    for command in ["retry", "log"] {
        for url in BAD_ACTIONS_URLS {
            let output = ci(&env, &[command, url]);
            assert_eq!(output.status.code(), Some(2), "{command} {url}");
            assert!(
                output.stderr_text().contains("expected a GitLab job URL"),
                "{command} {url}: {}",
                output.stderr_text()
            );
            assert!(output.stdout_text().is_empty(), "{command} {url}");
        }
    }
    assert!(env.forge_calls().is_empty());
}

#[test]
fn retry_takes_an_actions_run_url_with_a_slash_attempt_query_or_fragment() {
    let env = Env::new();
    respond(
        &env,
        &github_post("repos/owner/repo/actions/runs/55/rerun-failed-jobs"),
        "{}",
    );
    respond(
        &env,
        &github_post("repos/owner/repo/actions/jobs/9/rerun"),
        "{}",
    );
    for tail in [
        "/",
        "/attempts/2",
        "?pr=1",
        "#summary",
        "/attempts/2?pr=1#x",
    ] {
        let url = format!("{GITHUB_RUN}{tail}");
        let output = ci(&env, &["retry", &url]);
        assert!(output.status.success(), "{url}: {}", output.stderr_text());
        let done: Value = serde_json::from_str(&output.stdout_text()).unwrap();
        assert_eq!(done["retried"], "failed_jobs", "{url}");
    }
    let url = format!("{GITHUB_JOB}/attempts/2");
    let output = ci(&env, &["retry", &url]);
    assert!(output.status.success(), "{url}: {}", output.stderr_text());
    assert_eq!(posts(&env).len(), 6);
}

#[test]
fn retry_starts_a_gitlab_job_again_and_names_the_new_one() {
    let env = Env::new();
    respond(
        &env,
        &gitlab_post("projects/group%2Fsub%2Fproject/jobs/9/retry"),
        r#"{"id": 10, "status": "pending", "web_url": "https://gitlab.example.test/group/sub/project/-/jobs/10"}"#,
    );
    let output = ci(&env, &["retry", GITLAB_JOB]);
    assert!(output.status.success(), "{}", output.stderr_text());
    let done: Value = serde_json::from_str(&output.stdout_text()).unwrap();
    assert_eq!(done["forge"], "gitlab");
    assert_eq!(done["host"], "gitlab.example.test");
    assert_eq!(done["repo"], "group/sub/project");
    assert_eq!(
        (done["retried"].as_str(), done["id"].as_u64()),
        (Some("job"), Some(9))
    );
    assert_eq!(done["new_job"]["id"], 10);
    assert_eq!(done["new_job"]["status"], "pending");
    assert_eq!(posts(&env).len(), 1);
}

#[test]
fn retry_reruns_a_github_job_and_the_failed_jobs_of_a_run() {
    let env = Env::new();
    respond(
        &env,
        &github_post("repos/owner/repo/actions/jobs/9/rerun"),
        "{}",
    );
    respond(
        &env,
        &github_post("repos/owner/repo/actions/runs/55/rerun-failed-jobs"),
        "{}",
    );
    let job: Value = serde_json::from_str(&ci(&env, &["retry", GITHUB_JOB]).stdout_text()).unwrap();
    assert_eq!(job["forge"], "github");
    assert_eq!(job["repo"], "owner/repo");
    assert_eq!(
        (job["retried"].as_str(), job["id"].as_u64()),
        (Some("job"), Some(9))
    );
    let run: Value = serde_json::from_str(&ci(&env, &["retry", GITHUB_RUN]).stdout_text()).unwrap();
    assert_eq!(
        (run["retried"].as_str(), run["run"].as_u64()),
        (Some("failed_jobs"), Some(55))
    );
    assert_eq!(posts(&env).len(), 2);
}

#[test]
fn retry_reads_a_bare_job_id_in_the_current_repositorys_tracker() {
    let env = in_repo("https://github.com/owner/repo.git");
    respond(
        &env,
        &github_post("repos/owner/repo/actions/jobs/9/rerun"),
        "{}",
    );
    let output = ci(&env, &["retry", "9"]);
    assert!(output.status.success(), "{}", output.stderr_text());
    let env = in_repo("https://gitlab.com/g/p.git");
    respond(
        &env,
        &gitlab_post("projects/g%2Fp/jobs/9/retry"),
        r#"{"id": 10, "status": "pending", "web_url": "u"}"#,
    );
    let output = ci(&env, &["retry", "9"]);
    assert!(output.status.success(), "{}", output.stderr_text());
    assert_eq!(posts(&env).len(), 1);
}

#[test]
fn retry_is_refused_offline_without_a_call() {
    let env = in_repo("https://github.com/owner/repo.git");
    for target in [GITHUB_JOB, GITHUB_RUN, GITLAB_JOB, FORGEJO_JOB] {
        let flag = env
            .bin(&env.repo)
            .arg("--offline")
            .args(["ci", "retry", target])
            .output()
            .unwrap();
        let var = env
            .bin(&env.repo)
            .env("AGT_OFFLINE", "1")
            .args(["ci", "retry", target])
            .output()
            .unwrap();
        for output in [flag, var] {
            assert_eq!(output.status.code(), Some(6), "{target}");
            assert!(
                output.stderr_text().contains("offline mode forbids agt ci"),
                "{target}"
            );
        }
    }
    assert!(env.forge_calls().is_empty());
}

#[test]
fn retry_is_refused_when_push_is_explicitly_off_and_nothing_is_sent() {
    for (origin, target) in [
        ("https://github.com/owner/repo.git", GITHUB_JOB),
        ("https://github.com/owner/repo.git", GITHUB_RUN),
        (
            "https://gitlab.com/g/p.git",
            "https://gitlab.com/g/p/-/jobs/9",
        ),
    ] {
        let env = in_repo(origin);
        env.write_config("[pull_requests]\npush = \"off\"\n");
        let output = ci(&env, &["retry", target]);
        assert_eq!(output.status.code(), Some(6), "{target}");
        assert!(
            output.stderr_text().contains("refused: push is off for"),
            "{}",
            output.stderr_text()
        );
        assert!(output.stdout_text().is_empty());
        assert!(env.forge_calls().is_empty(), "{target}");
    }
}

#[test]
fn retry_outside_a_repository_follows_the_global_push_setting() {
    let env = Env::new();
    let elsewhere = env.path("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    respond(
        &env,
        &github_post("repos/owner/repo/actions/jobs/9/rerun"),
        "{}",
    );
    let retry = |env: &Env| {
        env.bin(&elsewhere)
            .args(["ci", "retry", GITHUB_JOB])
            .output()
            .unwrap()
    };
    assert!(retry(&env).status.success());
    env.write_config("[pull_requests]\npush = \"off\"\n");
    let output = retry(&env);
    assert_eq!(output.status.code(), Some(6));
    assert!(
        output
            .stderr_text()
            .contains("refused: push is off for github.com/owner/repo")
    );
    assert_eq!(posts(&env).len(), 1);
}

#[test]
fn retry_of_an_unknown_job_exits_2() {
    let env = Env::new();
    env.fail_call_with(
        &strs(&github_post("repos/owner/repo/actions/jobs/9/rerun")),
        "gh: Not Found (HTTP 404)",
    );
    let output = ci(&env, &["retry", GITHUB_JOB]);
    assert_eq!(output.status.code(), Some(6));
    assert!(
        output
            .stderr_text()
            .contains("job 9 not found in github.com/owner/repo"),
        "{}",
        output.stderr_text()
    );
    assert!(
        !output.stderr_text().contains("no log"),
        "a retry reads no log: {}",
        output.stderr_text()
    );
    assert!(output.stdout_text().is_empty());
}

fn forgejo_runs(env: &Env) {
    respond(
        env,
        &tea_get("repos/o/r/actions/runs"),
        r#"{"total_count":1,"workflow_runs":[{"id":4621,"index_in_repo":4,"status":"failure"}]}"#,
    );
    respond(
        env,
        &tea_get("repos/o/r/actions/runs/4621/jobs"),
        r#"[{"id":8070,"run_id":4621,"name":"lint","status":"success"},{"id":8071,"run_id":4621,"name":"check","status":"failure"}]"#,
    );
}

#[test]
fn retry_reruns_a_forgejo_job_by_url_relative_link_run_index_and_id() {
    let env = in_repo("https://codeberg.org/o/r.git");
    forgejo::logins(&env);
    forgejo_runs(&env);
    respond(
        &env,
        &tea_bodyless("POST", "repos/o/r/actions/jobs/8071/rerun"),
        "",
    );
    for target in [FORGEJO_JOB, "/o/r/actions/runs/4/jobs/1", "4/1", "8071"] {
        let output = ci(&env, &["retry", target]);
        assert!(
            output.status.success(),
            "{target}: {}",
            output.stderr_text()
        );
        let json: Value = serde_json::from_str(&output.stdout_text()).unwrap();
        assert_eq!(json["forge"], "forgejo", "{target}");
        assert_eq!(json["retried"], "job", "{target}");
        assert_eq!(json["id"], 8071, "{target}");
    }
    assert_eq!(posts(&env).len(), 4);
}

#[test]
fn retry_reruns_a_forgejo_run_by_its_url_and_refuses_failed() {
    let env = in_repo("https://codeberg.org/o/r.git");
    forgejo::logins(&env);
    forgejo_runs(&env);
    respond(
        &env,
        &tea_bodyless("POST", "repos/o/r/actions/runs/4621/rerun"),
        "",
    );
    for flags in [vec![], vec!["--all"]] {
        let mut argv = vec!["retry", "https://codeberg.org/o/r/actions/runs/4"];
        argv.extend(flags);
        let output = ci(&env, &argv);
        assert!(output.status.success(), "{}", output.stderr_text());
        let json: Value = serde_json::from_str(&output.stdout_text()).unwrap();
        assert_eq!(json["retried"], "run");
        assert_eq!(json["run"], 4);
        assert_eq!(json["id"], 4621);
    }
    assert_eq!(posts(&env).len(), 2);
    let output = ci(
        &env,
        &[
            "retry",
            "https://codeberg.org/o/r/actions/runs/4",
            "--failed",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stderr_text().contains("Forgejo reruns a whole run"));
    assert_eq!(posts(&env).len(), 2);
}

#[test]
fn retry_finds_a_gitea_run_that_carries_run_number_only() {
    let env = in_repo("https://codeberg.org/o/r.git");
    forgejo::logins(&env);
    respond(
        &env,
        &tea_get("repos/o/r/actions/runs"),
        r#"{"total_count":1,"workflow_runs":[{"id":4621,"run_number":4,"status":"failure"}]}"#,
    );
    respond(
        &env,
        &tea_get("repos/o/r/actions/runs/4621/jobs"),
        r#"[{"id":8070,"run_id":4621,"name":"lint","status":"success"},{"id":8071,"run_id":4621,"name":"check","status":"failure"}]"#,
    );
    respond(
        &env,
        &tea_bodyless("POST", "repos/o/r/actions/jobs/8071/rerun"),
        "",
    );
    respond(
        &env,
        &tea_bodyless("POST", "repos/o/r/actions/runs/4621/rerun"),
        "",
    );
    let job = ci(&env, &["retry", "4/1"]);
    assert!(job.status.success(), "{}", job.stderr_text());
    let json: Value = serde_json::from_str(&job.stdout_text()).unwrap();
    assert_eq!(json["id"], 8071);
    let run = ci(&env, &["retry", "https://codeberg.org/o/r/actions/runs/4"]);
    assert!(run.status.success(), "{}", run.stderr_text());
    let json: Value = serde_json::from_str(&run.stdout_text()).unwrap();
    assert_eq!(json["id"], 4621);
    assert_eq!(posts(&env).len(), 2);
}

#[test]
fn retry_of_an_unknown_forgejo_run_exits_2_and_posts_nothing() {
    let env = in_repo("https://codeberg.org/o/r.git");
    forgejo::logins(&env);
    forgejo_runs(&env);
    let output = ci(&env, &["retry", "99/0"]);
    assert_eq!(output.status.code(), Some(6));
    assert!(
        output
            .stderr_text()
            .contains("run 99 job 0 not found in codeberg.org/o/r"),
        "{}",
        output.stderr_text()
    );
    assert!(posts(&env).is_empty());
}

#[test]
fn retry_of_a_forgejo_job_falls_back_to_the_gitea_nested_route_after_a_404() {
    let env = in_repo("https://codeberg.org/o/r.git");
    forgejo::logins(&env);
    forgejo_runs(&env);
    respond(
        &env,
        &tea_get("repos/o/r/actions/jobs/8071"),
        r#"{"id":8071,"run_id":4621}"#,
    );
    let forgejo_route = tea_bodyless("POST", "repos/o/r/actions/jobs/8071/rerun");
    respond(&env, &forgejo_route, "");
    env.respond_status(&strs(&forgejo_route), "404 Not Found");
    respond(
        &env,
        &tea_bodyless("POST", "repos/o/r/actions/runs/4621/jobs/8071/rerun"),
        "",
    );
    for target in ["4/1", "8071"] {
        let output = ci(&env, &["retry", target]);
        assert!(
            output.status.success(),
            "{target}: {}",
            output.stderr_text()
        );
        let json: Value = serde_json::from_str(&output.stdout_text()).unwrap();
        assert_eq!(json["id"], 8071, "{target}");
    }
    let sent = posts(&env);
    assert_eq!(sent.len(), 4, "{sent:?}");
    assert_eq!(
        sent.iter()
            .filter(|call| call.contains("runs/4621/jobs/8071/rerun"))
            .count(),
        2,
        "{sent:?}"
    );
}

#[test]
fn retry_names_a_missing_rerun_api_when_every_forgejo_route_answers_404() {
    let env = in_repo("https://codeberg.org/o/r.git");
    forgejo::logins(&env);
    forgejo_runs(&env);
    respond(
        &env,
        &tea_get("repos/o/r/actions/jobs/8071"),
        r#"{"id":8071,"run_id":4621}"#,
    );
    for path in [
        "repos/o/r/actions/jobs/8071/rerun",
        "repos/o/r/actions/runs/4621/jobs/8071/rerun",
        "repos/o/r/actions/runs/4621/rerun",
    ] {
        let call = tea_bodyless("POST", path);
        respond(&env, &call, "");
        env.respond_status(&strs(&call), "404 Not Found");
    }
    for target in ["4/1", "8071", "https://codeberg.org/o/r/actions/runs/4"] {
        let output = ci(&env, &["retry", target]);
        assert_eq!(output.status.code(), Some(6), "{target}");
        let stderr = output.stderr_text();
        assert!(
            stderr.contains("has no API to rerun")
                && stderr.contains("releases before the rerun API lack it"),
            "{target}: {stderr}"
        );
        assert!(!stderr.contains("not found"), "{target}: {stderr}");
    }
}

#[test]
fn retry_all_reruns_every_job_of_a_github_run_and_failed_names_the_default() {
    let env = Env::new();
    respond(
        &env,
        &github_post("repos/owner/repo/actions/runs/55/rerun"),
        "{}",
    );
    respond(
        &env,
        &github_post("repos/owner/repo/actions/runs/55/rerun-failed-jobs"),
        "{}",
    );
    for (flag, retried) in [("--all", "all_jobs"), ("--failed", "failed_jobs")] {
        let output = ci(&env, &["retry", GITHUB_RUN, flag]);
        assert!(output.status.success(), "{flag}: {}", output.stderr_text());
        let done: Value = serde_json::from_str(&output.stdout_text()).unwrap();
        assert_eq!(done["retried"], retried, "{flag}");
        let last = posts(&env).pop().unwrap();
        assert_eq!(
            last.contains("rerun-failed-jobs"),
            flag == "--failed",
            "{flag}: {last}"
        );
        assert!(last.contains("runs/55/rerun"), "{flag}: {last}");
    }
    assert_eq!(posts(&env).len(), 2);
}

#[test]
fn retry_retries_the_failed_jobs_of_a_gitlab_pipeline_and_refuses_all() {
    let env = Env::new();
    let pipeline = "https://gitlab.example.test/group/sub/project/-/pipelines/77";
    respond(
        &env,
        &gitlab_post("projects/group%2Fsub%2Fproject/pipelines/77/retry"),
        r#"{"id": 77}"#,
    );
    let output = ci(&env, &["retry", pipeline]);
    assert!(output.status.success(), "{}", output.stderr_text());
    let done: Value = serde_json::from_str(&output.stdout_text()).unwrap();
    assert_eq!(
        (done["retried"].as_str(), done["pipeline"].as_u64()),
        (Some("failed_jobs"), Some(77))
    );
    let refused = ci(&env, &["retry", pipeline, "--all"]);
    assert!(!refused.status.success());
    assert!(
        refused.stderr_text().contains("--all-jobs"),
        "{}",
        refused.stderr_text()
    );
    assert_eq!(posts(&env).len(), 1);
}

#[test]
fn retry_flags_are_refused_for_a_job_and_for_both_together() {
    let env = Env::new();
    for args in [
        vec!["retry", GITHUB_JOB, "--all"],
        vec!["retry", GITLAB_JOB, "--failed"],
        vec!["retry", GITHUB_RUN, "--all", "--failed"],
    ] {
        assert!(!ci(&env, &args).status.success(), "{args:?}");
    }
    let refused = ci(&env, &["retry", GITHUB_JOB, "--all"]);
    assert!(
        refused.stderr_text().contains("--all-jobs"),
        "{}",
        refused.stderr_text()
    );
    assert!(posts(&env).is_empty());
}

#[test]
fn log_and_retry_read_job_n_like_a_bare_number() {
    let env = in_repo("https://github.com/owner/repo.git");
    respond(&env, &gh_raw(GITHUB_LOG), &lines(3));
    let output = ci(&env, &["log", "job:9"]);
    assert!(output.status.success(), "{}", output.stderr_text());
    assert_eq!(output.stdout_text(), lines(3));
    respond(
        &env,
        &github_post("repos/owner/repo/actions/jobs/9/rerun"),
        "{}",
    );
    let output = ci(&env, &["retry", "job:9"]);
    assert!(output.status.success(), "{}", output.stderr_text());
    assert_eq!(posts(&env).len(), 1);
}

#[test]
fn retry_takes_pipeline_n_on_gitlab_like_the_pipeline_url() {
    let env = in_repo("https://gitlab.com/g/p.git");
    respond(
        &env,
        &gitlab_post("projects/g%2Fp/pipelines/77/retry"),
        r#"{"id": 77}"#,
    );
    let output = ci(&env, &["retry", "pipeline:77"]);
    assert!(output.status.success(), "{}", output.stderr_text());
    let done: Value = serde_json::from_str(&output.stdout_text()).unwrap();
    assert_eq!(
        (done["retried"].as_str(), done["pipeline"].as_u64()),
        (Some("failed_jobs"), Some(77))
    );
    let github = in_repo("https://github.com/owner/repo.git");
    assert_eq!(
        ci(&github, &["retry", "pipeline:77"]).status.code(),
        Some(2)
    );
    assert!(posts(&github).is_empty());
}

#[test]
fn retry_dry_run_prints_the_request_and_sends_nothing() {
    let env = Env::new();
    let output = ci(&env, &["retry", GITHUB_RUN, "--all-jobs", "--dry-run"]);
    assert!(output.status.success(), "{}", output.stderr_text());
    let out: Value = serde_json::from_str(&output.stdout_text()).unwrap();
    assert_eq!(out["dry_run"], true, "{out}");
    let call = out["writes"][0]["call"].to_string();
    assert!(call.contains("actions/runs/55/rerun"), "{call}");
    assert!(posts(&env).is_empty(), "{:?}", posts(&env));
}

#[test]
fn retry_dry_run_sends_nothing_on_gitlab() {
    let env = Env::new();
    let output = ci(&env, &["retry", GITLAB_JOB, "--dry-run"]);
    assert!(output.status.success(), "{}", output.stderr_text());
    let out: Value = serde_json::from_str(&output.stdout_text()).unwrap();
    assert_eq!(out["dry_run"], true, "{out}");
    let call = out["writes"][0]["call"].to_string();
    assert!(call.contains("jobs/9/retry"), "{call}");
    assert!(posts(&env).is_empty(), "{:?}", posts(&env));
}

#[test]
fn retry_dry_run_sends_nothing_on_forgejo() {
    let env = in_repo("https://codeberg.org/o/r.git");
    forgejo::logins(&env);
    forgejo_runs(&env);
    let output = ci(&env, &["retry", FORGEJO_JOB, "--dry-run"]);
    assert!(output.status.success(), "{}", output.stderr_text());
    let out: Value = serde_json::from_str(&output.stdout_text()).unwrap();
    assert_eq!(out["dry_run"], true, "{out}");
    let call = out["writes"][0]["call"].to_string();
    assert!(call.contains("actions/jobs/8071/rerun"), "{call}");
    assert!(posts(&env).is_empty(), "{:?}", posts(&env));
}
