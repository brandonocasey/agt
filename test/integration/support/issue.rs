//! `agt issue` in the isolated environment, and a fake GitHub, GitLab and Forgejo that answer an
//! issue tracker's calls. A scenario describes the host's state with [`Spec`]s, comments and PR
//! links; the [`IssueFake`] turns it into the argument lists and response bodies the fake
//! `gh`/`glab`/`tea` replays, so one scenario runs against every service.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

use super::forge::argv::{
    gh_get, gh_is_get, gh_paginate, gh_write, glab_get, glab_is_get, glab_paginate, glab_write,
    tea_get, tea_is_read, tea_write,
};
use super::forge::forgejo;
use super::{Env, OutputText, args, strs};

/// `AGT_NOW` of every issue command: 2026-10-17T12:00:00Z.
pub const NOW: i64 = 1_792_238_400;
/// The first sync lists from 90 days before [`NOW`].
pub const FIRST_SINCE: &str = "2026-07-19T12%3A00%3A00Z";

impl Env {
    pub fn issue_state(&self) -> PathBuf {
        self.repo.join(".agt").join("issues")
    }

    pub fn issue_exec(&self, args: &[&str], stdin: &str, env: &[(&str, &str)]) -> Output {
        let mut command: Command = self.bin(&self.repo);
        command
            .arg("issue")
            .args(args)
            .env("AGT_NOW", NOW.to_string())
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), stdin.as_bytes()).unwrap();
        child.wait_with_output().unwrap()
    }

    pub fn issue_at(&self, now: i64, args: &[&str]) -> Value {
        let output = self.issue_exec(args, "", &[("AGT_NOW", &now.to_string())]);
        assert!(
            output.status.success(),
            "agt issue {args:?} failed: {}",
            output.stderr_text()
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    pub fn issue(&self, args: &[&str]) -> Value {
        self.issue_at(NOW, args)
    }

    pub fn issue_stdin(&self, args: &[&str], stdin: &str) -> Value {
        let output = self.issue_exec(args, stdin, &[]);
        assert!(
            output.status.success(),
            "agt issue {args:?} failed: {}",
            output.stderr_text()
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    /// Runs a command that must fail with exit 6 and returns its stderr.
    pub fn issue_fail(&self, args: &[&str]) -> String {
        let output = self.issue_exec(args, "", &[]);
        assert_eq!(
            output.status.code(),
            Some(6),
            "agt issue {args:?} should fail"
        );
        String::from_utf8(output.stderr).unwrap()
    }

    /// Runs a command that must fail with exit 2 (usage) and returns its stderr.
    pub fn issue_usage_fail(&self, args: &[&str]) -> String {
        let output = self.issue_exec(args, "", &[]);
        assert_eq!(
            output.status.code(),
            Some(2),
            "agt issue {args:?} should be a usage error"
        );
        String::from_utf8(output.stderr).unwrap()
    }

    /// Runs a command with the forge tools unreachable, so it can only read the store.
    pub fn issue_offline(&self, args: &[&str]) -> Value {
        let output = self.issue_exec(
            args,
            "",
            &[
                ("AGT_OFFLINE", "1"),
                ("AGT_GH_BIN", "/nonexistent/gh"),
                ("AGT_GLAB_BIN", "/nonexistent/glab"),
                ("AGT_TEA_BIN", "/nonexistent/tea"),
            ],
        );
        assert!(
            output.status.success(),
            "offline agt issue {args:?} failed: {}",
            output.stderr_text()
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    /// Every file of the issue store, as text.
    pub fn issue_files(&self) -> String {
        let mut text = String::new();
        let mut pending = vec![self.issue_state()];
        while let Some(dir) = pending.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else if let Ok(content) = std::fs::read_to_string(&path) {
                    text.push_str(&content);
                }
            }
        }
        text
    }

    pub fn issue_doc(&self, tracker: &str, name: &str) -> Value {
        let path = self
            .issue_state()
            .join(tracker)
            .join(format!("{name}.json"));
        serde_json::from_str(
            &std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("read {}: {error}", path.display())),
        )
        .unwrap()
    }

    /// Forge calls that are not reads.
    pub fn forge_writes(&self, fake: &dyn IssueFake) -> Vec<String> {
        self.forge_calls()
            .into_iter()
            .filter_map(|call| call.split('\t').nth(1).map(str::to_owned))
            .filter(|args| !fake.is_read(args))
            .collect()
    }
}

/// An issue as a scenario states it.
#[derive(Clone)]
pub struct Spec {
    pub number: u64,
    pub parent: Option<u64>,
    pub children: Vec<u64>,
    pub task: bool,
    pub title: String,
    pub body: String,
    pub closed: bool,
    pub reason: Option<&'static str>,
    pub labels: Vec<&'static str>,
    pub assignees: Vec<&'static str>,
    pub author: &'static str,
    pub updated: String,
    /// A pull request, which the issues listing of GitHub also returns.
    pub is_pr: bool,
    pub comments: Vec<Cm>,
    pub prs: Vec<Pr>,
}

#[derive(Clone)]
pub struct Cm {
    pub id: u64,
    pub login: &'static str,
    pub body: String,
}

#[derive(Clone)]
pub struct Pr {
    pub number: u64,
    pub branch: &'static str,
}

impl Spec {
    pub fn new(number: u64, title: &str) -> Self {
        Self {
            number,
            parent: None,
            children: Vec::new(),
            task: false,
            title: title.to_owned(),
            body: format!("Body of {title}"),
            closed: false,
            reason: None,
            labels: Vec::new(),
            assignees: Vec::new(),
            author: "alice",
            updated: "2026-10-10T10:00:00Z".to_owned(),
            is_pr: false,
            comments: Vec::new(),
            prs: Vec::new(),
        }
    }

    pub fn parent(mut self, number: u64) -> Self {
        self.parent = Some(number);
        self.task = true;
        self
    }

    pub fn children(mut self, children: &[u64]) -> Self {
        self.children = children.to_vec();
        self
    }

    pub fn updated(mut self, at: &str) -> Self {
        self.updated = at.to_owned();
        self
    }

    pub fn labels(mut self, labels: &[&'static str]) -> Self {
        self.labels = labels.to_vec();
        self
    }

    pub fn assignees(mut self, assignees: &[&'static str]) -> Self {
        self.assignees = assignees.to_vec();
        self
    }

    pub fn closed(mut self) -> Self {
        self.closed = true;
        self
    }

    pub fn comment(mut self, id: u64, login: &'static str, body: &str) -> Self {
        self.comments.push(Cm {
            id,
            login,
            body: body.to_owned(),
        });
        self
    }

    pub fn pr(mut self, number: u64, branch: &'static str) -> Self {
        self.prs.push(Pr { number, branch });
        self
    }

    pub fn pull_request(mut self) -> Self {
        self.is_pr = true;
        self
    }
}

/// What a service's calls look like for one repository on one host.
pub trait IssueFake {
    fn name(&self) -> &'static str;
    /// The tracker's `owner/repo`.
    fn repo(&self) -> &'static str;
    /// The host of the tracker.
    fn host(&self) -> &'static str;
    /// The directory of the tracker in the store.
    fn tracker(&self) -> &'static str;
    fn config(&self, push: bool) -> String;
    fn is_read(&self, args: &str) -> bool;

    fn user_call(&self) -> Vec<String>;
    /// The listing of every issue updated since `since` (already URL-encoded).
    fn list_call(&self, since: &str) -> Vec<String>;
    fn issue_call(&self, number: u64) -> Vec<String>;
    fn update_call(&self, number: u64) -> Vec<String>;
    fn comment_call(&self, number: u64) -> Vec<String>;
    fn create_call(&self) -> Vec<String>;
    /// The calls `fetch` makes after reading the issue, with their answers.
    fn fetch_rest(&self, spec: &Spec) -> Vec<(Vec<String>, String)>;
    fn issue_json(&self, spec: &Spec) -> Value;
    /// The body the service expects for the update that sets these fields.
    fn update_body(&self, change: &Update) -> Value;
    /// The body the service expects for a created issue.
    fn create_body(&self, title: &str, body: &str, labels: &[&str], assignees: &[&str]) -> Value;
    /// The response to a comment that got the id `id`.
    fn comment_response(&self, id: u64) -> String;
    /// A comment of the host holding `body`, as the comments of an issue list it.
    fn comment_json(&self, id: u64, login: &str, body: &str) -> Value;
    /// What the host shows as the body of the issue a create just made.
    fn created_body_placeholder(&self) -> &'static str;
    /// Answers the lookups an update with assignees needs.
    fn assignee_lookups(&self, _env: &Env, _logins: &[&str]) {}
    /// What the host's listing of `listed` answers: a CLI that pages by itself prints one array
    /// per page, which the first issue and the rest make here.
    fn listing(&self, listed: &[Value]) -> String {
        let (first, rest) = listed.split_at(listed.len().min(1));
        let mut text = Value::Array(first.to_vec()).to_string();
        if !rest.is_empty() {
            text.push('\n');
            text.push_str(&Value::Array(rest.to_vec()).to_string());
        }
        text
    }
    /// Makes the CLI able to reach the host, before any answer.
    fn log_in(&self, _env: &Env) {}
    /// The field of an issue or a create that holds the text.
    fn text_field(&self) -> &'static str {
        "body"
    }
    /// The URL of the pull request `number` of the tracker.
    fn pr_url(&self, number: u64) -> String;
    /// The host lists the PRs that close an issue, so a sync imports them as links.
    fn links_prs(&self) -> bool {
        true
    }
    /// Closing an issue takes a reason.
    fn close_reasons(&self) -> bool {
        false
    }
    /// An issue takes more than one assignee.
    fn multi_assignee(&self) -> bool {
        true
    }
    /// One update can set the labels together with other fields.
    fn labels_with_other_fields(&self) -> bool {
        true
    }
    /// The calls that answer an update; labels may go through a call of their own.
    fn update_calls(&self, number: u64) -> Vec<Vec<String>> {
        vec![self.update_call(number)]
    }
    /// The call of an update that sets the fields of `change`.
    fn update_call_for(&self, number: u64, _change: &Update) -> Vec<String> {
        self.update_call(number)
    }
}

/// The fields of an update, in the terms a scenario uses.
#[derive(Default, Clone)]
pub struct Update {
    pub title: Option<&'static str>,
    pub body: Option<&'static str>,
    /// `Some(true)` closes.
    pub close: Option<bool>,
    pub labels: Option<Vec<&'static str>>,
    pub assignees: Option<Vec<&'static str>>,
    pub assignee_ids: Option<Vec<u64>>,
}

impl dyn IssueFake + '_ {
    /// Registers the host's answers for a sync that lists `specs` since `since`, and every
    /// call a fetch of each would make.
    pub fn serve_since(&self, env: &Env, since: &str, specs: &[Spec]) {
        self.log_in(env);
        env.respond(&strs(&self.user_call()), &self.user_body());
        let listed: Vec<Value> = specs.iter().map(|spec| self.issue_json(spec)).collect();
        env.respond(&strs(&self.list_call(since)), &self.listing(&listed));
        for spec in specs.iter().filter(|spec| !spec.is_pr) {
            self.serve_issue(env, spec);
        }
    }

    pub fn serve(&self, env: &Env, specs: &[Spec]) {
        self.serve_since(env, FIRST_SINCE, specs);
    }

    /// Answers a fetch of `spec` alone.
    pub fn serve_issue(&self, env: &Env, spec: &Spec) {
        env.respond(
            &strs(&self.issue_call(spec.number)),
            &self.issue_json(spec).to_string(),
        );
        if self.name() == "github" {
            let path = format!("repos/{}/issues/{}", self.repo(), spec.number);
            let call = gh_get(&format!("{path}/parent"));
            if let Some(parent) = spec.parent {
                if env.forge_file(&strs(&call), "fail").exists() {
                    env.pass_call(&strs(&call));
                }
                env.respond(&strs(&call), &json!({"number":parent,"html_url":format!("https://github.com/{}/issues/{parent}",self.repo())}).to_string());
            } else {
                env.fail_call_with(&strs(&call), "gh: Not Found (HTTP 404)");
            }
            let children: Vec<_> = spec.children.iter().map(|number| json!({"number":number,"html_url":format!("https://github.com/{}/issues/{number}",self.repo())})).collect();
            env.respond(
                &strs(&gh_paginate(&format!("{path}/sub_issues?per_page=100"))),
                &json!(children).to_string(),
            );
        } else if self.name() == "gitlab" {
            let item = |number: u64| json!({"id":format!("gid://gitlab/WorkItem/{}",1000+number),"iid":number.to_string(),"project":{"fullPath":self.repo()},"webUrl":format!("https://gitlab.com/{}/-/issues/{number}",self.repo())});
            let mut work_item = item(spec.number);
            work_item["workItemType"] = json!({"name":if spec.task {"Task"} else {"Issue"}});
            work_item["widgets"] = json!([{"type":"HIERARCHY","parent":spec.parent.map(item),"children":{"nodes":spec.children.iter().map(|number|item(*number)).collect::<Vec<_>>(),"pageInfo":{"hasNextPage":false,"endCursor":null}}}]);
            env.respond(
                &[
                    "api",
                    "graphql",
                    "-f",
                    &format!("path={}", self.repo()),
                    "-f",
                    &format!("iid={}", spec.number),
                    "-f",
                    "query=IssueHierarchy",
                ],
                &json!({"data":{"project":{"workItems":{"nodes":[work_item]}}}}).to_string(),
            );
        }
        for (call, body) in self.fetch_rest(spec) {
            env.respond(&strs(&call), &body);
        }
    }

    pub fn user_body(&self) -> String {
        match self.name() {
            "gitlab" => r#"{"username":"me"}"#.to_owned(),
            _ => r#"{"login":"me"}"#.to_owned(),
        }
    }

    pub fn accept_update(&self, env: &Env, number: u64) {
        for call in self.update_calls(number) {
            env.respond(&strs(&call), "{}");
        }
    }

    pub fn accept_comment(&self, env: &Env, number: u64, id: u64) {
        env.respond(
            &strs(&self.comment_call(number)),
            &self.comment_response(id),
        );
    }

    /// The bodies sent with the calls that match `call`.
    pub fn sent(&self, env: &Env, call: &[String]) -> Vec<Value> {
        let wanted = call.join(" ");
        env.forge_inputs()
            .iter()
            .filter(|(args, _)| *args == wanted)
            .map(|(_, input)| serde_json::from_str(input).unwrap())
            .collect()
    }

    pub fn count(&self, env: &Env, call: &[String]) -> usize {
        let wanted = call.join(" ");
        env.forge_calls()
            .iter()
            .filter(|line| line.split('\t').nth(1) == Some(wanted.as_str()))
            .count()
    }
}

pub struct Github;
pub struct Gitlab;
pub struct Forgejo;

impl IssueFake for Github {
    fn name(&self) -> &'static str {
        "github"
    }

    fn repo(&self) -> &'static str {
        "o/r"
    }

    fn host(&self) -> &'static str {
        "github.com"
    }

    fn tracker(&self) -> &'static str {
        "gh-github.com-o-r"
    }

    fn config(&self, push: bool) -> String {
        format!(
            "[[tracker]]\nforge = \"github\"\nhost = \"github.com\"\nrepo = \"o/r\"\nissues = {{ scope = \"all\", push = \"{}\" }}\n",
            mode(push)
        )
    }

    fn is_read(&self, args: &str) -> bool {
        gh_is_get(args) || args.starts_with("api graphql")
    }

    fn user_call(&self) -> Vec<String> {
        gh_get("user")
    }

    fn list_call(&self, since: &str) -> Vec<String> {
        gh_paginate(&format!(
            "repos/o/r/issues?state=all&since={since}&sort=updated&direction=asc&per_page=100"
        ))
    }

    fn issue_call(&self, number: u64) -> Vec<String> {
        gh_get(&format!("repos/o/r/issues/{number}"))
    }

    fn update_call(&self, number: u64) -> Vec<String> {
        gh_write("PATCH", &format!("repos/o/r/issues/{number}"))
    }

    fn comment_call(&self, number: u64) -> Vec<String> {
        gh_write("POST", &format!("repos/o/r/issues/{number}/comments"))
    }

    fn create_call(&self) -> Vec<String> {
        gh_write("POST", "repos/o/r/issues")
    }

    fn fetch_rest(&self, spec: &Spec) -> Vec<(Vec<String>, String)> {
        let comments: Vec<Value> = spec
            .comments
            .iter()
            .map(|cm| self.comment_json(cm.id, cm.login, &cm.body))
            .collect();
        let node = |pr: &Pr| {
            json!({"number": pr.number, "url": format!("https://github.com/o/r/pull/{}", pr.number),
                "state": "OPEN", "headRefName": pr.branch, "repository": {"nameWithOwner": "o/r"}})
        };
        let links = json!({"data": {"repository": {"issue": {
            "closedByPullRequestsReferences": {"nodes": spec.prs.iter().map(node).collect::<Vec<_>>()},
            "timelineItems": {"nodes": []},
        }}}});
        vec![
            (
                gh_paginate(&format!(
                    "repos/o/r/issues/{}/comments?per_page=100",
                    spec.number
                )),
                Value::Array(comments).to_string(),
            ),
            (
                args(&[
                    "api",
                    "graphql",
                    "-f",
                    "owner=o",
                    "-f",
                    "name=r",
                    "-F",
                    &format!("number={}", spec.number),
                    "-f",
                    "query=IssueLinks",
                ]),
                links.to_string(),
            ),
        ]
    }

    fn issue_json(&self, spec: &Spec) -> Value {
        let mut issue = json!({
            "number": spec.number,
            "node_id": format!("I_{}", spec.number),
            "id": 1000 + spec.number,
            "html_url": format!("https://github.com/o/r/issues/{}", spec.number),
            "title": spec.title,
            "body": spec.body,
            "state": if spec.closed { "closed" } else { "open" },
            "state_reason": if spec.closed { json!(spec.reason.unwrap_or("completed")) } else { Value::Null },
            "labels": spec.labels.iter().map(|name| json!({"name": name})).collect::<Vec<_>>(),
            "assignees": spec.assignees.iter().map(|login| json!({"login": login})).collect::<Vec<_>>(),
            "user": {"login": spec.author},
            "milestone": null,
            "created_at": "2026-10-01T00:00:00Z",
            "updated_at": spec.updated,
        });
        if spec.is_pr {
            issue["pull_request"] = json!({"url": "x"});
        }
        issue
    }

    fn update_body(&self, change: &Update) -> Value {
        let mut body = json!({});
        if let Some(title) = change.title {
            body["title"] = json!(title);
        }
        if let Some(text) = change.body {
            body["body"] = json!(text);
        }
        match change.close {
            Some(true) => {
                body["state"] = json!("closed");
                body["state_reason"] = json!("completed");
            }
            Some(false) => {
                body["state"] = json!("open");
                body["state_reason"] = json!("reopened");
            }
            None => {}
        }
        if let Some(labels) = &change.labels {
            body["labels"] = json!(labels);
        }
        if let Some(assignees) = &change.assignees {
            body["assignees"] = json!(assignees);
        }
        body
    }

    fn create_body(&self, title: &str, body: &str, labels: &[&str], assignees: &[&str]) -> Value {
        json!({"title": title, "body": body, "labels": labels, "assignees": assignees})
    }

    fn comment_response(&self, id: u64) -> String {
        json!({"id": id, "html_url": format!("https://github.com/o/r/issues/1#issuecomment-{id}")})
            .to_string()
    }

    fn comment_json(&self, id: u64, login: &str, body: &str) -> Value {
        json!({"id": id, "html_url": format!("https://github.com/o/r/issues/1#issuecomment-{id}"),
            "body": body, "created_at": "2026-10-05T00:00:00Z", "user": {"login": login}})
    }

    fn created_body_placeholder(&self) -> &'static str {
        "{{LAST_BODY}}"
    }

    fn pr_url(&self, number: u64) -> String {
        format!("https://github.com/o/r/pull/{number}")
    }

    fn close_reasons(&self) -> bool {
        true
    }
}

