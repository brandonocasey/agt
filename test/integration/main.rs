mod agt;
mod argv;
mod auto_sync;
mod branch;
mod check;
mod ci;
mod ci_job;
mod ci_pr_failures;
mod ci_wait;
mod cleanup;
mod closed_pipe;
mod commands;
mod comment_edit;
mod directory;
mod doctor;
mod graphql_queries;
mod issue_discard;
mod issue_hierarchy;
mod issue_hierarchy_budget;
mod issue_push;
mod issue_queue;
mod issue_read;
mod matrix;
mod offline;
mod pr;
mod pr_local;
mod ps;
mod publish;
mod publish_gitlab_outside;
mod qa;
mod review_auto_sync;
mod review_issue;
mod review_report;
mod reviewed;
mod run_metadata;
mod secrets;
mod session_index;
mod sessions;
mod support;
mod sync;
mod sync_all;
mod task;
mod trackers;
mod wait;
mod worktree;
mod worktree_create;
mod worktree_hooks;

use assert_cmd::Command;

#[test]
fn prints_version() {
    Command::cargo_bin("agt")
        .expect("binary builds")
        .arg("--version")
        .assert()
        .success()
        .stdout(concat!("agt ", env!("CARGO_PKG_VERSION"), "\n"));
}
