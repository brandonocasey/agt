//! What one poll of a PR or MR read, to compare with the poll before.

use super::classify::State;
use super::poll::Checked;
use crate::forge::{PullNode, ThreadData};
use crate::store::model::{RemoteKind, ReviewState};

#[derive(Clone)]
pub struct Snapshot {
    /// The state `agt ci wait` reports for the checks.
    pub checks: State,
    pub pull: PullNode,
    /// `None` when the poll did not read the conversation.
    pub conversation: Option<Conversation>,
    /// Whether the head moved to this one by a force-push, when it moved since the poll before
    /// and the host says.
    pub forced_push: Option<bool>,
}

/// The comments and reviews of a PR or MR.
#[derive(Clone, Default)]
pub struct Conversation {
    pub comments: Vec<Comment>,
    pub reviews: Vec<Review>,
}

#[derive(Clone)]
pub struct Comment {
    /// Identifies the comment between polls; see [`key`].
    pub key: String,
    pub id: String,
    pub thread: &'static str,
    pub url: Option<String>,
    pub author: Option<String>,
    pub body: String,
    pub path: Option<String>,
}

#[derive(Clone)]
pub struct Review {
    pub id: String,
    pub url: Option<String>,
    pub author: Option<String>,
    pub state: Option<String>,
    pub body: String,
}

impl Snapshot {
    /// The snapshot of a poll that read the PR or MR itself.
    pub fn of(checked: Checked, conversation: Option<Conversation>) -> Option<Self> {
        Some(Self {
            checks: checked.state,
            pull: checked.pull?,
            conversation,
            forced_push: None,
        })
    }

    /// Keeps the value of the poll before for each one this poll could not read, so an unreadable
    /// value is not a change, and neither is its return.
    pub fn keep_known(&mut self, prior: &Self) {
        self.pull.mergeable = self.pull.mergeable.or(prior.pull.mergeable);
        self.pull.base_sha = self
            .pull
            .base_sha
            .take()
            .or_else(|| prior.pull.base_sha.clone());
        self.pull.body = self.pull.body.take().or_else(|| prior.pull.body.clone());
    }

    /// The state of the PR or MR; `None` for one this build does not know.
    pub fn state(&self) -> Option<ReviewState> {
        self.pull.state
    }
}

/// The key of comment `id` in a thread of `kind`. Ids of review threads and general comments may
/// repeat. GitLab turns a note into a discussion when it is replied to and keeps the note id, so
/// both kinds share one key.
fn key(kind: RemoteKind, id: &str) -> String {
    match kind {
        RemoteKind::General | RemoteKind::Discussion => format!("note:{id}"),
        other => format!("{}:{id}", other.name()),
    }
}

impl Conversation {
    /// The comments and reviews in `threads`.
    pub fn of(threads: Vec<ThreadData>) -> Self {
        let mut conversation = Self::default();
        for thread in threads {
            let name = thread.info.kind.name();
            for comment in thread.comments {
                if thread.info.kind == RemoteKind::Review {
                    conversation.reviews.push(Review {
                        id: comment.id,
                        url: comment.url,
                        author: comment.login,
                        state: thread.info.review_state.clone(),
                        body: comment.body,
                    });
                } else {
                    conversation.comments.push(Comment {
                        key: key(thread.info.kind, &comment.id),
                        id: comment.id,
                        thread: name,
                        url: comment.url,
                        author: comment.login,
                        body: comment.body,
                        path: thread.info.path.clone(),
                    });
                }
            }
        }
        conversation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gitlab_note_keeps_its_key_when_a_reply_makes_it_a_discussion() {
        assert_eq!(
            key(RemoteKind::General, "7"),
            key(RemoteKind::Discussion, "7")
        );
        assert_ne!(
            key(RemoteKind::General, "7"),
            key(RemoteKind::ReviewThread, "7")
        );
    }
}