impl IssueFake for Gitlab {
    fn name(&self) -> &'static str {
        "gitlab"
    }

    fn repo(&self) -> &'static str {
        "g/p"
    }

    fn host(&self) -> &'static str {
        "gitlab.com"
    }

    fn tracker(&self) -> &'static str {
        "gl-gitlab.com-g-p"
    }

    fn config(&self, push: bool) -> String {
        format!(
            "[[tracker]]\nforge = \"gitlab\"\nhost = \"gitlab.com\"\nrepo = \"g/p\"\nissues = {{ scope = \"all\", push = \"{}\" }}\n",
            mode(push)
        )
    }

    fn is_read(&self, args: &str) -> bool {
        glab_is_get(args)
            || (args.starts_with("api graphql") && args.contains("query=IssueHierarchy"))
    }

    fn user_call(&self) -> Vec<String> {
        glab_get("user")
    }

    fn list_call(&self, since: &str) -> Vec<String> {
        glab_paginate(&format!(
            "projects/g%2Fp/issues?scope=all&state=all&updated_after={since}&order_by=updated_at&sort=asc&per_page=100"
        ))
    }

    fn issue_call(&self, number: u64) -> Vec<String> {
        glab_get(&format!("projects/g%2Fp/issues/{number}"))
    }

    fn update_call(&self, number: u64) -> Vec<String> {
        glab_write("PUT", &format!("projects/g%2Fp/issues/{number}"))
    }

    fn comment_call(&self, number: u64) -> Vec<String> {
        glab_write("POST", &format!("projects/g%2Fp/issues/{number}/notes"))
    }

    fn create_call(&self) -> Vec<String> {
        glab_write("POST", "projects/g%2Fp/issues")
    }

    fn fetch_rest(&self, spec: &Spec) -> Vec<(Vec<String>, String)> {
        let discussions: Vec<Value> = spec
            .comments
            .iter()
            .map(|cm| {
                json!({"id": format!("d{}", cm.id), "individual_note": true,
                    "notes": [self.comment_json(cm.id, cm.login, &cm.body)]})
            })
            .collect();
        let mr = |pr: &Pr| {
            json!({"iid": pr.number, "web_url": format!("https://gitlab.com/g/p/-/merge_requests/{}", pr.number),
                "state": "opened", "source_branch": pr.branch, "references": {"full": format!("g/p!{}", pr.number)}})
        };
        let base = format!("projects/g%2Fp/issues/{}", spec.number);
        let get = |path: String| glab_paginate(&path);
        vec![
            (
                get(format!("{base}/discussions?per_page=100")),
                Value::Array(discussions).to_string(),
            ),
            (
                get(format!("{base}/closed_by?per_page=100")),
                Value::Array(spec.prs.iter().map(mr).collect()).to_string(),
            ),
            (
                get(format!("{base}/related_merge_requests?per_page=100")),
                "[]".to_owned(),
            ),
        ]
    }

    fn issue_json(&self, spec: &Spec) -> Value {
        json!({
            "iid": spec.number,
            "issue_type": if spec.task { "task" } else { "issue" },
            "id": 1000 + spec.number,
            "web_url": format!("https://gitlab.com/g/p/-/issues/{}", spec.number),
            "title": spec.title,
            "description": spec.body,
            "state": if spec.closed { "closed" } else { "opened" },
            "labels": spec.labels,
            "assignees": spec.assignees.iter().map(|login| json!({"username": login})).collect::<Vec<_>>(),
            "author": {"username": spec.author},
            "milestone": null,
            "due_date": null,
            "created_at": "2026-10-01T00:00:00Z",
            "updated_at": spec.updated,
        })
    }

    fn update_body(&self, change: &Update) -> Value {
        let mut body = json!({});
        if let Some(title) = change.title {
            body["title"] = json!(title);
        }
        if let Some(text) = change.body {
            body["description"] = json!(text);
        }
        if let Some(close) = change.close {
            body["state_event"] = json!(if close { "close" } else { "reopen" });
        }
        if let Some(labels) = &change.labels {
            body["labels"] = json!(labels.join(","));
        }
        if let Some(ids) = &change.assignee_ids {
            body["assignee_ids"] = json!(ids);
        }
        body
    }

    fn create_body(&self, title: &str, body: &str, labels: &[&str], _assignees: &[&str]) -> Value {
        json!({"title": title, "description": body, "labels": labels.join(",")})
    }

    fn comment_response(&self, id: u64) -> String {
        json!({"id": id, "body": "x"}).to_string()
    }

    fn comment_json(&self, id: u64, login: &str, body: &str) -> Value {
        json!({"id": id, "body": body, "created_at": "2026-10-05T00:00:00Z",
            "author": {"username": login}, "system": false})
    }

    fn created_body_placeholder(&self) -> &'static str {
        "{{LAST_DESCRIPTION}}"
    }

    fn text_field(&self) -> &'static str {
        "description"
    }

    fn pr_url(&self, number: u64) -> String {
        format!("https://gitlab.com/g/p/-/merge_requests/{number}")
    }

    fn multi_assignee(&self) -> bool {
        false
    }

    fn assignee_lookups(&self, env: &Env, logins: &[&str]) {
        for (index, login) in logins.iter().enumerate() {
            env.respond(
                &["api", "-X", "GET", &format!("users?username={login}")],
                &format!(r#"[{{"id": {}}}]"#, 11 + index),
            );
        }
    }
}

