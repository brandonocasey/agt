//! `agt branch check` (its `pushed` and `landable` checks) against a local bare repository as origin (reached through
//! `insteadOf`, so `origin` reads as a GitHub URL) and the fake `gh` and `tea`.

use std::process::Output;

use serde_json::{Value, json};

use crate::support::forge::argv::tea_get;
use crate::support::forge::forgejo;
use crate::support::forge::pull::{forgejo_pull as forgejo_pull_json, github_pull};
use crate::support::{Env, OutputText, strs};

struct Site {
    env: Env,
}

impl Site {
    /// A repository with `main` pushed to a bare origin, and the branch `topic` on it.
    fn new() -> Self {
        Self::at("git@github.com:acme/app.git")
    }

    /// Like [`Site::new`], with origin at `url`.
    fn at(url: &str) -> Self {
        let env = Env::new();
        env.bare_origin(url);
        env.git(&["checkout", "-q", "-b", "topic"]);
        Self { env }
    }

    fn agt(&self, args: &[&str]) -> Output {
        self.env
            .bin(&self.env.repo)
            .arg("branch")
            .args(args)
            .output()
            .unwrap()
    }

    /// The JSON report and exit code of `agt branch <args>`.
    fn report(&self, args: &[&str]) -> (Value, i32) {
        let output = self.agt(args);
        let code = output.status.code().unwrap();
        assert!(
            code == 0 || code > 3,
            "agt branch {args:?}: {}",
            output.stderr_text()
        );
        (serde_json::from_slice(&output.stdout).unwrap(), code)
    }

    /// The `pushed` check's report and the exit code of `agt branch check --checks pushed`.
    fn pushed(&self, args: &[&str]) -> (Value, i32) {
        self.single("pushed", args)
    }

    /// The `landable` check's report and the exit code of `agt branch check --checks landable`.
    fn landable(&self, args: &[&str]) -> (Value, i32) {
        self.single("landable", args)
    }

    fn single(&self, check: &str, args: &[&str]) -> (Value, i32) {
        let mut all = vec!["check"];
        all.extend_from_slice(args);
        all.extend(["--checks", check]);
        let (report, code) = self.report(&all);
        (report["checks"][check]["report"].clone(), code)
    }

    fn commit(&self, file: &str) -> String {
        self.env.write(file, file);
        self.env.commit_all(file)
    }

    /// Answers the fake `gh` for the PRs of `topic`.
    fn pulls(&self, nodes: &[Value]) {
        self.pulls_in("app", nodes);
    }

    /// Answers the fake `gh` for the PRs of `topic` in the repository `acme/<name>`.
    fn pulls_in(&self, name: &str, nodes: &[Value]) {
        let name = format!("name={name}");
        let body = json!({"data": {"repository": {"pullRequests": {
            "pageInfo": {"hasNextPage": false, "endCursor": null},
            "nodes": nodes,
        }}}});
        self.env.respond(
            &[
                "api",
                "graphql",
                "-f",
                "owner=acme",
                "-f",
                &name,
                "-f",
                "branch=topic",
                "-f",
                "query=LandedPulls",
            ],
            &body.to_string(),
        );
    }

    /// Answers the fake `gh` for the checks of PR 7; `rollup` entries make a check run exist.
    fn checks(&self, head: &str, rollup: usize) {
        self.checks_in("app", head, rollup);
    }

    fn checks_in(&self, name: &str, head: &str, rollup: usize) {
        let name = format!("name={name}");
        let nodes: Vec<Value> = (0..rollup)
            .map(|_| json!({"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS", "isRequired": true}))
            .collect();
        let body = json!({"data": {"repository": {"pullRequest": {
            "number": 7, "url": "u", "state": "OPEN", "mergedAt": null, "closed": false,
            "headRefOid": head,
            "commits": {"nodes": [{"commit": {"statusCheckRollup": {"contexts": {
                "pageInfo": {"hasNextPage": false, "endCursor": null},
                "nodes": nodes,
            }}}}]},
        }}}});
        self.env.respond(
            &[
                "api",
                "graphql",
                "-f",
                "owner=acme",
                "-f",
                &name,
                "-F",
                "number=7",
                "-f",
                "query=PullChecks",
            ],
            &body.to_string(),
        );
    }
}

