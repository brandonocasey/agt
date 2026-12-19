//! `agt review sync` and `agt issue sync`: always pull, then push only where `push` allows it;
//! review sync without `--pr` refreshes the reviews already stored and imports nothing new.

use crate::support::OutputText;
use crate::support::forge::assert_read_only;
use crate::support::forge::github::{self, Github};
use crate::support::forge::{Call, FakeService, Remote};
use crate::support::scenario::{Setup, kinds};

#[test]
fn review_sync_without_pr_never_imports_a_new_pr() {
    let setup = Setup::synced_branch(github::ORIGIN);
    github::sync_fixtures(&setup);
    let env = &setup.env;
    let before = env.run(&["status", "--full"])["target"].clone();
    let report = env.run(&["sync"]);
    assert_eq!(report["synced"].as_array().unwrap().len(), 0, "{report}");
    assert_eq!(env.run(&["status", "--full"])["target"], before);
    assert!(env.forge_calls().is_empty(), "{:?}", env.forge_calls());
    // `--pr` still starts the review. A pull only: the ended run must not publish when the link
    // lands in the same second.
    let imported = env.pull(&["sync", "--pr", "42"]);
    assert_eq!(imported["target"], "gh-42");
    assert_eq!(env.run(&["status", "--full"])["target"], "gh-42");
}

#[test]
fn review_sync_refreshes_a_stored_review_and_keeps_the_push_local_by_default() {
    let setup = Setup::synced_branch(github::ORIGIN);
    github::sync_fixtures(&setup);
    let env = &setup.env;
    env.write_config("");
    env.run(&["sync", "--pr", "42"]);
    let before = env.forge_calls().len();
    let output = env.exec(&["sync"], None, &[]);
    assert!(output.status.success());
    let stderr = output.stderr_text();
    assert!(stderr.contains("push kept local"), "{stderr}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["synced"][0]["target"], "gh-42", "{report}");
    assert_eq!(report["push"]["kept_local"], true, "{report}");
    assert!(env.forge_calls().len() > before);
    assert_read_only(&Github::new(), env);
}

#[test]
fn review_sync_publishes_where_push_is_manual() {
    let svc = Github::new();
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    env.write_config("[sync]\npush = \"off\"\n");
    svc.link(&setup);
    svc.accept(env, Call::PostNote, 604);
    env.write_config("[sync]\npush = \"manual\"\n");
    for finding in [setup.finding(1), setup.finding(2)] {
        env.run(&["resolve", &finding, "--stale"]);
    }
    let report = env.run(&["sync"]);
    assert_eq!(report["push"]["kept_local"], false, "{report}");
    assert_eq!(
        kinds(&report["push"]["published"][0], "posted"),
        ["summary"],
        "{report}"
    );
}

#[test]
fn review_sync_sends_nothing_with_push_off() {
    let svc = Github::new();
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    env.write_config("[sync]\npush = \"off\"\n");
    svc.link(&setup);
    let output = env.exec(&["sync"], None, &[]);
    assert!(output.status.success());
    assert_read_only(&svc, env);
}

#[test]
fn sync_help_says_plain_sync_refreshes_every_review_and_remote_limits_it() {
    let env = crate::support::Env::new();
    let output = env.exec(&["sync", "--help"], None, &[]);
    let help = output.stdout_text();
    let flat = help.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("Plain `sync` refreshes every stored review; `--remote` limits it"),
        "{help}"
    );
    assert!(
        flat.contains("With `--pr` the default is the tracker of `origin`"),
        "{help}"
    );
}

