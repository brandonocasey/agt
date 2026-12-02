//! `agt cleanup --only worktrees` against a local bare repository as origin (reached through
//! `insteadOf`, so `origin` reads as a GitHub or GitLab URL) and the fake `gh`/`glab`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use serde_json::{Value, json};

use crate::support::forge::argv::tea_get;
use crate::support::forge::forgejo;
use crate::support::process::{self, output_within};
use crate::support::{Env, Sealed, backup_path, proc_start, read_backup, strs, unix_now};

const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct Site {
    env: Env,
    bare: PathBuf,
    /// How many days past the real time the run's clock is; worktrees made by a test are
    /// quiet for 3 days only once this is past 3.
    days_on: i64,
}

impl Site {
    fn new() -> Self {
        Self::at("git@github.com:acme/app.git")
    }

    /// A repository with one commit on `main`, pushed to a bare origin that `url` names.
    fn at(url: &str) -> Self {
        let env = Env::new();
        let bare = env.path("origin.git");
        env.git(&["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()]);
        env.write("base.txt", "base\n");
        env.commit_all("base");
        env.git(&["remote", "add", "origin", url]);
        env.git(&["config", &format!("url.{}.insteadOf", bare.display()), url]);
        env.git(&["push", "-q", "origin", "main"]);
        env.git(&["remote", "set-head", "origin", "main"]);
        Self {
            env,
            bare,
            days_on: 4,
        }
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let mut all = vec!["-C", dir.to_str().unwrap()];
        all.extend_from_slice(args);
        self.env.git(&all)
    }

    /// A branch with a worktree under `trees/` and one commit; returns the worktree.
    fn branch(&self, name: &str) -> PathBuf {
        let wt = self.env.path("trees").join(name);
        self.env
            .git(&["worktree", "add", "-q", "-b", name, wt.to_str().unwrap()]);
        self.commit(&wt, name);
        wt
    }

    fn commit(&self, dir: &Path, file: &str) -> String {
        fs::write(dir.join(file), file).unwrap();
        self.git(dir, &["add", "-A"]);
        self.git(dir, &["commit", "-q", "-m", file]);
        self.git(dir, &["rev-parse", "HEAD"])
    }

    fn tip(&self, branch: &str) -> String {
        self.env.git(&["rev-parse", branch])
    }

    /// Puts the work of `branch` on `main` as one new commit, as a squash merge does.
    fn squash(&self, branch: &str) {
        self.env.git(&["merge", "-q", "--squash", branch]);
        self.env
            .git(&["commit", "-q", "-m", &format!("squash {branch}")]);
    }

    fn branches(&self) -> Vec<String> {
        self.env
            .git(&["for-each-ref", "--format=%(refname:short)", "refs/heads"])
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn agt_in(&self, dir: &Path, args: &[&str]) -> Output {
        let now = i64::try_from(unix_now()).unwrap() + self.days_on * 86_400;
        output_within(
            self.env
                .bin(dir)
                .env("AGT_NOW", now.to_string())
                .args(["cleanup", "--only", "worktrees"])
                .args(args),
            Duration::from_secs(30),
        )
    }

    /// The report of the one repository, after `agt cleanup --only worktrees <args>` in the main checkout.
    fn run(&self, args: &[&str]) -> Value {
        self.run_in(&self.env.repo, args)
    }

    fn run_in(&self, dir: &Path, args: &[&str]) -> Value {
        let output = self.agt_in(dir, args);
        assert!(
            output.status.success(),
            "agt cleanup --only worktrees {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        report["worktrees"]["repositories"][0].clone()
    }

    /// Answers the fake `gh` for the PRs of `branch`.
    fn pulls(&self, branch: &str, nodes: &[Value]) {
        self.pages(branch, None, nodes, None);
    }

    fn pages(&self, branch: &str, after: Option<&str>, nodes: &[Value], next: Option<&str>) {
        self.pages_of("app", branch, after, nodes, next);
    }

    /// Answers the fake `gh` for the PRs of `branch` in the repository `acme/<name>`.
    fn pulls_of(&self, name: &str, branch: &str, nodes: &[Value]) {
        self.pages_of(name, branch, None, nodes, None);
    }

    fn pages_of(
        &self,
        name: &str,
        branch: &str,
        after: Option<&str>,
        nodes: &[Value],
        next: Option<&str>,
    ) {
        let branch = format!("branch={branch}");
        let name = format!("name={name}");
        let mut args = vec![
            "api",
            "graphql",
            "-f",
            "owner=acme",
            "-f",
            &name,
            "-f",
            &branch,
            "-f",
            "query=LandedPulls",
        ];
        let cursor = after.map(|after| format!("cursor={after}"));
        if let Some(cursor) = &cursor {
            args.extend(["-f", cursor]);
        }
        let body = json!({"data": {"repository": {"pullRequests": {
            "pageInfo": {"hasNextPage": next.is_some(), "endCursor": next},
            "nodes": nodes,
        }}}});
        self.env.respond(&args, &body.to_string());
    }

    fn kept<'a>(&self, report: &'a Value, branch: &str) -> &'a Value {
        report["kept"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["branch"] == branch)
            .unwrap_or_else(|| panic!("{branch} is not kept: {report}"))
    }
}

fn pull(number: u64, state: &str, base: &str, branch: &str, head: &str, cross: bool) -> Value {
    json!({
        "number": number,
        "url": format!("https://github.com/acme/app/pull/{number}"),
        "title": format!("Title of {number}"),
        "state": state,
        "mergedAt": (state == "MERGED").then_some("2026-01-01T00:00:00Z"),
        "closedAt": (state == "CLOSED").then_some("2026-02-03T04:05:06Z"),
        "baseRefName": base,
        "headRefName": branch,
        "headRefOid": head,
        "isCrossRepository": cross,
    })
}

fn merged(number: u64, branch: &str, head: &str) -> Value {
    pull(number, "MERGED", "main", branch, head, false)
}

#[test]
fn the_default_cleanup_pass_never_removes_a_landed_worktree() {
    let site = Site::new();
    let wt = site.branch("done");
    site.env.git(&["merge", "-q", "done"]);
    let output = site
        .env
        .bin(&site.env.repo)
        .args(["cleanup", "--yes"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["worktrees"], Value::Null);
    assert!(wt.exists());
    site.env
        .git(&["rev-parse", "--verify", "--quiet", "refs/heads/done"]);
    // Worktree flags alone do not opt in.
    let output = site
        .env
        .bin(&site.env.repo)
        .args(["cleanup", "--yes", "--dirty"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--dirty needs --only worktrees"),
        "{stderr}"
    );
    assert!(wt.exists());
    let output = site
        .env
        .bin(&site.env.repo)
        .args(["cleanup", "--count", "--worktree", "done"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn the_manual_list_names_the_command_that_deletes_a_worktree_backup() {
    let site = Site::new();
    site.branch("done");
    site.env.git(&["merge", "-q", "done"]);
    let report = site.run(&["--recent", "--yes"]);
    let id = report["removed"][0]["id"].as_str().unwrap();
    // The backup is stamped with the sweep's clock, `days_on` days ahead.
    let backups = |days: i64| {
        let now = i64::try_from(unix_now()).unwrap() + (site.days_on + days) * 86_400;
        let output = site
            .env
            .bin(&site.env.repo)
            .args(["cleanup", "--only", "manual"])
            .env("AGT_NOW", now.to_string())
            .output()
            .unwrap();
        assert!(output.status.success());
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        report["manual"]["backups"].clone()
    };
    let archive = backup_path(&site.env, id);
    let partial = archive.with_file_name(".20260101-0000-worktree-old.tar.gz.partial");
    fs::write(&partial, "interrupted").unwrap();
    let leftover = format!("0.0 MiB {}", partial.display());
    // The leftover's age is its file time, in the real clock: fresh now, old after the sweep's
    // clock jump.
    assert_eq!(backups(-site.days_on), json!([]));
    // A backup is listed only once it is 30 days old.
    assert_eq!(backups(29), json!([leftover]));
    assert_eq!(
        backups(30),
        json!([format!("agt worktree backups rm {id} --yes"), leftover])
    );
}

#[test]
fn an_ancestor_merged_branch_loses_its_clean_worktree_and_branch() {
    let site = Site::new();
    let wt = site.branch("done");
    let tip = site.tip("done");
    // A file the operating system recreates does not make the worktree dirty.
    fs::write(wt.join(".DS_Store"), "noise").unwrap();
    site.env.git(&["merge", "-q", "done"]);

    let report = site.run(&["--yes"]);
    assert_eq!(report["removed"][0]["path"], wt.to_str().unwrap());
    assert_eq!(report["removed"][0]["branch"], "done");
    let id = report["removed"][0]["id"].as_str().unwrap();
    assert!(!wt.exists());
    assert_eq!(
        report["removed"][0]["backup"],
        backup_path(&site.env, id).to_str().unwrap()
    );
    // The backup records the tip even though the branch is gone.
    assert_eq!(
        read_backup(&backup_path(&site.env, id)).record["head"],
        tip.as_str()
    );
    let deleted = &report["deleted"][0];
    assert_eq!(deleted["branch"], "done");
    assert_eq!(deleted["tip"], tip.as_str());
    assert_eq!(deleted["verdict"], "merged");
    assert_eq!(deleted["evidence"], "tip is an ancestor of main");
    assert_eq!(deleted["restore"], format!("git branch done {tip}"));
    assert_eq!(site.branches(), ["main"]);
    // Local ancestry needs no forge.
    assert_eq!(site.env.forge_calls(), Vec::<String>::new());
}

#[test]
fn a_pull_request_merged_on_another_remote_lands_the_branch() {
    let site = Site::new();
    let wt = site.branch("sq");
    let tip = site.tip("sq");
    site.squash("sq");
    site.env
        .git(&["remote", "add", "upstream", "git@github.com:acme/up.git"]);
    site.pulls("sq", &[]);
    site.pulls_of("up", "sq", &[merged(9, "sq", &tip)]);

    let report = site.run(&["--yes"]);
    assert!(!wt.exists());
    assert_eq!(report["deleted"][0]["verdict"], "squash-merged");
    assert!(
        report["deleted"][0]["evidence"]
            .as_str()
            .unwrap()
            .contains("merged PR #9"),
        "{report}"
    );
    let calls = site.env.forge_calls().join("\n");
    assert!(calls.contains("name=app"), "{calls}");
    assert!(calls.contains("name=up"), "{calls}");
}

#[test]
fn an_origin_only_the_login_identifies_is_still_looked_up() {
    let site = Site::at("git@ghe.example.org:acme/app.git");
    let wt = site.branch("sq");
    let tip = site.tip("sq");
    site.squash("sq");
    site.env
        .git(&["remote", "add", "upstream", "git@github.com:acme/up.git"]);
    site.env
        .respond(&["auth", "status", "--hostname", "ghe.example.org"], "");
    site.pulls("sq", &[merged(7, "sq", &tip)]);
    site.pulls_of("up", "sq", &[]);

    let report = site.run(&["--yes"]);
    assert!(!wt.exists(), "{report}");
    assert_eq!(report["deleted"][0]["verdict"], "squash-merged");
}

#[test]
fn remotes_origin_looks_the_branch_up_on_origin_only() {
    let site = Site::new();
    site.env.write_config("[sync]\nremotes = \"origin\"\n");
    site.branch("sq");
    let tip = site.tip("sq");
    site.squash("sq");
    site.env
        .git(&["remote", "add", "upstream", "git@github.com:acme/up.git"]);
    site.pulls("sq", &[]);
    site.pulls_of("up", "sq", &[merged(9, "sq", &tip)]);

    let report = site.run(&["--yes"]);
    assert_eq!(site.kept(&report, "sq")["verdict"], "unmerged");
    let calls = site.env.forge_calls().join("\n");
    assert!(!calls.contains("name=up"), "{calls}");
}

#[test]
fn a_squash_merged_branch_is_proven_by_a_merged_pull_request() {
    let site = Site::new();
    let wt = site.branch("sq");
    let tip = site.tip("sq");
    site.squash("sq");
    site.pulls("sq", &[merged(7, "sq", &tip)]);

    let report = site.run(&["--yes"]);
    assert!(!wt.exists());
    assert_eq!(report["removed"][0]["verdict"], "squash-merged");
    let deleted = &report["deleted"][0];
    assert_eq!(deleted["verdict"], "squash-merged");
    assert_eq!(deleted["tip"], tip.as_str());
    assert!(
        deleted["evidence"]
            .as_str()
            .unwrap()
            .contains("merged PR #7 into main"),
        "{deleted}"
    );
    assert_eq!(deleted["restore"], format!("git branch sq {tip}"));
    assert_eq!(site.branches(), ["main"]);
}

#[test]
fn a_merged_head_missing_locally_is_fetched_through_the_pull_ref() {
    let site = Site::new();
    let wt = site.branch("far");
    let tip = site.tip("far");
    // The pull request's head is one commit past the local branch, and only origin has it.
    site.git(&wt, &["push", "-q", "origin", "far"]);
    let clone = site.env.path("clone");
    site.env.git(&[
        "clone",
        "-q",
        site.bare.to_str().unwrap(),
        clone.to_str().unwrap(),
    ]);
    site.git(&clone, &["checkout", "-q", "far"]);
    let head = site.commit(&clone, "more");
    site.git(&clone, &["push", "-q", "origin", "HEAD:refs/pull/3/head"]);
    site.squash("far");
    // A second branch whose recorded head is on no pull ref: the fetch cannot confirm it.
    site.branch("lost");
    site.pulls("far", &[merged(3, "far", &head)]);
    site.pulls("lost", &[merged(9, "lost", SHA)]);
    assert!(!site.env.git_status(&["cat-file", "-e", &head]));

    let report = site.run(&["--yes"]);
    assert!(!wt.exists());
    assert_eq!(report["deleted"][0]["branch"], "far");
    assert_eq!(report["deleted"][0]["tip"], tip.as_str());
    assert_eq!(site.branches(), ["lost", "main"]);
    let lost = site.kept(&report, "lost");
    assert_eq!(lost["verdict"], "unknown");
    assert!(lost["reason"].as_str().unwrap().contains("PR #9"), "{lost}");
}

#[test]
fn a_branch_past_the_merged_pull_request_head_is_diverged() {
    let site = Site::new();
    let wt = site.branch("past");
    let head = site.tip("past");
    site.squash("past");
    site.commit(&wt, "later");
    site.pulls("past", &[merged(4, "past", &head)]);

    let report = site.run(&["--yes"]);
    let row = site.kept(&report, "past");
    assert_eq!(row["verdict"], "diverged");
    assert_eq!(row["reason"], "diverged from merged PR #4");
    assert!(wt.exists());
    assert_eq!(site.branches(), ["main", "past"]);
}

#[test]
fn open_closed_and_cross_repository_pull_requests_keep_the_branch() {
    let site = Site::new();
    for name in ["open", "closed", "fork"] {
        site.branch(name);
    }
    let (open, closed, fork) = (site.tip("open"), site.tip("closed"), site.tip("fork"));
    // An older merged PR does not outweigh the open one.
    site.pulls(
        "open",
        &[
            merged(1, "open", &open),
            pull(2, "OPEN", "main", "open", &open, false),
        ],
    );
    site.pulls(
        "closed",
        &[pull(5, "CLOSED", "main", "closed", &closed, false)],
    );
    site.pulls("fork", &[pull(6, "MERGED", "main", "fork", &fork, true)]);

    let report = site.run(&["--yes"]);
    assert_eq!(report["removed"], json!([]));
    assert_eq!(report["deleted"], json!([]));
    assert_eq!(site.kept(&report, "open")["verdict"], "open");
    let closed = site.kept(&report, "closed");
    assert_eq!(closed["verdict"], "closed");
    assert_eq!(closed["head"], site.tip("closed").as_str());
    assert_eq!(closed["title"], "Title of 5");
    assert_eq!(closed["closed_at"], "2026-02-03T04:05:06Z");
    assert!(site.kept(&report, "open").get("title").is_none());
    let reason = closed["reason"].as_str().unwrap();
    assert!(
        reason.contains("#5") && reason.contains("/pull/5"),
        "{reason}"
    );
    let fork = site.kept(&report, "fork");
    assert_eq!(fork["verdict"], "unmerged");
    assert!(
        fork["reason"]
            .as_str()
            .unwrap()
            .contains("cross-repository"),
        "{fork}"
    );
    assert_eq!(site.branches(), ["closed", "fork", "main", "open"]);
}

#[test]
fn pull_requests_are_read_to_the_last_page() {
    let site = Site::new();
    site.branch("late");
    let tip = site.tip("late");
    site.squash("late");
    let old = pull(1, "CLOSED", "main", "late", SHA, false);
    site.pages("late", None, &[old], Some("c1"));
    site.pages("late", Some("c1"), &[merged(2, "late", &tip)], None);

    let report = site.run(&["--yes"]);
    assert_eq!(report["deleted"][0]["verdict"], "squash-merged");
}

#[test]
fn a_pull_request_list_that_repeats_its_cursor_is_an_unknown_verdict() {
    let site = Site::new();
    site.branch("stuck");
    site.squash("stuck");
    site.pages("stuck", None, &[], Some("c1"));
    site.pages("stuck", Some("c1"), &[], Some("c1"));

    let report = site.run(&["--yes"]);
    let row = site.kept(&report, "stuck");
    assert_eq!(row["verdict"], "unknown");
    assert!(
        row["reason"]
            .as_str()
            .unwrap()
            .contains("repeated a page cursor"),
        "{row}"
    );
    assert_eq!(site.branches(), ["main", "stuck"]);
}

#[test]
fn a_gitlab_merge_request_proves_a_squash_and_a_cross_project_one_does_not() {
    let site = Site::at("git@gitlab.com:acme/app.git");
    site.branch("sq");
    site.branch("fork");
    let (sq, fork) = (site.tip("sq"), site.tip("fork"));
    site.squash("sq");
    site.squash("fork");
    let mr = |iid: u64, branch: &str, head: &str, source: u64| {
        json!([{
            "iid": iid,
            "web_url": format!("https://gitlab.com/acme/app/-/merge_requests/{iid}"),
            "state": "merged",
            "merged_at": "2026-01-01T00:00:00Z",
            "target_branch": "main",
            "source_branch": branch,
            "sha": head,
            "source_project_id": source,
            "target_project_id": 10,
        }])
        .to_string()
    };
    let path = |branch: &str| {
        format!("projects/acme%2Fapp/merge_requests?source_branch={branch}&state=all&per_page=100")
    };
    site.env.respond(
        &["api", "-X", "GET", "--paginate", &path("sq")],
        &mr(11, "sq", &sq, 10),
    );
    site.env.respond(
        &["api", "-X", "GET", "--paginate", &path("fork")],
        &mr(12, "fork", &fork, 99),
    );

    let report = site.run(&["--yes"]);
    assert_eq!(report["deleted"][0]["branch"], "sq");
    assert_eq!(report["deleted"][0]["verdict"], "squash-merged");
    assert_eq!(site.kept(&report, "fork")["verdict"], "unmerged");
    assert_eq!(site.branches(), ["fork", "main"]);
}

#[test]
fn a_github_open_fork_pull_request_still_gives_open_and_the_first_open_one_is_cited() {
    let site = Site::new();
    site.branch("solo");
    site.branch("both");
    let (solo, both) = (site.tip("solo"), site.tip("both"));
    site.pulls("solo", &[pull(4, "OPEN", "main", "solo", &solo, true)]);
    site.pulls(
        "both",
        &[
            pull(4, "OPEN", "main", "both", &both, true),
            pull(5, "OPEN", "main", "both", &both, false),
        ],
    );

    let report = site.run(&["--yes"]);
    for branch in ["solo", "both"] {
        let row = site.kept(&report, branch);
        assert_eq!(row["verdict"], "open", "{row}");
        assert!(
            row["reason"].as_str().unwrap().contains("open PR #4 "),
            "{row}"
        );
    }
}

#[test]
fn a_gitlab_open_fork_merge_request_still_gives_open_and_the_first_open_one_is_cited() {
    let site = Site::at("git@gitlab.com:acme/app.git");
    site.branch("solo");
    site.branch("both");
    let (solo, both) = (site.tip("solo"), site.tip("both"));
    let mr = |iid: u64, branch: &str, head: &str, source: u64| {
        json!({
            "iid": iid,
            "web_url": format!("https://gitlab.com/acme/app/-/merge_requests/{iid}"),
            "state": "opened",
            "target_branch": "main",
            "source_branch": branch,
            "sha": head,
            "source_project_id": source,
            "target_project_id": 10,
        })
    };
    let path = |branch: &str| {
        format!("projects/acme%2Fapp/merge_requests?source_branch={branch}&state=all&per_page=100")
    };
    site.env.respond(
        &["api", "-X", "GET", "--paginate", &path("solo")],
        &json!([mr(4, "solo", &solo, 555)]).to_string(),
    );
    site.env.respond(
        &["api", "-X", "GET", "--paginate", &path("both")],
        &json!([mr(4, "both", &both, 555), mr(5, "both", &both, 10)]).to_string(),
    );

    let report = site.run(&["--yes"]);
    for branch in ["solo", "both"] {
        let row = site.kept(&report, branch);
        assert_eq!(row["verdict"], "open", "{row}");
        assert!(
            row["reason"].as_str().unwrap().contains("open PR #4 "),
            "{row}"
        );
    }
}

/// The head of a Forgejo pull request: `repo` is the repository the branch lives in.
#[derive(Clone, Copy)]
struct Head<'a> {
    branch: &'a str,
    sha: &'a str,
    repo: &'a str,
}

/// A Forgejo pull request of `acme/app` as the list route shows it.
fn forgejo_pull(number: u64, state: &str, head: Head) -> Value {
    let Head { branch, sha, repo } = head;
    json!({
        "number": number,
        "html_url": format!("https://codeberg.org/acme/app/pulls/{number}"),
        "title": format!("Title of {number}"),
        "state": if state == "open" { "open" } else { "closed" },
        "merged": state == "merged",
        "merged_at": (state == "merged").then_some("2026-01-01T00:00:00Z"),
        "closed_at": (state == "closed").then_some("2026-03-04T05:06:07Z"),
        "base": {"ref": "main", "repo": {"full_name": "acme/app"}},
        "head": {"ref": branch, "sha": sha, "repo": {"full_name": repo}},
    })
}

#[test]
fn a_forgejo_pull_request_proves_a_squash_and_a_fork_one_does_not() {
    let site = Site::at("git@codeberg.org:acme/app.git");
    site.branch("sq");
    site.branch("fork");
    let (sq, fork) = (site.tip("sq"), site.tip("fork"));
    site.squash("sq");
    site.squash("fork");
    forgejo::logins(&site.env);
    site.env
        .respond(&strs(&tea_get("repos/acme/app/pulls?state=open")), "[]");
    site.env.respond(
        &strs(&tea_get("repos/acme/app/pulls?state=all")),
        &json!([
            forgejo_pull(
                11,
                "merged",
                Head {
                    branch: "sq",
                    sha: &sq,
                    repo: "acme/app",
                },
            ),
            forgejo_pull(
                12,
                "merged",
                Head {
                    branch: "fork",
                    sha: &fork,
                    repo: "someone/app",
                },
            ),
        ])
        .to_string(),
    );

    let report = site.run(&["--yes"]);
    assert_eq!(report["deleted"][0]["branch"], "sq");
    assert_eq!(report["deleted"][0]["verdict"], "squash-merged");
    assert_eq!(site.kept(&report, "fork")["verdict"], "unmerged");
    assert_eq!(site.branches(), ["fork", "main"]);
}

/// How many times the fake tea was asked for a pull request list.
fn forgejo_list_calls(site: &Site) -> usize {
    site.env
        .forge_calls()
        .iter()
        .filter(|call| call.contains("pulls?state="))
        .count()
}

#[test]
fn a_forgejo_branch_with_only_fork_pull_requests_lists_each_state_once() {
    let site = Site::at("git@codeberg.org:acme/app.git");
    site.branch("fork");
    let fork = site.tip("fork");
    site.squash("fork");
    forgejo::logins(&site.env);
    site.env
        .respond(&strs(&tea_get("repos/acme/app/pulls?state=open")), "[]");
    site.env.respond(
        &strs(&tea_get("repos/acme/app/pulls?state=all")),
        &json!([forgejo_pull(
            12,
            "merged",
            Head {
                branch: "fork",
                sha: &fork,
                repo: "someone/app",
            },
        )])
        .to_string(),
    );

    let report = site.run(&["--yes"]);
    assert_eq!(site.kept(&report, "fork")["verdict"], "unmerged");
    assert_eq!(forgejo_list_calls(&site), 2, "{:?}", site.env.forge_calls());
}

#[test]
fn a_forgejo_open_fork_pull_request_then_an_own_closed_one_lists_each_state_once() {
    let site = Site::at("git@codeberg.org:acme/app.git");
    site.branch("both");
    let both = site.tip("both");
    forgejo::logins(&site.env);
    let on = |number, state, repo| {
        forgejo_pull(
            number,
            state,
            Head {
                branch: "both",
                sha: &both,
                repo,
            },
        )
    };
    site.env.respond(
        &strs(&tea_get("repos/acme/app/pulls?state=open")),
        &json!([on(5, "open", "someone/app")]).to_string(),
    );
    site.env.respond(
        &strs(&tea_get("repos/acme/app/pulls?state=all")),
        &json!([on(5, "open", "someone/app"), on(4, "closed", "acme/app")]).to_string(),
    );

    let report = site.run(&["--yes"]);
    assert_eq!(site.kept(&report, "both")["verdict"], "closed");
    assert_eq!(forgejo_list_calls(&site), 2, "{:?}", site.env.forge_calls());
}

#[test]
fn a_forgejo_branch_with_an_open_pull_request_is_kept_without_listing_every_state() {
    let site = Site::at("git@codeberg.org:acme/app.git");
    site.branch("wip");
    let head = site.tip("wip");
    forgejo::logins(&site.env);
    site.env.respond(
        &strs(&tea_get("repos/acme/app/pulls?state=open")),
        &json!([forgejo_pull(
            7,
            "open",
            Head {
                branch: "wip",
                sha: &head,
                repo: "acme/app",
            }
        )])
        .to_string(),
    );
    let report = site.run(&["--yes"]);
    assert_eq!(site.kept(&report, "wip")["verdict"], "open");
    let reads = site.env.forge_calls();
    assert!(
        reads.iter().all(|call| !call.contains("state=all")),
        "{reads:?}"
    );
}

#[test]
fn a_closed_forgejo_pull_request_row_carries_head_title_and_closed_at() {
    let site = Site::at("git@codeberg.org:acme/app.git");
    site.branch("shelved");
    let head = site.tip("shelved");
    forgejo::logins(&site.env);
    site.env
        .respond(&strs(&tea_get("repos/acme/app/pulls?state=open")), "[]");
    site.env.respond(
        &strs(&tea_get("repos/acme/app/pulls?state=all")),
        &json!([forgejo_pull(
            7,
            "closed",
            Head {
                branch: "shelved",
                sha: &head,
                repo: "acme/app",
            }
        )])
        .to_string(),
    );
    let report = site.run(&["--yes"]);
    let row = site.kept(&report, "shelved");
    assert_eq!(row["verdict"], "closed");
    assert_eq!(row["head"], head.as_str());
    assert_eq!(row["title"], "Title of 7");
    assert_eq!(row["closed_at"], "2026-03-04T05:06:07Z");
}

/// What the Forgejo list route answers for `acme/app` in the `open` state and in every state.
fn forgejo_feed(site: &Site, open: &[Value], all: &[Value]) {
    forgejo::logins(&site.env);
    site.env.respond(
        &strs(&tea_get("repos/acme/app/pulls?state=open")),
        &json!(open).to_string(),
    );
    site.env.respond(
        &strs(&tea_get("repos/acme/app/pulls?state=all")),
        &json!(all).to_string(),
    );
}

fn fork_head<'a>(branch: &'a str, sha: &'a str) -> Head<'a> {
    Head {
        branch,
        sha,
        repo: "me/app",
    }
}

fn own_head<'a>(branch: &'a str, sha: &'a str) -> Head<'a> {
    Head {
        branch,
        sha,
        repo: "acme/app",
    }
}

#[test]
fn a_forgejo_fork_pull_request_of_the_same_branch_name_is_not_the_branchs_own() {
    for state in ["open", "closed"] {
        let site = Site::at("git@codeberg.org:acme/app.git");
        site.branch("feat");
        let tip = site.tip("feat");
        let all = [forgejo_pull(4, state, fork_head("feat", &tip))];
        let open = if state == "open" { &all[..] } else { &[] };
        forgejo_feed(&site, open, &all);

        let report = site.run(&["--yes"]);
        let row = site.kept(&report, "feat");
        assert_eq!(row["verdict"], "unmerged", "{state}: {row}");
        assert!(
            !row["reason"].as_str().unwrap().contains("#4 "),
            "{state}: {row}"
        );
    }
}

#[test]
fn a_forgejo_own_merged_pull_request_decides_beside_an_open_fork_one() {
    let site = Site::at("git@codeberg.org:acme/app.git");
    site.branch("feat");
    let tip = site.tip("feat");
    site.squash("feat");
    let all = [
        forgejo_pull(4, "open", fork_head("feat", &tip)),
        forgejo_pull(3, "merged", own_head("feat", &tip)),
    ];
    forgejo_feed(&site, &all[..1], &all);

    let report = site.run(&["--yes"]);
    assert_eq!(report["deleted"][0]["branch"], "feat");
    assert_eq!(report["deleted"][0]["verdict"], "squash-merged");
}

#[test]
fn a_forgejo_own_open_pull_request_is_cited_beside_an_open_fork_one() {
    let site = Site::at("git@codeberg.org:acme/app.git");
    site.branch("feat");
    let tip = site.tip("feat");
    let open = [
        forgejo_pull(4, "open", fork_head("feat", &tip)),
        forgejo_pull(5, "open", own_head("feat", &tip)),
    ];
    forgejo_feed(&site, &open, &open);

    let report = site.run(&["--yes"]);
    let row = site.kept(&report, "feat");
    assert_eq!(row["verdict"], "open");
    assert!(row["reason"].as_str().unwrap().contains("PR #5 "), "{row}");
}

#[test]
fn a_forgejo_origin_without_a_tea_login_keeps_every_branch_and_says_why() {
    let site = Site::at("git@codeberg.org:acme/app.git");
    site.branch("sq");
    site.squash("sq");
    let report = site.run(&["--yes"]);
    assert_eq!(report["deleted"], json!([]));
    let row = site.kept(&report, "sq");
    assert_ne!(row["verdict"], "squash-merged");
    assert!(
        row.to_string()
            .contains("tea has no login for codeberg.org"),
        "{row}"
    );
}

#[test]
fn a_dirty_worktree_stays_unless_dirty_is_passed() {
    let site = Site::new();
    let wt = site.branch("wip");
    site.env.git(&["merge", "-q", "wip"]);
    fs::write(wt.join("wip"), "changed").unwrap();
    fs::write(wt.join("fresh.txt"), "new\n").unwrap();

    let report = site.run(&["--yes"]);
    let row = site.kept(&report, "wip");
    assert_eq!(row["verdict"], "merged");
    assert!(
        row["reason"].as_str().unwrap().starts_with("dirty"),
        "{row}"
    );
    assert!(wt.exists());
    assert_eq!(site.branches(), ["main", "wip"]);

    let report = site.run(&["--yes", "--dirty"]);
    assert!(!wt.exists());
    let id = report["removed"][0]["id"].as_str().unwrap();
    let backup = read_backup(&backup_path(&site.env, id));
    // The backup holds the uncommitted change.
    assert_eq!(backup.files["wip"], b"changed");
    // `--dirty` drops untracked files, as `worktree remove --force` does: no snapshot keeps them.
    assert_eq!(report["removed"][0]["untracked_lost"], json!(["fresh.txt"]));
    assert!(!backup.files.contains_key("fresh.txt"));
    assert_eq!(site.branches(), ["main"]);
}

#[test]
fn an_ignored_secret_never_keeps_the_worktree_and_is_reported() {
    let site = Site::new();
    let wt = site.branch("env");
    site.env.git(&["merge", "-q", "env"]);
    fs::write(site.env.repo.join(".git/info/exclude"), ".env\ntarget/\n").unwrap();
    fs::write(wt.join(".env"), "TOKEN=1").unwrap();
    fs::create_dir_all(wt.join("target")).unwrap();
    fs::write(wt.join("target/out"), "built").unwrap();

    let plan = site.run(&[]);
    assert_eq!(plan["remove"][0]["ignored_lost"], json!([".env"]));
    assert!(plan["kept"].as_array().unwrap().is_empty());

    let report = site.run(&["--yes"]);
    assert!(!wt.exists());
    assert_eq!(report["removed"][0]["ignored_lost"], json!([".env"]));
    assert_eq!(site.branches(), ["main"]);
}

#[test]
fn an_untracked_file_keeps_the_worktree_unless_dirty_is_passed_and_is_then_deleted() {
    let site = Site::new();
    let wt = site.branch("loose");
    site.env.git(&["merge", "-q", "loose"]);
    // Disposable-looking names are still work: no snapshot keeps them.
    fs::write(wt.join("debug.log"), "noise").unwrap();
    fs::create_dir_all(wt.join("vendor")).unwrap();
    fs::write(wt.join("vendor/dep.go"), "package dep\n").unwrap();

    let plan = site.run(&[]);
    let row = site.kept(&plan, "loose");
    let reason = row["reason"].as_str().unwrap();
    assert!(reason.starts_with("dirty"), "{row}");
    assert!(wt.exists());

    let report = site.run(&["--yes", "--dirty"]);
    assert!(!wt.exists());
    assert_eq!(
        report["removed"][0]["untracked_lost"],
        json!(["debug.log", "vendor/dep.go"])
    );
    let id = report["removed"][0]["id"].as_str().unwrap();
    assert!(
        !read_backup(&backup_path(&site.env, id))
            .files
            .contains_key("vendor/dep.go")
    );
}

#[test]
fn an_untracked_file_a_remove_hook_writes_keeps_the_worktree() {
    let site = Site::new();
    let wt = site.branch("hooked-note");
    site.env.git(&["merge", "-q", "hooked-note"]);
    site.env
        .write_config("[worktree.hooks]\nremove = [\"touch notes.md\"]\n");

    let report = site.run(&["--yes"]);
    let row = site.kept(&report, "hooked-note");
    let reason = row["reason"].as_str().unwrap();
    assert!(
        reason.starts_with("removal failed:") && reason.contains("notes.md"),
        "{row}"
    );
    assert!(wt.join("notes.md").exists());
    assert_eq!(site.env.git(&["for-each-ref", "refs/agt/backups"]), "");
}

#[test]
fn a_live_agent_session_keeps_the_worktree() {
    let site = Site::new();
    let wt = site.branch("busy");
    site.env.git(&["merge", "-q", "busy"]);
    // Another session's process: the test process is agt's parent, so a record for it would be
    // the calling session, which never blocks.
    let other = super::Reaped::new(
        site.env
            .command("sleep", &site.env.repo)
            .arg("60")
            .spawn()
            .unwrap(),
    );
    let me = other.0.id();
    let sessions = site.env.path("home/.claude/sessions");
    fs::create_dir_all(&sessions).unwrap();
    fs::write(
        sessions.join(format!("{me}.json")),
        json!({"pid": me, "cwd": wt, "procStart": proc_start(me)}).to_string(),
    )
    .unwrap();

    let report = site.run(&["--yes"]);
    let row = site.kept(&report, "busy");
    assert!(row["reason"].as_str().unwrap().contains("session"), "{row}");
    assert!(wt.exists());
    assert_eq!(site.branches(), ["busy", "main"]);
}

#[test]
fn a_process_running_inside_the_worktree_keeps_it() {
    let site = Site::new();
    let wt = site.branch("running");
    site.env.git(&["merge", "-q", "running"]);
    let mut child = site.env.command("sleep", &wt).arg("30").spawn().unwrap();
    process::wait_for_cwd(child.id(), &wt);

    let report = site.run(&["--yes"]);
    child.kill().unwrap();
    child.wait().unwrap();
    let row = site.kept(&report, "running");
    assert!(row["reason"].as_str().unwrap().contains("runs in"), "{row}");
    assert!(wt.exists());
}

/// A daemon stand-in and a sleeping process in `wt`, each visible to the process table.
fn started_in(wt: &Path, daemon: Option<&str>) -> Vec<super::Reaped> {
    let mut children = Vec::new();
    for name in [daemon, None] {
        let child = match name {
            Some(name) => process::daemon(wt, name, &[]),
            None => std::process::Command::new("sleep")
                .arg("60")
                .current_dir(wt)
                .spawn()
                .unwrap(),
        };
        process::wait_for_cwd(child.id(), wt);
        children.push(super::Reaped::new(child));
    }
    children
}

#[test]
fn every_process_inside_the_worktree_is_named_in_the_kept_row() {
    let site = Site::new();
    let wt = site.branch("running");
    site.env.git(&["merge", "-q", "running"]);
    let children = started_in(&wt, Some("file-watch"));

    let report = site.run(&["--yes"]);
    let reason = site.kept(&report, "running")["reason"].as_str().unwrap();
    for child in &children {
        let pid = child.0.id();
        assert_eq!(
            reason.matches(&format!("process {pid} (")).count(),
            1,
            "{reason}"
        );
    }
    assert!(wt.exists());
}

#[test]
fn stop_daemons_stops_only_daemons_and_only_with_yes() {
    let site = Site::new();
    let wt = site.branch("served");
    site.env.git(&["merge", "-q", "served"]);
    let mut daemon = super::Reaped::new(process::daemon(&wt, "eslint_d", &[]));
    process::wait_for_cwd(daemon.0.id(), &wt);

    // Without the flag the daemon keeps the worktree, and the reason says how to proceed.
    let report = site.run(&["--yes"]);
    let reason = site.kept(&report, "served")["reason"].as_str().unwrap();
    assert!(
        reason.contains("[stoppable with --stop-daemons]"),
        "{reason}"
    );

    let plan = site.run(&["--stop-daemons"]);
    assert_eq!(plan["remove"][0]["stop"][0]["pid"], daemon.0.id(), "{plan}");
    assert!(daemon.0.try_wait().unwrap().is_none());
    assert!(wt.exists());

    let done = site.run(&["--stop-daemons", "--yes"]);
    assert_eq!(
        done["removed"][0]["stopped"][0]["pid"],
        daemon.0.id(),
        "{done}"
    );
    assert!(!wt.exists());
    assert!(daemon.0.wait().unwrap().code().is_none());
}

#[test]
fn stop_daemons_leaves_a_worktree_with_another_process_alone() {
    let site = Site::new();
    let wt = site.branch("mixed");
    site.env.git(&["merge", "-q", "mixed"]);
    let mut children = started_in(&wt, Some("prettierd"));

    let report = site.run(&["--stop-daemons", "--yes"]);
    let reason = site.kept(&report, "mixed")["reason"].as_str().unwrap();
    assert!(
        reason.contains("[blocking]") && reason.contains("[stoppable]"),
        "{reason}"
    );
    assert!(
        children[0].0.try_wait().unwrap().is_none(),
        "the daemon was stopped"
    );
    assert!(wt.exists());
}

#[test]
fn stop_daemons_needs_the_worktrees_kind() {
    let site = Site::new();
    let output = site
        .env
        .bin(&site.env.repo)
        .args(["cleanup", "--stop-daemons"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("--stop-daemons needs --only worktrees")
    );
}

#[test]
fn offline_skips_the_forge() {
    let site = Site::new();
    let wt = site.branch("sq");
    let tip = site.tip("sq");
    site.squash("sq");
    site.pulls("sq", &[merged(7, "sq", &tip)]);

    let report = site.run(&["--yes", "--offline"]);
    assert_eq!(site.kept(&report, "sq")["verdict"], "unmerged");
    assert!(wt.exists());
    assert_eq!(site.env.forge_calls(), Vec::<String>::new());
}

#[test]
fn agt_offline_in_the_environment_skips_the_forge_too() {
    let site = Site::new();
    let wt = site.branch("sq");
    let tip = site.tip("sq");
    site.squash("sq");
    site.pulls("sq", &[merged(7, "sq", &tip)]);

    let output = site
        .env
        .bin(&site.env.repo)
        .env("AGT_OFFLINE", "1")
        .args(["cleanup", "--only", "worktrees", "--yes"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let report = &report["worktrees"]["repositories"][0];
    assert_eq!(site.kept(report, "sq")["verdict"], "unmerged");
    assert!(wt.exists());
    assert_eq!(site.env.forge_calls(), Vec::<String>::new());
}

#[test]
fn a_failed_forge_call_is_unknown_and_keeps_everything() {
    let site = Site::new();
    site.branch("sq");
    site.squash("sq");

    let report = site.run(&["--yes"]);
    let row = site.kept(&report, "sq");
    assert_eq!(row["verdict"], "unknown");
    assert_eq!(site.branches(), ["main", "sq"]);
}

#[test]
fn a_bad_repository_config_is_reported_per_row_and_the_plan_continues() {
    let site = Site::new();
    site.branch("one");
    site.branch("two");
    site.env.git(&["merge", "-q", "one"]);
    site.env.git(&["merge", "-q", "two"]);
    fs::create_dir_all(site.env.repo.join(".config")).unwrap();
    fs::write(
        site.env.repo.join(".config/agt.toml"),
        "[worktree.hooks]\ncreate = 5\n",
    )
    .unwrap();
    let report = site.run(&[]);
    let rows = report["remove"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{report}");
    assert!(rows.iter().all(|row| row["hooks"]["error"].is_string()));
}

#[test]
fn without_yes_the_plan_names_every_action_and_nothing_changes() {
    let site = Site::new();
    let wt = site.branch("done");
    site.env.git(&["merge", "-q", "done"]);
    let sq = site.branch("sq");
    let tip = site.tip("sq");
    site.squash("sq");
    site.pulls("sq", &[merged(7, "sq", &tip)]);

    let output = site.agt_in(&site.env.repo, &[]);
    assert!(output.status.success());
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["worktrees"]["plan"], true);
    let report = &plan["worktrees"]["repositories"][0];
    assert_eq!(report["remove"].as_array().unwrap().len(), 2);
    let actions: Vec<&str> = report["delete"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["action"].as_str().unwrap())
        .collect();
    assert_eq!(actions, ["git branch -d done", "git branch -D sq"]);
    assert!(
        report["remove"][0]["action"]
            .as_str()
            .unwrap()
            .contains("git worktree remove --force")
    );
    assert!(wt.exists() && sq.exists());
    assert_eq!(site.branches(), ["done", "main", "sq"]);
    assert_eq!(site.env.git(&["for-each-ref", "refs/agt"]), "");
    assert!(!site.env.path("state/agents/backups").exists());
}

#[test]
fn the_default_the_main_the_current_branch_and_its_worktree_are_never_touched() {
    let site = Site::new();
    let current = site.branch("current");
    site.branch("side");
    site.env.git(&["merge", "-q", "current"]);
    site.env.git(&["merge", "-q", "side"]);
    // The main checkout is on a merged branch of its own.
    site.env.git(&["checkout", "-q", "-b", "trunk-copy"]);

    let report = site.run_in(&current, &["--yes"]);
    assert!(current.exists());
    assert_eq!(report["deleted"][0]["branch"], "side");
    assert_eq!(report["deleted"].as_array().unwrap().len(), 1);
    assert_eq!(site.branches(), ["current", "main", "trunk-copy"]);
}

#[test]
fn the_directory_agt_started_in_is_held_even_after_dash_c_moves_away() {
    let site = Site::new();
    let current = site.branch("current");
    site.branch("side");
    site.env.git(&["merge", "-q", "current"]);
    site.env.git(&["merge", "-q", "side"]);
    let repo = site.env.repo.to_str().unwrap();

    let report = site.run_in(&current, &["--yes", "-C", repo]);
    assert!(current.exists());
    assert_eq!(report["deleted"][0]["branch"], "side");
    assert_eq!(report["deleted"].as_array().unwrap().len(), 1);
    assert_eq!(site.branches(), ["current", "main"]);
}

#[test]
fn a_detached_worktree_the_shell_started_in_is_kept_after_dash_c() {
    let site = Site::new();
    let wt = site.branch("gone");
    site.env.git(&["merge", "-q", "gone"]);
    site.git(&wt, &["checkout", "-q", "--detach"]);
    let repo = site.env.repo.to_str().unwrap();

    let report = site.run_in(&wt, &["--yes", "-C", repo]);
    assert!(wt.exists(), "{report}");
}

#[test]
fn all_sweeps_every_configured_repository() {
    let site = Site::new();
    let wt = site.branch("done");
    site.env.git(&["merge", "-q", "done"]);
    let config = site.env.path("config/agt");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.toml"),
        format!("[worktree]\nroots = [\"{}\"]\n", site.env.repo.display()),
    )
    .unwrap();

    let report = site.run_in(&site.env.path("home"), &["--all-repos", "--yes"]);
    assert_eq!(report["repository"], site.env.repo.to_str().unwrap());
    assert_eq!(report["removed"][0]["path"], wt.to_str().unwrap());
    assert_eq!(site.branches(), ["main"]);
}

/// A worktree on a new branch at the default tip, as `agt worktree create` leaves it.
fn fresh(site: &Site) -> PathBuf {
    let wt = site.env.path("trees/fresh");
    site.env
        .git(&["worktree", "add", "-q", "-b", "fresh", wt.to_str().unwrap()]);
    wt
}

#[test]
fn a_worktree_changed_in_the_last_3_days_is_recent_unless_recent_is_passed() {
    let mut site = Site::new();
    let wt = fresh(&site);
    site.days_on = 0;

    let report = site.run(&["--yes"]);
    let row = site.kept(&report, "fresh");
    assert_eq!(row["verdict"], "recent");
    assert!(wt.exists());
    assert_eq!(site.branches(), ["fresh", "main"]);

    let report = site.run(&["--yes", "--recent"]);
    assert!(!wt.exists());
    assert_eq!(report["removed"][0]["branch"], "fresh");
    assert_eq!(site.branches(), ["main"]);
}

/// A signed HEAD's commit time MUST still decide recency when `git log` shows signatures.
#[test]
fn a_signed_commit_from_the_last_3_days_keeps_the_worktree_when_git_shows_signatures() {
    let site = Site::new();
    let key = site.env.signing_key();
    for (name, value) in [
        ("gpg.format", "ssh"),
        ("user.signingkey", key.to_str().unwrap()),
        ("log.showSignature", "true"),
    ] {
        site.env.git(&["config", name, value]);
    }
    let wt = fresh(&site);
    // Commit an hour before the sweep's clock. The files are then 4 days old.
    let committed = unix_now() + site.days_on.unsigned_abs() * 86_400 - 3_600;
    site.env.git_env(
        &[
            "-C",
            wt.to_str().unwrap(),
            "commit",
            "-q",
            "-S",
            "--allow-empty",
            "-m",
            "signed",
        ],
        &[("GIT_COMMITTER_DATE", &format!("{committed} +0000"))],
    );
    site.env.git(&["merge", "-q", "fresh"]);

    let report = site.run(&["--yes"]);
    assert_eq!(site.kept(&report, "fresh")["verdict"], "recent");
    assert!(wt.exists());
}

#[test]
fn a_worktree_quiet_for_4_days_is_removed() {
    let site = Site::new();
    let wt = fresh(&site);
    let report = site.run(&["--yes"]);
    assert!(!wt.exists());
    assert_eq!(report["removed"][0]["branch"], "fresh");
}

#[test]
fn a_nested_repository_keeps_its_worktree_even_with_dirty() {
    let site = Site::new();
    let wt = site.branch("wip");
    site.env.git(&["merge", "-q", "wip"]);
    let nested = wt.join("vendor/lib");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("lib.txt"), "lib").unwrap();
    site.git(&nested, &["init", "-q"]);
    site.git(&nested, &["add", "-A"]);
    site.git(&nested, &["commit", "-q", "-m", "lib"]);

    for args in [&["--yes"][..], &["--yes", "--dirty"]] {
        let report = site.run(args);
        let row = site.kept(&report, "wip");
        let reason = row["reason"].as_str().unwrap();
        assert!(reason.contains("vendor/lib"), "{row}");
        assert!(reason.contains("nested"), "{row}");
        assert!(nested.join(".git").exists());
        assert_eq!(site.branches(), ["main", "wip"]);
    }
}

#[test]
fn all_warns_about_an_unreadable_repository_and_sweeps_the_rest() {
    let site = Site::new();
    let wt = site.branch("done");
    site.env.git(&["merge", "-q", "done"]);
    let broken = site.env.path("home/code/broken");
    fs::create_dir_all(broken.join(".git")).unwrap();
    let config = site.env.path("config/agt");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.toml"),
        format!(
            "[worktree]\nroots = [\"{}\", \"{}\"]\n",
            broken.display(),
            site.env.repo.display()
        ),
    )
    .unwrap();

    let output = site.agt_in(&site.env.path("home"), &["--all-repos", "--yes"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let rows = report["worktrees"]["repositories"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{report}");
    let bad = rows
        .iter()
        .find(|row| row["repository"].as_str().unwrap().ends_with("broken"))
        .unwrap();
    assert_eq!(bad["warnings"].as_array().unwrap().len(), 1, "{report}");
    assert!(!wt.exists());
    assert_eq!(site.branches(), ["main"]);
}

/// The agt config roots hold a repository where `git log` fails (`log.showSignature = unset`).
/// Cleanup sweeps detached worktrees before branches, so `detached` fails before `done` is deleted.
fn site_where_git_log_fails() -> Site {
    let site = Site::new();
    site.env.git(&["branch", "done"]);
    fresh(&site);
    let detached = site.env.path("trees/detached");
    site.env.git(&[
        "worktree",
        "add",
        "-q",
        "--detach",
        detached.to_str().unwrap(),
        "main",
    ]);
    site.env.git(&["config", "log.showSignature", "unset"]);
    let config = site.env.path("config/agt");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.toml"),
        format!("[worktree]\nroots = [\"{}\"]\n", site.env.repo.display()),
    )
    .unwrap();
    site
}

#[test]
fn a_git_failure_on_one_worktree_keeps_the_rows_already_acted_on_and_warns() {
    for all_repos in [true, false] {
        let site = site_where_git_log_fails();
        let args: &[&str] = if all_repos {
            &["--all-repos", "--offline", "--yes"]
        } else {
            &["--offline", "--yes"]
        };
        let dir = if all_repos {
            site.env.path("home")
        } else {
            site.env.repo.clone()
        };

        let report = site.run_in(&dir, args);

        let deleted: Vec<&str> = report["deleted"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["branch"].as_str().unwrap())
            .collect();
        assert_eq!(deleted, ["done"], "all_repos={all_repos}: {report}");
        assert_eq!(report["removed"], json!([]), "{report}");
        let warnings: Vec<&str> = report["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|warning| warning.as_str().unwrap())
            .collect();
        assert_eq!(warnings.len(), 2, "{report}");
        let detached = site.env.path("trees/detached");
        assert!(
            warnings[0].starts_with(&format!("{}: ", detached.display())),
            "{warnings:?}"
        );
        assert!(warnings[1].starts_with("fresh: "), "{warnings:?}");
        for warning in &warnings {
            assert!(
                warning.contains("bad boolean config value 'unset' for 'log.showsignature'"),
                "{warning}"
            );
        }
        assert!(site.env.path("trees/fresh").exists());
        assert_eq!(site.branches(), ["fresh", "main"]);
    }
}

#[test]
fn main_master_and_develop_are_protected_by_name() {
    let site = Site::new();
    site.env.git(&["branch", "develop"]);
    site.env.git(&["branch", "master"]);
    site.env.git(&["branch", "other"]);

    let report = site.run(&["--yes"]);
    assert_eq!(report["deleted"][0]["branch"], "other");
    assert_eq!(report["deleted"].as_array().unwrap().len(), 1);
    assert_eq!(site.branches(), ["develop", "main", "master"]);
}

#[test]
fn a_closed_gitlab_merge_request_row_carries_head_title_and_closed_at() {
    let site = Site::at("git@gitlab.com:acme/app.git");
    site.branch("shelved");
    let head = site.tip("shelved");
    let mr = json!([{
        "iid": 7,
        "web_url": "https://gitlab.com/acme/app/-/merge_requests/7",
        "title": "Shelve it",
        "state": "closed",
        "merged_at": null,
        "closed_at": "2026-03-04T05:06:07Z",
        "target_branch": "main",
        "source_branch": "shelved",
        "sha": head,
        "source_project_id": 10,
        "target_project_id": 10,
    }]);
    site.env.respond(
        &[
            "api",
            "-X",
            "GET",
            "--paginate",
            "projects/acme%2Fapp/merge_requests?source_branch=shelved&state=all&per_page=100",
        ],
        &mr.to_string(),
    );
    let report = site.run(&["--yes"]);
    let row = site.kept(&report, "shelved");
    assert_eq!(row["verdict"], "closed");
    assert_eq!(row["head"], head.as_str());
    assert_eq!(row["title"], "Shelve it");
    assert_eq!(row["closed_at"], "2026-03-04T05:06:07Z");
}

fn full(site: &Site, args: &[&str]) -> Value {
    let output = site.agt_in(&site.env.repo, args);
    assert!(
        output.status.success(),
        "agt cleanup --only worktrees {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    report["worktrees"].clone()
}

#[test]
fn only_acts_on_the_named_rows_and_skips_the_rest_with_a_reason() {
    let site = Site::new();
    let a = site.branch("a");
    let b = site.branch("b");
    let dirty = site.branch("dirty");
    for name in ["a", "b", "dirty"] {
        site.env.git(&["merge", "-q", name]);
    }
    fs::write(dirty.join("dirty"), "changed").unwrap();

    // The plan lists the named row alone and changes nothing.
    let plan = full(&site, &["--worktree", "a"]);
    let row = &plan["repositories"][0];
    assert_eq!(row["remove"].as_array().unwrap().len(), 1, "{plan}");
    assert_eq!(row["remove"][0]["branch"], "a");
    assert_eq!(row["delete"].as_array().unwrap().len(), 1, "{plan}");
    assert!(a.exists() && b.exists());

    // A path names a row too; a named row that no longer qualifies is skipped, and a name that
    // matches no row is reported.
    let report = full(
        &site,
        &[
            "--yes",
            "--worktree",
            "a",
            "--worktree",
            "dirty",
            "--worktree",
            "no-such-branch",
        ],
    );
    let row = &report["repositories"][0];
    assert_eq!(row["removed"].as_array().unwrap().len(), 1, "{report}");
    assert_eq!(row["removed"][0]["branch"], "a");
    assert_eq!(row["deleted"][0]["branch"], "a");
    assert_eq!(row["skipped"][0]["branch"], "dirty");
    assert!(
        row["skipped"][0]["reason"]
            .as_str()
            .unwrap()
            .starts_with("dirty"),
        "{report}"
    );
    assert!(row.get("kept").is_none());
    assert_eq!(report["skipped"][0]["name"], "no-such-branch");
    assert!(!a.exists());
    // Unnamed rows are never touched.
    assert!(b.exists() && dirty.exists());
    assert_eq!(site.branches(), ["b", "dirty", "main"]);

    let report = full(&site, &["--yes", "--worktree", b.to_str().unwrap()]);
    assert_eq!(report["repositories"][0]["removed"][0]["branch"], "b");
    assert_eq!(report["skipped"], json!([]));
    assert!(!b.exists() && dirty.exists());
    assert_eq!(site.branches(), ["dirty", "main"]);
}

#[test]
fn an_unreadable_directory_keeps_its_worktree_and_the_pass_goes_on() {
    let site = Site::new();
    site.branch("a-first");
    let sealed = site.branch("z-sealed");
    for name in ["a-first", "z-sealed"] {
        site.env.git(&["merge", "-q", name]);
    }
    let locked = sealed.join("locked");
    fs::create_dir_all(&locked).unwrap();
    let _sealed = Sealed::new(&locked);

    let report = site.run(&["--yes", "--dirty"]);
    assert_eq!(report["deleted"][0]["branch"], "a-first", "{report}");
    let row = site.kept(&report, "z-sealed");
    assert!(row["reason"].as_str().unwrap().contains("locked"), "{row}");
    assert!(sealed.exists());
    assert_eq!(site.branches(), ["main", "z-sealed"]);
}

#[test]
fn the_calling_sessions_own_process_in_a_landed_worktree_is_a_warning_not_a_block() {
    let site = Site::new();
    let wt = site.branch("done");
    site.env.git(&["merge", "-q", "done"]);
    // The test process is agt's parent: the calling session. Its child holds the worktree.
    let me = std::process::id();
    let sessions = site.env.path("home/.claude/sessions");
    fs::create_dir_all(&sessions).unwrap();
    fs::write(
        sessions.join(format!("{me}.json")),
        json!({"pid": me, "cwd": site.env.repo, "procStart": proc_start(me)}).to_string(),
    )
    .unwrap();
    let child = super::Reaped::new(site.env.command("sleep", &wt).arg("60").spawn().unwrap());
    process::wait_for_cwd(child.0.id(), &wt);

    let report = site.run(&["--yes"]);
    assert_eq!(
        report["removed"][0]["path"],
        wt.to_str().unwrap(),
        "{report}"
    );
    assert!(!wt.exists());
    let warnings = report["warnings"].as_array().unwrap();
    assert!(
        warnings.iter().any(|warning| {
            let text = warning.as_str().unwrap();
            text.contains("(sleep)") && text.contains("calling session")
        }),
        "{report}"
    );
}

fn cleanup_in(env: &Env, dir: &Path) -> Output {
    env.bin(dir)
        .args(["cleanup", "--only", "worktrees", "--offline"])
        .output()
        .unwrap()
}

#[test]
fn a_repository_whose_git_config_does_not_parse_reports_gits_error() {
    let env = Env::new();
    fs::write(env.repo.join(".git/config"), "[core\n").unwrap();
    let output = cleanup_in(&env, &env.repo);
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("bad config line 1"), "{stderr}");
    assert!(!stderr.contains("not inside a git work tree"), "{stderr}");
}

#[test]
fn a_branch_whose_commits_were_rebased_onto_main_is_matched_by_author_subject_and_files() {
    let site = Site::new();
    let wt = site.branch("done");
    let tip = site.tip("done");
    site.env.write("other.txt", "other\n");
    site.env.commit_all("other");
    site.env.git(&["cherry-pick", &tip]);
    assert_ne!(site.tip("main"), tip);
    site.pulls("done", &[]);

    let report = site.run(&["--yes"]);
    assert_eq!(report["removed"][0]["path"], wt.to_str().unwrap());
    assert_eq!(report["removed"][0]["verdict"], "matched");
    assert_eq!(
        report["removed"][0]["evidence"],
        "its commit has the same author, subject and files on main, and merging it into main changes nothing"
    );
    assert_eq!(report["deleted"][0]["branch"], "done");
    assert_eq!(
        report["deleted"][0]["restore"],
        format!("git branch done {tip}")
    );
    assert_eq!(site.branches(), ["main"]);
}

#[test]
fn a_commit_on_main_with_the_same_subject_but_other_files_does_not_match() {
    let site = Site::new();
    site.branch("done");
    site.env.write("elsewhere.txt", "x\n");
    site.env.git(&["add", "-A"]);
    site.env.git(&["commit", "-q", "-m", "done"]);
    site.pulls("done", &[]);

    let report = site.run(&[]);
    assert_eq!(site.kept(&report, "done")["verdict"], "unmerged");
    assert!(report["remove"].as_array().unwrap().is_empty());
}

#[test]
fn a_matched_branch_with_a_merge_commit_is_kept() {
    let site = Site::new();
    let wt = site.branch("done");
    let tip = site.tip("done");
    site.env.write("other.txt", "other\n");
    site.env.commit_all("other");
    site.git(&wt, &["merge", "-q", "--no-ff", "-m", "sync", "main"]);
    site.env.git(&["cherry-pick", &tip]);
    site.pulls("done", &[]);

    let report = site.run(&[]);
    assert_eq!(site.kept(&report, "done")["verdict"], "unmerged");
}

#[test]
fn an_inactive_worktree_that_stays_loses_its_dependency_and_build_caches() {
    let site = Site::new();
    site.env
        .write(".gitignore", ".env\nnode_modules/\ntarget/\n");
    site.env.commit_all("ignore");
    let wt = site.branch("work");
    fs::create_dir_all(wt.join("node_modules/pkg")).unwrap();
    fs::write(wt.join("node_modules/pkg/index.js"), "x".repeat(10_000)).unwrap();
    fs::create_dir_all(wt.join("target/debug")).unwrap();
    fs::write(wt.join("target/debug/bin"), "y".repeat(10_000)).unwrap();
    fs::write(wt.join(".env"), "SECRET=1\n").unwrap();

    let plan = site.run(&[]);
    let row = &plan["caches"][0];
    assert_eq!(row["path"], wt.to_str().unwrap());
    assert_eq!(row["caches"], json!(["node_modules/", "target/"]));
    assert!(row["bytes"].as_u64().unwrap() >= 20_000);
    assert!(wt.join("node_modules").exists());

    let done = site.run(&["--yes"]);
    assert_eq!(
        done["caches"][0]["caches"],
        json!(["node_modules/", "target/"])
    );
    assert!(!wt.join("node_modules").exists());
    assert!(!wt.join("target").exists());
    assert!(wt.join("work").exists());
    assert!(wt.join(".env").exists());
    assert_eq!(site.branches(), ["main", "work"]);
}

#[test]
fn a_recently_touched_worktree_keeps_its_caches_even_with_recent() {
    let mut site = Site::new();
    site.days_on = 0;
    site.env.write(".gitignore", "node_modules/\n");
    site.env.commit_all("ignore");
    let wt = site.branch("work");
    fs::create_dir_all(wt.join("node_modules")).unwrap();
    fs::write(wt.join("node_modules/a.js"), "x").unwrap();

    let report = site.run(&["--yes", "--recent", "--dirty"]);
    assert!(report["caches"].as_array().unwrap().is_empty());
    assert!(wt.join("node_modules/a.js").exists());
}

#[test]
fn an_open_pull_request_keeps_a_branch_whose_commits_match() {
    let site = Site::new();
    site.branch("done");
    let tip = site.tip("done");
    site.env.write("other.txt", "other\n");
    site.env.commit_all("other");
    site.env.git(&["cherry-pick", &tip]);
    site.pulls("done", &[pull(5, "OPEN", "main", "done", &tip, false)]);

    let report = site.run(&[]);
    assert_eq!(site.kept(&report, "done")["verdict"], "open");
}

#[test]
fn an_amended_branch_whose_old_commit_reached_main_is_not_matched() {
    let site = Site::new();
    let wt = site.branch("done");
    let old = site.tip("done");
    site.env.write("other.txt", "other\n");
    site.env.commit_all("other");
    site.env.git(&["cherry-pick", &old]);
    // Same author, subject and files, new content.
    fs::write(wt.join("done"), "amended").unwrap();
    site.git(&wt, &["commit", "-q", "-a", "--amend", "--no-edit"]);
    site.pulls("done", &[merged(4, "done", &old)]);

    let report = site.run(&["--yes"]);
    assert_eq!(site.kept(&report, "done")["verdict"], "diverged");
    assert!(wt.exists());
    assert_eq!(site.branches(), ["done", "main"]);
}

#[test]
fn a_failed_forge_lookup_keeps_a_branch_whose_commits_match() {
    let site = Site::new();
    site.branch("done");
    let tip = site.tip("done");
    site.env.write("other.txt", "other\n");
    site.env.commit_all("other");
    site.env.git(&["cherry-pick", &tip]);

    let report = site.run(&[]);
    assert_eq!(site.kept(&report, "done")["verdict"], "unknown");
}

#[test]
fn a_conflicted_merge_that_leaves_the_main_tree_does_not_match() {
    let site = Site::new();
    fs::write(site.env.repo.join("logo.bin"), b"v0\0").unwrap();
    site.env.commit_all("add logo");
    let wt = site.env.path("trees/logo");
    site.env
        .git(&["worktree", "add", "-q", "-b", "logo", wt.to_str().unwrap()]);
    fs::write(wt.join("logo.bin"), b"v1\0").unwrap();
    site.git(&wt, &["commit", "-q", "-a", "-m", "logo"]);
    let old = site.tip("logo");
    site.env.write("other.txt", "other\n");
    site.env.commit_all("other");
    site.env.git(&["cherry-pick", &old]);
    // Same author, subject and files, new binary content: the merge conflicts.
    fs::write(wt.join("logo.bin"), b"v2\0").unwrap();
    site.git(&wt, &["commit", "-q", "-a", "--amend", "--no-edit"]);
    site.pulls("logo", &[]);

    let report = site.run(&["--yes"]);
    assert_eq!(site.kept(&report, "logo")["verdict"], "unmerged");
    assert!(wt.exists());
}

#[test]
fn a_cache_folder_that_holds_a_linked_worktree_is_kept() {
    let site = Site::new();
    site.env.write(".gitignore", "dist/\n");
    site.env.commit_all("ignore");
    let wt = site.branch("work");
    site.git(
        &wt,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "pages",
            wt.join("dist").to_str().unwrap(),
        ],
    );
    fs::write(wt.join("dist/page.html"), "edit").unwrap();

    let report = site.run(&["--yes"]);
    assert!(report["caches"].as_array().unwrap().is_empty(), "{report}");
    assert!(wt.join("dist/page.html").exists());
}

#[test]
fn an_unborn_worktree_is_left_alone_without_a_warning() {
    let site = Site::new();
    let wt = site.env.path("trees/fresh");
    site.env.git(&[
        "worktree",
        "add",
        "-q",
        "--orphan",
        "-b",
        "fresh",
        wt.to_str().unwrap(),
    ]);

    let report = site.run(&[]);
    assert_eq!(report["warnings"], json!([]));
}

#[test]
fn commits_whose_email_a_mailmap_rewrites_still_match() {
    let site = Site::new();
    site.env.write(
        ".mailmap",
        "New Name <new@example.test> <old@example.test>\n",
    );
    site.env.commit_all("mailmap");
    let wt = site.env.path("trees/done");
    site.env
        .git(&["worktree", "add", "-q", "-b", "done", wt.to_str().unwrap()]);
    fs::write(wt.join("done"), "done").unwrap();
    site.git(&wt, &["add", "-A"]);
    site.git(
        &wt,
        &[
            "-c",
            "user.email=old@example.test",
            "commit",
            "-q",
            "-m",
            "done",
        ],
    );
    let tip = site.tip("done");
    site.env.write("other.txt", "other\n");
    site.env.commit_all("other");
    site.env.git(&["cherry-pick", &tip]);
    site.pulls("done", &[]);

    let report = site.run(&[]);
    assert_eq!(report["remove"][0]["verdict"], "matched", "{report}");
}

#[test]
fn a_locked_nested_worktree_whose_folder_is_gone_does_not_stop_the_cache_pass() {
    let site = Site::new();
    site.env.write(".gitignore", "dist/\nnode_modules/\n");
    site.env.commit_all("ignore");
    let wt = site.branch("work");
    let inner = wt.join("dist");
    site.git(
        &wt,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "pages",
            inner.to_str().unwrap(),
        ],
    );
    site.git(&wt, &["worktree", "lock", inner.to_str().unwrap()]);
    fs::remove_dir_all(&inner).unwrap();
    fs::create_dir_all(wt.join("node_modules")).unwrap();
    fs::write(wt.join("node_modules/a.js"), "x").unwrap();

    let report = site.run(&[]);
    assert_eq!(report["warnings"], json!([]));
    assert_eq!(report["caches"][0]["caches"], json!(["node_modules/"]));
}