fn pull(head: &str) -> Value {
    github_pull(7, json!({"headRefOid": head}))
}

#[test]
fn pushed_equal_without_a_pull_request_exits_zero() {
    let site = Site::new();
    site.pulls(&[]);
    let tip = site.commit("a");
    site.env.git(&["push", "-q", "origin", "topic"]);
    site.env.write("dirty.txt", "x");
    let (report, code) = site.pushed(&[]);
    assert_eq!(code, 0);
    assert_eq!(report["state"], "equal");
    assert_eq!(report["remote_commit"], tip);
    assert_eq!(report["uncommitted"], 1);
    assert_eq!(report["pr"], Value::Null);
}

#[test]
fn pushed_counts_a_rename_once_and_an_edit_git_status_hides() {
    let site = Site::new();
    site.pulls(&[]);
    site.env.write("old.txt", "one\ntwo\nthree\n");
    site.env.write("hidden.txt", "h\n");
    site.env.git(&["add", "-A"]);
    site.env.git(&["commit", "-q", "-m", "files"]);
    site.env.git(&["push", "-q", "origin", "topic"]);
    site.env.git(&["mv", "old.txt", "new.txt"]);
    let (report, _) = site.pushed(&[]);
    assert_eq!(report["uncommitted"], 1);
    site.env
        .git(&["update-index", "--skip-worktree", "hidden.txt"]);
    site.env.write("hidden.txt", "changed\n");
    let (report, _) = site.pushed(&[]);
    assert_eq!(report["uncommitted"], 2);
}

#[test]
fn pushed_counts_a_staged_path_once_when_its_worktree_edit_is_hidden() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        for name in ["config.txt", "quoted \" -> \n.txt"] {
            let site = Site::new();
            site.pulls(&[]);
            site.env.write(name, "staged\n");
            site.env.git(&["add", "--", name]);
            site.env.git(&["update-index", flag, "--", name]);
            site.env.write(name, "hidden\n");
            let (report, _) = site.pushed(&[]);
            assert_eq!(report["uncommitted"], 1, "{flag}: {name:?}");
        }
    }
}

#[test]
fn pushed_skips_a_worktree_whose_directory_is_gone() {
    let site = Site::new();
    site.pulls(&[]);
    site.commit("a");
    site.env.git(&["push", "-q", "origin", "topic"]);
    site.env.git(&["checkout", "-q", "main"]);
    let tree = site.env.path("gone-tree");
    site.env
        .git(&["worktree", "add", "-q", tree.to_str().unwrap(), "topic"]);
    std::fs::remove_dir_all(&tree).unwrap();
    let (report, code) = site.pushed(&["topic"]);
    assert_eq!(code, 0);
    assert_eq!(report["state"], "equal");
    assert_eq!(report["uncommitted"], Value::Null);
}

#[test]
fn a_failed_pick_exits_6_even_when_the_check_would_exit_4() {
    let site = Site::new();
    site.pulls(&[]);
    let output = site.agt(&["check", "--checks", "pushed", "--pick", "checks.nope"]);
    assert_eq!(output.status.code(), Some(6), "{}", output.stderr_text());
    let picked = site.agt(&[
        "check",
        "--checks",
        "pushed",
        "--pick",
        "checks.pushed.status",
    ]);
    assert_eq!(picked.status.code(), Some(4));
}

