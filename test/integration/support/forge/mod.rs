//! A fake hosting service for scenarios. A [`FakeService`] speaks the scenario's language (a
//! [`Remote`] PR, semantic [`Call`]s, an [`Expect`] pinning the service's capabilities by hand)
//! and turns it into the exact argv and response bodies the fake `gh`/`glab`/`tea` replays. One
//! scenario function then runs against every service in [`all`].
//!
//! A new service adds `<service>.rs` here, pinned [`Expect`] facts, a
//! `test/fixtures/<service>/capabilities.json` and its fixtures, and one `#[test]` per scenario to the `matrix!` of `matrix.rs`.

use serde_json::Value;

use super::scenario::{Setup, count_calls};
use super::{Env, strs};

pub mod argv;
pub mod forgejo;
pub mod github;
pub mod gitlab;
pub mod pull;

pub const TIME: &str = "2026-10-16T10:00:00Z";

pub struct Comment {
    pub id: u64,
    pub login: String,
    pub body: String,
}

impl Comment {
    pub fn new(id: u64, login: &str, body: &str) -> Self {
        Self {
            id,
            login: login.to_owned(),
            body: body.to_owned(),
        }
    }
}

/// One conversation on the PR/MR, in the host's own terms once rendered.
pub enum Item {
    /// A thread on a line of `a.txt`.
    Thread {
        id: String,
        resolved: bool,
        line: u32,
        comments: Vec<Comment>,
    },
    /// General comments on the PR/MR. `discussion` is whether the host groups them into one
    /// discussion (GitLab); a host that does not shows each comment alone (GitHub).
    General {
        id: String,
        discussion: bool,
        comments: Vec<Comment>,
    },
}

/// The state of a PR/MR on the host: what a sync reads.
pub struct Remote {
    pub author: &'static str,
    /// The PR head when it is not the setup's head, as after a force-push.
    pub head: Option<String>,
    pub items: Vec<Item>,
    /// Review bodies, in the service's own shape; only a service with reviews reads them.
    pub reviews: Vec<Value>,
    /// Draft notes, in the service's own shape; only a service with drafts reads them.
    pub drafts: Vec<Value>,
}

impl Remote {
    pub fn new() -> Self {
        Self {
            author: "me",
            head: None,
            items: Vec::new(),
            reviews: Vec::new(),
            drafts: Vec::new(),
        }
    }

    pub fn by(author: &'static str) -> Self {
        Self {
            author,
            ..Self::new()
        }
    }

    pub fn head(mut self, head: String) -> Self {
        self.head = Some(head);
        self
    }

    pub fn thread(&mut self, id: &str, resolved: bool, line: u32, comments: Vec<Comment>) {
        self.items.push(Item::Thread {
            id: id.to_owned(),
            resolved,
            line,
            comments,
        });
    }

    /// A general comment of one author, shown alone.
    pub fn general(&mut self, id: &str, comment: Comment) {
        self.items.push(Item::General {
            id: id.to_owned(),
            discussion: false,
            comments: vec![comment],
        });
    }

    /// Adds `comment` to the general comments `id`.
    pub fn add_reply(&mut self, id: &str, comment: Comment) {
        for item in &mut self.items {
            if let Item::General {
                id: at, comments, ..
            } = item
                && at == id
            {
                comments.push(comment);
                return;
            }
        }
        panic!("no general comments {id}");
    }

    /// Sets the resolved state of the thread `id`.
    pub fn set_resolved(&mut self, id: &str, value: bool) {
        for item in &mut self.items {
            if let Item::Thread {
                id: at, resolved, ..
            } = item
                && at == id
            {
                *resolved = value;
            }
        }
    }
}

