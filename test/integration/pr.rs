//! `agt pr`: a fake gh/glab answers the exact calls the command makes, and the JSON on stdout,
//! the request bodies it sent and the paused auto-merge record are checked.

use std::io::Write;
use std::process::{Output, Stdio};

use serde_json::{Value, json};

use crate::status::status;
use crate::support::forge::argv::{tea_bodyless, tea_get, tea_get_as, tea_write};
use crate::support::forge::forgejo;
use crate::support::forge::github::{check_run, empty_pr, login, pull_checks};
use crate::support::forge::pull::{github_pull, overlay};
use crate::support::{Env, OutputText, strs};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

fn setup(origin: &str) -> Env {
    let env = Env::new();
    env.git(&["remote", "add", "origin", origin]);
    env.write("a.txt", "a\n");
    env.commit_all("first");
    env.git(&["switch", "-q", "-c", "feat"]);
    env
}

fn github() -> Env {
    setup("https://github.com/o/r.git")
}

fn gitlab() -> Env {
    setup("https://gitlab.com/g/p.git")
}

fn pr(env: &Env, args: &[&str]) -> Output {
    env.bin(&env.repo).arg("pr").args(args).output().unwrap()
}

fn pr_stdin(env: &Env, args: &[&str], stdin: &str) -> Value {
    let mut child = env
        .bin(&env.repo)
        .arg("pr")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "agt pr {args:?}: {}",
        output.stderr_text()
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn ok(env: &Env, args: &[&str]) -> Value {
    let output = pr(env, args);
    assert!(
        output.status.success(),
        "agt pr {args:?}: {}",
        output.stderr_text()
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[track_caller]
fn err(env: &Env, args: &[&str]) -> String {
    failed_with(env, 6, args)
}

/// The error of a command line agt rejects: exit 2.
#[track_caller]
fn usage_err(env: &Env, args: &[&str]) -> String {
    failed_with(env, 2, args)
}

#[track_caller]
fn failed_with(env: &Env, code: i32, args: &[&str]) -> String {
    let output = pr(env, args);
    assert_eq!(
        output.status.code(),
        Some(code),
        "agt pr {args:?} should exit {code}"
    );
    crate::support::error_message(&output.stderr_text())
}

fn node(number: u64, extra: &Value) -> String {
    let node = overlay(
        json!({
        "id": "PR_node", "number": number, "url": format!("https://github.com/o/r/pull/{number}"),
        "title": "Add a", "state": "OPEN", "isDraft": false, "headRefName": "feat",
        "headRefOid": SHA, "baseRefName": "main", "author": {"login": "me"},
        "labels": {"nodes": [{"name": "bug"}]}, "autoMergeRequest": null,
        "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN", "mergeQueueEntry": null,
        }),
        extra,
    );
    node.to_string()
}

/// Answers the lookup of the head branch of PR `number` of `o/r`.
fn gh_head(env: &Env, number: u64, branch: &str, mut fields: Value) {
    fields["headRefName"] = json!(branch);
    let pull = github_pull(number, fields);
    env.respond(
        &[
            "api",
            "graphql",
            "-f",
            "owner=o",
            "-f",
            "name=r",
            "-F",
            &format!("number={number}"),
            "-f",
            "query=OnePull",
        ],
        &json!({"data": {"repository": {"pullRequest": pull}}}).to_string(),
    );
}

fn gh_view(env: &Env, number: u64, extra: &Value) {
    gh_view_of(env, ("o", "r"), number, extra);
}

fn gh_view_of(env: &Env, (owner, name): (&str, &str), number: u64, extra: &Value) {
    let reply = format!(
        r#"{{"data":{{"repository":{{"pullRequest":{}}}}}}}"#,
        node(number, extra)
    );
    env.respond(
        &[
            "api",
            "graphql",
            "-f",
            "query=PrView",
            "-f",
            &format!("owner={owner}"),
            "-f",
            &format!("name={name}"),
            "-F",
            &format!("number={number}"),
        ],
        &reply,
    );
}

fn gh_list(env: &Env, branch: &str, nodes: &[String]) {
    let reply = format!(
        r#"{{"data":{{"viewer":{{"login":"me"}},"repository":{{"pullRequests":{{"nodes":[{}]}}}}}}}}"#,
        nodes.join(",")
    );
    env.respond(
        &[
            "api",
            "graphql",
            "-f",
            "query=PrList",
            "-f",
            "owner=o",
            "-f",
            "name=r",
            "-f",
            &format!("branch={branch}"),
        ],
        &reply,
    );
}

fn inputs(env: &Env) -> Vec<(String, Value)> {
    env.forge_inputs()
        .into_iter()
        .map(|(args, input)| (args, serde_json::from_str(&input).unwrap_or(Value::Null)))
        .collect()
}

#[test]
fn view_reads_the_pr_of_the_current_branch() {
    let env = github();
    gh_list(&env, "feat", &[node(7, &json!({}))]);
    gh_view(
        &env,
        7,
        &json!({"autoMergeRequest": {"mergeMethod": "SQUASH"}, "mergeable": "CONFLICTING"}),
    );
    let view = ok(&env, &["view"]);
    assert_eq!(view["number"], 7);
    assert_eq!(view["state"], "open");
    assert_eq!(view["head_sha"], SHA);
    assert_eq!(view["author"], "me");
    assert_eq!(view["auto_merge"], "on");
    assert_eq!(view["auto_merge_method"], "squash");
    assert_eq!(view["queue"], Value::Null);
    assert_eq!(view["conflicts"], true);
    assert_eq!(view["labels"], json!(["bug"]));
}

#[test]
fn status_shows_the_pr_of_the_branch() {
    let env = github();
    gh_list(&env, "feat", &[node(7, &json!({}))]);
    gh_view(&env, 7, &json!({}));
    let shown = status(&env, &[]);
    assert_eq!(shown["pr"]["number"], 7);
    assert_eq!(shown["pr"]["head_sha"], SHA);
    assert!(shown["ci"].is_null() || shown["ci"]["status"].is_string());
}

#[test]
fn status_shows_the_failed_pipeline_of_a_gitlab_mr() {
    let env = gitlab();
    let mr = gl_mr(&json!({
        "merge_when_pipeline_succeeds": false,
        "head_pipeline": {"id": 99, "status": "failed", "sha": SHA, "web_url": "https://gitlab.com/g/p/-/pipelines/99"},
    }));
    gl_list(&env, &mr);
    env.respond(
        &["api", "-X", "GET", "projects/g%2Fp/merge_requests/3"],
        &mr,
    );
    env.respond(
        &[
            "api",
            "-X",
            "GET",
            "--paginate",
            "projects/g%2Fp/pipelines/99/jobs?per_page=100",
        ],
        r#"[{"name": "test", "status": "failed"}]"#,
    );
    let shown = status(&env, &[]);
    assert_eq!(shown["pr"]["number"], 3);
    assert_eq!(shown["ci"]["reason"], "check_failed");
}

/// Branch `feat` with PR 9, which is from a fork and in `state`, ready to sync into the store.
/// The host also lists PR 7, open, for a branch with that name.
fn with_fork_pr(state: &str) -> Env {
    let env = github();
    let head = env.git(&["rev-parse", "HEAD"]);
    login(&env);
    empty_pr(&env, "o/r", "9", state, "null", head.trim(), head.trim());
    gh_view(&env, 9, &json!({"state": state, "isCrossRepository": true}));
    gh_list(&env, "feat", &[node(7, &json!({}))]);
    gh_view(&env, 7, &json!({}));
    env
}

/// The PR that `agt status` shows when its first sync stores the PR of [`with_fork_pr`].
fn pr_shown(state: &str, args: &[&str]) -> Value {
    let shown = status(&with_fork_pr(state), args);
    assert_eq!(shown["review"]["number"], 9, "{shown}");
    shown["pr"]["number"].clone()
}

#[test]
fn status_shows_the_stored_pr_and_not_another_of_its_branch() {
    assert_eq!(pr_shown("OPEN", &["9", "--sync"]), 9);
    assert_eq!(pr_shown("OPEN", &["--sync", "--pr", "9"]), 9);
    assert_eq!(pr_shown("MERGED", &["9", "--sync"]), 9);
}

#[test]
fn status_shows_the_pr_of_a_target_key() {
    let env = with_fork_pr("MERGED");
    let synced = status(&env, &["9", "--sync"]);
    let key = synced["target"].as_str().unwrap();
    assert_eq!(status(&env, &["--target", key])["pr"]["number"], 9);
}

#[test]
fn status_shows_a_pr_that_the_store_does_not_have() {
    let env = github();
    env.review("full");
    let merged = json!({"state": "MERGED", "mergedAt": "2026-10-21T08:00:00Z"});
    gh_head(&env, 9, "feat", merged);
    gh_view(&env, 9, &json!({"state": "MERGED"}));
    gh_list(&env, "feat", &[node(7, &json!({}))]);
    gh_view(&env, 7, &json!({}));
    assert_eq!(status(&env, &["9"])["pr"]["number"], 9);
}

const UPSTREAM_PR: &str = "https://github.com/up/app/pull/9";

/// The branch `feat` of `o/r`, whose stored PR is `up/app#9` in `state`.
fn with_upstream_pr(state: &str) -> Env {
    let env = setup("https://github.com/up/app.git");
    let head = env.git(&["rev-parse", "HEAD"]);
    let head = head.trim();
    login(&env);
    empty_pr(&env, "up/app", "9", state, "null", head, head);
    status(&env, &["--sync", "--pr", "9"]);
    env.git(&["remote", "set-url", "origin", "https://github.com/o/r.git"]);
    let stored = json!({"url": UPSTREAM_PR, "state": state});
    gh_view_of(&env, ("up", "app"), 9, &stored);
    env
}

#[test]
fn status_shows_the_stored_pr_and_not_the_same_number_of_origin() {
    let env = with_upstream_pr("OPEN");
    gh_view(&env, 9, &json!({}));
    assert_eq!(status(&env, &["9"])["pr"]["url"], UPSTREAM_PR);
}

#[test]
fn status_shows_the_pr_of_a_url_and_not_its_number_in_another_repository() {
    let env = with_upstream_pr("OPEN");
    let url = "https://github.com/o/r/pull/9";
    gh_head(&env, 9, "feat", json!({}));
    gh_view(&env, 9, &json!({"url": url}));
    assert_eq!(status(&env, &[url])["pr"]["url"], url);
}

#[test]
fn status_keeps_the_stored_pr_over_a_closed_one_of_another_repository() {
    let env = with_upstream_pr("MERGED");
    let closed = json!({"state": "CLOSED"});
    gh_list(&env, "feat", &[node(12, &closed)]);
    gh_view(&env, 12, &closed);
    assert_eq!(status(&env, &[])["pr"]["url"], UPSTREAM_PR);
}

#[test]
fn status_of_a_branch_named_like_a_number_shows_the_pr_of_that_branch() {
    let env = github();
    env.git(&["switch", "-q", "-c", "2024"]);
    env.review("full");
    // PR 2024 is a fork's, so the number names the branch.
    gh_head(&env, 2024, "theirs", json!({"isCrossRepository": true}));
    gh_view(&env, 2024, &json!({"headRefName": "theirs"}));
    gh_list(&env, "2024", &[node(7, &json!({"headRefName": "2024"}))]);
    gh_view(&env, 7, &json!({"headRefName": "2024"}));
    assert_eq!(status(&env, &["2024"])["pr"]["number"], 7);
}

#[test]
fn status_shows_a_stored_pr_whose_url_has_other_capitals() {
    let env = setup("https://github.com/O/R.git");
    let head = env.git(&["rev-parse", "HEAD"]);
    login(&env);
    empty_pr(&env, "O/R", "9", "OPEN", "null", head.trim(), head.trim());
    status(&env, &["--sync", "--pr", "9"]);
    env.git(&["remote", "set-url", "origin", "https://github.com/o/r.git"]);
    gh_view(&env, 9, &json!({}));
    assert_eq!(status(&env, &[])["pr"]["number"], 9);
}

#[test]
fn status_text_shows_the_stored_pr_of_the_branch() {
    let env = with_fork_pr("OPEN");
    status(&env, &["--sync", "--pr", "9"]);
    let output = env
        .bin(&env.repo)
        .args(["status", "--format", "text"])
        .output()
        .unwrap();
    let shown = output.stdout_text();
    assert!(shown.contains("pr: #9 open\n"), "{shown}");
}

#[test]
fn status_of_a_branch_shows_its_open_pr_after_the_stored_one_merged() {
    assert_eq!(pr_shown("MERGED", &["--sync", "--pr", "9"]), 7);
}

#[test]
fn status_of_a_branch_shows_its_newer_pr_after_the_stored_one_closed() {
    let env = with_fork_pr("CLOSED");
    let merged = json!({"state": "MERGED"});
    gh_list(&env, "feat", &[node(12, &merged)]);
    gh_view(&env, 12, &merged);
    assert_eq!(status(&env, &["--sync", "--pr", "9"])["pr"]["number"], 12);
}

#[test]
fn status_of_a_branch_keeps_the_stored_pr_when_no_other_is_open() {
    let env = with_fork_pr("MERGED");
    let closed = json!({"state": "CLOSED"});
    gh_list(&env, "feat", &[node(7, &closed)]);
    gh_view(&env, 7, &closed);
    assert_eq!(status(&env, &["--sync", "--pr", "9"])["pr"]["number"], 9);
}

#[test]
fn status_shows_the_checks_of_the_pr_it_reports() {
    // PR 9 is the stored one. Once it is merged, the report is about PR 7.
    for (stored, shown, reason) in [
        ("OPEN", 9, "check_failed"),
        ("MERGED", 7, "required_checks_passed"),
    ] {
        let env = with_fork_pr(stored);
        for (number, conclusion) in [(9, "FAILURE"), (7, "SUCCESS")] {
            let pull = serde_json::from_str(&node(number, &json!({}))).unwrap();
            let check = check_run("test", "COMPLETED", Some(conclusion), true);
            pull_checks(&env, pull, &[check]);
        }
        let report = status(&env, &["--sync", "--pr", "9"]);
        assert_eq!(report["pr"]["number"], shown, "{report}");
        assert_eq!(report["ci"]["reason"], reason, "{report}");
    }
}

#[test]
fn an_origin_only_the_login_identifies_wins_over_a_known_host_remote() {
    let env = setup("https://ghe.example.org/o/r.git");
    env.git(&[
        "remote",
        "add",
        "upstream",
        "https://github.com/org/other.git",
    ]);
    env.respond(&["auth", "status", "--hostname", "ghe.example.org"], "");
    gh_list(&env, "feat", &[node(7, &json!({}))]);
    gh_view(&env, 7, &json!({}));
    assert_eq!(ok(&env, &["view"])["number"], 7);
}

#[test]
fn a_url_with_a_port_names_the_repository_of_a_remote_without_one() {
    let env = setup("git@gitlab.example.org:g/p.git");
    env.write_config(
        "[[tracker]]\nforge = \"gitlab\"\nhost = \"gitlab.example.org\"\nrepo = \"g/p\"\n",
    );
    env.respond(
        &["api", "-X", "GET", "projects/g%2Fp/merge_requests/3"],
        &gl_mr(&json!({"merge_when_pipeline_succeeds": false})),
    );
    let url = "https://gitlab.example.org:8443/g/p/-/merge_requests/3";
    assert_eq!(ok(&env, &["view", url])["number"], 3);
}

#[test]
fn a_url_with_a_port_follows_the_tracker_that_names_the_port() {
    let env = setup("git@gitlab.example.org:g/p.git");
    let tracker = |host: &str, push: &str| {
        format!(
            "[[tracker]]\nforge = \"gitlab\"\nhost = \"{host}\"\nrepo = \"g/p\"\npush = \"{push}\"\n"
        )
    };
    env.write_config(
        &[
            tracker("gitlab.example.org", "manual"),
            tracker("gitlab.example.org:8443", "off"),
        ]
        .concat(),
    );
    let url = "https://gitlab.example.org:8443/g/p/-/merge_requests/3";
    let message = err(&env, &["close", url]);
    assert!(
        message.contains("push is off for gitlab.example.org:8443/g/p"),
        "{message}"
    );
}

#[test]
fn a_login_only_origin_turned_off_in_config_is_not_used() {
    let env = setup("https://ghe.example.org/o/r.git");
    env.git(&[
        "remote",
        "add",
        "upstream",
        "https://github.com/org/other.git",
    ]);
    env.respond(&["auth", "status", "--hostname", "ghe.example.org"], "");
    env.write_config(
        "[[tracker]]\nforge = \"github\"\nhost = \"ghe.example.org\"\nrepo = \"o/r\"\npull_requests = false\n",
    );
    let _ = pr(&env, &["view", "7"]);
    let calls = env.forge_calls();
    assert!(
        calls
            .iter()
            .any(|call| call.contains("owner=org -f name=other")),
        "{calls:?}"
    );
    assert!(
        !calls.iter().any(|call| call.contains("owner=o -f name=r")),
        "{calls:?}"
    );
}

#[test]
fn view_without_a_pr_names_the_branch() {
    let env = github();
    gh_list(&env, "feat", &[]);
    assert!(err(&env, &["view"]).contains("no PR/MR for branch feat in o/r"));
}

#[test]
fn an_unknown_forge_is_reported() {
    let env = setup("https://git.example.com/o/r.git");
    assert!(err(&env, &["view", "1"]).contains("not a GitHub or GitLab host"));
}

#[test]
fn list_mine_searches_by_author_on_the_server() {
    let env = github();
    // The remote names an old slug; search only finds the renamed repository.
    env.respond(
        &[
            "api",
            "graphql",
            "-f",
            "query=PrRepo",
            "-f",
            "owner=o",
            "-f",
            "name=r",
        ],
        r#"{"data":{"repository":{"nameWithOwner":"o/renamed"}}}"#,
    );
    env.respond(
        &[
            "api",
            "graphql",
            "-f",
            "query=PrSearch",
            "-f",
            "q=is:pr repo:o/renamed author:@me sort:created-desc is:open head:feat",
        ],
        &format!(
            r#"{{"data":{{"search":{{"nodes":[{}, {}, {{}}]}}}}}}"#,
            node(2, &json!({})),
            // `head:feat` also matches branches that start with `feat`.
            node(3, &json!({"headRefName": "feat-2"}))
        ),
    );
    let rows = ok(&env, &["list", "--mine", "--branch", "feat"])["prs"].clone();
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["number"], 2);
}

#[test]
fn a_fork_pr_with_the_same_head_name_is_not_the_branchs_pr() {
    let env = github();
    gh_list(
        &env,
        "feat",
        &[
            node(1, &json!({"isCrossRepository": true})),
            node(2, &json!({"isCrossRepository": false})),
        ],
    );
    gh_view(&env, 2, &json!({}));
    assert_eq!(ok(&env, &["view"])["number"], 2);

    let env = github();
    gh_list(
        &env,
        "feat",
        &[node(1, &json!({"isCrossRepository": true}))],
    );
    env.respond(
        &["api", "--method", "POST", "repos/o/r/pulls", "--input", "-"],
        r#"{"number": 9}"#,
    );
    gh_view(&env, 9, &json!({}));
    assert_eq!(ok(&env, &["create", "--title", "T"])["number"], 9);

    let env = gitlab();
    gl_list(
        &env,
        &gl_mr(
            &json!({"source_project_id": 8, "target_project_id": 5, "merge_when_pipeline_succeeds": false}),
        ),
    );
    let message = err(&env, &["view"]);
    assert!(message.contains("no PR/MR for branch feat"), "{message}");
}

#[test]
fn create_without_a_default_branch_asks_for_base() {
    let env = github();
    env.git(&["branch", "-m", "main", "trunk"]);
    env.git(&["switch", "-q", "-c", "work"]);
    env.git(&["branch", "-D", "feat"]);
    gh_list(&env, "work", &[]);
    let message = usage_err(&env, &["create", "--title", "T"]);
    assert!(
        message.contains("--base") && !message.contains("--default-branch"),
        "{message}"
    );
}

#[test]
fn create_refuses_when_the_branch_has_a_pr() {
    let env = github();
    env.respond(
        &["api", "graphql", "-f", "query=PrList", "-f", "owner=o", "-f", "name=r", "-f", "branch=feat"],
        &format!(
            r#"{{"data":{{"viewer":{{"login":"me"}},"repository":{{"pullRequests":{{"nodes":[{}]}}}}}}}}"#,
            node(7, &json!({}))
        ),
    );
    let output = pr(&env, &["create", "--title", "t"]);
    assert_eq!(output.status.code(), Some(6));
    let shown: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(shown["number"], 7);
    assert!(output.stderr_text().contains("already has 7"));
}

#[test]
fn create_posts_the_branch_against_the_default_base() {
    let env = github();
    gh_list(&env, "feat", &[]);
    env.respond(
        &["api", "--method", "POST", "repos/o/r/pulls", "--input", "-"],
        r#"{"number": 9}"#,
    );
    gh_view(&env, 9, &json!({"isDraft": true}));
    let created = ok(&env, &["create", "--title", "T", "--body", "B", "--draft"]);
    assert_eq!(created["number"], 9);
    let sent = &inputs(&env)[0].1;
    assert_eq!(
        *sent,
        json!({"title": "T", "body": "B", "head": "feat", "base": "main", "draft": true})
    );
}

#[test]
fn create_body_dash_reads_stdin() {
    let env = github();
    gh_list(&env, "feat", &[]);
    env.respond(
        &["api", "--method", "POST", "repos/o/r/pulls", "--input", "-"],
        r#"{"number": 9}"#,
    );
    gh_view(&env, 9, &json!({}));
    pr_stdin(
        &env,
        &["create", "--title", "T", "--body", "-"],
        "from stdin\n",
    );
    assert_eq!(inputs(&env)[0].1["body"], "from stdin\n");
}

#[test]
fn update_body_dash_reads_stdin() {
    let env = github();
    gh_view(&env, 7, &json!({}));
    env.respond(
        &[
            "api",
            "--method",
            "PATCH",
            "repos/o/r/issues/7",
            "--input",
            "-",
        ],
        "{}",
    );
    pr_stdin(&env, &["update", "7", "--body", "-"], "from stdin\n");
    assert_eq!(inputs(&env)[0].1, json!({"body": "from stdin\n"}));
}

#[test]
fn update_replaces_the_label_set() {
    let env = github();
    gh_view(&env, 7, &json!({}));
    env.respond(
        &[
            "api",
            "--method",
            "PATCH",
            "repos/o/r/issues/7",
            "--input",
            "-",
        ],
        "{}",
    );
    ok(
        &env,
        &[
            "update",
            "7",
            "--title",
            "New",
            "--add-label",
            "ship",
            "--remove-label",
            "bug",
        ],
    );
    assert_eq!(
        inputs(&env)[0].1,
        json!({"title": "New", "labels": ["ship"]})
    );
    assert!(usage_err(&env, &["update", "7"]).contains("nothing to update"));
}

#[test]
fn update_changes_the_base_before_the_other_fields() {
    let env = github();
    gh_view(&env, 7, &json!({"baseRefName": "dev"}));
    for route in ["repos/o/r/pulls/7", "repos/o/r/issues/7"] {
        env.respond(&["api", "--method", "PATCH", route, "--input", "-"], "{}");
    }
    let shown = ok(&env, &["update", "7", "--base", "dev", "--title", "New"]);
    assert_eq!(shown["base_branch"], "dev");
    let sent = inputs(&env);
    assert!(sent[0].0.contains("pulls/7"), "{}", sent[0].0);
    assert_eq!(sent[0].1, json!({"base": "dev"}));
    assert!(sent[1].0.contains("issues/7"), "{}", sent[1].0);
    assert_eq!(sent[1].1, json!({"title": "New"}));
}

#[test]
fn merge_refuses_a_head_that_is_not_the_sha() {
    let env = github();
    gh_view(&env, 7, &json!({}));
    let stale = "fedcba9876543210";
    assert!(err(&env, &["merge", "7", "--sha", stale]).contains("not fedcba98"));
    assert!(env.forge_inputs().is_empty());
}

#[test]
fn merge_sends_the_head_guard() {
    let env = github();
    gh_view(&env, 7, &json!({}));
    env.respond(
        &[
            "api",
            "--method",
            "PUT",
            "repos/o/r/pulls/7/merge",
            "--input",
            "-",
        ],
        "{}",
    );
    ok(&env, &["merge", "7", "--sha", SHA, "--method", "squash"]);
    assert_eq!(
        inputs(&env)[0].1,
        json!({"sha": SHA, "merge_method": "squash"})
    );
}

/// A GitHub merge of PR 7: it is open for the guard, then `after` is what the forge reports.
fn merge_pr_seven(env: &Env, after: &Value) -> Value {
    gh_view(env, 7, &json!({}));
    let view = [
        "api",
        "graphql",
        "-f",
        "query=PrView",
        "-f",
        "owner=o",
        "-f",
        "name=r",
        "-F",
        "number=7",
    ];
    env.respond_nth(
        &view,
        2,
        &format!(
            r#"{{"data":{{"repository":{{"pullRequest":{}}}}}}}"#,
            node(7, after)
        ),
    );
    env.respond(
        &[
            "api",
            "--method",
            "PUT",
            "repos/o/r/pulls/7/merge",
            "--input",
            "-",
        ],
        "{}",
    );
    ok(env, &["merge", "7", "--sha", SHA, "--method", "squash"])
}

fn issue_state(env: &Env, key: &str) -> String {
    env.issue(&["show", key])["state"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn merge_closes_the_local_issues_the_pr_names() {
    let env = github();
    let named = env.issue(&["create", "--title", "Named"])["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let other = env.issue(&["create", "--title", "Other"])["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let merged = merge_pr_seven(
        &env,
        &json!({"state": "MERGED", "body": format!("Done.\n\nFixes {named}\nSee {other}")}),
    );
    assert_eq!(merged["state"], "merged");
    assert_eq!(merged["closed_issues"], json!([named]));
    assert_eq!(issue_state(&env, &named), "closed");
    assert_eq!(issue_state(&env, &other), "open");
}

#[test]
fn merge_closes_a_local_issue_named_in_the_title() {
    let env = github();
    let key = env.issue(&["create", "--title", "Named"])["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let merged = merge_pr_seven(
        &env,
        &json!({"state": "MERGED", "title": format!("Resolves {key}")}),
    );
    assert_eq!(merged["closed_issues"], json!([key]));
}

#[test]
fn merge_leaves_issues_open_while_the_pr_is_not_merged() {
    let env = github();
    let key = env.issue(&["create", "--title", "Named"])["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let result = merge_pr_seven(&env, &json!({"body": format!("Fixes {key}")}));
    assert!(result.get("closed_issues").is_none());
    assert_eq!(issue_state(&env, &key), "open");
}

#[test]
fn merge_still_succeeds_when_a_named_issue_is_missing() {
    let env = github();
    gh_view(&env, 7, &json!({}));
    env.respond_nth(
        &PR_VIEW,
        2,
        &view_reply(&json!({"state": "MERGED", "body": "Fixes local-nosuch"})),
    );
    env.respond(
        &[
            "api",
            "--method",
            "PUT",
            "repos/o/r/pulls/7/merge",
            "--input",
            "-",
        ],
        "{}",
    );
    let output = pr(&env, &["merge", "7", "--sha", SHA, "--method", "squash"]);
    assert!(output.status.success());
    let stderr = output.stderr_text();
    assert!(stderr.contains("could not close local-nosuch"), "{stderr}");
    let shown: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(shown.get("closed_issues").is_none());
}

#[test]
fn auto_merge_of_a_pr_that_can_merge_now_merges_it() {
    let env = github();
    gh_view(&env, 7, &json!({}));
    env.respond(
        &[
            "api",
            "--method",
            "PUT",
            "repos/o/r/pulls/7/merge",
            "--input",
            "-",
        ],
        "{}",
    );
    ok(
        &env,
        &["merge", "7", "--sha", SHA, "--method", "squash", "--auto"],
    );
    assert_eq!(
        inputs(&env)[0].1,
        json!({"sha": SHA, "merge_method": "squash"})
    );
}

const PR_VIEW: [&str; 10] = [
    "api",
    "graphql",
    "-f",
    "query=PrView",
    "-f",
    "owner=o",
    "-f",
    "name=r",
    "-F",
    "number=7",
];

fn view_reply(extra: &Value) -> String {
    format!(
        r#"{{"data":{{"repository":{{"pullRequest":{}}}}}}}"#,
        node(7, extra)
    )
}

fn respond_pr_auto_squash(env: &Env) {
    env.respond(
        &[
            "api",
            "graphql",
            "-f",
            "query=PrAuto",
            "-f",
            "id=PR_node",
            "-f",
            "method=SQUASH",
            "-f",
            &format!("sha={SHA}"),
        ],
        "{}",
    );
}

/// Runs `agt pr merge 7 --auto` under a fixed clock, so waits finish at once.
fn merge_auto_now(env: &Env) -> Output {
    env.bin(&env.repo)
        .env("AGT_NOW", "1700000000")
        .args([
            "pr", "merge", "7", "--sha", SHA, "--method", "squash", "--auto",
        ])
        .output()
        .unwrap()
}

fn view_calls(env: &Env) -> usize {
    env.forge_calls()
        .iter()
        .filter(|args| args.contains("PrView"))
        .count()
}

#[test]
fn auto_merge_rereads_a_pr_whose_merge_state_is_unknown_and_merges_it() {
    let env = github();
    let unknown = json!({"mergeable": "UNKNOWN", "mergeStateStatus": "UNKNOWN"});
    env.respond(&PR_VIEW, &view_reply(&unknown));
    env.respond_nth(&PR_VIEW, 3, &view_reply(&json!({})));
    env.respond(
        &[
            "api",
            "--method",
            "PUT",
            "repos/o/r/pulls/7/merge",
            "--input",
            "-",
        ],
        "{}",
    );
    let output = merge_auto_now(&env);
    assert!(output.status.success(), "{}", output.stderr_text());
    let calls = env.forge_calls();
    assert!(
        calls.iter().all(|args| !args.contains("PrAuto")),
        "{calls:?}"
    );
    assert_eq!(
        inputs(&env)[0].1,
        json!({"sha": SHA, "merge_method": "squash"})
    );
    // The command's own read, two reads for the state, the read after the merge.
    assert_eq!(view_calls(&env), 4, "{calls:?}");
}

#[test]
fn auto_merge_of_a_pr_whose_merge_state_stays_unknown_enables_auto_merge_and_says_so() {
    let env = github();
    let unknown = json!({"mergeable": "UNKNOWN", "mergeStateStatus": "UNKNOWN"});
    env.respond(&PR_VIEW, &view_reply(&unknown));
    let auto = [
        "api",
        "graphql",
        "-f",
        "query=PrAuto",
        "-f",
        "id=PR_node",
        "-f",
        "method=SQUASH",
        "-f",
        &format!("sha={SHA}"),
    ];
    env.respond(&auto, "{}");
    env.fail_call_with(&auto, "Auto merge is not allowed for this repository");
    let output = merge_auto_now(&env);
    assert_eq!(output.status.code(), Some(6));
    let stderr = output.stderr_text();
    assert!(stderr.contains("Auto merge is not allowed"), "{stderr}");
    assert!(
        stderr.contains("had not computed the merge state"),
        "{stderr}"
    );
    let calls = env.forge_calls();
    assert!(
        calls.iter().all(|args| !args.contains("/merge")),
        "{calls:?}"
    );
    // The command's own read and the five reads that wait for the state.
    assert_eq!(view_calls(&env), 6, "{calls:?}");
}

#[test]
fn plain_merge_of_a_pr_on_a_merge_queue_base_adds_it_to_the_queue() {
    let env = github();
    gh_view(&env, 7, &json!({"isMergeQueueEnabled": true}));
    respond_pr_auto_squash(&env);
    ok(&env, &["merge", "7", "--sha", SHA, "--method", "squash"]);
    let calls = env.forge_calls();
    assert!(
        calls.iter().any(|args| args.contains("PrAuto")),
        "{calls:?}"
    );
    assert!(
        calls.iter().all(|args| !args.contains("/merge")),
        "{calls:?}"
    );
}

#[test]
fn auto_merge_of_a_pr_on_a_merge_queue_base_enables_auto_merge_instead_of_merging() {
    let env = github();
    gh_view(&env, 7, &json!({"isMergeQueueEnabled": true}));
    respond_pr_auto_squash(&env);
    ok(
        &env,
        &["merge", "7", "--sha", SHA, "--method", "squash", "--auto"],
    );
    let calls = env.forge_calls();
    assert!(
        calls.iter().any(|args| args.contains("PrAuto")),
        "{calls:?}"
    );
    assert!(
        calls.iter().all(|args| !args.contains("/merge")),
        "{calls:?}"
    );
}

#[test]
fn auto_merge_off_records_the_method_and_on_restores_it() {
    let env = github();
    gh_view(
        &env,
        7,
        &json!({"autoMergeRequest": {"mergeMethod": "REBASE"}}),
    );
    env.respond_nth(&PR_VIEW, 2, &view_reply(&json!({})));
    env.respond(
        &[
            "api",
            "graphql",
            "-f",
            "query=PrAutoOff",
            "-f",
            "id=PR_node",
        ],
        "{}",
    );
    let off = ok(&env, &["auto-merge", "off", "7"]);
    assert_eq!(off["changed"], true);
    assert_eq!(off["pr"]["auto_merge"], "off");
    let record = std::fs::read_to_string(env.path("state/agents/pr/auto-merge.json")).unwrap();
    assert!(record.contains("rebase"), "{record}");

    env.reset_calls();
    // Checks still run, so GitHub offers auto-merge rather than an immediate merge.
    gh_view(&env, 7, &json!({"mergeStateStatus": "BLOCKED"}));
    env.respond_nth(
        &PR_VIEW,
        2,
        &view_reply(&json!({"autoMergeRequest": {"mergeMethod": "REBASE"}})),
    );
    env.respond(
        &[
            "api",
            "graphql",
            "-f",
            "query=PrAuto",
            "-f",
            "id=PR_node",
            "-f",
            "method=REBASE",
            "-f",
            &format!("sha={SHA}"),
        ],
        "{}",
    );
    let on = ok(&env, &["auto-merge", "on", "7"]);
    assert_eq!(on["changed"], true);
    assert_eq!(on["pr"]["auto_merge"], "on");
    let record = std::fs::read_to_string(env.path("state/agents/pr/auto-merge.json")).unwrap();
    assert!(!record.contains("rebase"), "{record}");
}

#[test]
fn auto_merge_leaves_a_queued_pr_alone() {
    let env = github();
    gh_view(&env, 7, &json!({"mergeQueueEntry": {"state": "QUEUED"}}));
    assert!(err(&env, &["auto-merge", "off", "7"]).contains("merge queue"));
}

/// Answers the list of merge requests of branch `feat` with `mr` alone.
fn gl_list(env: &Env, mr: &str) {
    env.respond(
        &["api", "-X", "GET", "projects/g%2Fp/merge_requests?state=all&order_by=created_at&sort=desc&per_page=100&source_branch=feat"],
        &format!("[{mr}]"),
    );
}

fn gl_mr(extra: &Value) -> String {
    let mr = overlay(
        json!({
        "iid": 3, "web_url": "https://gitlab.com/g/p/-/merge_requests/3", "title": "Draft: Add a",
        "state": "opened", "draft": true, "source_branch": "feat", "target_branch": "main",
        "sha": SHA, "author": {"username": "me"}, "labels": [], "has_conflicts": false,
        "detailed_merge_status": "draft_status", "merge_when_pipeline_succeeds": true,
        "squash_on_merge": true,
        }),
        extra,
    );
    mr.to_string()
}

#[test]
fn gitlab_view_reports_the_merge_train() {
    let env = gitlab();
    gl_list(&env, &gl_mr(&json!({})));
    env.respond(
        &["api", "-X", "GET", "projects/g%2Fp/merge_requests/3"],
        &gl_mr(&json!({})),
    );
    env.respond(
        &[
            "api",
            "-X",
            "GET",
            "projects/g%2Fp/merge_trains/merge_requests/3",
        ],
        r#"{"status": "fresh"}"#,
    );
    let view = ok(&env, &["view"]);
    assert_eq!(view["number"], 3);
    assert_eq!(view["draft"], true);
    assert_eq!(view["auto_merge"], "on");
    assert_eq!(view["auto_merge_method"], "squash");
    assert_eq!(view["queue"], "fresh");
    assert_eq!(view["mergeable"], "blocked");
}

#[test]
fn gitlab_merge_auto_squash_sends_the_sha() {
    let env = gitlab();
    let ready =
        gl_mr(&json!({"draft": false, "merge_when_pipeline_succeeds": false, "title": "Add a"}));
    env.respond(
        &["api", "-X", "GET", "projects/g%2Fp/merge_requests/3"],
        &ready,
    );
    env.respond(
        &[
            "api",
            "-X",
            "PUT",
            "projects/g%2Fp/merge_requests/3/merge",
            "-H",
            "Content-Type: application/json",
            "--input",
            "-",
        ],
        "{}",
    );
    ok(
        &env,
        &["merge", "3", "--sha", SHA, "--method", "squash", "--auto"],
    );
    assert_eq!(
        inputs(&env)[0].1,
        json!({"sha": SHA, "should_remove_source_branch": false, "squash": true, "merge_when_pipeline_succeeds": true, "auto_merge": true})
    );
    assert!(
        err(&env, &["merge", "3", "--sha", SHA, "--method", "rebase"]).contains("cannot rebase")
    );
}

const GL_MRS: &str = "projects/g%2Fp/merge_requests";
const GL_LIST: &str = "?state=opened&order_by=created_at&sort=desc&per_page=100";
const GL_WRITE: [&str; 4] = ["-H", "Content-Type: application/json", "--input", "-"];

fn gl_get(env: &Env, path: &str, body: &str) {
    env.respond(&["api", "-X", "GET", path], body);
}

fn gl_put(env: &Env, path: &str) {
    let mut args = vec!["api", "-X", "PUT", path];
    args.extend(GL_WRITE);
    env.respond(&args, "{}");
}

#[test]
fn mergeable_has_one_value_set_on_both_forges() {
    let env = gitlab();
    let status = |detailed: &str, conflicts: bool| {
        gl_get(
            &env,
            &format!("{GL_MRS}/3"),
            &gl_mr(
                &json!({"detailed_merge_status": detailed, "has_conflicts": conflicts, "merge_when_pipeline_succeeds": false}),
            ),
        );
        ok(&env, &["view", "3"])["mergeable"].clone()
    };
    assert_eq!(status("mergeable", false), "mergeable");
    assert_eq!(status("checking", false), "unknown");
    assert_eq!(status("not_approved", false), "blocked");
    assert_eq!(status("need_rebase", true), "conflicting");
    assert_eq!(status("need_rebase", false), "blocked");
    let env = github();
    gh_view(&env, 7, &json!({"mergeStateStatus": "BLOCKED"}));
    assert_eq!(ok(&env, &["view", "7"])["mergeable"], "blocked");
    gh_view(
        &env,
        7,
        &json!({"mergeable": "UNKNOWN", "mergeStateStatus": "UNKNOWN"}),
    );
    assert_eq!(ok(&env, &["view", "7"])["mergeable"], "unknown");
}

#[test]
fn gitlab_create_posts_a_draft_mr() {
    let env = gitlab();
    gl_get(&env, &format!("{GL_MRS}{GL_LIST}&source_branch=feat"), "[]");
    let mut post = vec!["api", "-X", "POST", GL_MRS];
    post.extend(GL_WRITE);
    env.respond(&post, r#"{"iid": 3}"#);
    gl_get(
        &env,
        &format!("{GL_MRS}/3"),
        &gl_mr(&json!({"merge_when_pipeline_succeeds": false})),
    );
    let created = ok(&env, &["create", "--title", "T", "--body", "B", "--draft"]);
    assert_eq!(created["number"], 3);
    assert_eq!(
        inputs(&env)[0].1,
        json!({"source_branch": "feat", "target_branch": "main", "title": "Draft: T", "description": "B"})
    );
}

#[test]
fn gitlab_update_sets_fields_labels_and_draft_state() {
    let env = gitlab();
    let path = format!("{GL_MRS}/3");
    gl_get(
        &env,
        &path,
        &gl_mr(&json!({"merge_when_pipeline_succeeds": false})),
    );
    gl_put(&env, &path);
    ok(
        &env,
        &[
            "update",
            "3",
            "--body",
            "B",
            "--add-label",
            "a",
            "--add-label",
            "b",
            "--remove-label",
            "c",
        ],
    );
    assert_eq!(
        inputs(&env)[0].1,
        json!({"description": "B", "add_labels": "a,b", "remove_labels": "c"})
    );
    ok(&env, &["update", "3", "--draft=false"]);
    assert_eq!(inputs(&env)[1].1, json!({"title": "Add a"}));
    ok(&env, &["update", "3", "--title", "Draft: New", "--draft"]);
    assert_eq!(inputs(&env)[2].1, json!({"title": "Draft: New"}));
    gl_get(
        &env,
        &path,
        &gl_mr(&json!({"title": "Add a", "merge_when_pipeline_succeeds": false})),
    );
    ok(&env, &["update", "3", "--draft"]);
    assert_eq!(inputs(&env)[3].1, json!({"title": "Draft: Add a"}));
}

#[test]
fn gitlab_update_sets_the_target_branch() {
    let env = gitlab();
    let path = format!("{GL_MRS}/3");
    gl_get(
        &env,
        &path,
        &gl_mr(&json!({"target_branch": "dev", "merge_when_pipeline_succeeds": false})),
    );
    gl_put(&env, &path);
    let shown = ok(&env, &["update", "3", "--base", "dev"]);
    assert_eq!(shown["base_branch"], "dev");
    assert_eq!(inputs(&env)[0].1, json!({"target_branch": "dev"}));
}

#[test]
fn gitlab_list_mine_asks_for_created_by_me() {
    let env = gitlab();
    let mr = gl_mr(&json!({"merge_when_pipeline_succeeds": false}));
    gl_get(
        &env,
        &format!("{GL_MRS}{GL_LIST}&scope=created_by_me"),
        &format!("[{mr}]"),
    );
    let rows = ok(&env, &["list", "--mine"])["prs"].clone();
    assert_eq!(rows[0]["number"], 3);
    assert_eq!(rows[0]["state"], "open");
}

#[test]
fn a_self_hosted_origin_is_found_through_the_hosts_file() {
    let env = setup("git@git.example.invalid:g/p.git");
    let refused = err(&env, &["list"]);
    assert!(
        refused.contains("origin is not a GitHub or GitLab host"),
        "{refused}"
    );
    let dir = env.path("config/agt");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("hosts.json"),
        r#"{"git.example.invalid": {"service": "gitlab"}}"#,
    )
    .unwrap();
    let probed = env.forge_calls().len();
    let mr = gl_mr(&json!({"merge_when_pipeline_succeeds": false}));
    gl_get(&env, &format!("{GL_MRS}{GL_LIST}"), &format!("[{mr}]"));
    let rows = ok(&env, &["list"])["prs"].clone();
    assert_eq!(rows[0]["number"], 3);
    assert!(
        env.forge_calls()[probed..]
            .iter()
            .all(|call| call.starts_with("git.example.invalid\t")),
        "{:?}",
        env.forge_calls()
    );
}

#[test]
fn gitlab_merge_refuses_a_head_that_is_not_the_sha() {
    let env = gitlab();
    gl_get(
        &env,
        &format!("{GL_MRS}/3"),
        &gl_mr(&json!({"draft": false, "merge_when_pipeline_succeeds": false})),
    );
    assert!(err(&env, &["merge", "3", "--sha", "fedcba9876543210"]).contains("not fedcba98"));
    assert!(env.forge_inputs().is_empty());
}

#[test]
fn github_ready_and_draft_run_their_mutations() {
    let env = github();
    gh_view(&env, 7, &json!({}));
    env.respond(
        &["api", "graphql", "-f", "query=PrDraft", "-f", "id=PR_node"],
        "{}",
    );
    ok(&env, &["update", "7", "--draft=false"]);
    ok(&env, &["update", "7", "--draft"]);
    let calls = env.forge_calls().join("\n");
    assert_eq!(calls.matches("query=PrDraft").count(), 2);
    assert!(env.forge_inputs().is_empty());
}

#[test]
fn gitlab_merge_method_merge_refuses_a_squash_on_mr() {
    let env = gitlab();
    let on = gl_mr(&json!({"draft": false, "merge_when_pipeline_succeeds": false}));
    gl_get(&env, &format!("{GL_MRS}/3"), &on);
    let message = err(&env, &["merge", "3", "--sha", SHA, "--method", "merge"]);
    assert!(message.contains("squash on"), "{message}");
    let off = gl_mr(
        &json!({"draft": false, "merge_when_pipeline_succeeds": false, "squash_on_merge": false}),
    );
    gl_get(&env, &format!("{GL_MRS}/3"), &off);
    gl_put(&env, &format!("{GL_MRS}/3/merge"));
    ok(&env, &["merge", "3", "--sha", SHA, "--method", "merge"]);
    assert_eq!(
        inputs(&env)[0].1,
        json!({"sha": SHA, "should_remove_source_branch": false})
    );
}

#[test]
fn gitlab_auto_merge_on_that_merges_at_once_succeeds_and_forgets_the_memo() {
    let env = gitlab();
    let key = env.issue(&["create", "--title", "Named"])["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let mr = format!("{GL_MRS}/3");
    let open = |auto: bool| {
        gl_mr(
            &json!({"draft": false, "merge_when_pipeline_succeeds": auto, "detailed_merge_status": "mergeable"}),
        )
    };
    gl_get(&env, &mr, &open(true));
    env.respond_nth(&["api", "-X", "GET", &mr], 2, &open(false));
    env.fail_call_with(
        &[
            "api",
            "-X",
            "GET",
            "projects/g%2Fp/merge_trains/merge_requests/3",
        ],
        "glab: 404 Not Found (HTTP 404)",
    );
    let cancel = vec![
        "api",
        "-X",
        "POST",
        "projects/g%2Fp/merge_requests/3/cancel_auto_merge",
    ];
    env.respond(&cancel, "{}");
    ok(&env, &["auto-merge", "off", "3"]);
    let record = env.path("state/agents/pr/auto-merge.json");
    assert!(std::fs::read_to_string(&record).unwrap().contains("squash"));

    env.reset_calls();
    gl_get(&env, &mr, &open(false));
    env.respond_nth(
        &["api", "-X", "GET", &mr],
        2,
        &gl_mr(&json!({
            "state": "merged", "merge_when_pipeline_succeeds": false,
            "description": format!("Fixes {key}"),
        })),
    );
    gl_put(&env, &format!("{mr}/merge"));
    let on = ok(&env, &["auto-merge", "on", "3"]);
    assert_eq!(on["merged"], true);
    assert_eq!(on["closed_issues"], json!([key]));
    assert_eq!(issue_state(&env, &key), "closed");
    assert_eq!(on["pr"]["state"], "merged");
    assert!(!std::fs::read_to_string(&record).unwrap().contains("squash"));
}

const GL_CANCEL: &str = "projects/g%2Fp/merge_requests/3/cancel_auto_merge";
const GL_CANCEL_OLD: &str = "projects/g%2Fp/merge_requests/3/cancel_merge_when_pipeline_succeeds";

/// A GitLab MR with auto-merge on, whose merge train lookup answers 404.
fn gl_auto_merge_on(env: &Env) {
    gl_get(
        env,
        &format!("{GL_MRS}/3"),
        &gl_mr(&json!({"draft": false, "merge_when_pipeline_succeeds": true})),
    );
    env.fail_call_with(
        &[
            "api",
            "-X",
            "GET",
            "projects/g%2Fp/merge_trains/merge_requests/3",
        ],
        "glab: 404 Not Found (HTTP 404)",
    );
}

fn posted(env: &Env, route: &str) -> bool {
    env.forge_calls().iter().any(|args| args.ends_with(route))
}

#[test]
fn gitlab_auto_merge_off_falls_back_to_the_old_route_on_a_host_without_cancel_auto_merge() {
    let env = gitlab();
    gl_auto_merge_on(&env);
    env.fail_call_with(
        &["api", "-X", "POST", GL_CANCEL],
        "glab: 404 Not Found (HTTP 404)",
    );
    env.respond(&["api", "-X", "POST", GL_CANCEL_OLD], "{}");
    env.respond_nth(
        &["api", "-X", "GET", &format!("{GL_MRS}/3")],
        2,
        &gl_mr(&json!({"draft": false, "merge_when_pipeline_succeeds": false})),
    );
    let off = ok(&env, &["auto-merge", "off", "3"]);
    assert_eq!(off["changed"], true);
    assert!(posted(&env, "cancel_auto_merge"));
    assert!(posted(&env, "cancel_merge_when_pipeline_succeeds"));
}

#[test]
fn gitlab_auto_merge_off_keeps_a_refusal_other_than_a_missing_route() {
    let env = gitlab();
    gl_auto_merge_on(&env);
    env.fail_call_with(
        &["api", "-X", "POST", GL_CANCEL],
        "glab: 403 Forbidden (HTTP 403)",
    );
    env.respond(&["api", "-X", "POST", GL_CANCEL_OLD], "{}");
    let stderr = err(&env, &["auto-merge", "off", "3"]);
    assert!(stderr.contains("403"), "{stderr}");
    assert!(!posted(&env, "cancel_merge_when_pipeline_succeeds"));
}

const FJ_PULLS: &str = "repos/o/r/pulls";

fn forgejo() -> Env {
    let env = setup("https://codeberg.org/o/r.git");
    forgejo::logins(&env);
    env
}

fn fj_pr(number: u64, extra: &Value) -> Value {
    overlay(
        json!({
        "id": number * 10, "number": number,
        "html_url": format!("https://codeberg.org/o/r/pulls/{number}"),
        "title": "Add a", "body": "", "state": "open", "merged": false, "mergeable": true,
        "draft": false, "user": {"login": "me"}, "labels": [{"name": "bug"}],
        "base": {"ref": "main", "repo": {"full_name": "o/r"}},
        "head": {"ref": "feat", "sha": SHA, "repo": {"full_name": "o/r"}},
        }),
        extra,
    )
}

fn fj_get(env: &Env, path: &str, body: &Value) {
    env.respond(&strs(&tea_get(path)), &body.to_string());
}

fn fj_view(env: &Env, number: u64, extra: &Value) {
    fj_get(env, &format!("{FJ_PULLS}/{number}"), &fj_pr(number, extra));
}

fn fj_write(env: &Env, method: &str, path: &str, body: &Value) {
    env.respond(&strs(&tea_write(method, path)), &body.to_string());
}

/// The merge route of PR 7, answered with an empty body.
fn fj_merge_route(env: &Env) {
    fj_write(env, "POST", &format!("{FJ_PULLS}/7/merge"), &json!({}));
}

fn fj_record(env: &Env) -> String {
    std::fs::read_to_string(env.path("state/agents/pr/auto-merge.json")).unwrap_or_default()
}

#[test]
fn forgejo_view_reads_the_pr_of_the_current_branch_and_reports_auto_merge_as_unknown() {
    let env = forgejo();
    // A fork's PR with the same head name is not the branch's PR.
    let fork = json!({"head": {"ref": "feat", "sha": SHA, "repo": {"full_name": "fork/r"}}});
    for state in ["open", "all"] {
        fj_get(
            &env,
            &format!("{FJ_PULLS}?state={state}"),
            &json!([fj_pr(6, &fork), fj_pr(7, &json!({}))]),
        );
    }
    fj_view(&env, 7, &json!({"mergeable": false}));
    let view = ok(&env, &["view"]);
    assert_eq!(view["number"], 7);
    assert_eq!(view["state"], "open");
    assert_eq!(view["head_sha"], SHA);
    assert_eq!(view["author"], "me");
    assert_eq!(view["labels"], json!(["bug"]));
    assert_eq!(view["auto_merge"], "unknown");
    assert_eq!(view["auto_merge_method"], Value::Null);
    assert_eq!(view["queue"], Value::Null);
    assert_eq!(view["conflicts"], true);
}

#[test]
fn forgejo_upload_is_refused_before_any_call() {
    let env = forgejo();
    env.write("a.png", "png");
    let message = err(&env, &["upload", "a.png"]);
    assert!(
        message.contains("Forgejo can attach an image only to"),
        "{message}"
    );
    assert!(
        env.forge_calls().iter().all(|call| !call.contains("api")),
        "{:?}",
        env.forge_calls()
    );
}

#[test]
fn forgejo_view_ignores_a_pr_whose_head_repository_is_gone() {
    let env = forgejo();
    // A contributor's merged PR from a deleted fork is not the branch's own.
    let gone = json!({"state": "closed", "merged": true, "head": {"ref": "feat", "repo": null}});
    fj_get(&env, &format!("{FJ_PULLS}?state=open"), &json!([]));
    fj_get(
        &env,
        &format!("{FJ_PULLS}?state=all"),
        &json!([fj_pr(5, &gone)]),
    );
    assert!(err(&env, &["view"]).contains("no PR/MR for branch feat in o/r"));
}

#[test]
fn forgejo_view_without_a_pr_names_the_branch() {
    let env = forgejo();
    for state in ["open", "all"] {
        fj_get(&env, &format!("{FJ_PULLS}?state={state}"), &json!([]));
    }
    assert!(err(&env, &["view"]).contains("no PR/MR for branch feat in o/r"));
}

#[test]
fn forgejo_view_of_a_branch_lists_the_open_pulls_and_every_state_only_when_none_is_open() {
    let pulls = |env: &Env| -> Vec<String> {
        env.forge_calls()
            .into_iter()
            .filter(|call| call.contains("repos/o/r/pulls?"))
            .map(|call| call.rsplit_once("state=").unwrap().1.to_owned())
            .collect()
    };
    let merged = json!({"state": "closed", "merged": true, "merged_at": "2026-10-01T00:00:00Z"});

    let env = forgejo();
    fj_get(
        &env,
        &format!("{FJ_PULLS}?state=open"),
        &json!([fj_pr(7, &json!({}))]),
    );
    fj_get(
        &env,
        &format!("{FJ_PULLS}?state=all"),
        &json!([fj_pr(5, &merged)]),
    );
    fj_view(&env, 7, &json!({}));
    assert_eq!(ok(&env, &["view"])["number"], 7);
    assert_eq!(pulls(&env), ["open&limit=50&page=1"]);

    let env = forgejo();
    fj_get(&env, &format!("{FJ_PULLS}?state=open"), &json!([]));
    fj_get(
        &env,
        &format!("{FJ_PULLS}?state=all"),
        &json!([fj_pr(5, &merged)]),
    );
    fj_view(&env, 5, &merged);
    let view = ok(&env, &["view"]);
    assert_eq!(
        (view["number"].clone(), view["state"].clone()),
        (json!(5), json!("merged"))
    );
    assert_eq!(pulls(&env), ["open&limit=50&page=1", "all&limit=50&page=1"]);
}

#[test]
fn forgejo_view_reads_a_wip_title_as_a_draft() {
    let env = forgejo();
    fj_view(&env, 7, &json!({"title": "WIP: Add a"}));
    let view = ok(&env, &["view", "7"]);
    assert_eq!(view["draft"], true);
    assert_eq!(view["mergeable"], "blocked");
    assert_eq!(view["merge_state"], "draft");
}

#[test]
fn forgejo_list_filters_the_branch_and_the_author_it_asks_the_host_for() {
    let env = forgejo();
    fj_get(
        &env,
        &format!("{FJ_PULLS}?state=open"),
        &json!([
            fj_pr(1, &json!({})),
            fj_pr(2, &json!({"user": {"login": "bob"}})),
            fj_pr(
                3,
                &json!({"head": {"ref": "feat-2", "sha": SHA, "repo": {"full_name": "o/r"}}})
            ),
        ]),
    );
    fj_get(&env, "user", &json!({"login": "me"}));
    let rows = ok(&env, &["list", "--mine", "--branch", "feat"])["prs"].clone();
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["number"], 1);
    let everyone = ok(&env, &["list"])["prs"].clone();
    assert_eq!(everyone.as_array().unwrap().len(), 3);
}

/// The fake tea serves a list a page at a time (`limit` and `page` as `tea api` asks), so a list
/// longer than a page only comes back whole when agt reads every page.
#[test]
fn forgejo_list_reads_every_page_of_the_host() {
    let path = format!("{FJ_PULLS}?state=open");
    for (count, pages) in [(120_u64, 3), (100, 3), (50, 2), (49, 1)] {
        let env = forgejo();
        // Only the last pull request has the head branch asked for, so it is seen only when the
        // last page is read.
        let other = json!({"head": {"ref": "other", "sha": SHA, "repo": {"full_name": "o/r"}}});
        let last = json!({"head": {"ref": "last", "sha": SHA, "repo": {"full_name": "o/r"}}});
        let items: Vec<Value> = (1..=count)
            .map(|number| fj_pr(number, if number == count { &last } else { &other }))
            .collect();
        forgejo::respond_list(&env, &path, &items);
        let rows = ok(&env, &["list", "--branch", "last"])["prs"].clone();
        assert_eq!(rows.as_array().unwrap().len(), 1, "{count}");
        assert_eq!(rows[0]["number"], count);
        let reads: Vec<String> = env
            .forge_calls()
            .into_iter()
            .filter(|call| call.contains("repos/o/r/pulls?"))
            .collect();
        assert_eq!(reads.len(), pages, "{count}: {reads:?}");
        assert!(
            reads[pages - 1].ends_with(&format!("limit=50&page={pages}")),
            "{count}: {reads:?}"
        );
    }
}

#[test]
fn forgejo_list_merged_keeps_only_merged_pull_requests() {
    let env = forgejo();
    fj_get(
        &env,
        &format!("{FJ_PULLS}?state=closed"),
        &json!([
            fj_pr(1, &json!({"state": "closed", "merged": true})),
            fj_pr(2, &json!({"state": "closed"})),
        ]),
    );
    let rows = ok(&env, &["list", "--state", "merged"])["prs"].clone();
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["number"], 1);
    assert_eq!(rows[0]["state"], "merged");
}

#[test]
fn forgejo_create_posts_the_branch_against_the_default_base() {
    let env = forgejo();
    fj_get(&env, &format!("{FJ_PULLS}?state=open"), &json!([]));
    fj_write(&env, "POST", FJ_PULLS, &json!({"number": 9}));
    fj_view(&env, 9, &json!({"title": "WIP: T"}));
    let created = ok(&env, &["create", "--title", "T", "--body", "B", "--draft"]);
    assert_eq!(created["number"], 9);
    assert_eq!(created["draft"], true);
    assert_eq!(
        inputs(&env)[0].1,
        json!({"head": "feat", "base": "main", "title": "WIP: T", "body": "B"})
    );
}

#[test]
fn forgejo_create_refuses_when_the_branch_has_a_pr() {
    let env = forgejo();
    fj_get(
        &env,
        &format!("{FJ_PULLS}?state=open"),
        &json!([fj_pr(7, &json!({}))]),
    );
    let output = pr(&env, &["create", "--title", "t"]);
    assert_eq!(output.status.code(), Some(6));
    let shown: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(shown["number"], 7);
    assert!(output.stderr_text().contains("already has 7"));
    assert!(env.forge_inputs().is_empty());
}

#[test]
fn forgejo_update_edits_the_title_then_replaces_the_label_set() {
    let env = forgejo();
    fj_view(&env, 7, &json!({}));
    fj_write(&env, "PATCH", &format!("{FJ_PULLS}/7"), &json!({}));
    fj_write(&env, "PUT", "repos/o/r/issues/7/labels", &json!([]));
    ok(
        &env,
        &[
            "update",
            "7",
            "--title",
            "New",
            "--add-label",
            "ship",
            "--remove-label",
            "bug",
        ],
    );
    let sent = inputs(&env);
    assert_eq!(sent[0].1, json!({"title": "New"}));
    assert_eq!(sent[1].1, json!({"labels": ["ship"]}));
    assert!(usage_err(&env, &["update", "7"]).contains("nothing to update"));
}

#[test]
fn forgejo_update_marks_and_unmarks_a_draft_in_the_title() {
    let env = forgejo();
    fj_view(&env, 7, &json!({}));
    fj_write(&env, "PATCH", &format!("{FJ_PULLS}/7"), &json!({}));
    ok(&env, &["update", "7", "--draft"]);
    fj_view(&env, 7, &json!({"title": "WIP: Add a"}));
    ok(&env, &["update", "7", "--draft=false"]);
    let sent = inputs(&env);
    assert_eq!(sent[0].1, json!({"title": "WIP: Add a"}));
    assert_eq!(sent[1].1, json!({"title": "Add a"}));
}

#[test]
fn forgejo_update_sends_the_base_first_and_refuses_a_merged_pr() {
    let env = forgejo();
    let dev = json!({"base": {"ref": "dev", "repo": {"full_name": "o/r"}}});
    fj_view(&env, 7, &dev);
    fj_write(&env, "PATCH", &format!("{FJ_PULLS}/7"), &json!({}));
    let shown = ok(&env, &["update", "7", "--base", "dev", "--title", "New"]);
    assert_eq!(shown["base_branch"], "dev");
    let sent = inputs(&env);
    assert_eq!(sent[0].1, json!({"base": "dev"}));
    assert_eq!(sent[1].1, json!({"title": "New"}));
    fj_view(&env, 7, &json!({"state": "closed", "merged": true}));
    let message = err(&env, &["update", "7", "--base", "dev", "--title", "Other"]);
    assert!(
        message.contains("#7 is merged; its base cannot change"),
        "{message}"
    );
    assert_eq!(inputs(&env).len(), 2, "a merged PR got a write");
}

#[test]
fn forgejo_merge_refuses_a_head_that_is_not_the_sha_or_a_draft() {
    let env = forgejo();
    fj_view(&env, 7, &json!({}));
    assert!(err(&env, &["merge", "7", "--sha", "fedcba9876543210"]).contains("not fedcba98"));
    fj_view(&env, 7, &json!({"title": "WIP: Add a"}));
    assert!(err(&env, &["merge", "7", "--sha", SHA]).contains("is a draft"));
    assert!(env.forge_inputs().is_empty());
}

#[test]
fn forgejo_merge_sends_the_head_guard_and_the_method() {
    let env = forgejo();
    fj_view(&env, 7, &json!({}));
    fj_merge_route(&env);
    ok(&env, &["merge", "7", "--sha", SHA, "--method", "squash"]);
    ok(&env, &["merge", "7", "--sha", SHA]);
    let sent = inputs(&env);
    assert_eq!(
        sent[0].1,
        json!({"Do": "squash", "head_commit_id": SHA, "delete_branch_after_merge": false})
    );
    assert_eq!(sent[1].1["Do"], "merge");
}

#[test]
fn forgejo_merge_closes_the_local_issues_the_pr_names() {
    let env = forgejo();
    let named = env.issue(&["create", "--title", "Named"])["key"]
        .as_str()
        .unwrap()
        .to_owned();
    fj_view(&env, 7, &json!({}));
    let path = tea_get(&format!("{FJ_PULLS}/7"));
    let merged = fj_pr(
        7,
        &json!({"state": "closed", "merged": true, "body": format!("Fixes {named}")}),
    );
    env.respond_nth(&strs(&path), 2, &merged.to_string());
    fj_merge_route(&env);
    let done = ok(&env, &["merge", "7", "--sha", SHA, "--method", "squash"]);
    assert_eq!(done["state"], "merged");
    assert_eq!(done["closed_issues"], json!([named]));
    assert_eq!(issue_state(&env, &named), "closed");
}

#[test]
fn forgejo_merge_auto_asks_the_host_to_merge_when_checks_succeed_and_records_the_method() {
    let env = forgejo();
    fj_view(&env, 7, &json!({}));
    fj_merge_route(&env);
    ok(
        &env,
        &["merge", "7", "--sha", SHA, "--method", "rebase", "--auto"],
    );
    assert_eq!(
        inputs(&env)[0].1,
        json!({
            "Do": "rebase", "head_commit_id": SHA, "delete_branch_after_merge": false,
            "merge_when_checks_succeed": true,
        })
    );
    assert!(fj_record(&env).contains("rebase"), "{}", fj_record(&env));
}

#[test]
fn forgejo_auto_merge_off_cancels_with_a_delete_and_on_restores_the_recorded_method() {
    let env = forgejo();
    fj_view(&env, 7, &json!({}));
    fj_merge_route(&env);
    ok(
        &env,
        &["merge", "7", "--sha", SHA, "--method", "squash", "--auto"],
    );
    env.reset_calls();
    let delete = tea_bodyless("DELETE", &format!("{FJ_PULLS}/7/merge"));
    env.respond(&strs(&delete), "");
    let off = ok(&env, &["auto-merge", "off", "7"]);
    assert_eq!(off["changed"], true);
    assert_eq!(off["pr"]["auto_merge"], "unknown");
    assert!(
        env.forge_calls()
            .iter()
            .any(|call| call.ends_with("-X DELETE repos/o/r/pulls/7/merge")),
        "{:?}",
        env.forge_calls()
    );
    assert!(fj_record(&env).contains("squash"), "{}", fj_record(&env));

    let on = ok(&env, &["auto-merge", "on", "7"]);
    assert_eq!(on["changed"], true);
    assert_eq!(on["merged"], false);
    assert_eq!(on["pr"]["auto_merge"], "unknown");
    let restored = inputs(&env).pop().unwrap().1;
    assert_eq!(restored["Do"], "squash");
    assert_eq!(restored["merge_when_checks_succeed"], true);
    assert_eq!(restored["head_commit_id"], SHA);
    assert!(fj_record(&env).contains("squash"), "{}", fj_record(&env));

    ok(&env, &["auto-merge", "off", "7"]);
    ok(&env, &["auto-merge", "on", "7"]);
    assert_eq!(inputs(&env).pop().unwrap().1["Do"], "squash");
}

#[test]
fn forgejo_a_second_auto_merge_off_keeps_the_method_the_first_one_recorded() {
    let env = forgejo();
    fj_view(&env, 7, &json!({}));
    fj_merge_route(&env);
    ok(
        &env,
        &["merge", "7", "--sha", SHA, "--method", "squash", "--auto"],
    );
    let delete = tea_bodyless("DELETE", &format!("{FJ_PULLS}/7/merge"));
    env.respond(&strs(&delete), "");
    assert_eq!(ok(&env, &["auto-merge", "off", "7"])["changed"], true);

    env.respond(&strs(&delete), r#"{"message":"Not Found"}"#);
    env.respond_status(&strs(&delete), "404 Not Found");
    assert_eq!(ok(&env, &["auto-merge", "off", "7"])["changed"], false);

    assert_eq!(ok(&env, &["auto-merge", "on", "7"])["changed"], true);
    assert_eq!(inputs(&env).pop().unwrap().1["Do"], "squash");
}

#[test]
fn forgejo_auto_merge_off_that_finds_none_scheduled_changes_nothing_and_keeps_no_memo() {
    let env = forgejo();
    fj_view(&env, 7, &json!({}));
    let delete = tea_bodyless("DELETE", &format!("{FJ_PULLS}/7/merge"));
    env.respond(&strs(&delete), r#"{"message":"Not Found"}"#);
    env.respond_status(&strs(&delete), "404 Not Found");
    let off = ok(&env, &["auto-merge", "off", "7"]);
    assert_eq!(off["changed"], false);
    assert!(!fj_record(&env).contains("merge"), "{}", fj_record(&env));
    let message = err(&env, &["auto-merge", "on", "7"]);
    assert!(
        message.contains("no paused auto-merge is recorded"),
        "{message}"
    );
    assert!(env.forge_inputs().is_empty());
}

#[test]
fn forgejo_auto_merge_off_of_an_unrecorded_one_restores_as_a_plain_merge() {
    let env = forgejo();
    fj_view(&env, 7, &json!({}));
    fj_merge_route(&env);
    let delete = tea_bodyless("DELETE", &format!("{FJ_PULLS}/7/merge"));
    env.respond(&strs(&delete), "");
    ok(&env, &["auto-merge", "off", "7"]);
    ok(&env, &["auto-merge", "on", "7"]);
    assert_eq!(inputs(&env)[0].1["Do"], "merge");
}

#[test]
fn forgejo_auto_merge_off_reports_a_host_failure_that_is_not_a_missing_schedule() {
    let env = forgejo();
    fj_view(&env, 7, &json!({}));
    let delete = tea_bodyless("DELETE", &format!("{FJ_PULLS}/7/merge"));
    env.respond(&strs(&delete), r#"{"message":"boom"}"#);
    env.respond_status(&strs(&delete), "500 Internal Server Error");
    let message = err(&env, &["auto-merge", "off", "7"]);
    assert!(message.contains("500"), "{message}");
    assert!(message.contains("boom"), "{message}");
}

#[test]
fn forgejo_merge_that_the_host_refuses_is_an_error_and_leaves_the_pr_open() {
    let env = forgejo();
    fj_view(&env, 7, &json!({}));
    let merge = tea_write("POST", &format!("{FJ_PULLS}/7/merge"));
    env.respond(&strs(&merge), r#"{"message":"Please try again later"}"#);
    env.respond_status(&strs(&merge), "405 Method Not Allowed");
    let message = err(&env, &["merge", "7", "--sha", SHA]);
    assert!(message.contains("405"), "{message}");
    assert!(message.contains("Please try again later"), "{message}");
}

#[test]
fn a_forgejo_origin_without_a_tea_login_names_the_login_command() {
    let env = setup("https://codeberg.org/o/r.git");
    let message = err(&env, &["list"]);
    assert!(
        message.contains("tea has no login for codeberg.org"),
        "{message}"
    );
    assert!(message.contains("tea login add"), "{message}");
}

#[test]
fn a_self_hosted_forgejo_origin_is_found_through_the_hosts_file_or_the_tea_login() {
    let host = "git.example.invalid";
    let login = ("selfhost", "https://git.example.invalid");
    // The tea login alone names the host: the probe finds it.
    let probed = setup("git@git.example.invalid:o/r.git");
    forgejo::logins_of(&probed, &[login]);
    fj_login_list(&probed, &json!([fj_pr(7, &json!({}))]));
    assert_eq!(ok(&probed, &["list"])["prs"][0]["number"], 7);

    // The hosts file says the host is Forgejo or Gitea; the login is still tea's.
    for service in ["forgejo", "gitea"] {
        let env = setup("git@git.example.invalid:o/r.git");
        forgejo::logins_of(&env, &[login]);
        let dir = env.path("config/agt");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("hosts.json"),
            format!(r#"{{"{host}": {{"service": "{service}"}}}}"#),
        )
        .unwrap();
        fj_login_list(&env, &json!([fj_pr(8, &json!({}))]));
        assert_eq!(ok(&env, &["list"])["prs"][0]["number"], 8, "{service}");
    }
}

/// Answers the open PR list through the tea login `selfhost`.
fn fj_login_list(env: &Env, body: &Value) {
    let path = tea_get_as("selfhost", &format!("{FJ_PULLS}?state=open"));
    env.respond(&strs(&path), &body.to_string());
}

#[test]
fn forgejo_pr_writes_are_refused_when_push_is_off_and_no_call_is_made() {
    let env = forgejo();
    env.write_config("[pull_requests]\npush = \"off\"\n");
    let calls = env.forge_calls().len();
    for args in [
        vec!["create", "--title", "T"],
        vec!["update", "7", "--title", "T"],
        vec!["merge", "7", "--sha", SHA],
        vec!["auto-merge", "off", "7"],
        vec!["close", "7"],
        vec!["reopen", "7"],
        vec!["comment", "7", "--body", "x"],
        vec!["ready", "7"],
    ] {
        let message = err(&env, &args);
        assert!(
            message.contains("refused: push is off for codeberg.org/o/r"),
            "{args:?}: {message}"
        );
    }
    assert!(env.forge_inputs().is_empty());
    assert!(
        env.forge_calls()[calls..]
            .iter()
            .all(|call| call.contains("-X GET") || call.contains("logins list")),
        "{:?}",
        env.forge_calls()
    );
}

#[test]
fn offline_refuses_every_forgejo_pr_command_without_running_tea() {
    let env = forgejo();
    let output = env
        .bin(&env.repo)
        .env("AGT_OFFLINE", "1")
        .args(["pr", "list"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(6));
    let stderr = output.stderr_text();
    assert!(stderr.contains("offline mode forbids agt pr"), "{stderr}");
    assert!(env.forge_calls().is_empty());
}

#[test]
fn offline_refuses_every_pr_command() {
    let env = github();
    for offline in [false, true] {
        let mut command = env.bin(&env.repo);
        if offline {
            command.arg("--offline");
        } else {
            command.env("AGT_OFFLINE", "1");
        }
        let output = command.args(["pr", "list"]).output().unwrap();
        assert_eq!(output.status.code(), Some(6));
        assert!(
            output.stderr_text().contains("offline mode forbids agt pr"),
            "{}",
            output.stderr_text()
        );
    }
    assert!(env.forge_calls().is_empty());
}

/// A fork: `origin` is the user's copy, `upstream` the project it came from.
fn fork() -> Env {
    let env = setup("https://github.com/me/r.git");
    env.git(&["remote", "add", "upstream", "https://github.com/o/r.git"]);
    env
}

fn gh_view_in(env: &Env, owner: &str, number: u64) {
    let url = format!("https://github.com/{owner}/r/pull/{number}");
    let reply = format!(
        r#"{{"data":{{"repository":{{"pullRequest":{}}}}}}}"#,
        node(number, &json!({ "url": url }))
    );
    env.respond(
        &[
            "api",
            "graphql",
            "-f",
            "query=PrView",
            "-f",
            &format!("owner={owner}"),
            "-f",
            "name=r",
            "-F",
            &format!("number={number}"),
        ],
        &reply,
    );
}

#[test]
fn a_fork_uses_origin_and_remote_switches_to_upstream() {
    let env = fork();
    env.write_config("[sync]\nremotes = \"all\"\n");
    gh_view_in(&env, "me", 7);
    gh_view_in(&env, "o", 7);
    assert_eq!(
        ok(&env, &["view", "7"])["url"],
        "https://github.com/me/r/pull/7"
    );
    assert_eq!(
        ok(&env, &["--remote", "upstream", "view", "7"])["url"],
        "https://github.com/o/r/pull/7"
    );
    // The repository can be named instead of the remote.
    assert_eq!(
        ok(&env, &["view", "7", "--remote", "github.com/o/r"])["url"],
        "https://github.com/o/r/pull/7"
    );
    // A PR URL picks its own tracker.
    assert_eq!(
        ok(&env, &["view", "https://github.com/o/r/pull/7"])["url"],
        "https://github.com/o/r/pull/7"
    );
}

#[test]
fn a_url_of_another_repository_is_refused_for_the_named_remote() {
    let env = fork();
    gh_view_in(&env, "o", 7);
    let url = "https://github.com/me/r/pull/7";
    let message = err(&env, &["--remote", "upstream", "view", url]);
    assert!(message.contains("not in this repository"), "{message}");
}

#[test]
fn remote_names_any_remote_even_when_only_origin_is_a_tracker() {
    let env = fork();
    gh_view_in(&env, "o", 7);
    assert_eq!(
        ok(&env, &["--remote", "upstream", "view", "7"])["url"],
        "https://github.com/o/r/pull/7"
    );
    let message = usage_err(&env, &["--remote", "nowhere", "view", "7"]);
    assert!(message.contains("--remote nowhere"), "{message}");
    assert!(message.contains("`origin` (github.com/me/r)"), "{message}");
}

#[test]
fn several_trackers_without_origin_ask_for_remote() {
    let env = setup("https://example.invalid/me/r.git");
    env.git(&["remote", "add", "one", "https://github.com/o/r.git"]);
    env.git(&["remote", "add", "two", "https://gitlab.com/g/p.git"]);
    env.write_config("[sync]\nremotes = \"all\"\n");
    let output = pr(&env, &["view", "7"]);
    assert_eq!(output.status.code(), Some(2), "{}", output.stderr_text());
    let message = crate::support::error_message(&output.stderr_text());
    assert!(message.contains("pass --remote"), "{message}");
    assert!(message.contains("`one` (github.com/o/r)"), "{message}");
    assert!(message.contains("`two` (gitlab.com/g/p)"), "{message}");
    assert!(
        !env.forge_calls()
            .iter()
            .any(|call| call.contains("graphql")),
        "{:?}",
        env.forge_calls()
    );
}

#[test]
fn no_tracker_with_remotes_none_says_that_turns_remote_trackers_off() {
    let env = github();
    env.write_config("[sync]\nremotes = \"none\"\n");
    let message = err(&env, &["view", "7"]);
    assert!(
        message.contains("no tracker for pull requests"),
        "{message}"
    );
    assert!(
        message.contains("`[sync] remotes = \"none\"` turns off remote trackers"),
        "{message}"
    );
}

#[test]
fn a_pull_requests_push_of_off_blocks_every_write_and_no_call_is_made() {
    let env = github();
    env.write_config("[pull_requests]\npush = \"off\"\n");
    for args in [
        vec!["create", "--title", "T"],
        vec!["update", "7", "--title", "T"],
        vec!["merge", "7", "--sha", SHA],
        vec!["auto-merge", "off", "7"],
        vec!["close", "7"],
        vec!["reopen", "7"],
        vec!["comment", "7", "--body", "x"],
        vec!["ready", "7"],
        vec!["upload", "a.png"],
    ] {
        let message = err(&env, &args);
        assert!(
            message.contains("refused: push is off for github.com/o/r"),
            "{args:?}: {message}"
        );
        assert!(message.contains("`[pull_requests]`"), "{message}");
        assert!(message.contains("config.toml"), "{message}");
        assert!(message.contains(".config/agt.toml"), "{message}");
    }
    assert!(env.forge_calls().is_empty());
    // Reads are never gated.
    gh_view(&env, 7, &json!({}));
    assert_eq!(ok(&env, &["view", "7"])["number"], 7);
}

#[test]
fn a_tracker_push_of_off_blocks_writes_to_that_tracker_only() {
    let env = fork();
    env.write_config(
        "[sync]\nremotes = \"all\"\n[[tracker]]\nhost = \"github.com\"\nrepo = \"o/r\"\npush = \"off\"\n",
    );
    let message = err(
        &env,
        &["--remote", "upstream", "update", "7", "--title", "T"],
    );
    assert!(
        message.contains("push is off for github.com/o/r"),
        "{message}"
    );
    // The tracker of origin is not blocked: the call reaches the forge, which has no answer.
    let message = err(&env, &["update", "7", "--title", "T"]);
    assert!(!message.contains("refused"), "{message}");
}

#[test]
fn an_unset_push_leaves_pr_writes_allowed() {
    let env = github();
    env.write_config("");
    let message = err(&env, &["update", "7", "--title", "T"]);
    assert!(!message.contains("refused"), "{message}");
}

const GH_UPLOAD: &str = "https://uploads.github.com/user-attachments/assets?name=my%20shot%20%5B1%5D.PNG&content_type=image%2Fpng&repository_id=42";

/// The absolute path agt hands to the CLI for `name` in the repository.
fn absolute(env: &Env, name: &str) -> String {
    std::fs::canonicalize(env.repo.join(name))
        .unwrap()
        .display()
        .to_string()
}

fn gh_upload_args<'a>(url: &'a str, file: &'a str) -> Vec<&'a str> {
    vec![
        "api",
        "--method",
        "POST",
        url,
        "-H",
        "Content-Type: application/octet-stream",
        "--input",
        file,
    ]
}

#[test]
fn github_upload_sends_the_file_and_prints_markdown() {
    let env = github();
    env.write("my shot [1].PNG", "png");
    env.respond(&["api", "--method", "GET", "repos/o/r"], r#"{"id": 42}"#);
    let file = absolute(&env, "my shot [1].PNG");
    env.respond(
        &gh_upload_args(GH_UPLOAD, &file),
        r#"{"url": "https://github.com/user-attachments/assets/abc-1"}"#,
    );
    let uploaded = ok(&env, &["upload", "my shot [1].PNG"]);
    assert_eq!(
        uploaded,
        json!([{
            "file": file,
            "url": "https://github.com/user-attachments/assets/abc-1",
            "markdown": "![my shot \\[1\\]](https://github.com/user-attachments/assets/abc-1)",
        }])
    );
}

#[test]
fn github_upload_says_which_token_it_needs_when_refused() {
    let env = github();
    env.write("my shot [1].PNG", "png");
    env.respond(&["api", "--method", "GET", "repos/o/r"], r#"{"id": 42}"#);
    let file = absolute(&env, "my shot [1].PNG");
    env.fail_call_with(
        &gh_upload_args(GH_UPLOAD, &file),
        "gh: Resource not accessible by integration (HTTP 403)",
    );
    let message = err(&env, &["upload", "my shot [1].PNG"]);
    assert!(message.contains("need a user token"), "{message}");
    assert!(!message.contains("auth login"), "{message}");
}

#[test]
fn github_upload_refused_prints_kind_refused() {
    let env = github();
    env.write("my shot [1].PNG", "png");
    env.respond(&["api", "--method", "GET", "repos/o/r"], r#"{"id": 42}"#);
    let file = absolute(&env, "my shot [1].PNG");
    env.fail_call_with(
        &gh_upload_args(GH_UPLOAD, &file),
        "gh: Resource not accessible by integration (HTTP 403)",
    );
    let output = pr(&env, &["upload", "my shot [1].PNG"]);
    let line: Value = serde_json::from_str(output.stderr_text().trim_end()).unwrap();
    assert_eq!(line["error"]["kind"], "refused", "{line}");
}

#[test]
fn github_upload_says_which_token_it_needs_when_the_repository_lookup_is_refused() {
    let env = github();
    env.write("a.png", "png");
    env.fail_call_with(
        &["api", "--method", "GET", "repos/o/r"],
        "gh: Resource not accessible by integration (HTTP 403)",
    );
    let message = err(&env, &["upload", "a.png"]);
    assert!(message.contains("need a user token"), "{message}");
}

#[test]
fn github_upload_refuses_an_enterprise_host_before_any_call() {
    let env = setup("https://ghe.example.org/o/r.git");
    env.write_repo_config(
        "[[tracker]]\nforge = \"github\"\nhost = \"ghe.example.org\"\nrepo = \"o/r\"\n",
    );
    env.write("a.png", "png");
    let message = err(&env, &["upload", "a.png"]);
    assert!(message.contains("only on github.com"), "{message}");
    assert!(
        env.forge_calls().iter().all(|call| !call.contains("api")),
        "{:?}",
        env.forge_calls()
    );
}

#[test]
fn gitlab_upload_posts_a_form_and_prints_markdown() {
    let env = gitlab();
    env.write("a.png", "png");
    let file = absolute(&env, "a.png");
    let form = format!("file=@{file}");
    env.respond(
        &["api", "-X", "POST", "projects/g%2Fp/uploads", "--form", &form],
        r#"{"alt": "a", "url": "/uploads/x/a.png", "full_path": "/-/project/1/uploads/x/a.png", "markdown": "![a](/uploads/x/a.png)"}"#,
    );
    assert_eq!(
        ok(&env, &["upload", "a.png"]),
        json!([{
            "file": file,
            "url": "https://gitlab.com/-/project/1/uploads/x/a.png",
            "markdown": "![a](/uploads/x/a.png)",
        }])
    );
}

#[test]
fn upload_checks_every_file_before_the_first_call() {
    let env = github();
    env.write("ok.png", "png");
    env.write("notes.txt", "text");
    env.write("empty.png", "");
    std::fs::create_dir(env.repo.join("dir.png")).unwrap();
    for (bad, wanted, code) in [
        ("notes.txt", "not an image type", 2),
        ("missing.png", "missing.png", 6),
        ("empty.png", "is empty", 6),
        ("dir.png", "is not a file", 6),
    ] {
        let message = failed_with(&env, code, &["upload", "ok.png", bad]);
        assert!(message.contains(wanted), "{bad}: {message}");
        assert!(message.contains(bad), "{bad}: {message}");
    }
    assert!(env.forge_calls().is_empty());
}

#[test]
fn upload_prints_the_finished_images_when_a_later_one_fails() {
    let env = gitlab();
    env.write("a.png", "png");
    env.write("b.png", "png");
    let form = format!("file=@{}", absolute(&env, "a.png"));
    env.respond(
        &["api", "-X", "POST", "projects/g%2Fp/uploads", "--form", &form],
        r#"{"url": "/uploads/x/a.png", "full_path": "/-/project/1/uploads/x/a.png", "markdown": "![a](/uploads/x/a.png)"}"#,
    );
    let output = pr(&env, &["upload", "a.png", "b.png"]);
    assert_eq!(output.status.code(), Some(6));
    let printed: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(printed.as_array().unwrap().len(), 1);
    assert_eq!(printed[0]["markdown"], "![a](/uploads/x/a.png)");
    let message = output.stderr_text();
    assert!(message.contains("upload of b.png failed"), "{message}");
}

const GL_UPLOADED: &str = r#"{"url": "/uploads/x/a.png", "full_path": "/-/project/1/uploads/x/a.png", "markdown": "![a](/uploads/x/a.png)"}"#;

fn gl_upload_args(file: &str) -> Vec<String> {
    vec![
        "api".to_owned(),
        "-X".to_owned(),
        "POST".to_owned(),
        "projects/g%2Fp/uploads".to_owned(),
        "--form".to_owned(),
        format!("file=@{file}"),
    ]
}

#[test]
fn upload_names_and_types_a_symlink_by_the_link_not_its_target() {
    let env = gitlab();
    env.write("blob", "png");
    std::os::unix::fs::symlink(env.repo.join("blob"), env.repo.join("shot.png")).unwrap();
    let link = std::fs::canonicalize(&env.repo)
        .unwrap()
        .join("shot.png")
        .display()
        .to_string();
    let args = gl_upload_args(&link);
    env.respond(
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        GL_UPLOADED,
    );
    assert_eq!(ok(&env, &["upload", "shot.png"])[0]["file"], link);
}

#[test]
fn gitlab_upload_without_a_full_path_fails_instead_of_guessing_an_address() {
    let env = gitlab();
    env.write("a.png", "png");
    let args = gl_upload_args(&absolute(&env, "a.png"));
    env.respond(
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        r#"{"url": "/uploads/x/a.png", "markdown": "![a](/uploads/x/a.png)"}"#,
    );
    let message = err(&env, &["upload", "a.png"]);
    assert!(message.contains("did not return"), "{message}");
}

#[test]
fn upload_names_a_logged_out_glab_as_other_commands_do() {
    let env = gitlab();
    env.write("a.png", "png");
    let args = gl_upload_args(&absolute(&env, "a.png"));
    env.fail_call_with(
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        "glab: 401 Unauthorized (HTTP 401)",
    );
    let message = err(&env, &["upload", "a.png"]);
    assert!(
        message.contains("glab auth login --hostname gitlab.com"),
        "{message}"
    );
    assert!(message.contains("upload of a.png failed"), "{message}");
}

#[test]
fn github_upload_looks_the_repository_up_once_for_many_images() {
    let env = github();
    env.write("a.png", "png");
    env.write("b.png", "png");
    env.respond(&["api", "--method", "GET", "repos/o/r"], r#"{"id": 42}"#);
    for name in ["a.png", "b.png"] {
        let url = format!(
            "https://uploads.github.com/user-attachments/assets?name={name}&content_type=image%2Fpng&repository_id=42"
        );
        let file = absolute(&env, name);
        env.respond(
            &gh_upload_args(&url, &file),
            &format!(r#"{{"url": "https://github.com/user-attachments/assets/{name}"}}"#),
        );
    }
    assert_eq!(
        ok(&env, &["upload", "a.png", "b.png"])
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let lookups = env
        .forge_calls()
        .iter()
        .filter(|call| call.ends_with("api --method GET repos/o/r"))
        .count();
    assert_eq!(lookups, 1, "{:?}", env.forge_calls());
}

/// Whether any call the fake forge saw was a write.
fn wrote(env: &Env) -> bool {
    env.forge_calls().iter().any(|call| {
        (call.contains("--method") && !call.contains("--method GET")) || call.contains("mutation")
    })
}

#[test]
fn create_dry_run_prints_the_request_and_sends_nothing() {
    let env = github();
    gh_list(&env, "feat", &[]);
    let out = ok(
        &env,
        &["create", "--title", "T", "--body", "B", "--dry-run"],
    );
    assert_eq!(out["dry_run"], true, "{out}");
    let write = &out["writes"][0];
    assert!(
        write["call"].to_string().contains("repos/o/r/pulls"),
        "{out}"
    );
    assert_eq!(
        write["input"],
        json!({"title": "T", "body": "B", "head": "feat", "base": "main", "draft": false})
    );
    assert!(!wrote(&env), "{:?}", env.forge_calls());
}

#[test]
fn create_dry_run_still_refuses_a_branch_that_has_a_pr() {
    let env = github();
    gh_list(&env, "feat", &[node(5, &json!({}))]);
    err(&env, &["create", "--title", "T", "--dry-run"]);
    assert!(!wrote(&env));
}

#[test]
fn merge_dry_run_checks_the_head_guard_and_sends_nothing() {
    let env = github();
    gh_view(&env, 7, &json!({}));
    let out = ok(
        &env,
        &[
            "merge",
            "7",
            "--sha",
            SHA,
            "--method",
            "squash",
            "--dry-run",
        ],
    );
    assert_eq!(
        out["writes"][0]["input"],
        json!({"sha": SHA, "merge_method": "squash"})
    );
    assert!(!wrote(&env));
    err(
        &env,
        &["merge", "7", "--sha", "fedcba9876543210", "--dry-run"],
    );
}

#[test]
fn edit_dry_run_lists_each_request_it_would_send() {
    let env = github();
    gh_view(&env, 7, &json!({}));
    let out = ok(
        &env,
        &["edit", "7", "--title", "New", "--draft", "--dry-run"],
    );
    let writes = out["writes"].as_array().unwrap();
    assert_eq!(writes.len(), 2, "{out}");
    assert_eq!(writes[0]["input"], json!({"title": "New"}));
    assert!(!wrote(&env));
}

#[test]
fn auto_merge_off_dry_run_records_no_paused_method() {
    let env = github();
    gh_view(
        &env,
        7,
        &json!({"autoMergeRequest": {"mergeMethod": "REBASE"}}),
    );
    let out = ok(&env, &["auto-merge", "off", "7", "--dry-run"]);
    assert_eq!(out["dry_run"], true, "{out}");
    assert_eq!(out["writes"].as_array().unwrap().len(), 1, "{out}");
    assert!(!env.path("state/agents/pr/auto-merge.json").exists());
    assert!(!wrote(&env));
}

/// Whether a call after the first `from` the fake forge saw was a write sent with `-X`, as
/// `glab` and `tea` send them.
fn wrote_with_x(env: &Env, from: usize) -> bool {
    env.forge_calls()
        .iter()
        .skip(from)
        .any(|call| call.contains("-X ") && !call.contains("-X GET"))
}

#[test]
fn upload_dry_run_sends_no_upload_request() {
    let env = gitlab();
    env.write("a.png", "png");
    let out = ok(&env, &["upload", "a.png", "--dry-run"]);
    assert_eq!(out["dry_run"], true, "{out}");
    assert!(
        out["writes"][0]["call"]
            .to_string()
            .contains("projects/g%2Fp/uploads"),
        "{out}"
    );
    assert!(!wrote_with_x(&env, 0), "{:?}", env.forge_calls());
    let env = github();
    env.write("a.png", "png");
    env.respond(&["api", "--method", "GET", "repos/o/r"], r#"{"id": 42}"#);
    let out = ok(&env, &["upload", "a.png", "--dry-run"]);
    assert_eq!(out["dry_run"], true, "{out}");
    assert!(!wrote(&env), "{:?}", env.forge_calls());
}

#[test]
fn forgejo_upload_dry_run_is_still_refused() {
    let env = forgejo();
    env.write("a.png", "png");
    let message = err(&env, &["upload", "a.png", "--dry-run"]);
    assert!(
        message.contains("Forgejo can attach an image only to"),
        "{message}"
    );
}

#[test]
fn gitlab_auto_merge_on_dry_run_records_and_sends_nothing() {
    let env = gitlab();
    let mr = format!("{GL_MRS}/3");
    let mr_state = |auto: bool| {
        gl_mr(
            &json!({"draft": false, "merge_when_pipeline_succeeds": auto, "detailed_merge_status": "mergeable"}),
        )
    };
    gl_get(&env, &mr, &mr_state(true));
    env.respond_nth(&["api", "-X", "GET", &mr], 2, &mr_state(false));
    env.fail_call_with(
        &[
            "api",
            "-X",
            "GET",
            "projects/g%2Fp/merge_trains/merge_requests/3",
        ],
        "glab: 404 Not Found (HTTP 404)",
    );
    env.respond(&["api", "-X", "POST", GL_CANCEL], "{}");
    ok(&env, &["auto-merge", "off", "3"]);
    let record = std::fs::read_to_string(env.path("state/agents/pr/auto-merge.json")).unwrap();
    env.reset_calls();
    let before = env.forge_calls().len();
    gl_get(&env, &mr, &mr_state(false));
    let out = ok(&env, &["auto-merge", "on", "3", "--dry-run"]);
    assert_eq!(out["dry_run"], true, "{out}");
    assert_eq!(out["writes"].as_array().unwrap().len(), 1, "{out}");
    assert!(!wrote_with_x(&env, before), "{:?}", env.forge_calls());
    assert_eq!(
        std::fs::read_to_string(env.path("state/agents/pr/auto-merge.json")).unwrap(),
        record
    );
}

#[test]
fn forgejo_auto_merge_on_dry_run_records_and_sends_nothing() {
    let env = forgejo();
    fj_view(&env, 7, &json!({}));
    fj_merge_route(&env);
    ok(
        &env,
        &["merge", "7", "--sha", SHA, "--method", "squash", "--auto"],
    );
    let delete = tea_bodyless("DELETE", &format!("{FJ_PULLS}/7/merge"));
    env.respond(&strs(&delete), "");
    ok(&env, &["auto-merge", "off", "7"]);
    let record = fj_record(&env);
    env.reset_calls();
    let before = env.forge_calls().len();
    let out = ok(&env, &["auto-merge", "on", "7", "--dry-run"]);
    assert_eq!(out["dry_run"], true, "{out}");
    assert_eq!(out["writes"].as_array().unwrap().len(), 1, "{out}");
    assert_eq!(out["writes"][0]["input"]["Do"], "squash", "{out}");
    assert!(!wrote_with_x(&env, before), "{:?}", env.forge_calls());
    assert_eq!(fj_record(&env), record);
}

#[test]
fn a_dry_run_is_refused_with_local() {
    let env = github();
    usage_err(
        &env,
        &["--local", "merge", "feat", "--sha", SHA, "--dry-run"],
    );
}

fn gh_rest(env: &Env, method: &str, route: &str) {
    env.respond(&["api", "--method", method, route, "--input", "-"], "{}");
}

#[test]
fn github_close_and_reopen_patch_the_pull_state() {
    let env = github();
    gh_view(&env, 7, &json!({}));
    gh_rest(&env, "PATCH", "repos/o/r/pulls/7");
    ok(&env, &["close", "7"]);
    gh_view(&env, 7, &json!({"state": "CLOSED"}));
    ok(&env, &["reopen", "7"]);
    let sent = inputs(&env);
    assert_eq!(sent[0].1, json!({"state": "closed"}));
    assert_eq!(sent[1].1, json!({"state": "open"}));
}

#[test]
fn closing_a_closed_pr_writes_nothing_and_a_merged_one_is_refused() {
    let env = github();
    gh_view(&env, 7, &json!({"state": "CLOSED"}));
    assert_eq!(ok(&env, &["close", "7"])["state"], "closed");
    gh_view(&env, 7, &json!({}));
    assert_eq!(ok(&env, &["reopen", "7"])["state"], "open");
    assert!(env.forge_inputs().is_empty());
    gh_view(&env, 7, &json!({"state": "MERGED"}));
    assert!(err(&env, &["close", "7"]).contains("is merged"));
    assert!(err(&env, &["reopen", "7"]).contains("is merged"));
    assert!(env.forge_inputs().is_empty());
}

#[test]
fn github_comment_posts_to_the_issue_route() {
    let env = github();
    gh_view(&env, 7, &json!({}));
    gh_rest(&env, "POST", "repos/o/r/issues/7/comments");
    let shown = ok(&env, &["comment", "7", "--body", "Looks good"]);
    assert_eq!(shown["commented"], true);
    assert_eq!(shown["number"], 7);
    assert_eq!(inputs(&env)[0].1, json!({"body": "Looks good"}));
    assert!(usage_err(&env, &["comment", "7", "--body", "  "]).contains("empty"));
}

#[test]
fn github_ready_marks_only_a_draft() {
    let env = github();
    gh_view(&env, 7, &json!({"isDraft": true}));
    env.respond(
        &["api", "graphql", "-f", "query=PrDraft", "-f", "id=PR_node"],
        "{}",
    );
    ok(&env, &["ready", "7"]);
    gh_view(&env, 7, &json!({}));
    ok(&env, &["ready", "7"]);
    let calls = env.forge_calls().join("\n");
    assert_eq!(calls.matches("query=PrDraft").count(), 1);
}

#[test]
fn gitlab_close_reopen_and_comment() {
    let env = gitlab();
    let path = format!("{GL_MRS}/3");
    let opened = json!({"state": "opened", "merge_when_pipeline_succeeds": false});
    gl_get(&env, &path, &gl_mr(&opened));
    gl_put(&env, &path);
    ok(&env, &["close", "3"]);
    gl_get(
        &env,
        &path,
        &gl_mr(&json!({"state": "closed", "merge_when_pipeline_succeeds": false})),
    );
    ok(&env, &["reopen", "3"]);
    let mut post = vec!["api", "-X", "POST", "projects/g%2Fp/merge_requests/3/notes"];
    post.extend(GL_WRITE);
    env.respond(&post, "{}");
    ok(&env, &["comment", "3", "--body", "Hello"]);
    let sent = inputs(&env);
    assert_eq!(sent[0].1, json!({"state_event": "close"}));
    assert_eq!(sent[1].1, json!({"state_event": "reopen"}));
    assert_eq!(sent[2].1, json!({"body": "Hello"}));
}

#[test]
fn forgejo_close_comment_and_ready() {
    let env = forgejo();
    fj_view(&env, 7, &json!({}));
    fj_write(&env, "PATCH", &format!("{FJ_PULLS}/7"), &json!({}));
    ok(&env, &["close", "7"]);
    fj_write(&env, "POST", "repos/o/r/issues/7/comments", &json!({}));
    ok(&env, &["comment", "7", "--body", "Hello"]);
    fj_view(&env, 7, &json!({"title": "WIP: Add a"}));
    ok(&env, &["ready", "7"]);
    let sent = inputs(&env);
    assert_eq!(sent[0].1, json!({"state": "closed"}));
    assert_eq!(sent[1].1, json!({"body": "Hello"}));
    assert_eq!(sent[2].1, json!({"title": "Add a"}));
}

#[test]
fn close_reopen_comment_and_ready_take_a_dry_run() {
    let env = github();
    gh_view(&env, 7, &json!({"isDraft": true}));
    for args in [
        &["close", "7", "--dry-run"][..],
        &["comment", "7", "--body", "x", "--dry-run"],
        &["ready", "7", "--dry-run"],
    ] {
        let out = ok(&env, args);
        assert_eq!(out["dry_run"], true, "{args:?}: {out}");
        assert_eq!(
            out["writes"].as_array().unwrap().len(),
            1,
            "{args:?}: {out}"
        );
    }
    gh_view(&env, 7, &json!({"state": "CLOSED"}));
    let out = ok(&env, &["reopen", "7", "--dry-run"]);
    assert_eq!(out["writes"].as_array().unwrap().len(), 1, "{out}");
    assert!(!wrote(&env));
}

#[test]
fn a_local_pr_refuses_close_reopen_comment_and_ready() {
    let env = github();
    for args in [
        &["close", "feat"][..],
        &["reopen", "feat"],
        &["comment", "feat", "--body", "x"],
        &["ready", "feat"],
    ] {
        let mut all = vec!["--local"];
        all.extend(args);
        let message = err(&env, &all);
        assert!(message.contains("is not available"), "{args:?}: {message}");
    }
}

fn numbers_of(rows: &Value) -> Vec<u64> {
    rows["prs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["number"].as_u64().unwrap())
        .collect()
}

#[test]
fn an_author_with_whitespace_is_a_usage_error_on_every_forge() {
    for env in [github(), gitlab(), forgejo()] {
        let output = env
            .bin(&env.repo)
            .args(["pr", "list", "--author", "alice is:closed"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stderr_text().contains("whitespace"));
        assert!(env.forge_calls().is_empty());
    }
}

#[test]
fn github_list_sends_the_author_and_every_label_to_the_search() {
    let env = github();
    env.respond(
        &[
            "api",
            "graphql",
            "-f",
            "query=PrRepo",
            "-f",
            "owner=o",
            "-f",
            "name=r",
        ],
        r#"{"data":{"repository":{"nameWithOwner":"o/r"}}}"#,
    );
    // Only this exact search is answered, so the filters MUST be in it.
    env.respond(
        &[
            "api",
            "graphql",
            "-f",
            "query=PrSearch",
            "-f",
            r#"q=is:pr repo:o/r author:other label:"bug" label:"good first" sort:created-desc is:open head:feat"#,
        ],
        &format!(
            r#"{{"data":{{"search":{{"nodes":[{}]}}}}}}"#,
            node(
                2,
                &json!({"author": {"login": "Other"}, "labels": {"nodes": [{"name": "bug"}, {"name": "good first"}]}})
            )
        ),
    );
    let rows = ok(
        &env,
        &[
            "list",
            "--branch",
            "feat",
            "--author",
            "other",
            "--label",
            "bug,good first",
        ],
    );
    assert_eq!(numbers_of(&rows), [2]);
}

#[test]
fn gitlab_list_sends_the_author_and_every_label_to_the_host() {
    let env = gitlab();
    let mr = gl_mr(&json!({
        "merge_when_pipeline_succeeds": false,
        "author": {"username": "other"},
        "labels": ["bug", "good first"],
    }));
    gl_get(
        &env,
        &format!("{GL_MRS}{GL_LIST}&author_username=other&labels=bug,good%20first"),
        &format!("[{mr}]"),
    );
    let rows = ok(
        &env,
        &["list", "--author", "other", "--label", "bug,good first"],
    );
    assert_eq!(numbers_of(&rows), [3]);
}

#[test]
fn forgejo_list_filters_every_page_before_keeping_the_newest_100() {
    let env = forgejo();
    let path = format!("{FJ_PULLS}?state=open");
    // The author and the label are on the last of 150 pull requests only.
    let wanted = json!({"user": {"login": "Old"}, "labels": [{"name": "bug"}, {"name": "ui"}]});
    let items: Vec<Value> = (1..=150_u64)
        .map(|number| {
            fj_pr(
                number,
                &if number == 150 {
                    wanted.clone()
                } else {
                    json!({"labels": [{"name": "bug"}]})
                },
            )
        })
        .collect();
    forgejo::respond_list(&env, &path, &items);
    let by_author = ok(&env, &["list", "--author", "old"]);
    assert_eq!(numbers_of(&by_author), [150]);
    let by_label = ok(&env, &["list", "--label", "ui"]);
    assert_eq!(numbers_of(&by_label), [150]);
    // A host that matches labels without case keeps the row.
    let by_case = ok(&env, &["list", "--label", "UI"]);
    assert_eq!(numbers_of(&by_case), [150]);
    let none = ok(&env, &["list", "--label", "bug,ui", "--author", "nobody"]);
    assert!(numbers_of(&none).is_empty());
}
