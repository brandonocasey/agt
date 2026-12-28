//! The events `agt ci watch` reports: what changed between two snapshots of a PR or MR.

use std::collections::{BTreeSet, HashMap};

use serde_json::{Map, Value, json};

use super::snapshot::{Comment, Review, Snapshot};
use crate::core::output::{Rule, WATCH_BODY_SHORT, WATCH_COMMENT_SHORT};
use crate::forge::Mergeability;
use crate::store::model::ReviewState;

/// What an event reports a change of.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Comment,
    Review,
    Checks,
    Push,
    Base,
    State,
    Conflict,
    Labels,
    Title,
    Body,
    Reviewers,
}

impl Kind {
    const ALL: [Self; 11] = [
        Self::Comment,
        Self::Review,
        Self::Checks,
        Self::Push,
        Self::Base,
        Self::State,
        Self::Conflict,
        Self::Labels,
        Self::Title,
        Self::Body,
        Self::Reviewers,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Comment => "comment",
            Self::Review => "review",
            Self::Checks => "checks",
            Self::Push => "push",
            Self::Base => "base",
            Self::State => "state",
            Self::Conflict => "conflict",
            Self::Labels => "labels",
            Self::Title => "title",
            Self::Body => "body",
            Self::Reviewers => "reviewers",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == text)
    }

    /// The fields of an event of this kind that short output cuts to a summary.
    pub fn long_fields(self) -> &'static [Rule] {
        match self {
            Self::Comment | Self::Review => WATCH_COMMENT_SHORT,
            Self::Body => WATCH_BODY_SHORT,
            _ => &[],
        }
    }

    /// Every kind name, for a message.
    pub fn names() -> String {
        Self::ALL.map(Self::name).join(", ")
    }
}

/// One change: its kind and the fields that describe it.
pub struct Event {
    pub kind: Kind,
    pub fields: Map<String, Value>,
}

fn event(kind: Kind, fields: Value) -> Event {
    Event {
        kind,
        fields: fields.as_object().cloned().unwrap_or_default(),
    }
}

/// A checks state without the GitLab merge status. That status moves with approvals, drafts and
/// discussions, not checks.
fn without_merge_status(checks: &Value) -> Value {
    let mut checks = checks.clone();
    if let Some(fields) = checks.as_object_mut() {
        fields.remove("mergeStatus");
    }
    checks
}

/// What happened between `prior` and `now`.
pub fn diff(prior: &Snapshot, now: &Snapshot) -> Vec<Event> {
    let mut events = Vec::new();
    if let (Some(before), Some(after)) = (&prior.conversation, &now.conversation) {
        events.extend(comment_events(&before.comments, &after.comments));
        events.extend(review_events(&before.reviews, &after.reviews));
    }
    if without_merge_status(&prior.checks) != without_merge_status(&now.checks) {
        events.push(event(Kind::Checks, now.checks.clone()));
    }
    let (before, after) = (&prior.pull, &now.pull);
    if before.head_sha != after.head_sha {
        events.push(event(
            Kind::Push,
            json!({"from": before.head_sha, "to": after.head_sha, "forced": now.forced_push}),
        ));
    }
    let base_moved = matches!((&before.base_sha, &after.base_sha), (Some(a), Some(b)) if a != b);
    if before.base != after.base || base_moved {
        events.push(event(
            Kind::Base,
            json!({
                "from": {"branch": before.base, "sha": before.base_sha},
                "to": {"branch": after.base, "sha": after.base_sha},
            }),
        ));
    }
    events.extend(state_events(prior, now));
    if let Some(conflicting) = conflict_change(&before.mergeability, &after.mergeability) {
        events.push(event(Kind::Conflict, json!({"conflicting": conflicting})));
    }
    if before.title != after.title {
        events.push(event(
            Kind::Title,
            json!({"from": before.title, "to": after.title}),
        ));
    }
    if before.body != after.body {
        events.push(event(
            Kind::Body,
            json!({"from": before.body, "to": after.body}),
        ));
    }
    events.extend(set_event(Kind::Labels, &before.labels, &after.labels));
    events.extend(set_event(
        Kind::Reviewers,
        &before.reviewers,
        &after.reviewers,
    ));
    events
}

fn comment_events(before: &[Comment], after: &[Comment]) -> Vec<Event> {
    let known: HashMap<&str, &Comment> = before.iter().map(|c| (c.key.as_str(), c)).collect();
    let mut events = Vec::new();
    for comment in after {
        let edited = match known.get(comment.key.as_str()) {
            Some(old) if old.body == comment.body => continue,
            Some(_) => true,
            None => false,
        };
        events.push(event(
            Kind::Comment,
            json!({
                "id": comment.id, "thread": comment.thread, "url": comment.url,
                "author": comment.author, "body": comment.body, "path": comment.path,
                "edited": edited,
            }),
        ));
    }
    events
}

