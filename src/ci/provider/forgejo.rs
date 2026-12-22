use super::Provider;
use crate::ci::classify::{Head, classify, select_named};
use crate::ci::poll::{Found, Missing, Progress, hold_missing, pin};
use crate::ci::target::Resolved;
use crate::forge::forgejo;
use crate::forge::transport::TransportError;

pub(super) struct Forgejo;

impl Provider for Forgejo {
    /// The PR's statuses are all the evidence: Forgejo marks none of them required. With `--job`
    /// only the statuses of those names count, and a name no status has is held as on GitHub.
    fn poll(
        &self,
        target: &Resolved,
        head: Option<String>,
        progress: Progress,
    ) -> Result<Found, TransportError> {
        let Progress {
            awaiting,
            waited_secs,
            idle_since,
        } = progress;
        let clock = (waited_secs, idle_since);
        let forgejo = forgejo::connect(&target.host);
        let (pull, head) = match target
            .target
            .sha
            .as_deref()
            .filter(|_| target.target.commit)
        {
            Some(sha) => (
                forgejo.commit_checks(&target.repo, sha)?,
                Some(sha.to_owned()),
            ),
            None => {
                let pull = forgejo.pull_checks(&target.repo, target.target.number)?;
                let head = pin(head, pull.view.head_ref_oid.as_deref());
                (pull, head)
            }
        };
        let expected = head.as_deref().unwrap_or("");
        let head_state = Head {
            expected,
            awaiting,
            waited_secs: clock.0,
        };
        let rollup = pull.checks.len();
        if target.jobs.is_empty() {
            let state = classify(&head_state, &pull.view, rollup, &pull.checks);
            return Ok(Found {
                state,
                head,
                idle_since: None,
                pull: pull.node,
            });
        }
        let (selected, names) = select_named(&pull.checks, &target.jobs);
        let state = classify(&head_state, &pull.view, rollup, &selected);
        let missing = Missing {
            names,
            reason: "job_not_found",
        };
        let idle = !pull.checks.iter().any(|check| check.bucket == "pending");
        let (state, idle_since) = hold_missing(state, missing, idle, clock);
        Ok(Found {
            state,
            head,
            idle_since,
            pull: pull.node,
        })
    }
}