/// A write a service takes, named by what it does rather than how the service spells it.
#[derive(Clone, Copy)]
pub enum Call<'a> {
    /// The in-diff comments: a review (GitHub) or a draft note (GitLab).
    PostInline,
    /// Publishes the draft `PostInline` made; only with drafts.
    PublishDraft,
    /// A new general thread.
    PostThread,
    /// A general comment that blocks nothing: the record, an approval comment.
    PostNote,
    /// A native reply to the remote thread.
    Reply(&'a str),
    Resolve(&'a str),
    Unresolve(&'a str),
    /// The formal approval.
    Approve,
    /// New text for the posted comment with this host id.
    EditComment(u64),
    DeleteComment(u64),
}

/// What a scenario expects of a service. The facts are written out here by hand, not read from
/// the `capabilities.json` contract fixture, because `UPDATE_GOLDEN=1` regenerates that fixture
/// from the service's own capabilities and a flipped capability would then agree with itself.
/// [`Expect::load`] still checks the fixture says the same, so the golden guards drift too.
pub struct Expect {
    inline: &'static str,
    ranges: bool,
    reply: &'static str,
    approve: &'static str,
    /// The `event` of the review that approves, where approving is a review.
    approve_event: &'static str,
    approve_self_allowed: Option<bool>,
    edits_attributed: bool,
    resolve: bool,
    unresolve: bool,
    general_resolvable: bool,
    general_kind: &'static str,
    notes_become_discussions: bool,
    pagination: &'static str,
}

impl Expect {
    pub fn load(service: &str) -> Self {
        let expect = match service {
            "github" => Self {
                inline: "review_batch",
                ranges: true,
                reply: "review_threads",
                approve: "review",
                approve_event: "APPROVE",
                approve_self_allowed: Some(false),
                edits_attributed: true,
                resolve: true,
                unresolve: true,
                general_resolvable: false,
                general_kind: "general",
                notes_become_discussions: false,
                pagination: "graphql_cursor",
            },
            "gitlab" => Self {
                inline: "draft_then_publish",
                ranges: true,
                reply: "all",
                approve: "call",
                approve_event: "APPROVE",
                approve_self_allowed: None,
                edits_attributed: false,
                resolve: true,
                unresolve: true,
                general_resolvable: true,
                general_kind: "discussion",
                notes_become_discussions: true,
                pagination: "cli_paginate",
            },
            "forgejo" => Self {
                inline: "review_batch",
                ranges: false,
                reply: "none",
                approve: "review",
                approve_event: "APPROVED",
                approve_self_allowed: Some(false),
                edits_attributed: false,
                resolve: false,
                unresolve: false,
                general_resolvable: false,
                general_kind: "general",
                notes_become_discussions: false,
                pagination: "page_numbers",
            },
            other => panic!("no pinned expectations for {other}; add them here"),
        };
        expect.assert_matches_fixture(service);
        expect
    }

    fn assert_matches_fixture(&self, service: &str) {
        let path = format!(
            "{}/test/fixtures/{service}/capabilities.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let golden: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let pinned = serde_json::json!({
            "inline": self.inline,
            "ranges": self.ranges,
            "reply": self.reply,
            "approve": self.approve,
            "approve_self_allowed": self.approve_self_allowed,
            "edits_attributed": self.edits_attributed,
            "resolve": self.resolve,
            "unresolve": self.unresolve,
            "general_resolvable": self.general_resolvable,
            "general_kind": self.general_kind,
            "notes_become_discussions": self.notes_become_discussions,
            "pagination": self.pagination,
        });
        for (key, value) in pinned.as_object().unwrap() {
            assert_eq!(
                &golden[key], value,
                "{service} {key}: capabilities.json differs from the facts pinned in the test \
                 support; if the capability really changed, change both on purpose"
            );
        }
    }

    /// The `kind`s of the writes that post one in-diff comment.
    pub fn inline(&self) -> Vec<&'static str> {
        match self.inline {
            "review_batch" => vec!["review"],
            "draft_then_publish" => vec!["draft", "publish-draft"],
            other => panic!("{other}"),
        }
    }

    /// A finding or QA thread with no place in the diff is posted as a general comment; where
    /// general comments cannot be resolved it is listed in the summary instead.
    pub fn posts_general_findings(&self) -> bool {
        self.general_resolvable
    }

    pub fn ranges(&self) -> bool {
        self.ranges
    }

    /// A reply to a general finding is a native reply, not a general comment ending in `Re:`.
    pub fn replies_to_general_natively(&self) -> bool {
        self.reply == "all"
    }

    /// The formal approval is a separate call next to a note.
    pub fn approves_by_call(&self) -> bool {
        self.approve == "call"
    }

    /// The formal approval is a review, which its author may not give on their own PR.
    pub fn approves_by_review(&self) -> bool {
        self.approve == "review"
    }

    /// The `event` of the review that formally approves.
    pub fn approve_event(&self) -> &'static str {
        self.approve_event
    }

    /// A reply to a thread of the diff is a native reply, which a service with no reply route
    /// answers with a general comment that quotes the thread.
    pub fn replies_to_threads_natively(&self) -> bool {
        self.reply != "none"
    }

    pub fn self_approval_allowed(&self) -> bool {
        self.approve_self_allowed.unwrap_or(false)
    }

    pub fn edits_attributed(&self) -> bool {
        self.edits_attributed
    }
}