#[test]
fn pushed_counts_ahead_behind_diverged_and_missing() {
    let site = Site::new();
    site.pulls(&[]);
    let (report, code) = site.pushed(&[]);
    assert_eq!((report["state"].as_str(), code), (Some("missing"), 4));
    assert_eq!(report["remote_commit"], Value::Null);

    site.commit("a");
    site.env.git(&["push", "-q", "origin", "topic"]);
    site.commit("b");
    let (report, code) = site.pushed(&["topic"]);
    assert_eq!((report["state"].as_str(), code), (Some("ahead"), 4));
    assert_eq!(
        (report["ahead"].clone(), report["behind"].clone()),
        (json!(1), json!(0))
    );

    site.env.git(&["reset", "-q", "--hard", "HEAD~2"]);
    let (report, _) = site.pushed(&[]);
    assert_eq!(report["state"], "behind");
    assert_eq!(report["behind"], 1);

    site.commit("c");
    let (report, code) = site.pushed(&[]);
    assert_eq!((report["state"].as_str(), code), (Some("diverged"), 4));
    assert_eq!(
        (report["ahead"].clone(), report["behind"].clone()),
        (json!(1), json!(1))
    );
}

#[test]
fn pushed_reports_a_pull_request_head_and_its_checks() {
    let site = Site::new();
    let tip = site.commit("a");
    site.env.git(&["push", "-q", "origin", "topic"]);
    site.pulls(&[pull(&tip)]);
    site.checks(&tip, 1);
    let (report, code) = site.pushed(&[]);
    assert_eq!(code, 0);
    assert_eq!(report["pr"]["head_matches"], true);
    assert_eq!(
        report["pr"]["pipeline"],
        json!({"sha": tip, "exists": true})
    );

    let stale = "b".repeat(40);
    site.pulls(&[pull(&stale)]);
    site.checks(&stale, 0);
    let (report, code) = site.pushed(&[]);
    assert_eq!(code, 4);
    assert_eq!(report["state"], "equal");
    assert_eq!(report["pr"]["head_matches"], false);
    assert_eq!(report["pr"]["pipeline"]["exists"], false);
}

#[test]
fn pushed_keeps_the_pull_request_when_only_the_checks_query_fails() {
    let site = Site::new();
    site.commit("a");
    site.env.git(&["push", "-q", "origin", "topic"]);
    let stale = "b".repeat(40);
    site.pulls(&[pull(&stale)]);
    // No answer is registered for the checks query, so the fake `gh` fails it.
    let output = site.agt(&["check", "--checks", "pushed"]);
    assert_eq!(output.status.code(), Some(4));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let report = report["checks"]["pushed"]["report"].clone();
    assert_eq!(report["pr"]["head_matches"], false);
    assert_eq!(report["pr"]["head"], stale);
    assert_eq!(report["pr"]["pipeline"]["exists"], Value::Null);
    let stderr = output.stderr_text();
    assert!(
        stderr.contains("warning: pipeline lookup failed"),
        "{stderr}"
    );
}

const FORGEJO_ORIGIN: &str = "git@codeberg.org:acme/app.git";

/// A Forgejo site with tea logged in and the pull requests of `acme/app` answered as `pulls`.
fn forgejo_site(pulls: &[Value]) -> Site {
    let site = Site::at(FORGEJO_ORIGIN);
    forgejo::logins(&site.env);
    forgejo_pulls(&site, pulls);
    site
}

/// Answers the pull requests of `acme/app`, all open, to the open listing and to the full one.
fn forgejo_pulls(site: &Site, pulls: &[Value]) {
    for state in ["open", "all"] {
        site.env.respond(
            &strs(&tea_get(&format!("repos/acme/app/pulls?state={state}"))),
            &Value::Array(pulls.to_vec()).to_string(),
        );
    }
}

fn forgejo_pull(head: &str) -> Value {
    forgejo_pull_json(
        7,
        json!({"head": {"ref": "topic", "sha": head, "repo": {"full_name": "acme/app"}}}),
    )
}

/// Answers the combined status of `head` with `count` statuses.
fn forgejo_statuses(site: &Site, head: &str, count: usize) {
    let statuses: Vec<Value> = (0..count)
        .map(|index| json!({"context": format!("ci/{index}"), "status": "success"}))
        .collect();
    site.env.respond(
        &strs(&tea_get(&format!("repos/acme/app/commits/{head}/status"))),
        &json!({"statuses": statuses}).to_string(),
    );
}

