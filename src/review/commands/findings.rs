use serde::Deserialize;
use serde_json::{Value, json};

use crate::core::error::{Error, Result, fail};
use crate::core::harness::{self, Identity};
use crate::core::text::{cut, short};
use crate::forge;
use crate::review::cli::{AuthorArgs, CommentArgs, ReplyArgs, ResolveArgs};
use crate::store::issues::{Issue, parse_ref};
use crate::store::model::{
    Anchor, Author, Comment, FindingInfo, KilledFinding, PostState, Resolution, Review, Reviewer,
    Severity, Side, Target, Thread, ThreadType, Triage, last_number,
};
use crate::store::{Namespace, Store};

use super::input::{AnchorInput, build_anchor, limited, read_body};
use super::qa::{finding_author, qa_author};
use super::{Ctx, Scope, find_pass, find_pass_mut, find_thread_mut, killed, major_found};

/// A comment written here, numbered after the thread's other local comments.
pub(super) fn local_comment(
    thread: &str,
    existing: &[Comment],
    author: Author,
    body: String,
    now: &str,
) -> Comment {
    let prefix = format!("{thread}/c");
    let number = last_number(existing.iter().map(|comment| &comment.id), &prefix) + 1;
    Comment::new(
        format!("{prefix}{number}"),
        author,
        body,
        now.to_owned(),
        PostState::Pending,
        None,
    )
}

pub(super) struct NewThread {
    pub(super) id: String,
    pub(super) kind: ThreadType,
    pub(super) severity: Option<Severity>,
    pub(super) anchor: Option<Anchor>,
    pub(super) finding: Option<FindingInfo>,
    pub(super) qa: bool,
}

pub(super) fn local_thread(new: NewThread, author: Author, body: String, now: &str) -> Thread {
    let mut first = local_comment(&new.id, &[], author, body, now);
    first.qa = new.qa;
    Thread {
        severity: new.severity,
        anchor: new.anchor,
        finding: new.finding,
        ..Thread::new(
            new.id,
            new.kind,
            vec![first],
            now.to_owned(),
            now.to_owned(),
        )
    }
}

/// The commands that name an author.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Workflow {
    Review,
    /// QA commands, which reject `--reviewer`.
    Qa,
}

/// The `<run>.<pass>.<reviewer>` parts of a `--reviewer` id.
type ReviewerId<'a> = (&'a str, &'a str, &'a str);

/// Every reviewer of every open pass of `target`.
fn open_reviewers(target: &Target) -> Vec<ReviewerId<'_>> {
    target
        .runs
        .iter()
        .filter(|run| run.ended_at.is_none())
        .flat_map(|run| {
            run.passes
                .iter()
                .filter(|pass| pass.ended_at.is_none())
                .flat_map(move |pass| {
                    pass.reviewers.iter().map(move |reviewer| {
                        (run.id.as_str(), pass.id.as_str(), reviewer.id.as_str())
                    })
                })
        })
        .collect()
}

/// `; candidates: <run>.<pass>.<reviewer>, ...` for `ids`, cut at 200 characters; empty for none.
fn candidates_suffix(ids: &[ReviewerId]) -> String {
    if ids.is_empty() {
        return String::new();
    }
    let full: Vec<String> = ids
        .iter()
        .map(|(run, pass, reviewer)| format!("{run}.{pass}.{reviewer}"))
        .collect();
    format!("; candidates: {}", cut(&full.join(", "), 200, 197))
}

/// The error for a missing agent author `flag`. QA rejects `--reviewer`, so it names the QA flags.
fn needs_agent_flag(target: &Target, flag: &str, workflow: Workflow) -> Error {
    let env = flag.trim_start_matches("--").to_uppercase();
    if workflow == Workflow::Qa {
        return Error(format!(
            "an agent author needs {flag} (or AGT_{env}); QA takes --model and --harness"
        ));
    }
    let mut message =
        format!("an agent author needs {flag} (or AGT_{env}), or a stored --reviewer");
    message.push_str(&candidates_suffix(&open_reviewers(target)));
    Error(message)
}

fn parse_reviewer_id(id: &str) -> Result<ReviewerId<'_>> {
    if id.is_empty() {
        return fail("--reviewer must not be empty");
    }
    let mut parts = id.splitn(3, '.');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(run), Some(pass), Some(reviewer)) if !reviewer.is_empty() => {
            Ok((run, pass, reviewer))
        }
        _ => fail(format!(
            "--reviewer {}: must be <run>.<pass>.<reviewer>, such as rv-7k2m.c1p0.r1, or the id of a reviewer of the open pass",
            cut(id, 40, 37)
        )),
    }
}

