//! `agt review setup`: the range, store target, review state and facts a review starts from.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::support::forge::github::{empty_pr, login};
use crate::support::forge::gitlab;
use crate::support::issue::{Github, IssueFake, Spec};
use crate::support::scenario::{end_first_pass, start_pass};
use crate::support::{Env, OutputText};

const ORIGIN: &str = "https://github.com/o/r.git";
const REVIEWERS: &str =
    r#"[{"id":"r1","model":"m","effort":"high","harness":"h","harness_version":"1"}]"#;

/// A repository whose `origin` is a local bare one under a hosted URL. A second clone pushes what
/// the repository under test never fetched.
struct Host {
    env: Env,
    author: PathBuf,
}

fn host() -> Host {
    host_at(ORIGIN)
}

fn host_at(url: &str) -> Host {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.write("AGENTS.md", "Root rule.\n");
    env.write(".github/pull_request_template.md", "Why\n");
    env.commit_all("first");
    let bare = env.path("origin.git");
    env.git(&[
        "clone",
        "-q",
        "--bare",
        env.repo.to_str().unwrap(),
        bare.to_str().unwrap(),
    ]);
    env.git(&["remote", "add", "origin", url]);
    let local = format!("url.{}.insteadOf", bare.display());
    env.git(&["config", &local, url]);
    env.git(&["fetch", "-q", "origin"]);
    let author = env.path("author");
    env.git(&[
        "clone",
        "-q",
        bare.to_str().unwrap(),
        author.to_str().unwrap(),
    ]);
    Host { env, author }
}

impl Host {
    fn git(&self, args: &[&str]) -> String {
        let mut all = vec!["-C", self.author.to_str().unwrap()];
        all.extend_from_slice(args);
        self.env.git(&all).trim().to_owned()
    }

    /// Commits `path` on the checked-out branch of the author's clone.
    fn commit(&self, path: &str, content: &str) -> String {
        let file = self.author.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, content).unwrap();
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", path]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn push(&self, reference: &str) {
        self.git(&["push", "-q", "-f", "origin", &format!("HEAD:{reference}")]);
    }

    /// Branch `name` from `from` with one commit. It is pushed as that branch and as the head of PR
    /// `number`.
    fn pull_branch(&self, number: u64, name: &str, from: &str) -> String {
        self.git(&["switch", "-q", "-C", name, from]);
        let head = self.commit(&format!("src/{number}.txt"), "one\ntwo\n");
        self.push(&format!("refs/heads/{name}"));
        self.push(&format!("refs/pull/{number}/head"));
        head
    }

    fn setup(&self, args: &[&str]) -> Value {
        let mut all = vec!["setup"];
        all.extend_from_slice(args);
        self.env.run(&all)
    }
}

/// A PR of `o/r` as the host has it.
#[derive(Clone)]
struct Pull {
    number: u64,
    head: String,
    base: String,
    base_branch: &'static str,
    head_branch: &'static str,
    state: &'static str,
}

impl Pull {
    fn new(number: u64, head: &str, base: &str) -> Self {
        Self {
            number,
            head: head.to_owned(),
            base: base.to_owned(),
            base_branch: "main",
            head_branch: "feat",
            state: "OPEN",
        }
    }

    fn url(&self) -> String {
        format!("https://github.com/o/r/pull/{}", self.number)
    }

    fn node(&self) -> Value {
        json!({
            "id": "PR_node", "number": self.number, "url": self.url(),
            "title": "Add a", "state": self.state, "isDraft": false,
            "headRefName": self.head_branch, "headRefOid": self.head,
            "baseRefName": self.base_branch, "author": {"login": "me"},
            "labels": {"nodes": []}, "autoMergeRequest": null,
            "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN", "mergeQueueEntry": null,
        })
    }

    /// Answers every read setup makes of this PR, with `checks` as its checks.
    fn serve(&self, env: &Env, checks: &[Value]) {
        let number = format!("number={}", self.number);
        env.respond(
            &view_call(&number),
            &json!({"data": {"repository": {"pullRequest": self.node()}}}).to_string(),
        );
        login(env);
        empty_pr(
            env,
            "o/r",
            &self.number.to_string(),
            self.state,
            "null",
            &self.head,
            &self.base,
        );
        let mut pull = self.node();
        pull["commits"] = json!({"nodes": [{"commit": {"statusCheckRollup": {"contexts": {
            "pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": checks,
        }}}}]});
        env.respond(&rules_call(self.base_branch), "[]");
        let branch = format!("repos/o/r/branches/{}", self.base_branch);
        env.respond(
            &["api", "--method", "GET", &branch],
            r#"{"protected":false}"#,
        );
        env.respond(
            &checks_call(&number),
            &json!({"data": {"repository": {"pullRequest": pull}}}).to_string(),
        );
        env.respond(
            &["api", "graphql", "-f", "query=MergeMethods", "-f", "owner=o", "-f", "name=r"],
            r#"{"data":{"repository":{"squashMergeAllowed":true,"mergeCommitAllowed":false,"rebaseMergeAllowed":false}}}"#,
        );
    }
}

fn view_call(number: &str) -> [&str; 10] {
    [
        "api",
        "graphql",
        "-f",
        "query=PrView",
        "-f",
        "owner=o",
        "-f",
        "name=r",
        "-F",
        number,
    ]
}

fn checks_call(number: &str) -> [&str; 10] {
    [
        "api",
        "graphql",
        "-f",
        "owner=o",
        "-f",
        "name=r",
        "-F",
        number,
        "-f",
        "query=PullChecks",
    ]
}