#[test]
fn pushed_reports_a_forgejo_pull_request_head_and_whether_its_head_has_statuses() {
    let site = forgejo_site(&[]);
    let tip = site.commit("a");
    site.env.git(&["push", "-q", "origin", "topic"]);
    forgejo_pulls(&site, &[forgejo_pull(&tip)]);
    forgejo_statuses(&site, &tip, 1);
    let (report, code) = site.pushed(&[]);
    assert_eq!(code, 0);
    assert_eq!(report["pr"]["number"], 7);
    assert_eq!(report["pr"]["head_matches"], true);
    assert_eq!(
        report["pr"]["pipeline"],
        json!({"sha": tip, "exists": true})
    );

    let stale = "b".repeat(40);
    forgejo_pulls(&site, &[forgejo_pull(&stale)]);
    forgejo_statuses(&site, &stale, 0);
    let (report, code) = site.pushed(&[]);
    assert_eq!(code, 4);
    assert_eq!(report["pr"]["head_matches"], false);
    assert_eq!(report["pr"]["pipeline"]["exists"], false);
}

#[test]
fn pushed_keeps_a_forgejo_pull_request_when_only_the_status_query_fails() {
    let stale = "b".repeat(40);
    let site = forgejo_site(&[forgejo_pull(&stale)]);
    site.commit("a");
    site.env.git(&["push", "-q", "origin", "topic"]);
    let output = site.agt(&["check", "--checks", "pushed"]);
    assert_eq!(output.status.code(), Some(4));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let report = &report["checks"]["pushed"]["report"];
    assert_eq!(report["pr"]["head"], stale);
    assert_eq!(report["pr"]["pipeline"]["exists"], Value::Null);
    let stderr = output.stderr_text();
    assert!(
        stderr.contains("warning: pipeline lookup failed"),
        "{stderr}"
    );
}

#[test]
fn pushed_prints_the_git_state_when_tea_has_no_login_or_is_missing() {
    let site = Site::at(FORGEJO_ORIGIN);
    site.commit("a");
    site.env.git(&["push", "-q", "origin", "topic"]);
    let missing = site.env.path("no-such-tea");
    for (tea, cause) in [
        (None, "tea has no login for codeberg.org"),
        (Some(&missing), "run tea: No such file"),
    ] {
        let mut command = site.env.bin(&site.env.repo);
        command.args(["branch", "check", "--checks", "pushed"]);
        if let Some(tea) = tea {
            command.env("AGT_TEA_BIN", tea);
        }
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(0));
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        let report = &report["checks"]["pushed"]["report"];
        assert_eq!(report["state"], "equal");
        assert_eq!(report["pr"], Value::Null);
        let stderr = output.stderr_text();
        assert!(stderr.contains("warning: PR/MR lookup failed"), "{stderr}");
        assert!(stderr.contains(cause), "{stderr}");
    }
}

#[test]
fn landable_reports_counts_and_commits_already_in_the_target() {
    let site = Site::new();
    let picked = site.commit("a");
    site.commit("b");
    site.env.git(&["checkout", "-q", "main"]);
    site.commit("m");
    site.env.git(&["cherry-pick", &picked]);
    let main = site.commit("n");
    site.env.git(&["push", "-q", "origin", "main"]);
    site.env.git(&["checkout", "-q", "topic"]);
    let (report, code) = site.landable(&[]);
    assert_eq!(code, 0);
    assert_eq!(report["target"], "origin/main");
    assert_eq!(report["target_commit"], main);
    assert_eq!(
        (report["ahead"].clone(), report["behind"].clone()),
        (json!(2), json!(3))
    );
    assert_eq!(report["conflicts"], json!([]));
    assert_eq!(report["already_in_target"], json!([picked]));
}

#[test]
fn landable_lists_conflicting_paths_against_an_explicit_target() {
    let site = Site::new();
    site.env.write("base.txt", "topic\n");
    site.env.commit_all("topic");
    site.env.git(&["checkout", "-q", "main"]);
    site.env.write("base.txt", "main\n");
    site.env.commit_all("main");
    site.env.git(&["checkout", "-q", "topic"]);
    let (report, code) = site.landable(&["topic", "--base", "main"]);
    assert_eq!(code, 5);
    assert_eq!(report["target"], "main");
    assert_eq!(report["conflicts"], json!(["base.txt"]));
    assert_eq!(report["already_in_target"], json!([]));
}