/// `id` as `<run>.<pass>.<reviewer>`: a bare reviewer id names that reviewer of the target's
/// only open pass that has it.
fn expand_reviewer_id(target: &Target, id: &str) -> Result<String> {
    if id.is_empty() || id.contains('.') {
        return Ok(id.to_owned());
    }
    let open = open_reviewers(target);
    let named: Vec<ReviewerId> = open
        .iter()
        .copied()
        .filter(|&(_, _, reviewer)| reviewer == id)
        .collect();
    if let [(run, pass, reviewer)] = named[..] {
        return Ok(format!("{run}.{pass}.{reviewer}"));
    }
    let (problem, candidates) = if named.is_empty() {
        ("no open pass has", open)
    } else {
        ("several open passes have", named)
    };
    fail(format!(
        "--reviewer {}: {problem} that reviewer; name one as <run>.<pass>.<reviewer>{}",
        cut(id, 40, 37),
        candidates_suffix(&candidates)
    ))
}

/// The identity of the agent that no flag names, when the environment names one in full.
fn detected_author(target: &Target, workflow: Workflow) -> Result<Author> {
    let found = harness::current(true);
    match (found.model, found.harness) {
        (Some(model), Some(harness)) => Ok(Author::Agent {
            model,
            effort: found.effort.unwrap_or_else(|| "default".to_owned()),
            harness,
            harness_version: found.harness_version,
            run: None,
            pass: None,
            reviewer: None,
            session: found.session,
        }),
        (model, _) => {
            let flag = if model.is_none() {
                "--model"
            } else {
                "--harness"
            };
            let agent = needs_agent_flag(target, flag, workflow);
            fail(format!(
                "no author: a human passes --author or sets git user.name; {}",
                agent.0
            ))
        }
    }
}

fn flag_identity(args: &AuthorArgs) -> Identity {
    Identity {
        model: args.model.clone(),
        effort: args.effort.clone(),
        harness: args.harness.clone(),
        harness_version: args.harness_version.clone(),
        session: args.session.clone(),
    }
}

fn stored_identity(stored: Option<&Reviewer>) -> Identity {
    stored.map_or_else(Identity::default, |reviewer| Identity {
        model: Some(reviewer.model.clone()),
        effort: Some(reviewer.effort.clone()),
        harness: Some(reviewer.harness.clone()),
        harness_version: reviewer.harness_version.clone(),
        session: reviewer.session.clone(),
    })
}

/// The author the flags name for a command of `workflow`.
pub(super) fn author(
    args: &AuthorArgs,
    target: &Target,
    default: Option<Author>,
    workflow: Workflow,
) -> Result<Author> {
    let agent = args.model.is_some()
        || args.effort.is_some()
        || args.harness.is_some()
        || args.harness_version.is_some()
        || args.reviewer.is_some()
        || args.session.is_some();
    if let Some(login) = &args.author {
        let login = limited(login.clone(), "--author")?;
        if agent {
            return fail("--author names a human; drop the agent flags");
        }
        return Ok(Author::Human {
            login,
            git_name: false,
        });
    }
    if !agent {
        return match default {
            Some(default) => Ok(default),
            // No flag and no git user.name: an agent whose environment names it signs as itself.
            None => detected_author(target, workflow),
        };
    }
    let expanded = args
        .reviewer
        .as_deref()
        .map(|id| expand_reviewer_id(target, id))
        .transpose()?;
    let named = expanded.as_deref().map(parse_reviewer_id).transpose()?;
    let named_pass = named
        .map(|(run, pass, _)| find_pass(target, run, pass))
        .transpose()?;
    let stored = named
        .zip(named_pass)
        .and_then(|((_, _, id), pass)| pass.reviewers.iter().find(|reviewer| reviewer.id == id));
    // A full id whose pass lacks the reviewer still works when the flags name the whole identity.
    let needs = |flag: &str| match (named, named_pass, stored) {
        (Some((run, pass, id)), Some(found), None) => {
            let have: Vec<&str> = found.reviewers.iter().map(|r| r.id.as_str()).collect();
            let have = if have.is_empty() {
                "no reviewers".to_owned()
            } else {
                have.join(", ")
            };
            Error(format!(
                "--reviewer {run}.{pass}.{id}: pass {run}.{pass} has no reviewer {id} (it has {have}); {}",
                needs_agent_flag(target, flag, workflow).0
            ))
        }
        _ => needs_agent_flag(target, flag, workflow),
    };
    // Flags, then the stored reviewer, then the environment and Claude Code; each fills only a gap.
    let flagged = flag_identity(args).or(stored_identity(stored));
    let identity = flagged
        .clone()
        .or(harness::current(flagged.model.is_none()));
    Ok(Author::Agent {
        model: identity.model.ok_or_else(|| needs("--model"))?,
        effort: identity.effort.unwrap_or_else(|| "default".to_owned()),
        harness: identity.harness.ok_or_else(|| needs("--harness"))?,
        harness_version: identity.harness_version,
        run: named.map(|(run, _, _)| run.to_owned()),
        pass: named.map(|(_, pass, _)| pass.to_owned()),
        reviewer: named.map(|(_, _, reviewer)| reviewer.to_owned()),
        session: identity.session,
    })
}