#[test]
fn review_sync_dry_run_pulls_nothing_and_prints_the_publish() {
    let svc = Github::new();
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    env.write_config("[sync]\npush = \"off\"\n");
    svc.link(&setup);
    env.write_config("[sync]\npush = \"manual\"\n");
    for finding in [setup.finding(1), setup.finding(2)] {
        env.run(&["resolve", &finding, "--stale"]);
    }
    let report = env.run(&["sync", "--dry-run"]);
    assert_eq!(report["dry_run"], true, "{report}");
    assert_eq!(report["synced"].as_array().unwrap().len(), 0, "{report}");
    assert_eq!(report["push"]["published"][0]["dry_run"], true, "{report}");
    assert!(
        !report["push"]["published"][0]["writes"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{report}"
    );
    let writes: Vec<String> = env
        .forge_calls()
        .into_iter()
        .filter(|call| call.contains("--method") && !call.contains("--method GET"))
        .collect();
    assert!(writes.is_empty(), "a dry run sends nothing: {writes:?}");
}

/// The exit code and stderr of a command that must fail.
fn failure(env: &crate::support::Env, args: &[&str]) -> (Option<i32>, String) {
    let output = env.exec(args, None, &[]);
    assert!(!output.status.success(), "{args:?} should fail");
    (output.status.code(), output.stderr_text())
}

#[test]
fn review_sync_dry_run_of_an_unstored_pr_does_not_preview_the_stored_review() {
    let svc = Github::new();
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    env.write_config("[sync]\npush = \"off\"\n");
    svc.link(&setup);
    env.write_config("[sync]\npush = \"manual\"\n");
    github::sync_fixtures(&setup);
    let real = failure(env, &["sync", "--pr", "43"]);
    let dry = failure(env, &["sync", "--dry-run", "--pr", "43"]);
    assert_eq!(dry, real);
}

#[test]
fn review_sync_dry_run_of_a_branch_review_previews_the_publish_of_its_pr() {
    let setup = Setup::synced_branch(github::ORIGIN);
    github::sync_fixtures(&setup);
    let env = &setup.env;
    env.write_config("[sync]\npush = \"manual\"\n");
    let branch_target = env.run(&["status", "--full"])["target"].clone();
    let report = env.run(&["sync", "--dry-run", "--pr", "42"]);
    let published = &report["push"]["published"];
    assert_eq!(published.as_array().unwrap().len(), 1, "{report}");
    assert_eq!(published[0]["dry_run"], true, "{report}");
    assert_eq!(report["synced"].as_array().unwrap().len(), 0, "{report}");
    assert_eq!(env.run(&["status", "--full"])["target"], branch_target);
    let writes: Vec<String> = env
        .forge_calls()
        .into_iter()
        .filter(|call| call.contains("--method") && !call.contains("--method GET"))
        .collect();
    assert!(writes.is_empty(), "a dry run sends nothing: {writes:?}");
    // The real run publishes the same pull request under the key the dry run found.
    let real = env.pull(&["sync", "--pr", "42"]);
    assert_eq!(real["target"], "gh-42", "{real}");
    assert_eq!(real["renamed_from"], branch_target, "{real}");
    assert_eq!(published[0]["target"], real["target"], "{report}");
}

#[test]
fn review_sync_dry_run_of_a_missing_pr_fails_like_the_real_run() {
    let setup = Setup::synced_branch(github::ORIGIN);
    github::sync_fixtures(&setup);
    let env = &setup.env;
    env.write_config("[sync]\npush = \"manual\"\n");
    let real = failure(env, &["sync", "--pr", "99999"]);
    let dry = failure(env, &["sync", "--dry-run", "--pr", "99999"]);
    assert_eq!(dry, real);
}

#[test]
fn review_sync_dry_run_of_an_unknown_target_fails_like_the_real_run() {
    let setup = Setup::synced_branch(github::ORIGIN);
    github::sync_fixtures(&setup);
    let env = &setup.env;
    env.write_config("[sync]\npush = \"manual\"\n");
    let real = failure(env, &["--target", "X", "sync"]);
    let dry = failure(env, &["--target", "X", "sync", "--dry-run"]);
    assert!(dry.1.contains("target X not found"), "{dry:?}");
    assert_eq!(dry, real);
}

#[test]
fn review_sync_dry_run_with_a_range_takes_the_path_of_the_real_run() {
    let setup = Setup::synced_branch(github::ORIGIN);
    github::sync_fixtures(&setup);
    let env = &setup.env;
    env.write_config("[sync]\npush = \"manual\"\n");
    let dry = env.run(&["--range", "main..HEAD", "sync", "--dry-run", "--pr", "42"]);
    // A range skips the own-branch path, so the real run imports a fresh `gh-42`.
    let real = env.run(&["--range", "main..HEAD", "sync", "--pr", "42"]);
    let (dry, real) = (&dry["push"]["published"][0], &real["push"]["published"][0]);
    assert_eq!(real["target"], "gh-42", "{real}");
    assert!(real["sync"]["renamed_from"].is_null(), "{real}");
    assert_eq!(dry["target"], real["target"], "{dry}");
    assert_eq!(dry["writes"], real["posted"], "{dry} {real}");
}

#[test]
fn review_sync_dry_run_of_a_pr_by_someone_else_skips_it_like_the_real_run() {
    let svc = Github::new();
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    env.write_config("[sync]\npush = \"manual\"\n");
    svc.sync(&setup, &Remote::by("alice"));
    let dry = env.run(&["sync", "--dry-run", "--pr", "42"]);
    let real = env.run(&["sync", "--pr", "42"]);
    let skipped = |report: &serde_json::Value| report["push"]["published"].clone();
    assert_eq!(skipped(&dry)[0]["skipped"], "not your PR/MR", "{dry}");
    assert_eq!(skipped(&dry), skipped(&real), "{dry} {real}");
    let writes: Vec<String> = env
        .forge_calls()
        .into_iter()
        .filter(|call| call.contains("--method") && !call.contains("--method GET"))
        .collect();
    assert!(
        writes.is_empty(),
        "a skipped review sends nothing: {writes:?}"
    );
}