pub trait FakeService {
    /// The `origin` remote of a repository on this service.
    fn origin(&self) -> &'static str;
    /// The PR/MR number a scenario syncs.
    fn number(&self) -> &'static str;
    /// The local key of the synced PR/MR.
    fn target(&self) -> &'static str;
    fn expect(&self) -> &Expect;

    /// Registers `remote` as the answer to every sync, with the login and PR lookups.
    fn sync(&self, setup: &Setup, remote: &Remote) {
        self.sync_with(setup, None, remote);
    }
    /// Registers `remote` for the `call`-th sync only (from 1); `None` is every sync.
    fn sync_with(&self, setup: &Setup, call: Option<usize>, remote: &Remote);

    /// The `origin` of a repository whose PR the rich sync fixtures describe.
    fn rich_origin(&self) -> &'static str;
    /// The environment a sync of that repository needs to find its host's service.
    fn rich_env(&self) -> Vec<(&'static str, &'static str)>;
    /// Registers the service's contract fixtures for a sync of a branch from
    /// [`Setup::synced_branch`]: several pages, every kind of comment, and a few it must drop.
    fn rich_sync(&self, setup: &Setup);
    /// Whether the arguments of a fake call only read from the host.
    fn is_read(&self, args: &str) -> bool;
    /// The arguments the fake sees for `call`.
    fn call(&self, call: Call) -> Vec<String>;
    /// The response of a successful `call` that created the comment `id`.
    fn created(&self, call: Call, id: u64) -> String;

    /// The first comment id of Alice's resolved thread in [`FakeService::before`].
    fn alice_thread(&self) -> u64;
    /// The comment id of Alice's general comment in [`FakeService::before`].
    fn alice_general(&self) -> u64;
    /// The host id of the comment of finding f1 once [`FakeService::land_inline`] has landed it.
    fn landed_inline(&self) -> u64;
    /// The local id a thread opened by comment `id` is imported as.
    fn local_thread(&self, id: u64) -> String;
    /// The local id a general comment `id` is imported as.
    fn local_general(&self, id: u64) -> String;
    /// A PR with Alice's resolved thread (line 5) and general comment.
    fn before(&self, setup: &Setup) -> Remote;

    /// A review of someone, with a body and no comments, if the service has reviews.
    fn plain_review(&self, _id: u64, _login: &str, _body: &str) -> Option<Value> {
        None
    }
    /// Publishes the in-diff finding f1 of the reviewed branch with the host losing the
    /// response, then syncs it back by its marker, so it stands as posted. Returns the PR as
    /// last synced.
    fn land_inline(&self, setup: &Setup) -> Remote;
    /// Publishes both findings of the reviewed branch with the host losing every response,
    /// then syncs them back by their markers. Returns the PR as last synced and the id of
    /// the general comments holding the second finding.
    fn land_findings(&self, setup: &Setup) -> (Remote, String);