/// Moves a surviving finding to its pass's killed list. A locked pass allows this: the lock
/// freezes what reviewers reported, not the verdict.
pub(super) fn finding_kill(ctx: &Ctx, id: &str, reason: &str) -> Result<Value> {
    let scope = ctx.scope()?;
    if scope.existing.is_none() {
        return fail(format!("finding {id} not found"));
    }
    let reason = limited(reason.to_owned(), "--reason")?;
    let killed = ctx.update(&scope, |target, now| {
        let index = target
            .threads
            .iter()
            .position(|thread| thread.id == id && thread.finding.is_some())
            .ok_or_else(|| Error(format!("finding {id} not found")))?;
        let thread = &target.threads[index];
        let sent = thread.remote.is_some()
            || thread
                .comments
                .iter()
                .any(|comment| comment.delivery.post != PostState::Pending);
        if sent {
            return fail(format!(
                "finding {id} is posted or being posted; resolve it with --triage stale instead"
            ));
        }
        if thread.issue.is_some() {
            return fail(format!("finding {id}: {KILLED_TAKES_NO_ISSUE}"));
        }
        let thread = target.threads.remove(index);
        let finding = thread
            .finding
            .ok_or_else(|| Error(format!("finding {id} not found")))?;
        let killed = KilledFinding {
            id: thread.id,
            kind: thread.kind,
            severity: thread.severity,
            anchor: thread.anchor,
            scenario: thread
                .comments
                .first()
                .map(|first| first.body.clone())
                .unwrap_or_default(),
            evidence: finding.evidence,
            tests_run: finding.tests_run,
            post_reveal: finding.post_reveal,
            reason,
            created_at: now.to_owned(),
        };
        let major = major_found(target, &finding.run, &finding.pass);
        let pass = find_pass_mut(target, &finding.run, &finding.pass)?;
        pass.killed.push(killed.clone());
        pass.major_found = major;
        Ok(killed)
    })?;
    Ok(json!({ "target": scope.key, "id": id, "killed": killed }))
}

/// One reviewer finding as `pass end --findings` reads it; see README "Finding input".
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FindingInput {
    #[serde(rename = "type")]
    pub(super) kind: ThreadType,
    pub(super) severity: Option<Severity>,
    pub(super) path: Option<String>,
    pub(super) line: Option<u32>,
    pub(super) old_line: Option<u32>,
    pub(super) side: Option<Side>,
    pub(super) start_line: Option<u32>,
    #[serde(alias = "body")]
    pub(super) scenario: String,
    pub(super) evidence: Option<String>,
    #[serde(default)]
    pub(super) tests_run: Vec<String>,
    #[serde(default)]
    pub(super) post_reveal: bool,
    #[serde(default)]
    pub(super) killed: bool,
    pub(super) reason: Option<String>,
    /// Reviewer id; `pass end --reviewer` names it for findings that carry none.
    pub(super) reviewer: Option<String>,
    /// A related issue (`owner/repo#12`, `#12` or `12`) the posted text names. `pass end` swaps
    /// it for the host key before the finding is stored.
    pub(super) issue: Option<String>,
}

/// What a parse error of a finding says it takes.
const FINDING_FIELDS: &str = "fields: type and scenario (or body) are required; severity, path, line, old_line, side, start_line, evidence, tests_run, post_reveal, killed, reason, reviewer and issue are optional";