fn review_events(before: &[Review], after: &[Review]) -> Vec<Event> {
    let known: HashMap<&str, &Review> = before.iter().map(|r| (r.id.as_str(), r)).collect();
    let now: BTreeSet<&str> = after.iter().map(|r| r.id.as_str()).collect();
    let mut events = Vec::new();
    for review in after {
        if known
            .get(review.id.as_str())
            .is_some_and(|old| old.state == review.state && old.body == review.body)
        {
            continue;
        }
        events.push(event(
            Kind::Review,
            json!({
                "id": review.id, "url": review.url, "author": review.author,
                "state": review.state, "body": review.body,
            }),
        ));
    }
    for review in before.iter().filter(|r| !now.contains(r.id.as_str())) {
        events.push(event(
            Kind::Review,
            json!({"id": review.id, "author": review.author, "state": "removed"}),
        ));
    }
    events
}

/// A change of open, closed, merged or draft, one event each.
fn state_events(prior: &Snapshot, now: &Snapshot) -> Vec<Event> {
    let mut changes = Vec::new();
    match (prior.state(), now.state()) {
        (Some(before), Some(after)) if before != after => changes.push(match after {
            ReviewState::Merged => "merged",
            ReviewState::Closed => "closed",
            ReviewState::Open => "reopened",
        }),
        _ => {}
    }
    if prior.pull.draft != now.pull.draft {
        changes.push(if now.pull.draft { "draft" } else { "ready" });
    }
    changes
        .into_iter()
        .map(|change| event(Kind::State, json!({"change": change})))
        .collect()
}

/// Whether the PR conflicts now, when that changed. A mergeability the host has not worked out
/// yet is not a change, but a conflict that appears from it is.
fn conflict_change(before: &Mergeability, after: &Mergeability) -> Option<bool> {
    match (before.conflicting(), after.conflicting()) {
        (Some(false) | None, Some(true)) => Some(true),
        (Some(true), Some(false)) => Some(false),
        _ => None,
    }
}

fn set_event(kind: Kind, before: &[String], after: &[String]) -> Option<Event> {
    let added: Vec<&String> = after.iter().filter(|item| !before.contains(item)).collect();
    let removed: Vec<&String> = before.iter().filter(|item| !after.contains(item)).collect();
    if added.is_empty() && removed.is_empty() {
        return None;
    }
    Some(event(kind, json!({"added": added, "removed": removed})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::{Mergeability, PullNode};
    use crate::store::model::ReviewState;

    fn snapshot(state: ReviewState, draft: bool) -> Snapshot {
        Snapshot {
            checks: json!({}),
            pull: PullNode {
                number: Some(1),
                url: String::new(),
                title: String::new(),
                state: Some(state),
                merged: state == ReviewState::Merged,
                closed_at: None,
                base: "main".to_owned(),
                head_branch: "topic".to_owned(),
                head_sha: "abc".to_owned(),
                same_repo: None,
                created_at: None,
                author: None,
                draft,
                body: None,
                labels: Vec::new(),
                mergeability: Mergeability::Unknown,
                base_sha: None,
                reviewers: Vec::new(),
            },
            conversation: None,
            forced_push: None,
        }
    }

    fn changes(before: &Snapshot, after: &Snapshot) -> Vec<String> {
        diff(before, after)
            .iter()
            .map(|event| event.fields["change"].as_str().unwrap_or("?").to_owned())
            .collect()
    }

    #[test]
    fn a_closed_pull_request_that_opens_again_is_reopened() {
        let closed = snapshot(ReviewState::Closed, false);
        let open = snapshot(ReviewState::Open, false);
        assert_eq!(changes(&open, &closed), ["closed"]);
        assert_eq!(changes(&closed, &open), ["reopened"]);
        assert_eq!(changes(&open, &open), Vec::<String>::new());
    }

    #[test]
    fn a_draft_flag_is_its_own_state_change() {
        let draft = snapshot(ReviewState::Open, true);
        let ready = snapshot(ReviewState::Open, false);
        assert_eq!(changes(&draft, &ready), ["ready"]);
        assert_eq!(changes(&ready, &draft), ["draft"]);
    }

    #[test]
    fn kind_names_round_trip() {
        for kind in Kind::ALL {
            assert_eq!(Kind::parse(kind.name()), Some(kind));
        }
        assert_eq!(Kind::parse("checks_done"), None);
    }
}
