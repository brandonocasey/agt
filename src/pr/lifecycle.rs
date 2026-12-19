//! `agt pr close`, `reopen`, `comment` and `ready`: what happens to a PR/MR besides its text.

use serde_json::json;

use super::provider::Provider;
use super::{no_text, previewed, writable};
use crate::core::error::{Result, fail, usage};
use crate::core::output::Output;
use crate::core::text::argument_or_stdin;
use crate::forge::transport::preview;
use crate::store::model::ReviewState;

/// Whether `close` or `reopen` runs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Close,
    Reopen,
}

impl Step {
    fn name(self) -> &'static str {
        match self {
            Self::Close => "close",
            Self::Reopen => "reopen",
        }
    }

    /// The state the step leaves a PR/MR in.
    fn target(self) -> ReviewState {
        match self {
            Self::Close => ReviewState::Closed,
            Self::Reopen => ReviewState::Open,
        }
    }
}

/// Closes or reopens the PR/MR `given` names and prints it. One already in that state is left as
/// it is, and a merged one is refused.
pub(super) fn set_state(provider: &dyn Provider, given: &str, step: Step) -> Result<Output> {
    let command = format!("agt pr {}", step.name());
    writable(provider, &command)?;
    no_text(provider, step.name())?;
    let at = provider.at(given)?;
    let current = provider.view(&at)?;
    if current.state == ReviewState::Merged {
        return fail(format!("{at} is merged; it cannot be {}d", step.name()));
    }
    if current.state != step.target() {
        let written = provider.set_open(&current, step == Step::Reopen);
        if preview::active() {
            return previewed(written);
        }
        written?;
    } else if preview::active() {
        return previewed(Ok(()));
    }
    Ok(Output::Json(provider.view(&at)?.json()))
}

/// Posts `text` (`-` reads stdin) as a comment on the PR/MR `given` names.
pub(super) fn comment(provider: &dyn Provider, given: &str, text: &str) -> Result<Output> {
    writable(provider, "agt pr comment")?;
    no_text(provider, "comment")?;
    let body = argument_or_stdin(text, "body")?;
    if body.trim().is_empty() {
        return usage("the comment is empty");
    }
    let at = provider.at(given)?;
    let current = provider.view(&at)?;
    let written = provider.comment(&current, &body);
    if preview::active() {
        return previewed(written);
    }
    written?;
    Ok(Output::Json(json!({
        "number": current.number,
        "url": current.url,
        "commented": true,
    })))
}

/// Marks the draft PR/MR `given` names as ready for review and prints it. One that is not a
/// draft is left as it is.
pub(super) fn ready(provider: &dyn Provider, given: &str) -> Result<Output> {
    writable(provider, "agt pr ready")?;
    no_text(provider, "ready")?;
    let at = provider.at(given)?;
    let current = provider.view(&at)?;
    if current.state != ReviewState::Open {
        return fail(format!(
            "{at} is {}; only an open PR/MR can be ready",
            current.state.as_str()
        ));
    }
    if current.draft {
        let changes = super::Changes {
            draft: Some(false),
            ..super::Changes::default()
        };
        let written = provider.update(&current, &changes);
        if preview::active() {
            return previewed(written);
        }
        written?;
    } else if preview::active() {
        return previewed(Ok(()));
    }
    Ok(Output::Json(provider.view(&at)?.json()))
}
