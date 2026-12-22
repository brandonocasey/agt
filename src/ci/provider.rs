//! What `agt ci` asks of a forge about a target, with one implementation per forge.

mod forgejo;
mod github;
mod gitlab;

use super::poll::{Found, Progress};
use super::target::Resolved;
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
    ) -> Result<Found, TransportError>;
}

pub(super) fn provider(forge: Forge) -> &'static dyn Provider {
    match forge {
        Forge::Github => &github::Github,
        Forge::Gitlab => &gitlab::Gitlab,
        Forge::Forgejo => &forgejo::Forgejo,
    }
}