impl IssueFake for Forgejo {
    fn name(&self) -> &'static str {
        "forgejo"
    }

    fn repo(&self) -> &'static str {
        "o/r"
    }

    fn host(&self) -> &'static str {
        "codeberg.org"
    }

    fn tracker(&self) -> &'static str {
        "fg-codeberg.org-o-r"
    }

    fn config(&self, push: bool) -> String {
        format!(
            "[[tracker]]\nforge = \"forgejo\"\nhost = \"codeberg.org\"\nrepo = \"o/r\"\nissues = {{ scope = \"all\", push = \"{}\" }}\n",
            mode(push)
        )
    }

    fn is_read(&self, args: &str) -> bool {
        tea_is_read(args)
    }

    fn user_call(&self) -> Vec<String> {
        tea_get("user")
    }

    fn list_call(&self, since: &str) -> Vec<String> {
        tea_get(&format!(
            "repos/o/r/issues?state=all&type=issues&since={since}"
        ))
    }

    fn issue_call(&self, number: u64) -> Vec<String> {
        tea_get(&format!("repos/o/r/issues/{number}"))
    }

    fn update_call(&self, number: u64) -> Vec<String> {
        tea_write("PATCH", &format!("repos/o/r/issues/{number}"))
    }

    fn comment_call(&self, number: u64) -> Vec<String> {
        tea_write("POST", &format!("repos/o/r/issues/{number}/comments"))
    }

    fn create_call(&self) -> Vec<String> {
        tea_write("POST", "repos/o/r/issues")
    }

    fn fetch_rest(&self, spec: &Spec) -> Vec<(Vec<String>, String)> {
        let comments: Vec<Value> = spec
            .comments
            .iter()
            .map(|cm| self.comment_json(cm.id, cm.login, &cm.body))
            .collect();
        vec![(
            tea_get(&format!("repos/o/r/issues/{}/comments", spec.number)),
            Value::Array(comments).to_string(),
        )]
    }

    fn issue_json(&self, spec: &Spec) -> Value {
        let mut issue = json!({
            "number": spec.number,
            "id": 1000 + spec.number,
            "html_url": format!("https://codeberg.org/o/r/issues/{}", spec.number),
            "title": spec.title,
            "body": spec.body,
            "state": if spec.closed { "closed" } else { "open" },
            "labels": spec.labels.iter().map(|name| json!({"name": name})).collect::<Vec<_>>(),
            "assignees": spec.assignees.iter().map(|login| json!({"login": login})).collect::<Vec<_>>(),
            "user": {"login": spec.author},
            "milestone": null,
            "created_at": "2026-10-01T00:00:00Z",
            "updated_at": spec.updated,
        });
        if spec.is_pr {
            issue["pull_request"] = json!({"merged": false});
        }
        issue
    }

    fn update_body(&self, change: &Update) -> Value {
        let mut body = json!({});
        if let Some(title) = change.title {
            body["title"] = json!(title);
        }
        if let Some(text) = change.body {
            body["body"] = json!(text);
        }
        if let Some(close) = change.close {
            body["state"] = json!(if close { "closed" } else { "open" });
        }
        if let Some(assignees) = &change.assignees {
            body["assignees"] = json!(assignees);
        }
        if let Some(labels) = &change.labels {
            body = json!({ "labels": labels });
        }
        body
    }

    fn create_body(&self, title: &str, body: &str, labels: &[&str], assignees: &[&str]) -> Value {
        let ids: Vec<u64> = labels.iter().map(|name| label_id(name)).collect();
        json!({"title": title, "body": body, "labels": ids, "assignees": assignees})
    }

    fn comment_response(&self, id: u64) -> String {
        json!({"id": id, "html_url": format!("https://codeberg.org/o/r/issues/1#issuecomment-{id}")})
            .to_string()
    }

    fn comment_json(&self, id: u64, login: &str, body: &str) -> Value {
        json!({"id": id, "html_url": format!("https://codeberg.org/o/r/issues/1#issuecomment-{id}"),
            "body": body, "created_at": "2026-10-05T00:00:00Z", "user": {"login": login}})
    }

    fn created_body_placeholder(&self) -> &'static str {
        "{{LAST_BODY}}"
    }

    fn listing(&self, listed: &[Value]) -> String {
        Value::Array(listed.to_vec()).to_string()
    }

    fn log_in(&self, env: &Env) {
        forgejo::logins(env);
        let labels: Vec<Value> = LABELS
            .iter()
            .map(|(name, id)| json!({"id": id, "name": name}))
            .collect();
        env.respond(
            &strs(&tea_get("repos/o/r/labels")),
            &Value::Array(labels).to_string(),
        );
    }

    fn pr_url(&self, number: u64) -> String {
        format!("https://codeberg.org/o/r/pulls/{number}")
    }

    fn links_prs(&self) -> bool {
        false
    }

    fn labels_with_other_fields(&self) -> bool {
        false
    }

    fn update_calls(&self, number: u64) -> Vec<Vec<String>> {
        vec![
            self.update_call(number),
            tea_write("PUT", &format!("repos/o/r/issues/{number}/labels")),
        ]
    }

    fn update_call_for(&self, number: u64, change: &Update) -> Vec<String> {
        if change.labels.is_some() {
            return tea_write("PUT", &format!("repos/o/r/issues/{number}/labels"));
        }
        self.update_call(number)
    }
}

/// The labels of the fake Forgejo repository: a new issue names them by id.
const LABELS: [(&str, u64); 4] = [("bug", 4), ("triage", 9), ("docs", 12), ("p1", 15)];

fn label_id(name: &str) -> u64 {
    LABELS
        .iter()
        .find(|(known, _)| *known == name)
        .unwrap_or_else(|| panic!("the fake repository has no label {name}"))
        .1
}

/// The `push` mode a fake tracker's configuration sets.
fn mode(push: bool) -> &'static str {
    if push { "manual" } else { "off" }
}

/// Expands each scenario name into a module with a `github`, `gitlab` and `forgejo` test.
/// Each test runs `super::<scenario>` against that fake.
macro_rules! matrix {
    ($($scenario:ident),* $(,)?) => {
        $(
            mod $scenario {
                #[test]
                fn github() {
                    super::$scenario(&$crate::support::issue::Github);
                }

                #[test]
                fn gitlab() {
                    super::$scenario(&$crate::support::issue::Gitlab);
                }

                #[test]
                fn forgejo() {
                    super::$scenario(&$crate::support::issue::Forgejo);
                }
            }
        )*
    };
}

pub(crate) use matrix;
