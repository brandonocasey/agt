//! Scenarios that hold for every service, run once per service in [`forge::all`]. What differs
//! between services (the kinds of write an in-diff comment takes, whether a reply to a general
//! comment is native, how an approval is given) is read from the service's `Expect`, so a
//! scenario names a behavior and each service answers for its own capabilities.
//!
//! A service's tests are enabled by adding it to the `matrix!` list below.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use crate::support::forge::{Call, Comment, FakeService, Remote, assert_read_only};
use crate::support::scenario::{
    Review, Setup, count_calls, end_first_pass, ids, input_of, kinds, local_changes, marked,
    open_ids, qa, skipped_items, start_failed_check, thread, write_starting, write_text,
    writes_for,
};
use crate::support::{Env, OutputText, numbered, snapshot, strs, unix_now};

type Svc<'a> = &'a dyn FakeService;

/// One `#[test]` per scenario and service.
macro_rules! matrix {
    ($($scenario:ident),* $(,)?) => {
        $(
            mod $scenario {
                #[test]
                fn github() {
                    super::$scenario(&crate::support::forge::github::Github::new());
                }

                #[test]
                fn gitlab() {
                    super::$scenario(&crate::support::forge::gitlab::Gitlab::new());
                }

                #[test]
                fn forgejo() {
                    super::$scenario(&crate::support::forge::forgejo::Forgejo::new());
                }
            }
        )*
    };
}

matrix!(
    sync_is_read_only_and_a_second_sync_imports_nothing,
    a_sync_with_any_failed_read_changes_nothing,
    publish_posts_every_payload_once,
    publish_refuses_a_pr_by_someone_else,
    not_own_publish_posts_only_replies_and_resolves_on_others_threads,
    own_published_general_thread_stays_open,
    approve_with_only_still_posts_the_approval,
    not_own_approve_keeps_what_not_own_posts,
    finding_kill_refuses_a_posting_finding,
    sync_never_reuses_a_killed_finding_id,
    comments_before_first_sync_are_mine,
    target_without_local_branch_uses_pr_head,
    publish_target_on_detached_head,
    reply_on_general_finding_follows_the_reply_capability,
    locked_pass_findings_wait_for_reveal,
    rejected_finding_returns_to_pending_and_can_be_killed,
    stale_unposted_findings_are_not_posted,
    run_end_releases_locked_findings,
    my_unmarked_comments_are_not_open,
    target_on_detached_rebased_pr_head_uses_head,
    sync_from_detached_head_adopts_the_branch_target,
    foreign_marker_never_claims_a_pending_comment,
    record_counts_reviews_like_status,
    records_are_imported_only_when_edits_are_attributed,
    rename_merge_keeps_colliding_human_threads,
    runs_ended_before_the_pr_are_never_published,
    local_reply_is_never_published,
    not_own_findings_posts_findings_and_my_threads_but_no_record,
    not_own_posts_a_general_finding_as_a_comment,
    only_limits_publish_to_named_threads,
    comments_outside_the_pr_diff_are_never_posted_unless_on_another_file,
    approvals_post_no_comment,
    formal_approval_on_someone_elses_pr,
    approval_of_an_old_head_is_not_posted,
    approving_twice_posts_once_and_reopened_findings_hold_it,
    rejected_findings_resolve_with_a_reason_and_count_in_the_record,
    a_remote_unresolve_clears_the_fixed_outcome,
    status_and_list_can_sync_first,
    a_qa_finding_resolved_before_it_is_posted_is_never_posted,
    qa_findings_of_runs_ended_before_the_pr_are_never_published,
    the_summary_counts_commits_reviewed_before_the_pr,
    the_summary_of_one_open_finding_leads_with_what_to_fix,
    inline_finding_and_review_batch_carry_only_the_model_and_a_marker,
    editing_a_posted_comment_waits_for_publish,
    deleting_a_posted_comment_waits_for_publish,
    a_comment_the_host_already_lost_is_deleted_here_without_a_call,
    a_delete_the_host_answers_with_not_found_is_done,
    imported_comments_are_read_only,
    pending_changes_are_not_sent_offline_or_while_push_is_off,
);

/// The kinds of the write of the general finding f2, where the service posts one. A general
/// comment cannot be resolved on GitHub, so f2 stays in the summary there.
fn general_finding(svc: Svc) -> Vec<&'static str> {
    if svc.expect().posts_general_findings() {
        vec!["thread"]
    } else {
        Vec::new()
    }
}

