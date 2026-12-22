//! What `agt ci` asks of a forge about a target, with one implementation per forge.

mod forgejo;
mod github;
mod gitlab;

use super::poll::{Found, Progress};
use super::table::Out;
use super::target::Resolved;
use crate::core::error::Result;
use crate::forge::checks::{Check, PullView};
use crate::forge::transport::TransportError;
use crate::store::model::Forge;

pub(super) trait Provider {
    /// One read of `target` and the state it adds up to. `head` is the pin, as given to
    /// [`super::poll::snapshot`].
    fn poll(
        &self,
        target: &Resolved,
        head: Option<String>,
        progress: Progress,
    ) -> std::result::Result<Found, TransportError>;

    /// The PR and its checks, for `agt ci failures`.
    fn pull_checks(&self, target: &Resolved) -> Result<(PullView, Vec<Check>)>;

    /// Prints what the forge tells about the jobs behind the `blocking` checks.
    fn failure_details(&self, _target: &Resolved, _blocking: &[&Check], _out: &Out) {}
}

pub(super) fn provider(forge: Forge) -> &'static dyn Provider {
    match forge {
        Forge::Github => &github::Github,
        Forge::Gitlab => &gitlab::Gitlab,
        Forge::Forgejo => &forgejo::Forgejo,
    }
}