    /// The PR the publish of every payload sees on its first sync (`before`), on its second
    /// (everything but the record and the replies posted) and from its third on (all posted).
    fn stages(&self, setup: &Setup) -> [Remote; 3];
    /// Registers the host's answer to each write of that publish.
    fn publish_writes(&self, env: &Env, setup: &Setup);
    /// A dry run since call number `before` only read from the host.
    fn assert_dry_reads(&self, env: &Env, before: usize);
    /// The payloads of the dry run of that publish, in the host's own shape.
    fn assert_dry_run(&self, setup: &Setup, dry: &Value);
    /// The dry run of a linked branch posts the inline finding f1 in the host's own shape.
    fn assert_inline_dry(&self, setup: &Setup, dry: &Value);
    /// The payloads that publish sent and what a sync read back.
    fn assert_posted(&self, setup: &Setup);
    /// A second publish of that PR wrote nothing again.
    fn assert_counts_once(&self, env: &Env);
    /// A dry run's comment containing `text` spans lines `start` to `end` of `a.txt`.
    fn assert_range(&self, dry: &Value, start: u32, end: u32, text: &str);

    /// Links the reviewed branch to the PR, then ends its run: `publish` posts only runs that
    /// end after the target is linked.
    fn link(&self, setup: &Setup) {
        self.sync(setup, &Remote::new());
        setup.env.pull(&["sync", "--pr", self.number()]);
        setup.env.run(&["run", "end", "--run", &setup.run]);
    }

    /// Accepts `call`, answering with the comment `id` it created.
    fn accept(&self, env: &Env, call: Call, id: u64) {
        env.respond(&strs(&self.call(call)), &self.created(call, id));
    }

    /// Accepts the `nth` `call` (from 1) only.
    fn accept_nth(&self, env: &Env, call: Call, nth: usize, id: u64) {
        env.respond_nth(&strs(&self.call(call)), nth, &self.created(call, id));
    }

    /// Makes `call` fail after its input is read, as when the write lands and its response is
    /// lost.
    fn lose(&self, env: &Env, call: Call) {
        env.fail_call(&strs(&self.call(call)));
    }

    /// Undoes [`FakeService::lose`].
    fn restore(&self, env: &Env, call: Call) {
        env.pass_call(&strs(&self.call(call)));
    }

    fn count(&self, env: &Env, call: Call) -> usize {
        count_calls(env, &self.call(call))
    }
}

/// Asserts the body of the in-diff comment for finding `f1` of a review at `head`. The title
/// sits on its own line. The footer names agt review and the model. It also has the finding and
/// attempt markers.
pub fn assert_inline_finding_body(body: &str, f1: &str, head: &str) {
    assert!(
        body.starts_with(
            "**🐛 bug (high)**\n\nIn-diff text of f1.\n\n> <sub>🔍 agt review · m1</sub>\n"
        ),
        "{body}"
    );
    assert!(body.contains(&format!(
        "</sub>\n<!-- review-finding v1 id={f1} sha={head} -->"
    )));
    assert!(body.ends_with(&format!(
        "<!-- agent-review id={f1}/c1 attempt=<attempt> -->"
    )));
}

/// Every call to the fake was a read; the fake refuses unknown calls.
pub fn assert_read_only(service: &dyn FakeService, env: &Env) {
    let calls = env.forge_calls();
    assert!(!calls.is_empty());
    for call in calls {
        let args = call.split('\t').nth(1).unwrap();
        assert!(service.is_read(args), "unexpected forge call: {call}");
        assert!(!args.contains("mutation"), "{call}");
    }
}