/// `rest` after the write of f2, where the service posts it.
fn general_then(svc: Svc, rest: &[&'static str]) -> Vec<&'static str> {
    general_finding(svc)
        .into_iter()
        .chain(rest.iter().copied())
        .collect()
}

/// The skip a general finding gets where the service does not post it.
fn in_summary(svc: Svc, item: &str) -> Value {
    if svc.expect().posts_general_findings() {
        json!([])
    } else {
        json!([{
            "item": item,
            "reason": "listed in the summary: a general comment here cannot be resolved",
        }])
    }
}

/// The kinds of the writes of a publish that posts one in-diff comment, then `rest`.
fn inline_then(svc: Svc, rest: &[&str]) -> Vec<String> {
    svc.expect()
        .inline()
        .into_iter()
        .chain(rest.iter().copied())
        .map(str::to_owned)
        .collect()
}

fn publish(env: &Env, svc: Svc, extra: &[&str]) -> Value {
    let mut args = vec!["publish", "--pr", svc.number()];
    args.extend(extra);
    env.run(&args)
}

fn dry_run(env: &Env, svc: Svc, extra: &[&str]) -> Value {
    let mut args = vec!["--dry-run"];
    args.extend(extra);
    publish(env, svc, &args)
}

fn sync(env: &Env, svc: Svc) -> Value {
    env.pull(&["sync", "--pr", svc.number()])
}

/// A sync adopts the PR's key for the branch's, reads and never writes, and finds nothing new
/// the second time.
fn sync_is_read_only_and_a_second_sync_imports_nothing(svc: Svc) {
    let setup = Setup::synced_branch(svc.rich_origin());
    let env = &setup.env;
    // Local: the host has no answers yet and this test counts the calls of `sync`.
    let branch_key =
        env.run_with(&["status", "--full"], None, &[("AGT_OFFLINE", "1")])["target"].clone();
    svc.rich_sync(&setup);
    let envs = svc.rich_env();

    let synced = env.pull_with(&["sync", "--pr", svc.number()], &envs);
    assert_eq!(synced["target"], svc.target());
    assert_eq!(synced["renamed_from"], branch_key);
    assert_eq!(synced["login"], "me");
    assert_read_only(svc, env);
    let status = env.run(&["status", "--full"]);
    assert_eq!(status["target"], svc.target());
    assert_eq!(status["runs"][0]["id"], setup.run.as_str());

    let again = env.pull_with(&["sync"], &envs);
    assert_eq!(again["threads"]["imported"], 0);
    assert_eq!(again["threads"]["total"], synced["threads"]["total"]);
    assert!(again["renamed_from"].is_null());
}

fn a_sync_with_any_failed_read_changes_nothing(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    svc.sync(&setup, &svc.before(&setup));
    sync(env, svc);
    let stored = env.run(&["list"]);
    let calls = env.forge_calls();
    let reads: BTreeSet<&str> = calls
        .iter()
        .filter_map(|call| call.split_once('\t'))
        .map(|(_, args)| args)
        .filter(|args| args.starts_with("api "))
        .collect();
    assert!(reads.len() > 1, "{reads:?}");
    for read in reads {
        // The fake leaves the page of a list out of the arguments it matches.
        let args = read.split("?limit=").next().unwrap();
        let args: Vec<&str> = args.split(' ').collect();
        env.fail_call_with(&args, "HTTP 502");
        let error = env.fail(&["sync", "--pr", svc.number()], None);
        assert!(error.contains("502"), "{read}: {error}");
        env.pass_call(&args);
    }
    assert_eq!(env.run(&["list"]), stored);
}

fn publish_posts_every_payload_once(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let [before, posted, done] = svc.stages(&setup);
    // f1 stands as posted before its fix: a finding fixed before it is posted never is.
    svc.land_inline(&setup);
    svc.sync(&setup, &before);
    sync(env, svc);
    local_changes(
        &setup,
        &svc.local_thread(svc.alice_thread()),
        &svc.local_general(svc.alice_general()),
    );

    let state = snapshot(&env.state());
    let calls = env.forge_calls().len();
    let dry = dry_run(env, svc, &[]);
    assert_eq!(snapshot(&env.state()), state, "a dry run writes nothing");
    svc.assert_dry_reads(env, calls);
    // f1 is already posted: the fix to it is a reply and a resolve. f2 is a general finding.
    // Where a thread has no native reply, an agent's fix is not a general comment: only the
    // answers to Alice's two comments are posted, and a resolve is only cleared locally.
    let replies: &[&str] = if svc.expect().replies_to_threads_natively() {
        &["reply", "reply", "reply"]
    } else {
        &["reply", "reply"]
    };
    let every_write = general_then(
        svc,
        &[&["thread"], replies, &["resolve", "unresolve", "summary"]].concat(),
    );
    assert_eq!(kinds(&dry, "writes"), every_write);
    svc.assert_dry_run(&setup, &dry);

    env.reset_calls();
    svc.sync_with(&setup, Some(1), &before);
    svc.sync_with(&setup, Some(2), &posted);
    svc.sync(&setup, &done);
    svc.publish_writes(env, &setup);
    let published = publish(env, svc, &[]);
    assert_eq!(kinds(&published, "posted"), every_write);
    svc.assert_posted(&setup);

    let again = publish(env, svc, &[]);
    assert_eq!(again["posted"], json!([]), "nothing is posted twice");
    svc.assert_counts_once(env);
}

fn publish_refuses_a_pr_by_someone_else(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    svc.sync(&setup, &Remote::by("alice"));
    sync(env, svc);
    env.run(&["run", "end", "--run", &setup.run]);
    let error = env.fail(&["publish", "--pr", svc.number()], None);
    assert!(error.contains("authored by alice, not me"), "{error}");
    assert!(env.forge_calls().iter().all(|call| !call.contains("POST")));
}

fn not_own_publish_posts_only_replies_and_resolves_on_others_threads(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let mut remote = Remote::by("alice");
    remote.thread(
        "t-a",
        false,
        3,
        vec![Comment::new(301, "alice", "Alice asks why.")],
    );
    svc.sync(&setup, &remote);
    sync(env, svc);
    env.run(&["comment", "--body", "My own note.", "--author", "me"]);
    let alice = svc.local_thread(301);
    env.run(&["reply", &alice, "--body", "Because of X.", "--author", "me"]);
    env.run(&["resolve", &alice, "--answered"]);
    env.run(&["run", "end", "--run", &setup.run]);
    let dry = dry_run(env, svc, &["--not-own"]);
    assert_eq!(
        kinds(&dry, "writes"),
        ["reply", "reply", "resolve"],
        "{dry}"
    );
    let skipped = skipped_items(&dry);
    for item in [setup.finding(1), "h1".to_owned(), "summary".to_owned()] {
        assert!(skipped.contains(&item), "{item}: {dry}");
    }
}

/// Every item id a dry run would write.
fn written_items(dry: &Value) -> Vec<String> {
    dry["writes"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|write| write["items"].as_array().unwrap().iter())
        .map(|item| item.as_str().unwrap().to_owned())
        .collect()
}

fn approve_with_only_still_posts_the_approval(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    env.run(&["resolve", &setup.finding(1), "--stale"]);
    env.run(&[
        "finding",
        "kill",
        "--yes",
        &setup.finding(2),
        "--reason",
        "x",
    ]);
    svc.link(&setup);
    env.run(&["comment", "--body", "My own note.", "--author", "me"]);
    let dry = dry_run(env, svc, &["--approve", "--formal", "--only", "h1"]);
    let id = env.approval();
    let items = written_items(&dry);
    // A formal approval by call goes out whatever --only names; a review needs another's PR.
    assert_eq!(
        items.contains(&id),
        svc.expect().approves_by_call(),
        "{dry}"
    );
    assert!(items.contains(&"h1/c1".to_owned()), "{dry}");
    assert!(!skipped_items(&dry).contains(&id), "{dry}");
}

fn not_own_approve_keeps_what_not_own_posts(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    env.run(&["resolve", &setup.finding(1), "--stale"]);
    let mut remote = Remote::by("alice");
    remote.thread(
        "t-a",
        false,
        3,
        vec![Comment::new(301, "alice", "Alice asks why.")],
    );
    svc.sync(&setup, &remote);
    sync(env, svc);
    let alice = svc.local_thread(301);
    env.run(&["reply", &alice, "--body", "Because of X.", "--author", "me"]);
    env.run(&["run", "end", "--run", &setup.run]);
    let dry = dry_run(env, svc, &["--not-own", "--approve", "--formal"]);
    let id = env.approval();
    let items = written_items(&dry);
    // The host's approval: a review of the comment, or the approve call of the thread.
    assert!(
        items.contains(&format!("{id}/c1")) || items.contains(&id),
        "{dry}"
    );
    assert!(items.iter().any(|item| item.starts_with(&alice)), "{dry}");
    assert!(!skipped_items(&dry).contains(&id), "{dry}");
}

fn own_published_general_thread_stays_open(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    env.run(&[
        "comment",
        "--body",
        "General note from me.",
        "--author",
        "me",
    ]);
    let mut remote = svc.before(&setup);
    remote.general(
        "n-602",
        Comment::new(602, "me", &marked("General note from me.", "h1/c1")),
    );
    svc.sync(&setup, &remote);
    sync(env, svc);
    let open = open_ids(&env.run(&["status"]));
    assert!(open.contains(&"h1".to_owned()), "{open:?}");
    assert!(
        !open.contains(&svc.local_general(svc.alice_general())),
        "{open:?}"
    );
    let listed = ids(&env.run(&["list", "--open"]));
    assert_eq!(listed, open, "list --open and status agree");
}

fn finding_kill_refuses_a_posting_finding(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    svc.link(&setup);
    svc.lose(env, Call::PostInline);
    env.fail(&["publish", "--pr", svc.number()], None);
    let error = env.fail(
        &[
            "finding",
            "kill",
            "--yes",
            &setup.finding(1),
            "--reason",
            "late",
        ],
        None,
    );
    assert!(error.contains("resolve"), "{error}");
}

fn sync_never_reuses_a_killed_finding_id(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let f2 = setup.finding(2);
    env.run(&["finding", "kill", "--yes", &f2, "--reason", "wrong"]);
    let mut remote = Remote::new();
    let body = format!(
        "**nit:** x\n<!-- review-finding v1 id={f2} sha={} -->",
        setup.head
    );
    remote.general("n-601", Comment::new(601, "me", &body));
    svc.sync(&setup, &remote);
    sync(env, svc);
    let list = env.run(&["list"]);
    assert!(!ids(&list).contains(&f2), "{list}");
    assert!(ids(&list).contains(&svc.local_general(601)));
}

fn comments_before_first_sync_are_mine(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    env.run(&["comment", "--body", "Written before sync."]);
    svc.link(&setup);
    let dry = dry_run(env, svc, &[]);
    assert_eq!(dry["skipped"], in_summary(svc, &setup.finding(2)), "{dry}");
    assert_eq!(writes_for(&dry, "h1/c1"), ["thread"]);
    sync(env, svc);
    let list = env.run(&["list"]);
    assert_eq!(thread(&list, "h1")["comments"][0]["author"]["login"], "me");
}

fn target_without_local_branch_uses_pr_head(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    svc.sync(&setup, &Remote::new());
    sync(env, svc);
    env.git(&["switch", "-q", "--detach", "main"]);
    env.git(&["branch", "-q", "-D", "feat"]);
    let status = env.run(&["--target", svc.target(), "status"]);
    assert_eq!(status["head"], setup.head);
}

fn publish_target_on_detached_head(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    svc.link(&setup);
    sync(env, svc);
    env.git(&["switch", "-q", "--detach"]);
    let dry = env.run(&["--target", svc.target(), "publish", "--dry-run"]);
    assert_eq!(
        kinds(&dry, "writes"),
        inline_then(svc, &general_then(svc, &["summary"]))
    );
}

/// A reply to a general finding is a native reply where the service has them for general
/// comments, else a general comment that quotes the one it answers.
fn reply_on_general_finding_follows_the_reply_capability(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    // Where a general comment is not a finding (GitHub cannot resolve one), it is a general
    // comment of mine that sync imported.
    let finding = svc.expect().posts_general_findings();
    let f2 = if finding {
        setup.finding(2)
    } else {
        svc.local_general(601)
    };
    // The reply is the second comment of a finding, and of an imported thread the first one
    // this store writes.
    let reply = format!("{f2}/c{}", if finding { 2 } else { 1 });
    // Both land with lost responses, so sync knows them by their markers.
    let (mut remote, general) = svc.land_findings(&setup);
    env.run(&[
        "reply",
        &f2,
        "--body",
        "Not fixed: needs a design change.",
        "--author",
        "me",
    ]);

    let native = svc.expect().replies_to_general_natively();
    env.reset_calls();
    svc.sync_with(&setup, Some(1), &remote);
    svc.sync_with(&setup, Some(2), &remote);
    let text = marked("Not fixed: needs a design change.", &reply);
    let answer = if native {
        text
    } else if !svc.expect().edits_attributed() {
        "{{LAST_BODY}}".to_owned()
    } else {
        format!("> quoted\n> — @me\n\n{text}")
    };
    remote.add_reply(&general, Comment::new(603, "me", &answer));
    svc.sync(&setup, &remote);
    if native {
        svc.accept(env, Call::Reply(&general), 603);
        svc.accept(env, Call::PostNote, 604);
    } else {
        svc.accept_nth(env, Call::PostNote, 1, 603);
        svc.accept_nth(env, Call::PostNote, 2, 604);
    }
    let published = publish(env, svc, &[]);
    assert_eq!(kinds(&published, "posted"), ["reply", "summary"]);
    let inputs = env.forge_inputs();
    let (_, posted) = inputs
        .iter()
        .find(|(_, input)| input.contains("Not fixed"))
        .unwrap();
    let posted: Value = serde_json::from_str(posted).unwrap();
    let posted = posted["body"].as_str().unwrap();
    assert!(
        posted.contains(&format!(
            "Not fixed: needs a design change.\n<!-- agent-review id={reply} attempt=at-"
        )),
        "{posted}"
    );
    assert!(posted.ends_with(" -->"), "{posted}");
    if native {
        assert!(posted.starts_with("Not fixed"), "{posted}");
    } else {
        // GitHub's own quote reply: the first line, who wrote it and a link, then the text.
        let (quote, _) = posted.split_once("\n\nNot fixed").unwrap();
        assert!(quote.starts_with("> "), "{posted}");
        assert!(quote.contains("\n> — @me, [comment](https://"), "{posted}");
        assert!(!posted.contains("Re: "), "{posted}");
    }
    let list = env.run(&["list"]);
    let general = thread(&list, &f2);
    assert_eq!(general["comments"].as_array().unwrap().len(), 2);
    assert_eq!(general["comments"][1]["remote"]["id"], "603");
    assert!(!ids(&list).contains(&svc.local_general(603)));
}

fn locked_pass_findings_wait_for_reveal(svc: Svc) {
    let setup = Setup::locked(svc.origin());
    let env = &setup.env;
    svc.sync(&setup, &Remote::new());
    let held = dry_run(env, svc, &[]);
    assert_eq!(
        writes_for(&held, &format!("{}/c1", setup.finding(1))),
        Vec::<String>::new()
    );
    assert!(
        held["skipped"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("reveal"),
        "{held}"
    );
    let reveal = [
        "pass",
        "start",
        "--run",
        &setup.run,
        "--kind",
        "reveal",
        "--reviewers",
        "-",
    ];
    env.run_stdin(&reveal, crate::support::scenario::PUBLISH.reviewers);
    env.run(&["pass", "end", "--run", &setup.run, "--pass", "c1p1"]);
    let shown = dry_run(env, svc, &[]);
    assert_eq!(
        writes_for(&shown, &format!("{}/c1", setup.finding(1))),
        svc.expect().inline()
    );
}

fn rejected_finding_returns_to_pending_and_can_be_killed(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let f1 = setup.finding(1);
    svc.link(&setup);
    svc.lose(env, Call::PostInline);
    env.fail(&["publish", "--pr", svc.number()], None);
    env.fail(&["publish", "--pr", svc.number()], None);
    sync(env, svc);
    let list = env.run(&["list"]);
    let first = &thread(&list, &f1)["comments"][0];
    assert_eq!(first["post"], "pending", "no marker found: back to pending");
    assert!(first["attempt"].is_string(), "the attempt id stays");
    env.run(&[
        "finding",
        "kill",
        "--yes",
        &f1,
        "--reason",
        "the host rejects it",
    ]);
}

fn stale_unposted_findings_are_not_posted(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let f2 = setup.finding(2);
    env.run(&["resolve", &f2, "--stale"]);
    svc.link(&setup);
    let dry = dry_run(env, svc, &[]);
    assert_eq!(writes_for(&dry, &format!("{f2}/c1")), Vec::<String>::new());
    assert_eq!(kinds(&dry, "writes"), inline_then(svc, &["summary"]));
}

fn run_end_releases_locked_findings(svc: Svc) {
    let setup = Setup::locked(svc.origin());
    let env = &setup.env;
    svc.link(&setup);
    let dry = dry_run(env, svc, &[]);
    assert_eq!(
        kinds(&dry, "writes"),
        inline_then(svc, &general_then(svc, &["summary"]))
    );
}

fn my_unmarked_comments_are_not_open(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let mut remote = Remote::new();
    remote.general("n-950", Comment::new(950, "me", "PTAL"));
    remote
        .reviews
        .extend(svc.plain_review(751, "me", "Looked at the retry path."));
    svc.sync(&setup, &remote);
    sync(env, svc);
    env.run(&["comment", "--body", "Local note.", "--author", "me"]);
    let open = open_ids(&env.run(&["status"]));
    assert!(!open.contains(&svc.local_general(950)), "{open:?}");
    let review = format!("{}-r751", &svc.target()[..2]);
    assert!(!open.contains(&review), "{open:?}");
    assert!(open.contains(&"h1".to_owned()), "{open:?}");
}

fn target_on_detached_rebased_pr_head_uses_head(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    svc.sync(&setup, &Remote::new());
    sync(env, svc);
    env.git(&["switch", "-q", "--detach", "main"]);
    env.write("a.txt", &numbered(10, &[(3, "THREE")]));
    let pushed = env.commit_all("force-pushed PR head");
    svc.sync(&setup, &Remote::new().head(pushed));
    env.pull(&["--target", svc.target(), "sync"]);
    env.write("a.txt", &numbered(10, &[(3, "THREE"), (5, "five")]));
    let fix = env.commit_all("fix on the pushed head");
    assert_eq!(env.run(&["--target", svc.target(), "status"])["head"], fix);
}

fn sync_from_detached_head_adopts_the_branch_target(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let branch_key = env.run(&["status"])["target"].as_str().unwrap().to_owned();
    env.git(&["switch", "-q", "--detach"]);
    svc.sync(&setup, &Remote::new());
    let synced = sync(env, svc);
    assert_eq!(synced["target"], svc.target());
    assert_eq!(synced["renamed_from"], branch_key);
    let list = env.run(&["--target", svc.target(), "list"]);
    assert!(ids(&list).contains(&setup.finding(1)), "{list}");
}

fn foreign_marker_never_claims_a_pending_comment(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    env.run(&["comment", "--body", "Local pending note.", "--author", "me"]);
    let mut remote = Remote::new();
    remote.general(
        "n-950",
        Comment::new(950, "me", &marked("Other store text.", "h1/c1")),
    );
    svc.sync(&setup, &remote);
    sync(env, svc);
    let list = env.run(&["list"]);
    let local = &thread(&list, "h1")["comments"][0];
    assert_eq!(local["body"], "Local pending note.");
    assert_eq!(local["post"], "pending");
    assert_eq!(local["remote"], Value::Null);
    assert!(ids(&list).contains(&svc.local_general(950)), "{list}");
}

fn record_counts_reviews_like_status(svc: Svc) {
    let env = Env::with_branch();
    env.git(&["remote", "add", "origin", svc.origin()]);
    env.write("a.txt", &numbered(10, &[(3, "three")]));
    env.commit_all("C0");
    let base = env.git(&["rev-parse", "main"]);
    env.write("a.txt", &numbered(10, &[(3, "three"), (6, "six")]));
    let run =
        crate::support::scenario::start_review(&env, &crate::support::scenario::PUBLISH, false);
    let head = env.commit_all("commit exactly the reviewed tree");
    let setup = Setup {
        env,
        run,
        head,
        base,
    };
    svc.link(&setup);
    assert_eq!(setup.env.run(&["status"])["reviews_at_head"], 1);
    let dry = dry_run(&setup.env, svc, &[]);
    let summary = write_starting(&dry, "body", "**⚠️ 2 to fix**");
    assert!(
        !summary.contains("not posted"),
        "the threads this publish posts show as posted: {summary}"
    );
    assert!(
        summary.starts_with(&format!("**⚠️ 2 to fix** at `{}`\n", &setup.head[..7])),
        "{summary}"
    );
    assert!(
        summary.contains(&format!(
            "<!-- review-record v2 id={} head={} reviews-at-head=1 ",
            setup.run, setup.head
        )),
        "{summary}"
    );
}

/// A host that shows no edits cannot vouch for a record, so only text this store sent counts.
fn records_are_imported_only_when_edits_are_attributed(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let record = format!(
        "<!-- review-record v2 id=rv-zzzz head={} reviews-at-head=2 open=0 -->\n<!-- agent-review id=rv-zzzz/record -->",
        setup.head
    );
    let mut remote = Remote::new();
    remote.general("d-r", Comment::new(6001, "me", &record));
    svc.sync(&setup, &remote);
    let synced = sync(env, svc);
    let imported = usize::from(svc.expect().edits_attributed());
    assert_eq!(
        synced["records"], imported,
        "only a service that shows edits trusts a record it did not send"
    );
    assert_eq!(
        env.run(&["status", "--full"])["imported_records"]
            .as_array()
            .unwrap()
            .len(),
        imported
    );
}

fn rename_merge_keeps_colliding_human_threads(svc: Svc) {
    let env = Env::with_branch();
    env.git(&["remote", "add", "origin", svc.origin()]);
    env.write("a.txt", &numbered(10, &[(3, "three")]));
    let head = env.commit_all("change");
    let base = env.git(&["rev-parse", "main"]);
    let setup = Setup {
        env,
        run: String::new(),
        head,
        base,
    };
    let env = &setup.env;
    svc.sync(&setup, &Remote::new());
    env.git(&["switch", "-q", "--detach"]);
    sync(env, svc);
    env.run(&[
        "--target",
        svc.target(),
        "comment",
        "--body",
        "Detached note.",
        "--author",
        "me",
    ]);
    env.git(&["switch", "-q", "feat"]);
    env.run(&["comment", "--body", "Branch note.", "--author", "me"]);
    sync(env, svc);
    let list = env.run(&["--target", svc.target(), "list"]);
    let mut texts: Vec<&str> = list["threads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|thread| thread["comments"][0]["body"].as_str().unwrap())
        .collect();
    texts.sort_unstable();
    assert_eq!(texts, ["Branch note.", "Detached note."], "{list}");
}

fn runs_ended_before_the_pr_are_never_published(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let (f1, f2) = (setup.finding(1), setup.finding(2));
    env.run(&["resolve", &f1, "--fixed", &setup.head]);
    env.run(&["run", "end", "--run", &setup.run]);
    let later = unix_now() + 3600;
    svc.sync(&setup, &Remote::new());
    env.pull_with(
        &["sync", "--pr", svc.number()],
        &[("AGT_NOW", &later.to_string())],
    );
    let dry = dry_run(env, svc, &[]);
    assert_eq!(dry["writes"], json!([]), "{dry}");
    // f1 was settled before it was ever posted, so it is never posted and not worth a word.
    let skipped = skipped_items(&dry);
    assert!(skipped.contains(&f2) && !skipped.contains(&f1), "{dry}");
}

fn local_reply_is_never_published(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let f1 = setup.finding(1);
    svc.link(&setup);
    let dry = dry_run(env, svc, &[]);
    assert_eq!(
        writes_for(&dry, &format!("{f1}/c1")).len(),
        svc.expect().inline().len(),
        "{dry}"
    );
    env.run(&[
        "reply",
        &f1,
        "--local",
        "--body",
        "Answer to the held question.",
        "--author",
        "me",
    ]);
    let dry = dry_run(env, svc, &[]);
    assert_eq!(
        writes_for(&dry, &format!("{f1}/c2")),
        Vec::<String>::new(),
        "{dry}"
    );
    let list = env.run(&["list"]);
    assert_eq!(thread(&list, &f1)["comments"][1]["local"], true);
    let prompt = env.text(&["list", "--format", "prompt"]);
    assert!(prompt.contains("Answer to the held question."), "{prompt}");
}

fn not_own_findings_posts_findings_and_my_threads_but_no_record(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    svc.sync(&setup, &Remote::by("alice"));
    sync(env, svc);
    env.run(&["comment", "--body", "My own note.", "--author", "me"]);
    env.run(&["run", "end", "--run", &setup.run]);
    let only = format!("{},h1", setup.finding(1));
    let dry = dry_run(env, svc, &["--not-own", "--only", &only]);
    assert_eq!(
        kinds(&dry, "writes"),
        inline_then(svc, &["thread"]),
        "{dry}"
    );
    assert_eq!(writes_for(&dry, "h1/c1"), ["thread"]);
    let skipped = dry["skipped"].to_string();
    assert!(skipped.contains("\"summary\""), "{dry}");
    assert!(
        !dry.to_string().contains("The summary comment lists"),
        "{dry}"
    );
}

/// Someone else's PR/MR gets no summary, so a general finding named there is posted as a
/// comment rather than left for a summary that never comes.
fn not_own_posts_a_general_finding_as_a_comment(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    svc.sync(&setup, &Remote::by("alice"));
    sync(env, svc);
    env.run(&["run", "end", "--run", &setup.run]);
    let general = setup.finding(2);
    let dry = dry_run(env, svc, &["--not-own", "--only", &general]);
    let item = format!("{general}/c1");
    if svc.expect().posts_general_findings() {
        assert_eq!(writes_for(&dry, &item), ["thread"], "{dry}");
    } else {
        // Not a Conversation comment: a review of only a body at the head carries it.
        assert_eq!(writes_for(&dry, &item), ["review"], "{dry}");
        let review = &dry["writes"][0];
        assert_eq!(review["input"]["event"], "COMMENT", "{dry}");
        assert_eq!(review["input"]["commit_id"], setup.head.as_str(), "{dry}");
        assert_eq!(review["input"]["comments"], json!([]), "{dry}");
        let body = review["input"]["body"].as_str().unwrap();
        assert!(body.starts_with("**"), "{body}");
        assert!(
            body.contains(&format!(
                "\n\n> <sub>🔍 agt review · m1</sub>\n<!-- agent-review id={item} attempt=<attempt> -->\n\n"
            )),
            "{body}"
        );
        assert!(body.contains("<!-- agent-review id=review/"), "{body}");
    }
    assert!(
        !dry["skipped"].to_string().contains("listed in the summary"),
        "{dry}"
    );
}

fn only_limits_publish_to_named_threads(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    svc.sync(&setup, &Remote::by("alice"));
    sync(env, svc);
    env.run(&["run", "end", "--run", &setup.run]);
    let second =
        crate::support::scenario::start_review(env, &crate::support::scenario::PUBLISH, false);
    let wanted = format!("{second}.c1p0.r1.f1");

    let held = dry_run(env, svc, &["--not-own"]);
    assert!(
        held["skipped"]
            .to_string()
            .contains("name ours with --only"),
        "{held}"
    );
    let dry = dry_run(env, svc, &["--not-own", "--only", &wanted]);
    let items: Vec<String> = dry["writes"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|write| write["items"].as_array().unwrap().clone())
        .map(|item| item.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        items,
        vec![format!("{wanted}/c1"); svc.expect().inline().len()],
        "{dry}"
    );
    let skipped = dry["skipped"].to_string();
    assert!(skipped.contains(&setup.finding(1)), "{dry}");
}

fn comments_outside_the_pr_diff_are_never_posted_unless_on_another_file(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let started = env.run_stdin(
        &["pass", "start", "--kind", "full", "--reviewers", "-"],
        crate::support::scenario::PUBLISH.reviewers,
    );
    let run = started["run"].as_str().unwrap();
    let ended = end_first_pass(
        env,
        run,
        r#"[
            {"type":"nit","path":"a.txt","line":9,"scenario":"Out of the diff."},
            {"type":"nit","path":"a.txt","start_line":1,"line":3,"scenario":"Range in one hunk."},
            {"type":"nit","path":"lib/b.txt","line":2,"scenario":"A file the PR leaves alone."}
        ]"#,
    );
    let outside = &ended["added"][0];
    // Link the PR before the run ends, so the run counts for it.
    svc.link(&setup);
    env.run(&["run", "end", "--run", run]);
    let dry = dry_run(env, svc, &[]);
    let skipped = dry["skipped"].as_array().unwrap();
    let outside_skip = skipped.iter().find(|item| &item["item"] == outside);
    let other = ended["added"][2].as_str().unwrap();
    let other_skip = skipped.iter().find(|item| item["item"] == other);
    if !svc.expect().ranges() {
        // No range and no comment on a file: the comment on a line outside the diff and the one
        // on a file the PR leaves alone are left to the summary.
        svc.assert_range(&dry, 1, 3, "Range in one hunk.");
        assert_eq!(
            outside_skip.unwrap_or_else(|| panic!("{dry}"))["reason"],
            "its lines are not in the PR/MR diff of the reviewed range"
        );
        assert_eq!(
            other_skip.unwrap_or_else(|| panic!("{dry}"))["reason"],
            "listed in the summary: a general comment here cannot be resolved"
        );
        let summary = write_starting(&dry, "body", "**⚠️ ");
        assert!(summary.contains("`a.txt:9`"), "{summary}");
        assert!(summary.contains("`lib/b.txt:2`"), "{summary}");
        return;
    }
    assert!(svc.expect().ranges());
    svc.assert_range(&dry, 1, 3, "Range in one hunk.");
    if svc.expect().posts_general_findings() {
        // A changed file's unchanged line takes a diff discussion with both line numbers.
        assert!(outside_skip.is_none(), "{dry}");
        let draft = dry["writes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|write| write["items"] == json!([format!("{}/c1", outside.as_str().unwrap())]))
            .unwrap_or_else(|| panic!("{dry}"));
        let position = &draft["input"]["position"];
        assert_eq!(position["new_line"], 9, "{dry}");
        assert_eq!(position["old_line"], 9, "{dry}");
        // A file the PR does not change gets a general comment naming the location.
        assert!(other_skip.is_none(), "{dry}");
        let general = write_text(&dry, "body", "A file the PR leaves alone.");
        assert!(
            general.starts_with("`lib/b.txt:2`\n\n**✏️ nit**\n\nA file"),
            "{general}"
        );
    } else {
        // A changed file takes a comment on the file, with the line named in its text.
        assert!(outside_skip.is_none(), "{dry}");
        let file = dry["writes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|write| write["items"] == json!([format!("{}/c1", outside.as_str().unwrap())]))
            .unwrap_or_else(|| panic!("{dry}"));
        assert_eq!(file["kind"], "thread", "{dry}");
        assert_eq!(
            file["call"],
            json!([
                "api",
                "--method",
                "POST",
                "repos/me/repo/pulls/42/comments",
                "--input",
                "-"
            ])
        );
        let input = &file["input"];
        assert_eq!(input["subject_type"], "file", "{dry}");
        assert_eq!(input["path"], "a.txt");
        assert_eq!(input["commit_id"], setup.head.as_str());
        assert!(
            input["body"].as_str().unwrap().starts_with("`a.txt:9`\n\n"),
            "{dry}"
        );
        // A file the PR does not change cannot take a resolvable comment: the summary has it.
        assert_eq!(
            other_skip.unwrap_or_else(|| panic!("{dry}"))["reason"],
            "listed in the summary: a general comment here cannot be resolved"
        );
        let summary = write_starting(&dry, "body", "**⚠️ ");
        assert!(summary.contains("A file the PR leaves alone."), "{summary}");
        assert!(summary.contains("`lib/b.txt:2`"), "{summary}");
    }
}

fn status_and_list_can_sync_first(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    svc.sync(&setup, &Remote::by("alice"));
    assert_eq!(env.run(&["status"])["review"], Value::Null);
    let status = env.run(&["status", "--sync", "--pr", svc.number()]);
    assert_eq!(status["review"]["author"], "alice", "{status}");
    let state = snapshot(&env.state());
    env.run(&["status"]);
    assert_eq!(
        snapshot(&env.state()),
        state,
        "a plain status writes nothing"
    );

    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    svc.sync(&setup, &Remote::by("alice"));
    env.run(&["list", "--sync", "--pr", svc.number()]);
    assert_eq!(env.run(&["status"])["review"]["author"], "alice");
    let offline = env.fail(&["--offline", "status", "--sync"], None);
    assert!(offline.contains("offline"), "{offline}");
}

fn approvals_post_no_comment(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let f1 = setup.finding(1);
    svc.link(&setup);
    let error = env.fail(
        &["publish", "--pr", svc.number(), "--approve", "--dry-run"],
        None,
    );
    assert!(
        error.contains(&format!("open findings block approval: {f1}")),
        "{error}"
    );
    env.run(&["resolve", &f1, "--stale"]);
    let id = env.approve(svc.number(), &[]);
    let open = env.run(&["status"])["open_threads"].to_string();
    assert!(
        !open.contains(&format!("\"{id}\"")),
        "an approval is never open: {open}"
    );
    // Without --formal the approval is only recorded: no host write, no skip.
    let dry = dry_run(env, svc, &[]);
    assert!(
        !written_items(&dry).iter().any(|item| item.starts_with(&id)),
        "{dry}"
    );
    assert!(
        !skipped_items(&dry).iter().any(|item| item.starts_with(&id)),
        "{dry}"
    );
    assert_eq!(approval_writes(svc, &dry), 0, "{dry}");
    // A formal approval of the same head upgrades it: no comment, unless the host refuses
    // the formal part.
    let formal = env.approve(svc.number(), &["--formal"]);
    assert_eq!(formal, id);
    let dry = dry_run(env, svc, &[]);
    let refused = svc.expect().approves_by_review() && !svc.expect().self_approval_allowed();
    assert_eq!(
        written_items(&dry).contains(&format!("{id}/c1")),
        refused,
        "{dry}"
    );
    if refused {
        // On your own PR GitHub refuses the formal part: a comment review carries it.
        let review = dry["writes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|write| write["items"][0] == format!("{id}/c1"))
            .unwrap();
        assert_eq!(review["input"]["event"], "COMMENT", "{dry}");
        let skipped = dry["skipped"].as_array().unwrap();
        assert!(
            skipped
                .iter()
                .any(|item| item["item"] == format!("{formal}/formal")
                    && item["reason"]
                        .as_str()
                        .unwrap()
                        .contains("approve their own PR")),
            "{dry}"
        );
    }
    if svc.expect().approves_by_call() {
        assert_eq!(writes_for(&dry, &formal), ["approve"], "{dry}");
    }
    assert_eq!(
        approval_writes(svc, &dry),
        usize::from(svc.expect().approves_by_call()),
        "{dry}"
    );
}

/// The host approvals in the writes of a dry run: an `approve` call or an `APPROVE` review.
fn approval_writes(svc: Svc, dry: &Value) -> usize {
    dry["writes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|write| {
            write["kind"] == "approve" || write["input"]["event"] == svc.expect().approve_event()
        })
        .count()
}

fn formal_approval_on_someone_elses_pr(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    env.run(&["resolve", &setup.finding(1), "--stale"]);
    svc.sync(&setup, &Remote::by("alice"));
    sync(env, svc);
    let id = env.approve(svc.number(), &["--formal", "--not-own"]);
    let dry = dry_run(env, svc, &["--not-own", "--only", &id]);
    let writes = dry["writes"].as_array().unwrap();
    if svc.expect().approves_by_review() {
        assert_eq!(writes.len(), 1, "{dry}");
        assert_eq!(writes[0]["input"]["event"], svc.expect().approve_event());
        assert_eq!(writes[0]["input"]["commit_id"], setup.head.as_str());
        // Only the hidden marker: no approval text.
        let body = writes[0]["input"]["body"].as_str().unwrap();
        assert!(body.starts_with("<!-- agent-review id="), "{body}");
        assert!(!body.contains("Approved at"), "{body}");
    } else {
        assert_eq!(kinds(&dry, "writes"), ["approve"], "{dry}");
        assert_eq!(writes[0]["input"]["sha"], setup.head.as_str());
        assert_eq!(writes[0]["call"], json!(svc.call(Call::Approve)));
    }
}

fn approval_of_an_old_head_is_not_posted(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    env.run(&["resolve", &setup.finding(1), "--stale"]);
    svc.link(&setup);
    let id = env.approve(svc.number(), &["--formal", "--not-own"]);
    svc.sync(
        &setup,
        &Remote::by("alice").head(env.git(&["rev-parse", "main"])),
    );
    sync(env, svc);
    let dry = dry_run(env, svc, &["--not-own", "--only", &id]);
    assert!(
        dry["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["item"] == id.as_str()
                && item["reason"]
                    .as_str()
                    .unwrap()
                    .contains("PR/MR head is now")),
        "{dry}"
    );
}

fn approving_twice_posts_once_and_reopened_findings_hold_it(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let f1 = setup.finding(1);
    env.run(&["resolve", &f1, "--stale"]);
    svc.sync(&setup, &Remote::by("alice"));
    sync(env, svc);
    let first = env.approve(svc.number(), &["--formal", "--not-own"]);
    assert_eq!(env.approve(svc.number(), &["--formal", "--not-own"]), first);
    let named = ["--not-own", "--only", first.as_str()];
    let dry = dry_run(env, svc, &named);
    assert_eq!(approval_writes(svc, &dry), 1, "{dry}");
    env.run(&["resolve", &f1, "--not-fixed", "reopened"]);
    let dry = dry_run(env, svc, &named);
    assert_eq!(approval_writes(svc, &dry), 0, "{dry}");
    assert!(
        dry["skipped"]
            .to_string()
            .contains("open findings block approval"),
        "{dry}"
    );
}

fn rejected_findings_resolve_with_a_reason_and_count_in_the_record(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let f1 = setup.finding(1);
    // f1 is already posted: a finding rejected before it was posted never is.
    svc.land_inline(&setup);
    assert!(
        env.usage_fail_with(&["resolve", &f1, "--rejected", ""], None)
            .contains("--rejected must not be empty")
    );
    let thread = &env.run(&["resolve", &f1, "--rejected", "Intended behavior."])["thread"];
    assert_eq!(thread["resolved"], true);
    assert_eq!(thread["resolution"], "rejected: Intended behavior");
    let replies = thread["comments"].as_array().unwrap();
    assert_eq!(
        replies.last().unwrap()["body"],
        "🚫 Won't fix: Intended behavior."
    );
    let open = env.run(&["status"])["open_threads"].to_string();
    assert!(!open.contains(&f1), "{open}");
    let dry = dry_run(env, svc, &[]);
    let summary = write_starting(&dry, "body", "**⚠️ 1 to fix**");
    assert!(
        summary.contains("1 🔍 closed finding</summary>"),
        "{summary}"
    );
    assert!(
        summary.contains("| 🚫 Won't fix: Intended behavior |"),
        "{summary}"
    );
}

fn a_remote_unresolve_clears_the_fixed_outcome(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let f1 = setup.finding(1);
    // The finding lands as this store sent it, so sync claims it on every service.
    let (mut remote, _) = svc.land_findings(&setup);
    let list = env.run(&["list"]);
    let id = thread(&list, &f1)["remote"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{list}"))
        .to_owned();
    let fixed = env.run(&["resolve", &f1, "--fixed", &setup.head, "--full"]);
    let reply = fixed["thread"]["comments"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["body"]
        .as_str()
        .unwrap()
        .to_owned();
    let subject = env.git(&["log", "-1", "--format=%s", &setup.head]);
    assert!(
        reply.starts_with(&format!(
            "✅ Fixed in [{} {}](",
            &setup.head[..7],
            subject.trim()
        )) && reply.ends_with(&format!("/commit/{}).", setup.head)),
        "a fix reply links the commit once the PR is linked: {reply}"
    );
    remote.set_resolved(&id, true);
    svc.sync(&setup, &remote);
    sync(env, svc);
    let list = env.run(&["list"]);
    assert_eq!(thread(&list, &f1)["resolved"], true);
    remote.set_resolved(&id, false);
    svc.sync(&setup, &remote);
    sync(env, svc);
    let list = env.run(&["list"]);
    let synced = thread(&list, &f1);
    assert_eq!(synced["resolved"], false, "{synced}");
    assert_eq!(synced["resolution"], Value::Null, "{synced}");
    let dry = dry_run(env, svc, &[]);
    let summary = write_starting(&dry, "body", "**⚠️ 2 to fix**");
    assert!(!summary.contains("closed finding"), "{summary}");
}

/// A branch with a review run that found nothing, and a QA run whose one failing check found a
/// bug. Returns the setup, the QA run and the id of the QA finding.
fn qa_finding_setup(svc: Svc) -> (Setup, String, String) {
    let review = Review {
        reviewers: r#"[{"model":"m1","effort":"xhigh","harness":"codex"}]"#,
        findings: "[]",
    };
    let setup = Setup::branch(svc.origin(), &review, false, false);
    let env = &setup.env;
    let (run, check) = start_failed_check(env, "pay");
    let found = qa(
        env,
        &[
            "finding",
            "--check",
            &check,
            "--type",
            "bug",
            "--severity",
            "high",
            "--body",
            "Payment hangs.",
        ],
    );
    let id = found["thread"]["id"].as_str().unwrap().to_owned();
    (setup, run, id)
}

/// A QA finding that is fixed before it was ever posted is never posted, and the summary says
/// no more about it than that something was settled.
fn a_qa_finding_resolved_before_it_is_posted_is_never_posted(svc: Svc) {
    let (setup, run, id) = qa_finding_setup(svc);
    let env = &setup.env;
    env.run(&["resolve", &id, "--fixed", &setup.head]);
    svc.link(&setup);
    qa(env, &["run", "end", "--run", &run]);
    let dry = dry_run(env, svc, &[]);
    assert!(
        writes_for(&dry, &format!("{id}/c1")).is_empty(),
        "never posted: {dry}"
    );
    assert!(
        writes_for(&dry, &format!("{id}/c2")).is_empty(),
        "nor its fix reply: {dry}"
    );
    assert!(!skipped_items(&dry).contains(&id), "silent: {dry}");
    let summary = write_text(&dry, "body", "qa-record");
    assert!(!summary.contains("Payment hangs."), "{summary}");
    assert!(
        summary.contains("1 more finding was fixed or dropped before it was posted."),
        "{summary}"
    );
    // The failing check is still something to fix: no thread says why it failed.
    assert!(summary.starts_with("**⚠️ 1 to fix** at `"), "{summary}");
    assert!(summary.contains("1. 🧪 **pay failed.**"), "{summary}");
}

/// A QA run that ended before the PR was linked is no more published than a review run.
fn qa_findings_of_runs_ended_before_the_pr_are_never_published(svc: Svc) {
    let (setup, run, id) = qa_finding_setup(svc);
    let env = &setup.env;
    qa(env, &["run", "end", "--run", &run]);
    env.run(&["run", "end", "--run", &setup.run]);
    let later = unix_now() + 3600;
    svc.sync(&setup, &Remote::new());
    env.pull_with(
        &["sync", "--pr", svc.number()],
        &[("AGT_NOW", &later.to_string())],
    );
    let dry = dry_run(env, svc, &[]);
    assert_eq!(dry["writes"], json!([]), "{dry}");
    let skip = dry["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .find(|skip| skip["item"] == id.as_str())
        .unwrap_or_else(|| panic!("{dry}"));
    assert!(
        skip["reason"]
            .as_str()
            .unwrap()
            .contains("ended before the target was linked"),
        "{dry}"
    );
}

/// A branch reviewed before its PR counts as reviewed in the summary, though the run stays
/// private; a commit pushed after the PR is listed until a later review reads it.
fn the_summary_counts_commits_reviewed_before_the_pr(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    env.run(&["run", "end", "--run", &setup.run]);
    let later = (unix_now() + 3600).to_string();
    let at = [("AGT_NOW", later.as_str())];
    svc.sync(&setup, &Remote::new());
    env.pull_with(&["sync", "--pr", svc.number()], &at);
    // A review after the PR of the one commit pushed since, a pass that starts at the first head.
    env.write("b.txt", "b\n");
    let second = env.commit_all("second");
    let first = setup.head.clone();
    let pushed = Setup {
        head: second.clone(),
        ..setup
    };
    svc.sync(&pushed, &Remote::new());
    let env = &pushed.env;
    env.pull_with(&["sync", "--pr", svc.number()], &at);
    let started = env.run_with(
        &[
            "pass",
            "start",
            "--kind",
            "full",
            "--base",
            &first,
            "--reviewers",
            "-",
        ],
        Some(r#"[{"model":"m1","effort":"xhigh","harness":"codex"}]"#),
        &at,
    );
    let run = started["run"].as_str().unwrap();
    let end = [
        "pass",
        "end",
        "--run",
        run,
        "--pass",
        "c1p0",
        "--findings",
        "-",
        "--reviewer",
        "r1",
    ];
    env.run_with(&end, Some("[]"), &at);
    env.run_with(&["run", "end", "--run", run], None, &at);
    let dry = dry_run(env, svc, &[]);
    let summary = write_text(&dry, "body", "review-record");
    assert!(
        summary.starts_with("**✅ Nothing to fix** at `"),
        "{summary}"
    );
    assert!(
        !summary.to_lowercase().contains("not reviewed"),
        "{summary}"
    );
    // The earlier run, its findings and its commit stay out of everything posted.
    let posted = dry["writes"].to_string();
    for private in [
        pushed.run.as_str(),
        "In-diff text of f1",
        "General text of f2",
    ] {
        assert!(!posted.contains(private), "{private} leaked: {dry}");
    }
    env.write("c.txt", "c\n");
    let third = env.commit_all("third");
    let newest = Setup {
        head: third.clone(),
        ..pushed
    };
    svc.sync(&newest, &Remote::new());
    let env = &newest.env;
    env.pull_with(&["sync", "--pr", svc.number()], &at);
    let dry = dry_run(env, svc, &[]);
    let summary = write_text(&dry, "body", "review-record");
    assert!(
        summary.contains(&format!(
            "1 new commit not reviewed** at `{}`\n\nNot reviewed: `{}`\n",
            &third[..7],
            &third[..7]
        )),
        "{summary}"
    );
}

fn the_summary_of_one_open_finding_leads_with_what_to_fix(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    env.run(&["resolve", &setup.finding(2), "--stale"]);
    svc.link(&setup);
    let dry = dry_run(env, svc, &[]);
    let summary = write_starting(&dry, "body", "**⚠️ 1 to fix**");
    assert!(
        summary.starts_with(&format!("**⚠️ 1 to fix** at `{}`\n", &setup.head[..7])),
        "{summary}"
    );
    assert!(
        summary.contains("1. 🐛 **In-diff text of f1.** · High · `a.txt:3`"),
        "{summary}"
    );
    assert!(
        summary.contains(&format!(
            "<!-- review-record v2 id={} head={} reviews-at-head=1 open=1 -->",
            setup.run, setup.head
        )),
        "{summary}"
    );
}

/// Only the first comment of an agent is signed, with the model alone; the review batch that
/// carries an inline comment names nothing but its marker.
fn inline_finding_and_review_batch_carry_only_the_model_and_a_marker(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    svc.link(&setup);
    let dry = dry_run(env, svc, &[]);
    svc.assert_inline_dry(&setup, &dry);
}

/// The first comment of thread `id` as `list` shows it.
fn first_comment(env: &Env, id: &str) -> Value {
    thread(&env.run(&["list"]), id)["comments"][0].clone()
}

fn editing_a_posted_comment_waits_for_publish(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let (f1, host_id) = (setup.finding(1), svc.landed_inline());
    svc.land_inline(&setup);
    let comment = format!("{f1}/c1");
    let calls = env.forge_calls().len();

    let edited = env.run(&["edit", &comment, "--body", "Edited text."]);
    assert_eq!(edited["thread"]["comments"][0]["edit_pending"], true);
    assert_eq!(env.forge_calls().len(), calls, "an edit calls no host");

    // The host still shows the old text; a sync keeps the edit.
    sync(env, svc);
    let first = first_comment(env, &f1);
    assert_eq!(first["body"], "Edited text.");
    assert_eq!(first["edit_pending"], true);

    let state = snapshot(&env.state());
    let held = dry_run(env, svc, &["--only", "h9"]);
    assert_eq!(kinds(&held, "writes"), Vec::<String>::new(), "{held}");
    let listed = skipped_items(&held);
    assert_eq!(
        listed.iter().filter(|item| **item == f1).count(),
        1,
        "{held}"
    );
    let dry = dry_run(env, svc, &["--only", &f1]);
    assert_eq!(snapshot(&env.state()), state, "a dry run writes nothing");
    assert_eq!(kinds(&dry, "writes"), ["edit"], "{dry}");
    assert_eq!(dry["writes"][0]["items"], json!([comment]));
    assert_eq!(
        dry["writes"][0]["call"],
        json!(svc.call(Call::EditComment(host_id)))
    );
    let text = write_text(&dry, "body", "Edited text.");
    assert!(
        text.contains(&format!("agent-review id={comment}")),
        "{text}"
    );

    svc.accept(env, Call::EditComment(host_id), host_id);
    let published = publish(env, svc, &["--only", &f1]);
    assert_eq!(kinds(&published, "posted"), ["edit"], "{published}");
    let call = svc.call(Call::EditComment(host_id));
    let sent = input_of(&env.forge_inputs(), &call);
    assert_eq!(sent.len(), 1, "{sent:?}");
    let text = sent[0]["body"].as_str().unwrap();
    // The finding marker stays, so a later sync still matches the thread.
    assert!(text.contains("\nEdited text.\n"), "{text}");
    assert!(text.contains("review-finding v1 id="), "{text}");
    assert!(
        text.contains(&format!("agent-review id={comment}")),
        "{text}"
    );
    let first = first_comment(env, &f1);
    assert!(first.get("edit_pending").is_none(), "{first}");
    assert_eq!(first["sent"], text, "sync can still vouch for the new text");

    let again = publish(env, svc, &["--only", &f1]);
    assert_eq!(again["posted"], json!([]), "{again}");
    assert_eq!(count_calls(env, &call), 1);
}

fn deleting_a_posted_comment_waits_for_publish(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let (f1, host_id) = (setup.finding(1), svc.landed_inline());
    let landed = svc.land_inline(&setup);
    let comment = format!("{f1}/c1");
    let calls = env.forge_calls().len();

    env.run(&["edit", &comment, "--body", "Edited, then deleted."]);
    let deleted = env.run(&["delete", "--force", &comment]);
    assert_eq!(deleted["pending"], true);
    assert_eq!(deleted["thread_removed"], false);
    assert_eq!(env.forge_calls().len(), calls, "a delete calls no host");
    let first = first_comment(env, &f1);
    assert_eq!(first["delete_pending"], true);
    assert!(first.get("edit_pending").is_none(), "{first}");
    let error = env.fail(&["edit", &comment, "--body", "Too late."], None);
    assert!(
        error.contains(&format!("comment {comment} is queued for deletion")),
        "{error}"
    );

    let dry = dry_run(env, svc, &["--only", &f1]);
    assert_eq!(kinds(&dry, "writes"), ["delete"], "{dry}");
    let call = svc.call(Call::DeleteComment(host_id));
    assert_eq!(dry["writes"][0]["call"], json!(call));
    assert_eq!(dry["writes"][0]["input"], Value::Null);

    // The host shows the comment while publish syncs before the delete. After the delete it does not.
    env.reset_calls();
    svc.sync_with(&setup, Some(1), &landed);
    svc.sync_with(&setup, Some(2), &landed);
    svc.sync(&setup, &Remote::new());
    svc.accept(env, Call::DeleteComment(host_id), host_id);
    let published = publish(env, svc, &["--only", &f1]);
    assert_eq!(kinds(&published, "posted"), ["delete"], "{published}");
    assert_eq!(count_calls(env, &call), 1);
    assert!(
        !ids(&env.run(&["list"])).contains(&f1),
        "the thread is gone"
    );

    let again = publish(env, svc, &["--only", &f1]);
    assert_eq!(again["posted"], json!([]), "{again}");
    assert_eq!(count_calls(env, &call), 1);
}

fn imported_comments_are_read_only(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    svc.sync(&setup, &svc.before(&setup));
    sync(env, svc);
    let alice = format!("remote-{}", svc.alice_thread());
    let before = env.run(&["list"]);
    let imported = thread(&before, &svc.local_thread(svc.alice_thread()));
    assert_eq!(imported["comments"][0]["id"], alice.as_str());
    for args in [
        vec!["edit", &alice, "--body", "Mine now."],
        vec!["delete", "--force", &alice],
    ] {
        let error = env.fail(&args, None);
        assert!(
            error.contains(&format!(
                "comment {alice} was imported from the host and is read-only"
            )),
            "{error}"
        );
    }
    assert_eq!(env.run(&["list"]), before);
}

fn pending_changes_are_not_sent_offline_or_while_push_is_off(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let (f1, host_id) = (setup.finding(1), svc.landed_inline());
    svc.land_inline(&setup);
    let comment = format!("{f1}/c1");

    // Recording the change is local, so it works offline too.
    env.run_with(
        &["edit", &comment, "--body", "Edited text."],
        None,
        &[("AGT_OFFLINE", "1")],
    );
    let calls = env.forge_calls().len();

    let output = env.exec(
        &["publish", "--pr", svc.number()],
        None,
        &[("AGT_OFFLINE", "1")],
    );
    assert_eq!(output.status.code(), Some(6));
    let error = output.stderr_text();
    assert!(
        error.contains("offline mode forbids review sync and publish"),
        "{error}"
    );

    env.write_config("[sync]\npush = \"off\"\n");
    let kept = publish(env, svc, &[]);
    assert_eq!(kept["posted"], json!([]), "{kept}");
    assert!(kept["kept_local"].is_string(), "{kept}");
    assert_eq!(env.forge_calls().len(), calls, "nothing reached the host");
    assert_eq!(first_comment(env, &f1)["edit_pending"], true);

    // A dry run still shows the call that stays unsent.
    let dry = dry_run(env, svc, &["--only", &f1]);
    assert_eq!(
        dry["writes"][0]["call"],
        json!(svc.call(Call::EditComment(host_id)))
    );
}

fn a_comment_the_host_already_lost_is_deleted_here_without_a_call(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let (f1, host_id) = (setup.finding(1), svc.landed_inline());
    svc.land_inline(&setup);
    env.run(&["delete", "--force", &format!("{f1}/c1")]);

    svc.sync(&setup, &Remote::new());
    let published = publish(env, svc, &["--only", &f1]);
    assert_eq!(published["posted"][0]["kind"], "delete", "{published}");
    assert_eq!(published["posted"][0]["local_only"], true, "{published}");
    assert_eq!(svc.count(env, Call::DeleteComment(host_id)), 0);
    assert!(
        !ids(&env.run(&["list"])).contains(&f1),
        "the thread is gone"
    );
}

fn a_delete_the_host_answers_with_not_found_is_done(svc: Svc) {
    let setup = Setup::reviewed(svc.origin());
    let env = &setup.env;
    let (f1, host_id) = (setup.finding(1), svc.landed_inline());
    svc.land_inline(&setup);
    env.run(&["delete", "--force", &format!("{f1}/c1")]);

    env.fail_call_with(
        &strs(&svc.call(Call::DeleteComment(host_id))),
        "Not Found (HTTP 404)",
    );
    let published = publish(env, svc, &["--only", &f1]);
    assert_eq!(published["posted"][0]["kind"], "delete", "{published}");
    assert_eq!(published["posted"][0]["gone"], true, "{published}");
    assert_eq!(svc.count(env, Call::DeleteComment(host_id)), 1);
}