/// The read of the rules that say which checks `branch` requires.
fn rules_call(branch: &str) -> [&str; 5] {
    let path = match branch {
        "main" => "repos/o/r/rules/branches/main?per_page=100",
        _ => "repos/o/r/rules/branches/parent?per_page=100",
    };
    ["api", "--method", "GET", "--paginate", path]
}

/// Answers the search for your open PRs with `pulls`.
fn mine(env: &Env, pulls: &[&Pull]) {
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
    let nodes: Vec<Value> = pulls.iter().map(|pull| pull.node()).collect();
    env.respond(
        &[
            "api",
            "graphql",
            "-f",
            "query=PrSearch",
            "-f",
            "q=is:pr repo:o/r author:@me sort:created-desc is:open",
        ],
        &json!({"data": {"search": {"nodes": nodes}}}).to_string(),
    );
}

fn check_run(name: &str, status: &str, conclusion: Option<&str>, required: bool) -> Value {
    json!({
        "__typename": "CheckRun", "databaseId": 1, "name": name, "status": status,
        "conclusion": conclusion, "title": "", "detailsUrl": format!("https://ci.example.com/{name}"),
        "isRequired": required,
        "checkSuite": {"workflowRun": {"event": "pull_request", "workflow": {"name": "CI"}}},
    })
}

fn facts(result: &Value) -> Vec<&str> {
    result["unknown"]
        .as_array()
        .unwrap()
        .iter()
        .map(|unknown| unknown["fact"].as_str().unwrap())
        .collect()
}

/// The flags that later commands take.
fn store_flags(result: &Value) -> Vec<&str> {
    let flags = result["store"]["flags"].as_array().unwrap();
    flags.iter().map(|flag| flag.as_str().unwrap()).collect()
}