pub(super) fn parse_findings(value: Value, allow_empty: bool) -> Result<Vec<FindingInput>> {
    let items = match value {
        Value::Array(items) => items,
        item @ Value::Object(_) => vec![item],
        _ => return fail("findings must be a JSON object or array"),
    };
    if items.is_empty() && !allow_empty {
        return fail("no findings in input");
    }
    let mut findings = Vec::new();
    for (index, item) in items.into_iter().enumerate() {
        let finding: FindingInput = serde_json::from_value(item)
            .map_err(|error| Error(format!("finding {index}: {error}; {FINDING_FIELDS}")))?;
        check_finding(index, &finding)?;
        findings.push(finding);
    }
    Ok(findings)
}

const KILLED_TAKES_NO_ISSUE: &str = "a killed finding is never posted, so it takes no issue";

/// Refuses a finding whose fields contradict each other; `index` names it in the error.
fn check_finding(index: usize, finding: &FindingInput) -> Result<()> {
    if finding.scenario.trim().is_empty() {
        return fail(format!("finding {index}: scenario must not be empty"));
    }
    if finding.kind == ThreadType::Bug && finding.severity.is_none() {
        return fail(format!("finding {index}: a bug needs a severity"));
    }
    match (&finding.reason, finding.killed) {
        (None, true) => {
            return fail(format!("finding {index}: a killed finding needs a reason"));
        }
        (Some(_), false) => {
            return fail(format!(
                "finding {index}: reason is only for killed findings"
            ));
        }
        (Some(reason), true) if reason.trim().is_empty() => {
            return fail(format!("finding {index}: reason must not be empty"));
        }
        _ => {}
    }
    if finding.killed && finding.issue.is_some() {
        return fail(format!("finding {index}: {KILLED_TAKES_NO_ISSUE}"));
    }
    Ok(())
}

/// Stores one reviewer's findings on a pass; returns the new thread and killed ids.
pub(super) fn add_findings(
    target: &mut Target,
    run_id: &str,
    pass_id: &str,
    reviewer_id: &str,
    findings: Vec<FindingInput>,
    now: &str,
) -> Result<(Vec<String>, Vec<String>)> {
    {
        let run_ended = target
            .runs
            .iter()
            .any(|run| run.id == run_id && run.ended_at.is_some());
        let pass = find_pass(target, run_id, pass_id)?;
        if run_ended {
            return fail(format!("run {run_id} already ended"));
        }
        if pass.locked {
            return fail(format!("pass {run_id}.{pass_id} is locked"));
        }
        let reviewer = pass
            .reviewers
            .iter()
            .find(|reviewer| reviewer.id == reviewer_id)
            .ok_or_else(|| {
                let known: Vec<&str> = pass.reviewers.iter().map(|r| r.id.as_str()).collect();
                Error(format!(
                    "reviewer {reviewer_id} is not in pass {pass_id}; its reviewers: {}",
                    known.join(", ")
                ))
            })?;
        let commit = (!pass.dirty).then(|| pass.head.clone());
        let tree = pass.tree.clone();
        let agent = Author::Agent {
            model: reviewer.model.clone(),
            effort: reviewer.effort.clone(),
            harness: reviewer.harness.clone(),
            harness_version: reviewer.harness_version.clone(),
            run: Some(run_id.to_owned()),
            pass: Some(pass_id.to_owned()),
            reviewer: Some(reviewer_id.to_owned()),
            session: reviewer.session.clone(),
        };
        let prefix = format!("{run_id}.{pass_id}.{reviewer_id}.f");
        let ids = target
            .threads
            .iter()
            .map(|thread| thread.id.clone())
            .chain(killed(target).map(|finding| finding.id.clone()));
        let mut number = last_number(ids, &prefix);
        let mut threads = Vec::new();
        let mut killed = Vec::new();
        for finding in findings {
            number += 1;
            let id = format!("{prefix}{number}");
            let anchor = build_anchor(
                &AnchorInput {
                    path: finding.path.as_deref(),
                    line: finding.line,
                    old_line: finding.old_line,
                    side: finding.side,
                    start_line: finding.start_line,
                },
                commit.clone(),
                tree.clone(),
            )
            .map_err(|error| Error(format!("finding {id}: {error}")))?;
            if let Some(reason) = finding.reason {
                killed.push(KilledFinding {
                    id,
                    kind: finding.kind,
                    severity: finding.severity,
                    anchor,
                    scenario: finding.scenario,
                    evidence: finding.evidence,
                    tests_run: finding.tests_run,
                    post_reveal: finding.post_reveal,
                    reason,
                    created_at: now.to_owned(),
                });
                continue;
            }
            let mut thread = local_thread(
                NewThread {
                    id,
                    kind: finding.kind,
                    severity: finding.severity,
                    anchor,
                    finding: Some(FindingInfo {
                        run: run_id.to_owned(),
                        pass: pass_id.to_owned(),
                        reviewer: reviewer_id.to_owned(),
                        evidence: finding.evidence,
                        tests_run: finding.tests_run,
                        post_reveal: finding.post_reveal,
                    }),
                    qa: false,
                },
                agent.clone(),
                finding.scenario,
                now,
            );
            thread.issue = finding.issue;
            threads.push(thread);
        }
        let added: Vec<String> = threads.iter().map(|thread| thread.id.clone()).collect();
        let killed_ids: Vec<String> = killed.iter().map(|finding| finding.id.clone()).collect();
        target.threads.extend(threads);
        let major = major_found(target, run_id, pass_id);
        let pass = find_pass_mut(target, run_id, pass_id)?;
        pass.killed.extend(killed);
        pass.major_found = major;
        Ok((added, killed_ids))
    }
}

