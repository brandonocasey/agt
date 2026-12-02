//! The writes of new threads: general comments, drafts and the reviews that batch in-diff comments.

use super::approval::Approved;
use super::placement::Spot;
use super::skips::{Skip, Skipped};
use super::{Item, Planner, Write, found};
use crate::core::text::cut;
use crate::forge::markers;
use crate::forge::service::{DraftPoster, Inline, Position};
use crate::review::commands::publish::render::{body, location, paragraph};
use crate::store::model::{Comment, PostState, RemoteKind, Side, Target, Thread};

/// Longest review body, review marker included: GitHub takes at most 65,536 characters.
const MAX_REVIEW_BODY: usize = 65_000;
/// Room a review body keeps for the marker of the review.
const REVIEW_MARKER: usize = 200;

/// The in-diff comments of one reviewed commit, posted as one review.
pub(super) struct Batch {
    pub(super) commit: String,
    pub(super) ids: Vec<String>,
    pub(super) comments: Vec<(Position, String)>,
}

/// A comment with no diff line that goes in the body of a review: its id and its text, which
/// ends in the comment's own marker so that sync can claim it from the review body.
struct Paragraph {
    id: String,
    text: String,
}

impl Planner<'_> {
    /// New threads: in-diff comments as the service takes them (one review per reviewed commit,
    /// or a draft note each, published one by one), else general comments. Also returns the
    /// remote kind each thread gets.
    pub(in super::super) fn threads(
        &self,
        target: &Target,
    ) -> (Vec<Write>, Vec<Skipped>, Vec<(String, RemoteKind)>) {
        let mut writes = Vec::new();
        let mut skipped = Vec::new();
        let mut expected = Vec::new();
        let mut reviews: Vec<Batch> = Vec::new();
        let mut paragraphs: Vec<Paragraph> = Vec::new();
        for thread in &target.threads {
            if !self.selected_thread(thread) {
                continue;
            }
            let Some(first) = thread.comments.first() else {
                continue;
            };
            if first.local {
                continue;
            }
            if thread.remote.is_some()
                || thread.deleted_remote
                || first.remote.is_some()
                || first.delivery.post == PostState::Posted
            {
                // An approval posted as a comment, then made formal or refused and retried.
                match self.pending_approve(thread, target) {
                    Some(Ok(write)) => writes.push(write),
                    Some(Err(reason)) => {
                        skipped.push(Skipped::new(&format!("{}/formal", thread.id), reason))
                    }
                    None => {}
                }
                continue;
            }
            // A finding or QA thread settled before it was ever posted asks nothing of the
            // host; the summary counts it.
            if found(thread) && thread.resolved {
                continue;
            }
            if let Some(reason) = self.blocked(target, thread, first) {
                skipped.push(Skipped::new(&thread.id, reason));
                continue;
            }
            if let (Some(draft), Inline::DraftThenPublish(drafts)) =
                (&first.draft_id, self.service().inline())
            {
                let mut write = self.publish_draft(drafts, &first.id, draft);
                write.fallback = self.placed_fallback(target, thread, first);
                writes.push(write);
                expected.push((thread.id.clone(), RemoteKind::Discussion));
                continue;
            }
            if let Some(approval) = &thread.approval {
                match self.approval(thread, first, approval, target) {
                    Ok(Approved {
                        writes: mut approve,
                        kind,
                        note,
                    }) => {
                        writes.append(&mut approve);
                        if let Some(kind) = kind {
                            expected.push((thread.id.clone(), kind));
                        }
                        if let Some(note) = note {
                            skipped.push(Skipped::new(&format!("{}/formal", thread.id), note));
                        }
                    }
                    Err(reason) => skipped.push(Skipped::new(&thread.id, reason)),
                }
                continue;
            }
            let spot = thread
                .anchor
                .as_ref()
                .map_or(Spot::General, |anchor| self.spot(anchor));
            if matches!(spot, Spot::Outside | Spot::OtherFile(_))
                && let Some(write) = self.file_thread(target, thread, first)
            {
                writes.push(write);
                expected.push((thread.id.clone(), RemoteKind::ReviewThread));
                continue;
            }
            if let Some(placed) = self.in_body(target, thread, first, &spot) {
                match placed {
                    Ok(paragraph) => paragraphs.push(paragraph),
                    Err(reason) => skipped.push(Skipped::new(&thread.id, reason)),
                }
                continue;
            }
            // A general comment the host cannot resolve would stay on the PR/MR after the fix;
            // the summary lists the open finding instead. Someone else's PR/MR gets no summary,
            // so there the comment is the only place the finding can go.
            if matches!(spot, Spot::General | Spot::OtherFile(_))
                && found(thread)
                && !self.caps().general_resolvable
                && self.foreign().is_none()
            {
                skipped.push(Skipped::new(&thread.id, Skip::InSummary));
                continue;
            }
            match spot {
                Spot::InDiff(position) => {
                    let text = body(target, thread, first, None, self.attempt);
                    match self.service().inline() {
                        Inline::ReviewBatch(_) => {
                            let commit = position.commit.clone();
                            let comment = (position, text);
                            match reviews.iter_mut().find(|batch| batch.commit == commit) {
                                Some(batch) => {
                                    batch.ids.push(first.id.clone());
                                    batch.comments.push(comment);
                                }
                                None => reviews.push(Batch {
                                    commit,
                                    ids: vec![first.id.clone()],
                                    comments: vec![comment],
                                }),
                            }
                            expected.push((thread.id.clone(), RemoteKind::ReviewThread));
                        }
                        Inline::DraftThenPublish(drafts) => {
                            let request = drafts.draft(self.connection.subject(), &text, &position);
                            let mut write = self.write(
                                Item::Draft {
                                    comment: first.id.clone(),
                                },
                                request,
                                &text,
                            );
                            // The host may refuse the position: the finding then posts as a
                            // general thread that names its lines.
                            write.fallback = self.placed_fallback(target, thread, first);
                            writes.push(write);
                            expected.push((thread.id.clone(), RemoteKind::Discussion));
                        }
                    }
                }
                Spot::Outside => {
                    skipped.push(Skipped::new(&thread.id, Skip::OutsideDiff));
                }
                Spot::General | Spot::OtherFile(_) => {
                    let location = match &spot {
                        Spot::OtherFile(location) => Some(location.as_str()),
                        _ => None,
                    };
                    let text = body(target, thread, first, location, self.attempt);
                    let request = self.service().thread(self.connection.subject(), &text);
                    writes.push(self.write(
                        Item::Thread {
                            comment: first.id.clone(),
                        },
                        request,
                        &text,
                    ));
                    expected.push((thread.id.clone(), self.caps().general_kind));
                }
            }
        }
        let writes = self
            .review_writes(reviews, paragraphs)
            .into_iter()
            .chain(writes)
            .collect();
        (writes, skipped, expected)
    }

    /// Where a comment with no diff line goes when an agent posts no Conversation comment: in
    /// the body of a review on someone else's PR; on our own it stays in the summary (a
    /// finding) or is not posted. `None` where the comment goes elsewhere.
    fn in_body(
        &self,
        target: &Target,
        thread: &Thread,
        first: &Comment,
        spot: &Spot,
    ) -> Option<std::result::Result<Paragraph, Skip>> {
        let location = match spot {
            Spot::General => None,
            Spot::OtherFile(location) => Some(location.as_str()),
            _ => return None,
        };
        if !self.in_review_body(first) {
            return None;
        }
        Some(if self.foreign().is_some() {
            // One alone cannot pass the size limit of the body it goes in.
            let mut text = paragraph(target, thread, first, location);
            let keep = MAX_REVIEW_BODY - REVIEW_MARKER;
            text = cut(&text, keep, keep);
            let marker = markers::agent(&first.id, Some(self.attempt));
            Ok(Paragraph {
                id: first.id.clone(),
                text: format!("{text}\n{marker}"),
            })
        } else if found(thread) {
            Err(Skip::InSummary)
        } else {
            Err(Skip::NoConversation)
        })
    }

    /// The reviews that carry the in-diff comments of each commit, the first also holding the
    /// comments with no diff line; a review of only a body at the head when no commit has any.
    /// Comments with no diff line that pass a body's size limit go in reviews of only a body.
    fn review_writes(&self, mut reviews: Vec<Batch>, paragraphs: Vec<Paragraph>) -> Vec<Write> {
        let mut bodies = body_groups(paragraphs).into_iter();
        let head = || Batch {
            commit: self.review.head_sha.clone(),
            ids: Vec::new(),
            comments: Vec::new(),
        };
        if reviews.is_empty() && bodies.len() > 0 {
            reviews.push(head());
        }
        let mut writes: Vec<Write> = reviews
            .into_iter()
            .filter_map(|batch| self.review_write(batch, bodies.next().unwrap_or_default()))
            .collect();
        writes.extend(bodies.filter_map(|held| self.review_write(head(), held)));
        writes
    }

    /// One review: the in-diff comments of `batch` and, in its body, the comments `held`.
    fn review_write(&self, batch: Batch, held: Vec<Paragraph>) -> Option<Write> {
        let Batch {
            commit,
            ids,
            comments,
        } = batch;
        // Only a service that batches collects any.
        let Inline::ReviewBatch(batches) = self.service().inline() else {
            return None;
        };
        let marker = markers::agent(&markers::review_id(&commit), None);
        let summary = held
            .iter()
            .map(|held| held.text.as_str())
            .chain([marker.as_str()])
            .collect::<Vec<_>>()
            .join("\n\n");
        let request = batches.review_batch(self.connection.subject(), &commit, &summary, &comments);
        let sent = comments
            .into_iter()
            .map(|(_, text)| Some(text))
            .chain(held.iter().map(|held| Some(held.text.clone())))
            .collect();
        Some(Write {
            item: Item::Review {
                comments: ids,
                bodies: held.into_iter().map(|held| held.id).collect(),
            },
            request: Some(request),
            sent,
            fallback: None,
        })
    }

    /// The general thread that stands in for a draft the host refuses to place: the finding's
    /// text, naming its lines.
    fn placed_fallback(&self, target: &Target, thread: &Thread, first: &Comment) -> Option<String> {
        let anchor = thread.anchor.as_ref()?;
        let lines = location(anchor);
        Some(body(target, thread, first, Some(&lines), self.attempt))
    }

    fn publish_draft(&self, drafts: &dyn DraftPoster, comment: &str, draft: &str) -> Write {
        Write {
            item: Item::PublishDraft {
                comment: comment.to_owned(),
                draft: draft.to_owned(),
            },
            request: Some(drafts.publish_draft(self.connection.subject(), draft)),
            sent: vec![None],
            fallback: None,
        }
    }

    /// A thread on a changed file that the diff cannot place on a line, as a resolvable thread
    /// on the whole file where the host has one. Its text names the lines.
    fn file_thread(&self, target: &Target, thread: &Thread, first: &Comment) -> Option<Write> {
        let anchor = thread.anchor.as_ref()?;
        // A file the PR/MR deletes has nothing at its head to comment on, and the host
        // rejects a file the PR/MR does not change.
        if anchor.side == Side::Old || !self.known_in_pr_diff(&anchor.path) {
            return None;
        }
        let lines = anchor.line.map(|_| location(anchor));
        let text = body(target, thread, first, lines.as_deref(), self.attempt);
        let request = self.service().file_thread(
            self.connection.subject(),
            self.review,
            &self.pr_old_path(&anchor.path),
            &anchor.path,
            &text,
        )?;
        let item = Item::Placed {
            comment: first.id.clone(),
        };
        let mut write = self.write(item, request, &text);
        // A host without file threads refuses the position; the text already names the lines.
        // An agent's text does not become a general comment where the host has none.
        if !self.in_review_body(first) {
            write.fallback = Some(text);
        }
        Some(write)
    }
}

/// The paragraphs split into the bodies of reviews, each within the host's size limit.
fn body_groups(paragraphs: Vec<Paragraph>) -> Vec<Vec<Paragraph>> {
    let mut groups: Vec<Vec<Paragraph>> = Vec::new();
    let mut used = 0;
    for paragraph in paragraphs {
        let cost = paragraph.text.chars().count() + 2;
        match groups.last_mut() {
            Some(group) if used + cost <= MAX_REVIEW_BODY - REVIEW_MARKER => {
                used += cost;
                group.push(paragraph);
            }
            _ => {
                used = cost;
                groups.push(vec![paragraph]);
            }
        }
    }
    groups
}