fn paths(result: &Value) -> Vec<&str> {
    result["changed"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect()
}

/// What setup must leave alone: all refs, HEAD, the index and the work tree.
fn untouched(env: &Env) -> (String, String, String, Vec<u8>) {
    (
        env.git(&["for-each-ref"]),
        env.git(&["symbolic-ref", "HEAD"]),
        env.git(&["status", "--porcelain", "--untracked-files=all"]),
        fs::read(env.repo.join(".git/index")).unwrap(),
    )
}

fn assert_only_reads(env: &Env) {
    for call in env.forge_calls() {
        let writes = [
            "--method POST",
            "--method PATCH",
            "--method PUT",
            "--method DELETE",
            "-X POST",
            "-X PUT",
            "-X DELETE",
            "mutation",
        ];
        assert!(!writes.iter().any(|write| call.contains(write)), "{call}");
    }
}

#[test]
fn a_pull_by_number_gives_its_own_ends_and_every_job() {
    let host = host();
    let base = host.git(&["rev-parse", "HEAD"]);
    let head = host.pull_branch(9, "feat", "main");
    // The base branch moves on, and nothing of it is fetched.
    host.git(&["switch", "-q", "main"]);
    let tip = host.commit("later.txt", "later\n");
    host.push("refs/heads/main");
    host.env.write_config(&Github.config(false));
    (&Github as &dyn IssueFake).serve(&host.env, &[Spec::new(1, "Unrelated")]);
    host.env.issue(&["sync"]);
    let pull = Pull::new(9, &head, &tip);
    pull.serve(
        &host.env,
        &[
            check_run("lint", "COMPLETED", Some("FAILURE"), false),
            check_run("build", "COMPLETED", Some("SUCCESS"), true),
            check_run("e2e", "IN_PROGRESS", None, false),
        ],
    );
    let before = untouched(&host.env);
    let packets = host.env.path("packets");

    let result = host.setup(&["9", "--packet-dir", packets.to_str().unwrap()]);

    assert_eq!(result["outcome"], "ready", "{result}");
    assert_eq!(result["range"], json!({"base": base, "head": head}));
    assert_eq!(
        result["target"],
        json!({"kind": "pull", "given": "9", "url": pull.url(), "branch": "feat"})
    );
    assert_eq!(result["store"]["flags"], json!(["--target", "gh-9"]));
    assert_eq!(result["pr"]["own"], true);
    assert_eq!(result["pr"]["squash"], "yes");
    assert_eq!(result["reviews"]["reviewed"], false);
    assert_eq!(result["reviews"]["unreviewed_commits"], json!([head]));
    assert_eq!(
        result["ci"]["failed"],
        json!([{"name": "lint", "url": "https://ci.example.com/lint"}])
    );
    assert_eq!(
        result["ci"]["pending"],
        json!([{"name": "e2e", "url": "https://ci.example.com/e2e"}])
    );
    assert_eq!(result["ci"]["head"], head.as_str());
    assert_eq!(result["issues"], json!([]));
    assert_eq!(result["changed"]["lines"], 2);
    assert_eq!(paths(&result), ["src/9.txt"]);
    assert_eq!(
        result["rules"],
        json!([".github/pull_request_template.md", "AGENTS.md"])
    );
    assert_eq!(result["worktree"], Value::Null);
    assert_eq!(result["unknown"], json!([]), "{result}");

    let written = PathBuf::from(result["packet"]["path"].as_str().unwrap());
    let name = written.file_name().unwrap().to_str().unwrap();
    assert_eq!(name, format!("packet-{}.md", &head[..12]));
    let plain = host.env.path("plain.md");
    let range = format!("{base}..{head}");
    host.env
        .run(&["packet", &range, "--output", plain.to_str().unwrap()]);
    assert_eq!(fs::read(&written).unwrap(), fs::read(&plain).unwrap());

    assert_eq!(untouched(&host.env), before);
    assert_only_reads(&host.env);
}

#[test]
fn a_fork_pull_on_a_reused_branch_name_is_the_one_asked_for() {
    let host = host();
    let base = host.git(&["rev-parse", "HEAD"]);
    let other = host.pull_branch(7, "feat", "main");
    // PR 9 comes from a fork with the same branch name. Only its pull ref is here.
    host.git(&["switch", "-q", "-C", "feat", "main"]);
    let head = host.commit("fork.txt", "fork\n");
    host.push("refs/pull/9/head");
    host.env.git(&["fetch", "-q", "origin", "refs/heads/feat"]);
    host.env.git(&["switch", "-q", "-c", "feat", "FETCH_HEAD"]);
    Pull::new(7, &other, &base).serve(&host.env, &[]);
    Pull::new(9, &head, &base).serve(
        &host.env,
        &[check_run("fork-ci", "COMPLETED", Some("FAILURE"), true)],
    );

    let result = host.setup(&["https://github.com/o/r/pull/9"]);

    assert_eq!(result["range"], json!({"base": base, "head": head}));
    assert_eq!(result["pr"]["number"], 9);
    assert_eq!(result["ci"]["failed"][0]["name"], "fork-ci");
    assert_eq!(result["reviews"]["unreviewed_commits"], json!([head]));
    assert_eq!(paths(&result), ["fork.txt"]);
    assert_eq!(result["store"]["flags"], json!(["--target", "gh-9"]));
}

#[test]
fn a_stacked_pull_does_not_count_its_parents_commits() {
    let host = host();
    let parent = host.pull_branch(8, "parent", "main");
    let head = host.pull_branch(9, "feat", "parent");
    let mut pull = Pull::new(9, &head, &parent);
    pull.base_branch = "parent";
    pull.serve(&host.env, &[]);

    let result = host.setup(&["9"]);

    assert_eq!(result["range"], json!({"base": parent, "head": head}));
    assert_eq!(result["reviews"]["unreviewed_commits"], json!([head]));
    assert_eq!(
        result["store"]["flags"],
        json!(["--target", "gh-9", "--default-branch", parent])
    );
    // The flags give later commands the same commits.
    let status = host
        .env
        .run(&[&["status"], store_flags(&result).as_slice()].concat());
    assert_eq!(status["unreviewed_commits"], json!([head]));
}

#[test]
fn a_pull_that_leaves_its_stack_leaves_the_stored_base_too() {
    let host = host();
    let parent = host.pull_branch(8, "parent", "main");
    let head = host.pull_branch(9, "feat", "parent");
    let mut pull = Pull::new(9, &head, &parent);
    pull.base_branch = "parent";
    pull.serve(&host.env, &[]);
    let stacked = host.setup(&["9"]);
    // This stores the base that the flags name.
    start_pass(&host.env, REVIEWERS, &store_flags(&stacked));

    // The parent lands as one new commit, and the PR moves onto it.
    host.git(&["switch", "-q", "main"]);
    let landed = host.commit("src/8.txt", "one\ntwo\n");
    host.push("refs/heads/main");
    host.git(&["rebase", "-q", "--onto", "main", "parent", "feat"]);
    let moved = host.git(&["rev-parse", "HEAD"]);
    host.push("refs/heads/feat");
    host.push("refs/pull/9/head");
    host.env.git(&["fetch", "-q", "origin"]);
    Pull::new(9, &moved, &landed).serve(&host.env, &[]);

    let result = host.setup(&["9"]);

    assert_eq!(result["range"], json!({"base": landed, "head": moved}));
    let status = host
        .env
        .run(&[&["status"], store_flags(&result).as_slice()].concat());
    assert_eq!(status["base"], landed.as_str(), "{result}");
    assert_eq!(status["unreviewed_commits"], json!([moved]));
}

#[test]
fn a_stale_local_branch_does_not_move_the_ends_of_its_pull() {
    let host = host();
    host.pull_branch(9, "feat", "main");
    host.env.git(&["fetch", "-q", "origin", "refs/heads/feat"]);
    host.env.git(&["switch", "-q", "-c", "feat", "FETCH_HEAD"]);
    // The author rebases the PR onto a newer base.
    host.git(&["switch", "-q", "main"]);
    let base = host.commit("later.txt", "later\n");
    let head = host.pull_branch(9, "feat", "main");
    Pull::new(9, &head, &base).serve(&host.env, &[]);

    let result = host.setup(&["9"]);

    assert_eq!(result["range"], json!({"base": base, "head": head}));
    assert_eq!(
        result["reviews"]["unreviewed_commits"],
        json!([head]),
        "{result}"
    );
}

#[test]
fn a_head_that_its_ref_moved_away_from_is_fetched_by_its_id() {
    let host = host();
    let base = host.git(&["rev-parse", "HEAD"]);
    let head = host.pull_branch(9, "feat", "main");
    Pull::new(9, &head, &base).serve(&host.env, &[]);
    // A force push lands after the PR was read.
    host.git(&["switch", "-q", "-C", "feat", "main"]);
    host.commit("other.txt", "other\n");
    host.push("refs/heads/feat");
    host.push("refs/pull/9/head");

    let result = host.setup(&["9"]);

    assert_eq!(
        result["range"],
        json!({"base": base, "head": head}),
        "{result}"
    );
}

#[test]
fn a_branch_at_the_head_of_your_open_pull_is_that_pull() {
    let host = host();
    let base = host.git(&["rev-parse", "HEAD"]);
    let head = host.pull_branch(9, "feat", "main");
    let pull = Pull::new(9, &head, &base);
    pull.serve(&host.env, &[]);
    // Another of your PRs ends at the same commit under another branch name. It is listed first.
    let mut other = Pull::new(7, &head, &base);
    other.head_branch = "other";
    mine(&host.env, &[&other, &pull]);

    // The branch was never fetched.
    let result = host.setup(&["feat"]);

    assert_eq!(result["target"]["kind"], "pull", "{result}");
    assert_eq!(result["target"]["url"], pull.url());
    assert_eq!(result["range"], json!({"base": base, "head": head}));
}

#[test]
fn a_branch_that_no_pull_of_yours_ends_at_stays_a_branch() {
    let host = host();
    let base = host.git(&["rev-parse", "HEAD"]);
    let head = host.pull_branch(9, "feat", "main");
    // Someone else's PR has this head; the search of your own does not return it.
    let yours = Pull::new(5, &base, &base);
    mine(&host.env, &[&yours]);

    let result = host.setup(&["origin/feat"]);

    assert_eq!(result["target"]["kind"], "branch", "{result}");
    assert_eq!(result["target"]["branch"], "feat");
    assert_eq!(result["range"], json!({"base": base, "head": head}));
    assert_eq!(result["store"]["flags"], json!([]));
    assert_eq!(result["pr"], Value::Null);
    assert_eq!(result["ci"], Value::Null);
    // No records yet: the rest of the result is still there.
    assert_eq!(facts(&result), ["reviews"], "{result}");
    assert_eq!(result["reviews"]["unreviewed_commits"], json!([head]));
}

#[test]
fn a_clone_of_one_branch_measures_it_from_the_default_branch_of_the_remote() {
    let host = host();
    let base = host.git(&["rev-parse", "HEAD"]);
    let head = host.pull_branch(9, "feat", "main");
    mine(&host.env, &[]);
    // `git clone --single-branch -b feat` leaves these refs.
    host.env.git(&["fetch", "-q", "origin"]);
    host.env.git(&["switch", "-q", "feat"]);
    host.env.git(&["branch", "-q", "-D", "main"]);
    host.env
        .git(&["update-ref", "-d", "refs/remotes/origin/main"]);

    let result = host.setup(&[]);

    assert_eq!(result["range"], json!({"base": base, "head": head}));
    assert_eq!(facts(&result), ["reviews"], "{result}");
    // Later commands find no default branch of their own.
    assert_eq!(store_flags(&result), ["--default-branch", base.as_str()]);
}

#[test]
fn a_remote_branch_is_read_from_its_remote_and_stays_a_branch() {
    let host = host();
    let base = host.git(&["rev-parse", "HEAD"]);
    host.pull_branch(9, "feat", "main");
    host.env.git(&["fetch", "-q", "origin"]);
    // The branch moves on after the last fetch.
    let head = host.commit("more.txt", "more\n");
    host.push("refs/heads/feat");
    mine(&host.env, &[]);

    for name in ["origin/feat", "feat"] {
        let result = host.setup(&[name]);

        assert_eq!(result["target"]["kind"], "branch", "{name}: {result}");
        assert_eq!(result["range"], json!({"base": base, "head": head}));
    }
}

#[test]
fn a_commit_and_a_range_give_their_ends_and_the_pulls_they_end() {
    let host = host();
    let base = host.git(&["rev-parse", "HEAD"]);
    let first = host.pull_branch(9, "feat", "main");
    let head = host.commit("more.txt", "more\n");
    host.push("refs/heads/feat");
    host.env.git(&["fetch", "-q", "origin"]);
    let pull = Pull::new(9, &head, &base);
    mine(&host.env, &[&pull]);

    let commit = host.setup(&[&head]);
    assert_eq!(commit["target"]["kind"], "range");
    assert_eq!(commit["range"], json!({"base": first, "head": head}));
    assert_eq!(commit["store"]["flags"], json!(["--range", head]));
    assert_eq!(commit["writing_prs"], json!([pull.url()]));

    // A revision next to a branch name is a commit, not that branch.
    let parent = host.setup(&["origin/feat~1"]);
    assert_eq!(parent["target"]["kind"], "range", "{parent}");
    assert_eq!(parent["range"], json!({"base": base, "head": first}));

    let range = format!("{base}..{first}");
    let result = host.setup(&[&range]);
    assert_eq!(result["range"], json!({"base": base, "head": first}));
    assert_eq!(result["store"]["flags"], json!(["--range", range]));
    assert_eq!(result["writing_prs"], json!([]));
    assert_eq!(paths(&result), ["src/9.txt"]);

    // HEAD is a commit, also where the remote has a HEAD of its own.
    host.env.git(&["remote", "set-head", "origin", "main"]);
    for name in ["HEAD", "origin/HEAD"] {
        let result = host.setup(&[name]);
        assert_eq!(result["target"]["kind"], "range", "{result}");
        assert_eq!(result["range"]["head"], base.as_str());
    }
}

/// Branch `feat` with one commit in a repository with no remote.
fn local() -> Env {
    let env = Env::new();
    env.write("a.txt", "a\n");
    env.commit_all("first");
    env.git(&["switch", "-q", "-c", "feat"]);
    env.write("b.txt", "b\n");
    env.commit_all("second");
    env
}

#[test]
fn without_a_target_a_dirty_tree_is_the_target_else_the_branch() {
    let env = local();
    let head = env.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let clean = env.run(&["setup"]);
    assert_eq!(clean["target"]["kind"], "branch");
    assert_eq!(clean["range"]["head"], head.as_str());
    assert_eq!(paths(&clean), ["b.txt"]);

    env.write("c.txt", "c\n");
    let before = untouched(&env);
    let packets = env.repo.join("packets");
    let dirty = env.run(&["setup", "--packet-dir", "packets"]);
    assert_eq!(dirty["target"]["kind"], "worktree", "{dirty}");
    assert_eq!(dirty["range"], json!({"base": head, "head": null}));
    assert_eq!(dirty["store"]["flags"], json!([]));
    assert_eq!(paths(&dirty), ["c.txt"]);
    // A second packet in the tree is not part of the change.
    let again = env.run(&["setup", "--packet-dir", "packets"]);
    assert_eq!(paths(&again), ["c.txt"]);
    fs::remove_dir_all(packets).unwrap();
    assert_eq!(untouched(&env), before);

    // The commits of its branch still need their own review.
    assert_eq!(dirty["reviews"]["unreviewed_commits"], json!([head]));
    // A review of the work tree counts for it, not for the commit under it.
    assert_eq!(dirty["reviews"]["reviewed"], false);
    let run = start_pass(&env, REVIEWERS, &[]);
    end_first_pass(&env, &run, "[]");
    let reviewed = env.run(&["setup"]);
    assert_eq!(reviewed["reviews"]["reviewed"], true, "{reviewed}");
    assert_eq!(reviewed["reviews"]["reviews_at_head"], 1);

    // A detached HEAD has no branch to record uncommitted work with.
    env.git(&["switch", "-q", "--detach"]);
    let detached = env.run(&["setup"]);
    assert_eq!(detached["store"]["flags"], json!([]));
    assert_eq!(detached["reviews"], Value::Null);
    assert_eq!(facts(&detached), ["reviews"]);
}

#[test]
fn a_branch_is_measured_from_its_stored_base_until_main_is_closer() {
    let env = local();
    env.git(&["switch", "-q", "-c", "top"]);
    env.write("c.txt", "c\n");
    env.commit_all("third");
    // This stores `feat` as the default branch of the target.
    start_pass(&env, REVIEWERS, &["--default-branch", "feat"]);
    let assert_status_agrees = |result: &Value| {
        let status = env.run(&[&["status"], store_flags(result).as_slice()].concat());
        assert_eq!(status["base"], result["range"]["base"], "{result}");
        assert_eq!(
            status["unreviewed_commits"],
            result["reviews"]["unreviewed_commits"]
        );
    };

    let stacked = env.run(&["setup"]);
    assert_eq!(paths(&stacked), ["c.txt"]);
    assert_eq!(stacked["store"]["flags"], json!([]));
    assert_status_agrees(&stacked);

    // The branch moves onto a `main` that `feat` is not part of.
    env.git(&["switch", "-q", "main"]);
    env.write("d.txt", "d\n");
    env.commit_all("fourth");
    let main = env.git(&["rev-parse", "HEAD"]).trim().to_owned();
    env.git(&["rebase", "-q", "--onto", "main", "feat", "top"]);
    let moved = env.run(&["setup"]);
    assert_eq!(moved["range"]["base"], main.as_str());
    assert_eq!(paths(&moved), ["c.txt"]);
    assert_status_agrees(&moved);

    env.git(&["branch", "-q", "-D", "feat"]);
    let without = env.run(&["setup"]);
    assert_eq!(facts(&without), ["range"], "{without}");
    assert_eq!(without["range"], moved["range"]);
    assert_status_agrees(&without);
}

#[test]
fn a_tree_with_no_change_to_commit_leaves_the_branch_as_the_target() {
    let env = local();
    // The packet of the first run is an untracked file for the second.
    for _ in 0..2 {
        let result = env.run(&["setup", "--packet-dir", "packets"]);
        assert_eq!(result["target"]["kind"], "branch", "{result}");
        assert_eq!(result["outcome"], "ready");
    }
    fs::remove_dir_all(env.repo.join("packets")).unwrap();

    let library = env.path("library");
    let library = library.to_str().unwrap();
    env.git(&["clone", "-q", env.repo.to_str().unwrap(), library]);
    let allow_files = ["-c", "protocol.file.allow=always"];
    env.git(
        &[
            &allow_files[..],
            &["submodule", "--quiet", "add", library, "lib"],
        ]
        .concat(),
    );
    env.commit_all("add library");
    // `git status` lists the submodule, but no commit here would hold this file.
    env.write("lib/notes.txt", "n\n");
    let result = env.run(&["setup"]);
    assert_eq!(result["target"]["kind"], "branch", "{result}");
    assert_eq!(result["outcome"], "ready");
}

#[test]
fn rules_list_the_files_above_a_change_and_every_template() {
    let env = local();
    for path in [
        ".github/PULL_REQUEST_TEMPLATE/one.md",
        "CONTRIBUTING.md",
        "PULL_REQUEST_TEMPLATE/two.md",
        "docs/PULL_REQUEST_TEMPLATE/three.md",
        "new/REVIEW.md",
        "old/AGENTS.md",
        "unchanged/AGENTS.md",
    ] {
        env.write(path, "Rule.\n");
    }
    env.write("old/code.txt", "one\ntwo\nthree\n");
    env.commit_all("rules");
    env.git(&["mv", "old/code.txt", "new/code.txt"]);
    env.commit_all("move");

    // The rules of both ends of a rename apply.
    assert_eq!(
        env.run(&["setup", "HEAD"])["rules"],
        json!([
            ".github/PULL_REQUEST_TEMPLATE/one.md",
            "CONTRIBUTING.md",
            "PULL_REQUEST_TEMPLATE/two.md",
            "docs/PULL_REQUEST_TEMPLATE/three.md",
            "new/REVIEW.md",
            "old/AGENTS.md",
        ])
    );
}

#[test]
fn an_empty_diff_is_empty_with_no_packet() {
    let env = local();
    env.git(&["switch", "-q", "main"]);
    let packets = env.path("packets");

    let result = env.run(&["setup", "main", "--packet-dir", packets.to_str().unwrap()]);

    assert_eq!(result["outcome"], "empty", "{result}");
    assert_eq!(result["packet"], Value::Null);
    assert_eq!(fs::read_dir(packets).unwrap().count(), 0);
}

#[test]
fn a_linked_worktree_at_the_head_is_reported_and_the_main_checkout_never() {
    let env = local();
    assert_eq!(env.run(&["setup"])["worktree"], Value::Null);
    let linked = env.path("linked");
    env.git(&[
        "worktree",
        "add",
        "-q",
        "--detach",
        linked.to_str().unwrap(),
        "feat",
    ]);
    let result = env.run(&["setup", "feat"]);
    assert_eq!(
        result["worktree"],
        json!({"path": linked.to_str().unwrap(), "branch": null, "clean": true})
    );
}

#[test]
fn a_base_commit_no_branch_holds_is_fetched_by_its_id() {
    let host = host();
    let base = host.git(&["rev-parse", "HEAD"]);
    let head = host.pull_branch(9, "feat", "main");
    // The base branch of the PR was deleted after it moved on.
    host.git(&["switch", "-q", "-C", "parent", "main"]);
    let tip = host.commit("parent.txt", "parent\n");
    host.push("refs/heads/parent");
    host.git(&["push", "-q", "origin", ":refs/heads/parent"]);
    let mut pull = Pull::new(9, &head, &tip);
    pull.base_branch = "parent";
    pull.serve(&host.env, &[]);

    let result = host.setup(&["9"]);

    assert_eq!(
        result["range"],
        json!({"base": base, "head": head}),
        "{result}"
    );
    assert_eq!(facts(&result), ["issues"], "{result}");
}

#[test]
fn a_merged_pull_without_its_base_commit_is_an_error() {
    let host = host();
    let base = host.git(&["rev-parse", "HEAD"]);
    let head = host.pull_branch(9, "feat", "main");
    let mut pull = Pull::new(9, &head, &base);
    pull.state = "MERGED";
    pull.serve(&host.env, &[]);
    host.env.fail_call_with(
        &["api", "--method", "GET", "user"],
        "gh: HTTP 401 Unauthorized",
    );

    let output = host
        .env
        .agt(&host.env.repo)
        .args(["setup", "9"])
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(
        output.stderr_text().contains("base commit"),
        "{}",
        output.stderr_text()
    );
}

/// PR 9 of your own, set up once so that the store has it.
fn synced() -> (Host, Pull) {
    let host = host();
    let base = host.git(&["rev-parse", "HEAD"]);
    let head = host.pull_branch(9, "feat", "main");
    let pull = Pull::new(9, &head, &base);
    pull.serve(&host.env, &[]);
    host.setup(&["9"]);
    (host, pull)
}

/// Records a finished review of PR 9 with no findings.
fn review(host: &Host, pull: &Pull) {
    let run = start_pass(
        &host.env,
        REVIEWERS,
        &["--target", "gh-9", "--since", &pull.base],
    );
    end_first_pass(&host.env, &run, "[]");
}

fn outcome(host: &Host, args: &[&str]) -> Value {
    let result = host.setup(&[&["9"], args].concat());
    result["outcome"].clone()
}

#[test]
fn skip_needs_every_one_of_its_conditions() {
    let (host, pull) = synced();
    // Not reviewed.
    assert_eq!(outcome(&host, &["--skip-reviewed"]), "ready");
    review(&host, &pull);
    assert_eq!(outcome(&host, &["--skip-reviewed"]), "skip");
    // Not asked for.
    assert_eq!(outcome(&host, &[]), "ready");
    // Not your own.
    let user = ["api", "--method", "GET", "user"];
    host.env.respond(&user, r#"{"login":"other"}"#);
    assert_eq!(outcome(&host, &["--skip-reviewed"]), "ready");
    login(&host.env);
    // An open thread.
    host.env.run(&[
        "comment",
        "--target",
        "gh-9",
        "--body",
        "Why?",
        "--path",
        "src/9.txt",
        "--line",
        "1",
    ]);
    let threaded = host.setup(&["9", "--skip-reviewed"]);
    assert_eq!(threaded["outcome"], "ready", "{threaded}");
    assert_eq!(threaded["reviews"]["reviewed"], true);
    assert_eq!(
        threaded["reviews"]["open_threads"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn an_unreviewed_commit_prevents_skip() {
    let (host, mut pull) = synced();
    review(&host, &pull);
    let reviewed = pull.head.clone();
    // A commit and its revert keep the reviewed tree, so a commit is still unreviewed.
    let added = host.commit("undone.txt", "undone\n");
    host.git(&["revert", "--no-edit", "HEAD"]);
    pull.head = host.git(&["rev-parse", "HEAD"]);
    host.push("refs/pull/9/head");
    pull.serve(&host.env, &[]);

    let result = host.setup(&["9", "--skip-reviewed"]);

    assert_eq!(result["reviews"]["reviewed"], true, "{result}");
    assert_eq!(result["reviews"]["unreviewed_commits"], json!([added]));
    assert_eq!(result["store"]["review_from"], reviewed.as_str());
    assert_eq!(result["outcome"], "ready");
}

#[test]
fn a_fact_that_cannot_be_read_is_unknown_and_the_rest_stays() {
    let host = host();
    let base = host.git(&["rev-parse", "HEAD"]);
    let head = host.pull_branch(9, "feat", "main");
    Pull::new(9, &head, &base).serve(&host.env, &[]);
    host.env
        .fail_call_with(&checks_call("number=9"), "gh: HTTP 502");
    host.env.fail_call_with(
        &["api", "--method", "GET", "user"],
        "gh: HTTP 401 Unauthorized",
    );

    let result = host.setup(&["9"]);

    assert_eq!(result["ci"], Value::Null, "{result}");
    assert_eq!(result["pr"]["own"], Value::Null);
    assert_eq!(result["range"], json!({"base": base, "head": head}));
    assert_eq!(result["outcome"], "ready");
    for fact in ["ci", "reviews", "range"] {
        assert!(facts(&result).contains(&fact), "{fact}: {result}");
    }
    let reasons = result["unknown"].to_string();
    assert!(
        reasons.contains("502") && reasons.contains("401"),
        "{reasons}"
    );
}

#[test]
fn offline_a_branch_is_set_up_with_its_pull_unknown() {
    let host = host();
    host.env.git(&["switch", "-q", "-c", "feat"]);
    host.env.write("b.txt", "b\n");
    host.env.commit_all("second");

    let result = host.setup(&["--offline"]);

    assert_eq!(result["outcome"], "ready", "{result}");
    assert_eq!(paths(&result), ["b.txt"]);
    assert_eq!(facts(&result), ["pr", "range", "reviews"]);
    assert!(host.env.forge_calls().is_empty());
}

#[test]
fn reads_that_do_not_depend_on_each_other_run_at_the_same_time() {
    let host = host();
    let base = host.git(&["rev-parse", "HEAD"]);
    let head = host.pull_branch(9, "feat", "main");
    Pull::new(9, &head, &base).serve(&host.env, &[]);
    // The sync and the CI read each wait until the other was asked for.
    let log = host.env.path("forge").join("calls.log");
    let serial = host.env.path("serial");
    let wait_for = |other: &str| {
        format!(
            "tries=0\nuntil grep -q 'query={other}' '{log}'; do\n  tries=$((tries+1))\n  if [ $tries -gt 200 ]; then touch '{serial}'; break; fi\n  sleep 0.05\ndone\n",
            log = log.display(),
            serial = serial.display(),
        )
    };
    let sync = [
        "api",
        "graphql",
        "-f",
        "owner=o",
        "-f",
        "name=r",
        "-F",
        "number=9",
        "-f",
        "query=PullRequest",
    ];
    host.env.hook_call(&sync, &wait_for("PullChecks"));
    host.env
        .hook_call(&checks_call("number=9"), &wait_for("PullRequest"));

    host.setup(&["9"]);

    assert!(!Path::new(&serial).exists());
}

#[test]
fn a_target_that_names_no_change_is_an_error() {
    let env = local();
    let refused: [(&[&str], i32, &str); 4] = [
        (&["setup", "nowhere"], 6, "nowhere"),
        (&["setup", "main..nowhere"], 6, "nowhere"),
        (&["setup", "main...feat"], 2, "symmetric"),
        (&["setup", "--range", "main..feat"], 2, "as an argument"),
    ];
    for (args, code, reason) in refused {
        let output = env.agt(&env.repo).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(code), "{args:?}");
        let stderr = output.stderr_text();
        assert!(stderr.contains(reason), "{stderr}");
    }
    env.git(&["switch", "-q", "--detach"]);
    let output = env.agt(&env.repo).arg("setup").output().unwrap();
    assert!(output.stderr_text().contains("HEAD is detached"));
}

#[test]
fn a_gitlab_mr_lists_the_jobs_and_trigger_jobs_of_its_pipeline() {
    let host = host_at("https://gitlab.com/g/p.git");
    let base = host.git(&["rev-parse", "HEAD"]);
    host.git(&["switch", "-q", "-c", "feat"]);
    host.commit(".gitlab/merge_request_templates/Default.md", "Why\n");
    let head = host.commit("b.txt", "b\n");
    host.push("refs/merge-requests/3/head");
    let mr = json!({
        "iid": 3, "web_url": "https://gitlab.com/g/p/-/merge_requests/3", "title": "Add b",
        "state": "opened", "draft": false, "source_branch": "feat", "target_branch": "main",
        "sha": head, "author": {"username": "me"}, "labels": [], "has_conflicts": false,
        "squash_on_merge": true, "project_id": 1, "source_project_id": 2, "target_project_id": 1,
        "diff_refs": {"base_sha": base, "head_sha": head, "start_sha": base},
        "head_pipeline": {"id": 99, "status": "failed", "sha": head, "project_id": 1},
    });
    let env = &host.env;
    gitlab::login(env);
    let merge_request = "projects/g%2Fp/merge_requests/3";
    env.respond(&["api", "-X", "GET", merge_request], &mr.to_string());
    for path in ["discussions", "draft_notes"] {
        let list = format!("{merge_request}/{path}?per_page=100");
        env.respond(&["api", "-X", "GET", "--paginate", &list], "[]");
    }
    let pipeline = |list: &str, jobs: Value| {
        let path = format!("projects/1/pipelines/99/{list}?per_page=100");
        env.respond(
            &["api", "-X", "GET", "--paginate", &path],
            &jobs.to_string(),
        );
    };
    pipeline(
        "jobs",
        json!([
            {"id": 1, "name": "test", "status": "failed", "web_url": "https://gitlab.com/j/1"},
            {"id": 2, "name": "deploy", "status": "created", "web_url": "https://gitlab.com/j/2"},
            {"id": 3, "name": "lint", "status": "success", "web_url": "https://gitlab.com/j/3"},
        ]),
    );
    pipeline(
        "bridges",
        json!([{"id": 4, "name": "child", "status": "failed", "web_url": null,
            "downstream_pipeline": {"web_url": "https://gitlab.com/p/100"}}]),
    );

    let result = host.setup(&["3"]);

    assert_eq!(
        result["range"],
        json!({"base": base, "head": head}),
        "{result}"
    );
    assert_eq!(result["store"]["flags"], json!(["--target", "gl-3"]));
    assert_eq!(result["pr"]["own"], true, "{result}");
    assert_eq!(result["pr"]["squash"], "yes");
    assert_eq!(
        result["ci"]["failed"],
        json!([
            {"name": "test", "url": "https://gitlab.com/j/1"},
            {"name": "child", "url": "https://gitlab.com/p/100"},
        ]),
        "{result}"
    );
    assert_eq!(result["ci"]["pending"][0]["name"], "deploy");
    assert_eq!(result["ci"]["status"], "blocked");
    assert_eq!(facts(&result), ["issues"], "{result}");
    assert_eq!(
        result["rules"],
        json!([
            ".github/pull_request_template.md",
            ".gitlab/merge_request_templates/Default.md",
            "AGENTS.md"
        ])
    );
    assert_only_reads(env);

    // The jobs of a pipeline that ran an older head are not of this one.
    let commit = format!("projects/g%2Fp/repository/commits/{base}");
    env.respond(
        &["api", "-X", "GET", &commit],
        &json!({"id": base, "parent_ids": []}).to_string(),
    );
    let mut stale = mr;
    stale["head_pipeline"]["sha"] = json!(base);
    env.respond(&["api", "-X", "GET", merge_request], &stale.to_string());
    let result = host.setup(&["3"]);
    assert_eq!(result["ci"]["failed"], json!([]), "{result}");
}

#[test]
fn a_check_state_that_cannot_be_read_is_unknown_and_the_jobs_stay() {
    let host = host();
    let base = host.git(&["rev-parse", "HEAD"]);
    let head = host.pull_branch(9, "feat", "main");
    let checks = [check_run("lint", "COMPLETED", Some("FAILURE"), false)];
    Pull::new(9, &head, &base).serve(&host.env, &checks);
    host.env.fail_call_with(&rules_call("main"), "gh: HTTP 502");

    let result = host.setup(&["9"]);

    assert_eq!(result["ci"]["failed"][0]["name"], "lint", "{result}");
    assert_eq!(facts(&result), ["ci", "issues"], "{result}");
    let reason = result["unknown"][0]["reason"].as_str().unwrap();
    assert!(reason.contains("502"), "{reason}");
}

#[test]
fn a_linked_issue_of_the_local_copy_is_listed() {
    let host = host();
    let base = host.git(&["rev-parse", "HEAD"]);
    let head = host.pull_branch(9, "feat", "main");
    let pull = Pull::new(9, &head, &base);
    pull.serve(&host.env, &[]);
    let issue = |args: &[&str]| {
        let output = host
            .env
            .bin(&host.env.repo)
            .args(["issue", "--tracker", "local"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", output.stderr_text());
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let made = issue(&["create", "--title", "Broken a"]);
    let key = made["key"].as_str().unwrap();
    issue(&["link", key, "--pr", &pull.url()]);

    let result = host.setup(&["9"]);

    assert_eq!(
        result["issues"],
        json!([{"key": key, "title": "Broken a", "url": null}]),
        "{result}"
    );
    // The tracker of the repository was never synced, so it may hold more.
    assert_eq!(facts(&result), ["issues"], "{result}");
}

#[test]
fn a_pull_is_fetched_from_the_remote_of_its_repository() {
    let host = host();
    let base = host.git(&["rev-parse", "HEAD"]);
    // `origin` becomes a fork with its own PR 9. `upstream` has the PR asked for.
    let fork = host.env.path("fork.git");
    let fork_url = "https://github.com/me/r.git";
    host.git(&["init", "-q", "--bare", fork.to_str().unwrap()]);
    host.git(&["switch", "-q", "-C", "theirs", "main"]);
    host.commit("theirs.txt", "theirs\n");
    host.git(&[
        "push",
        "-q",
        fork.to_str().unwrap(),
        "HEAD:refs/pull/9/head",
    ]);
    host.git(&["switch", "-q", "main"]);
    let head = host.pull_branch(9, "feat", "main");
    host.env.git(&["remote", "rename", "origin", "upstream"]);
    host.env.git(&["remote", "add", "origin", fork_url]);
    let local = format!("url.{}.insteadOf", fork.display());
    host.env.git(&["config", &local, fork_url]);
    Pull::new(9, &head, &base).serve(&host.env, &[]);

    let result = host.setup(&["https://github.com/o/r/pull/9"]);

    assert_eq!(
        result["range"],
        json!({"base": base, "head": head}),
        "{result}"
    );
}

#[test]
fn a_default_or_detached_branch_names_its_range() {
    let env = local();
    let head = env.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let main = env.git(&["rev-parse", "main"]).trim().to_owned();
    assert_eq!(env.run(&["setup", "feat"])["store"]["flags"], json!([]));
    assert_eq!(
        env.run(&["setup", "main"])["store"]["flags"],
        json!(["--range", format!("{main}..{main}")])
    );
    env.git(&["switch", "-q", "--detach"]);
    assert_eq!(
        env.run(&["setup", "feat"])["store"]["flags"],
        json!(["--range", format!("{main}..{head}")])
    );
}