#[test]
fn landable_without_a_default_branch_names_its_own_flag() {
    let env = Env::new();
    env.git(&["symbolic-ref", "HEAD", "refs/heads/trunk"]);
    env.write("a.txt", "a");
    env.commit_all("a");
    let output = env
        .bin(&env.repo)
        .args(["branch", "check", "--checks", "landable"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(6));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let error = report["checks"]["landable"]["error"].as_str().unwrap();
    assert!(
        error.contains("no default branch found; pass --base"),
        "{error}"
    );
}

#[test]
fn pushed_prints_the_git_state_when_the_forge_lookup_fails() {
    let site = Site::new();
    site.commit("a");
    site.env.git(&["push", "-q", "origin", "topic"]);
    let missing = site.env.path("no-such-gh");
    let output = site
        .env
        .bin(&site.env.repo)
        .args(["branch", "check", "--checks", "pushed"])
        .env("AGT_GH_BIN", &missing)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let report = &report["checks"]["pushed"]["report"];
    assert_eq!(report["state"], "equal");
    assert_eq!(report["pr"], Value::Null);
    let stderr = output.stderr_text();
    assert!(stderr.contains("warning: PR/MR lookup failed"), "{stderr}");
    assert!(stderr.contains("run gh: No such file"), "{stderr}");
}

#[test]
fn pushed_fails_when_the_remote_cannot_be_read() {
    let site = Site::new();
    site.pulls(&[]);
    site.commit("a");
    std::fs::remove_dir_all(site.env.path("origin.git")).unwrap();
    for checks in ["pushed", "pushed,landable"] {
        let output = site.agt(&["check", "--checks", checks]);
        assert_eq!(output.status.code(), Some(6), "{checks}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        let error = report["checks"]["pushed"]["error"].as_str().unwrap();
        assert!(error.contains("cannot read origin"), "{checks}: {error}");
    }
}

#[test]
fn check_defaults_to_both_and_matches_each_selected_alone() {
    let site = Site::new();
    site.pulls(&[]);
    site.commit("a");
    site.env.git(&["push", "-q", "origin", "topic"]);
    let (pushed, _) = site.pushed(&[]);
    let (landable, _) = site.landable(&[]);
    let (report, code) = site.report(&["check"]);
    assert_eq!(code, 0);
    assert_eq!(report["status"], 0);
    assert_eq!(
        report["checks"]["pushed"],
        json!({"status": 0, "report": pushed})
    );
    assert_eq!(
        report["checks"]["landable"],
        json!({"status": 0, "report": landable})
    );
}

/// The `git ls-remote` and `git fetch` calls one `agt branch check <args>` made.
fn remote_calls(site: &Site, args: &[&str]) -> Vec<String> {
    let log = site.env.path("remote-calls.log");
    let path = site.env.git_wrapper(
        "count-bin",
        &format!(
            "case \" $* \" in\n*\" ls-remote \"*) echo ls-remote >> '{0}';;\n*\" fetch \"*) echo fetch >> '{0}';;\nesac\n",
            log.display()
        ),
    );
    let output = site
        .env
        .bin(&site.env.repo)
        .env("PATH", path)
        .arg("branch")
        .args(args)
        .output()
        .unwrap();
    assert!(
        output
            .status
            .code()
            .is_some_and(|code| code == 0 || code > 3)
    );
    let calls = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect();
    let _ = std::fs::remove_file(log);
    calls
}

/// Another fetch in the repository, such as a second `agt status`, replaces the shared FETCH_HEAD.
#[test]
fn a_fetch_by_another_process_does_not_change_the_answer() {
    let site = Site::new();
    site.pulls(&[]);
    site.commit("a");
    site.env.git(&["push", "-q", "origin", "topic"]);
    let tip = site.env.git(&["rev-parse", "topic"]);
    let path = site.env.git_wrapper(
        "race-bin",
        "if [ -z \"${RACING:-}\" ]; then case \" $* \" in *\" fetch \"*)\nexport RACING=1\ngit \"$@\" || exit\ngit -C \"$PWD\" fetch -q origin refs/heads/main\nexit;;\nesac; fi\n",
    );
    for checks in ["pushed", "pushed,landable"] {
        site.env
            .git(&["update-ref", "-d", "refs/remotes/origin/topic"]);
        let output = site
            .env
            .bin(&site.env.repo)
            .env("PATH", &path)
            .args(["branch", "check", "--checks", checks])
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        let pushed = &report["checks"]["pushed"];
        assert_eq!(pushed["report"]["remote_commit"], tip, "{checks}: {report}");
        assert_eq!(pushed["report"]["state"], "equal", "{checks}: {report}");
    }
    assert_eq!(site.env.git(&["for-each-ref", "refs/agt"]), "");
}

#[test]
fn check_fetches_once_and_only_for_a_commit_no_tracking_branch_holds() {
    let site = Site::new();
    site.pulls(&[]);
    site.commit("a");
    site.env.git(&["push", "-q", "origin", "topic"]);
    assert_eq!(remote_calls(&site, &["check"]), ["ls-remote"]);
    for tracking in ["refs/remotes/origin/topic", "refs/remotes/origin/main"] {
        let current = site.env.git(&["rev-parse", tracking]);
        let stale = site.env.git(&["commit-tree", "-m", "stale", "main^{tree}"]);
        for lose in [
            vec!["update-ref", "-d", tracking],
            vec!["update-ref", tracking, &stale],
        ] {
            site.env.git(&lose);
            assert_eq!(
                remote_calls(&site, &["check"]),
                ["ls-remote", "fetch"],
                "{lose:?}"
            );
        }
        site.env.git(&["update-ref", tracking, &current]);
    }
    // A branch the remote lacks costs no more.
    site.env.git(&["checkout", "-q", "-b", "local-only"]);
    assert_eq!(remote_calls(&site, &["check"]), ["ls-remote"]);
}

#[test]
fn check_run_alone_makes_no_more_remote_calls_than_before() {
    let site = Site::new();
    site.pulls(&[]);
    site.env.git(&["push", "-q", "origin", "topic"]);
    for check in ["pushed", "landable"] {
        assert_eq!(
            remote_calls(&site, &["check", "--checks", check]),
            ["ls-remote", "fetch"],
            "{check}"
        );
    }
}

/// Adds the remote `name` for the GitHub repository `acme/<repo>`, backed by a bare repository
/// that has `topic`.
fn add_tracker_remote(site: &Site, name: &str, repo: &str) {
    site.env
        .add_bare_remote(name, &format!("git@github.com:acme/{repo}.git"));
    site.env.git(&["push", "-q", name, "main", "topic"]);
}

#[test]
fn remote_picks_the_remote_and_the_tracker_the_pull_request_is_read_from() {
    let site = Site::new();
    add_tracker_remote(&site, "upstream", "up");
    let head = site.env.git(&["rev-parse", "topic"]);
    site.pulls(&[]);
    site.pulls_in("up", &[pull(&head)]);
    site.checks_in("up", &head, 1);
    let (report, code) = site.pushed(&["--remote", "upstream"]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["remote"], "upstream");
    assert_eq!(report["pr"]["number"], 7);
    let (report, _) = site.pushed(&["--remote", "github.com/acme/up"]);
    assert_eq!(report["remote"], "upstream");
    assert_eq!(report["pr"]["number"], 7);
    // Without --remote the origin tracker, which has no PR, is the one asked.
    let (report, _) = site.pushed(&[]);
    assert_eq!(report["remote"], "origin");
    assert_eq!(report["pr"], Value::Null);
}

#[test]
fn several_trackers_without_origin_need_remote_for_the_pushed_check() {
    let site = Site::new();
    add_tracker_remote(&site, "upstream", "up");
    add_tracker_remote(&site, "fork", "fork");
    site.env.git(&["remote", "remove", "origin"]);
    let output = site.agt(&["check", "--checks", "pushed"]);
    assert_eq!(output.status.code(), Some(6));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let error = report["checks"]["pushed"]["error"].as_str().unwrap();
    assert!(error.contains("pass --remote with"), "{error}");
    assert!(error.contains("`upstream` (github.com/acme/up)"), "{error}");
    assert!(error.contains("`fork` (github.com/acme/fork)"), "{error}");
    site.pulls_in("fork", &[]);
    let (report, code) = site.pushed(&["--remote", "fork"]);
    assert_eq!((code, report["remote"].clone()), (0, json!("fork")));
}

#[test]
fn check_selects_only_the_requested_checks_and_options() {
    let site = Site::new();
    site.pulls(&[]);
    let bare = site.env.path("origin.git");
    site.env
        .git(&["remote", "add", "backup", bare.to_str().unwrap()]);
    let (report, code) = site.report(&[
        "check", "topic", "--checks", "pushed", "--remote", "backup", "--base", "invalid",
    ]);
    assert_eq!(code, 4);
    assert_eq!(report["checks"].as_object().unwrap().len(), 1);
    assert_eq!(report["checks"]["pushed"]["status"], 4);
    assert_eq!(report["checks"]["pushed"]["report"]["remote"], "backup");
    let (report, code) = site.report(&[
        "check", "--checks", "landable", "--remote", "invalid", "--base", "main",
    ]);
    assert_eq!(code, 0);
    assert_eq!(report["checks"].as_object().unwrap().len(), 1);
    assert_eq!(report["checks"]["landable"]["report"]["target"], "main");
}

#[test]
fn check_conflicts_take_priority_over_not_pushed_in_either_selection_order() {
    let site = Site::new();
    site.pulls(&[]);
    site.env.write("base.txt", "topic\n");
    site.env.commit_all("topic");
    site.env.git(&["checkout", "-q", "main"]);
    site.env.write("base.txt", "main\n");
    site.env.commit_all("main");
    site.env.git(&["checkout", "-q", "topic"]);
    for checks in ["pushed,landable", "landable,pushed"] {
        let (report, code) = site.report(&["check", "--checks", checks, "--base", "main"]);
        assert_eq!(code, 5);
        assert_eq!(report["status"], 5);
        assert_eq!(report["checks"]["pushed"]["status"], 4);
        assert_eq!(report["checks"]["landable"]["status"], 5);
        assert_eq!(
            report["checks"]["landable"]["report"]["conflicts"],
            json!(["base.txt"])
        );
    }
}

#[test]
fn check_fatal_errors_take_priority_over_conflicts() {
    let site = Site::new();
    site.env.write("base.txt", "topic\n");
    site.env.commit_all("topic");
    site.env.git(&["checkout", "-q", "main"]);
    site.env.write("base.txt", "main\n");
    site.env.commit_all("main");
    site.env.git(&["checkout", "-q", "topic"]);
    let output = site.agt(&["check", "--remote", "invalid", "--base", "main"]);
    assert_eq!(output.status.code(), Some(6));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["status"], 6);
    assert_eq!(report["checks"]["pushed"]["status"], 6);
    assert_eq!(report["checks"]["landable"]["status"], 5);
}

#[test]
fn check_reports_errors_without_hiding_the_other_check() {
    let site = Site::new();
    site.pulls(&[]);
    for options in [["--base", "invalid"], ["--remote", "invalid"]] {
        let output = site.agt(&["check", options[0], options[1]]);
        assert_eq!(output.status.code(), Some(6));
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        let (failed, other) = if options[0] == "--base" {
            ("landable", "pushed")
        } else {
            ("pushed", "landable")
        };
        assert_eq!(report["status"], 6);
        assert_eq!(report["checks"][failed]["status"], 6);
        assert!(report["checks"][failed]["error"].as_str().is_some());
        assert!(report["checks"][other]["report"].is_object());
    }
}

#[test]
fn check_rejects_unknown_checks() {
    let site = Site::new();
    let output = site.agt(&["check", "--checks", "unknown"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = output.stderr_text();
    assert!(stderr.contains("invalid value 'unknown'"), "{stderr}");
    assert!(
        stderr.contains("pushed") && stderr.contains("landable"),
        "{stderr}"
    );
}
