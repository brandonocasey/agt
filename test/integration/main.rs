mod agt;
mod argv;
mod auto_sync;
mod branch;
mod check;
mod ci;
mod ci_job;
mod ci_pr_failures;
mod ci_wait;
mod ci_watch;
mod cleanup;
mod cli_output;
mod closed_pipe;
mod commands;
mod comment_edit;
mod completions;
mod config;
mod directory;
mod docs_flags;
mod doctor;
mod git_calls;
mod graphql_queries;
mod issue_discard;
mod issue_hierarchy;
mod issue_hierarchy_budget;
mod issue_push;
mod issue_queue;
mod issue_read;
mod layering;
mod matrix;
mod named_reviews;
mod names;
mod offline;
mod pr;
mod pr_local;
mod ps;
mod publish;
mod publish_gitlab_outside;
mod qa;
mod review_auto_sync;
mod review_issue;
mod review_packet;
mod review_report;
mod review_setup;
mod reviewed;
mod run_metadata;
mod schema;
mod secrets;
mod session_index;
mod sessions;
mod short_output;
mod status;
mod support;
mod sync;
mod sync_all;
mod task;
mod trackers;
mod wait;
mod worktree;
mod worktree_create;
mod worktree_hooks;

use support::OutputText;

#[test]
fn prints_version() {
    let output = std::process::Command::new(support::BIN)
        .arg("--version")
        .output()
        .expect("binary runs");
    assert!(output.status.success());
    assert_eq!(
        output.stdout_text(),
        concat!("agt ", env!("CARGO_PKG_VERSION"), "\n")
    );
}