/// `qa` is set for `agt qa comment`: the thread and its comment are QA's, tied to `check`.
pub(super) fn comment(
    ctx: &Ctx,
    args: &CommentArgs,
    qa: bool,
    check: Option<&str>,
) -> Result<Value> {
    let scope = ctx.scope()?;
    let body = read_body(&args.body, "--body")?;
    let anchor_input = AnchorInput {
        path: args.path.as_deref(),
        line: args.line,
        old_line: args.old_line,
        side: args.side,
        start_line: args.start_line,
    };
    let anchor = comment_anchor(ctx, &scope, args, &anchor_input)?;
    let default = ctx.default_author()?;
    // A QA comment on a check is by the tester of the check's run unless the flags say otherwise.
    let comment_by = |target: &Target, default: Option<Author>| match (qa, check) {
        (false, _) => author(&args.author, target, default, Workflow::Review),
        (true, Some(check)) => finding_author(&args.author, target, default, check),
        (true, None) => qa_author(&args.author, target, default, None),
    };
    ctx.check_first(&scope, |target| {
        comment_by(target, default.clone()).map(drop)
    })?;
    let issue = linked_issue(ctx, args.issue.as_deref(), &scope.key)?;
    let thread = ctx.update(&scope, |target, now| {
        let author = comment_by(target, default)?;
        let mut thread = local_thread(
            NewThread {
                id: target.next_thread_id(),
                kind: args.kind,
                severity: args.severity,
                anchor,
                finding: None,
                qa,
            },
            author,
            body,
            now,
        );
        thread.issue = issue;
        thread.check = check.map(str::to_owned);
        target.threads.push(thread.clone());
        Ok(thread)
    })?;
    Ok(json!({ "target": scope.key, "id": thread.id, "thread": thread }))
}

/// The anchor a comment's `--path` options name, checked against the commit it is read at.
fn comment_anchor(
    ctx: &Ctx,
    scope: &Scope,
    args: &CommentArgs,
    anchor_input: &AnchorInput,
) -> Result<Option<Anchor>> {
    if anchor_input.path.is_none() {
        return build_anchor(anchor_input, None, String::new());
    }
    let (commit, tree) = match &args.commit {
        Some(rev) => {
            let commit = ctx.repo.commit(rev)?;
            let tree = ctx.repo.tree_of(&commit)?;
            (Some(commit), tree)
        }
        None => ctx.reviewed_state(scope)?,
    };
    let anchor = build_anchor(anchor_input, commit, tree)?;
    if let Some(anchor) = &anchor
        && anchor.side == Side::New
    {
        let state = anchor.commit.as_deref().unwrap_or(&anchor.tree);
        if !ctx
            .repo
            .object_exists(&format!("{state}:{}", anchor.path))?
        {
            return fail(format!("{} does not exist at {state}", anchor.path));
        }
    }
    Ok(anchor)
}

/// The host key (`owner/repo#12`) of the stored issue `text` names. An issue only stored here is
/// refused: its key changes when it is pushed, and the PR/MR must not name a private record.
pub(super) fn issue_key(ctx: &Ctx, text: &str) -> Result<String> {
    let reference = parse_ref(text)?;
    let store = Store::open_repo(Namespace::Issues, &ctx.repo, false)?;
    let mut hits = Vec::new();
    for (dir, doc) in store.issue_trackers()? {
        if reference
            .repo
            .as_deref()
            .is_some_and(|repo| !repo.eq_ignore_ascii_case(&doc.repo))
        {
            continue;
        }
        if let Some(issue) = store.load_doc::<Issue>(&dir, &reference.name)? {
            hits.push(issue);
        }
    }
    match hits.as_slice() {
        [] => fail(format!("no issue {text}; run `agt issue sync` first")),
        [issue] if issue.remote.is_none() => fail(format!(
            "issue {text} is not on the host yet; run `agt issue push` first"
        )),
        [issue] => Ok(issue.key.clone()),
        _ => fail(format!(
            "{text} is in several trackers; pass owner/repo#<number>"
        )),
    }
}

/// The host key of the issue `text` names, if any, after recording review target `key` in its
/// links. Callers MUST run it before they write: an issue that cannot be linked stores nothing.
pub(super) fn linked_issue(ctx: &Ctx, text: Option<&str>, key: &str) -> Result<Option<String>> {
    let Some(text) = text else {
        return Ok(None);
    };
    let issue = issue_key(ctx, text)?;
    link_review(ctx, &issue, key)?;
    Ok(Some(issue))
}

/// Records review target `key` in the links of issue `issue`, so the issue points back.
pub(super) fn link_review(ctx: &Ctx, issue: &str, key: &str) -> Result<()> {
    let reference = parse_ref(issue)?;
    let store = Store::open_repo(Namespace::Issues, &ctx.repo, false)?;
    for (dir, doc) in store.issue_trackers()? {
        if reference
            .repo
            .as_deref()
            .is_some_and(|repo| !repo.eq_ignore_ascii_case(&doc.repo))
            || store.load_doc::<Issue>(&dir, &reference.name)?.is_none()
        {
            continue;
        }
        return store.update_existing_doc(&dir, &reference.name, |issue: &mut Issue| {
            if !issue.links.reviews.iter().any(|known| known == key) {
                issue.links.reviews.push(key.to_owned());
            }
            Ok(())
        });
    }
    Ok(())
}

/// `qa` is set for `agt qa reply`: the comment is QA's.
pub(super) fn reply(ctx: &Ctx, args: &ReplyArgs, qa: bool) -> Result<Value> {
    let scope = ctx.scope()?;
    if scope.existing.is_none() {
        return fail(format!("thread {} not found", args.id));
    }
    let body = read_body(&args.body, "--body")?;
    let default = ctx.default_author()?;
    let thread = ctx.update(&scope, |target, now| {
        let author = if qa {
            qa_author(&args.author, target, default, None)?
        } else {
            author(&args.author, target, default, Workflow::Review)?
        };
        let thread = find_thread_mut(target, &args.id)?;
        let mut comment = local_comment(&thread.id, &thread.comments, author, body, now);
        comment.local = args.local;
        comment.qa = qa;
        thread.comments.push(comment);
        thread.updated_at = now.to_owned();
        Ok(thread.clone())
    })?;
    Ok(json!({ "target": scope.key, "id": thread.id, "thread": thread }))
}

/// `✅ Fixed in [<sha> <subject>](<commit URL>).`; the link text alone before the target is
/// linked to a PR/MR.
fn fixed_reply(sha: &str, subject: &str, review: Option<&Review>) -> String {
    let mut text = format!("{} ", short(sha));
    for char in subject.chars() {
        if matches!(char, '\\' | '[' | ']') {
            text.push('\\');
        }
        text.push(char);
    }
    match review.and_then(|review| forge::commit_url(review, sha)) {
        Some(url) => format!("✅ Fixed in [{text}]({url})."),
        None => format!("✅ Fixed in {text}."),
    }
}

pub(super) fn resolve(ctx: &Ctx, args: &ResolveArgs) -> Result<Value> {
    let scope = ctx.scope()?;
    if scope.existing.is_none() {
        return fail(format!("thread {} not found", args.ids[0]));
    }
    // Each outcome flag sets the triage, resolution and default reply of its case; no flag
    // resolves the thread as it is.
    let review = scope
        .existing
        .as_ref()
        .and_then(|target| target.review.as_ref());
    let moved = args
        .issue
        .as_deref()
        .map(|text| issue_key(ctx, text))
        .transpose()?;
    let (triage, resolution, reopen, default_reply) = if let Some(sha) = &args.fixed {
        let sha = ctx.repo.commit(&limited(sha.clone(), "--fixed")?)?;
        let reply = fixed_reply(&sha, &ctx.repo.subject(&sha)?, review);
        (
            Some(Triage::Fixed),
            Some(Resolution::Fixed { sha }),
            false,
            Some(reply),
        )
    } else if let Some(reason) = &args.not_fixed {
        let reason = reason.trim().trim_end_matches('.');
        (
            None,
            Some(Resolution::NotFixed {
                reason: limited(reason.to_owned(), "--not-fixed")?,
            }),
            true,
            Some(format!("❌ Not fixed: {reason}.")),
        )
    } else if let Some(reason) = &args.rejected {
        let reason = reason.trim().trim_end_matches('.');
        (
            None,
            Some(Resolution::Rejected {
                reason: limited(reason.to_owned(), "--rejected")?,
            }),
            false,
            Some(format!("🚫 Won't fix: {reason}.")),
        )
    } else if let Some(issue) = &moved {
        (
            None,
            Some(Resolution::Moved {
                issue: issue.clone(),
            }),
            false,
            Some(format!("📋 Moved to {issue}.")),
        )
    } else if args.stale {
        (
            Some(Triage::Stale),
            Some(Resolution::Stale),
            false,
            Some("➖ No longer applies: the code changed.".to_owned()),
        )
    } else if args.answered {
        (
            None,
            Some(Resolution::Answered),
            false,
            Some("💬 Answered above.".to_owned()),
        )
    } else {
        // Only a verdict leaves the thread as it is; a bare resolve still names its outcome.
        let reply = args.triage.is_none().then(|| "✅ Resolved.".to_owned());
        (args.triage.map(Triage::from), None, false, reply)
    };
    let records_only = matches!(triage, Some(Triage::Valid | Triage::Question));
    let reply = match (&args.reply, default_reply) {
        (Some(body), _) => Some(read_body(body, "--reply")?),
        (None, reply) => reply,
    };
    let default = match reply {
        Some(_) => ctx.default_author()?,
        None => None,
    };
    let threads = ctx.update(&scope, |target, now| {
        let author = match reply {
            Some(_) => Some(author(&args.author, target, default, Workflow::Review)?),
            None => None,
        };
        let mut changed = Vec::new();
        for id in &args.ids {
            let thread = find_thread_mut(target, id)?;
            if let (Some(body), Some(author)) = (&reply, &author) {
                let comment = local_comment(
                    &thread.id,
                    &thread.comments,
                    author.clone(),
                    body.clone(),
                    now,
                );
                thread.comments.push(comment);
            }
            if triage.is_some() {
                thread.triage = triage;
            } else if args.rejected.is_some() {
                thread.triage = None;
            }
            let was = thread.resolved;
            if reopen {
                thread.set_resolved(false, now);
                thread.resolution.clone_from(&resolution);
                thread.held = triage == Some(Triage::Question);
            } else if records_only {
                thread.held = triage == Some(Triage::Question);
            } else {
                thread.set_resolved(true, now);
                thread.held = false;
                if resolution.is_some() {
                    thread.resolution.clone_from(&resolution);
                }
            }
            if thread.resolved != was {
                thread.resolve_pending = Some(thread.resolved);
            }
            thread.updated_at = now.to_owned();
            changed.push(thread.clone());
        }
        Ok(changed)
    })?;
    if let Some(issue) = &moved {
        link_review(ctx, issue, &scope.key)?;
    }
    if let [thread] = threads.as_slice() {
        return Ok(json!({ "target": scope.key, "id": thread.id, "thread": thread }));
    }
    let threads: Vec<Value> = threads
        .iter()
        .map(|thread| {
            json!({
                "id": thread.id,
                "resolved": thread.resolved,
                "resolution": thread.resolution,
                "held": thread.held,
            })
        })
        .collect();
    let ids: Vec<&str> = threads
        .iter()
        .filter_map(|row| row["id"].as_str())
        .collect();
    Ok(json!({ "target": scope.key, "ids": ids, "threads": threads }))
}
