//! What one poll of a PR or MR read, to compare with the poll before.

use super::classify::State;
use super::poll::Checked;
use crate::forge::PullNode;

#[expect(dead_code, reason = "read by `agt ci watch`")]
pub struct Snapshot {
    /// The state `agt ci wait` reports for the checks.
    pub checks: State,
    pub pull: PullNode,
}

impl Snapshot {
    /// The snapshot of a poll that read the PR or MR itself.
    #[expect(dead_code, reason = "called by `agt ci watch`")]
    pub fn of(checked: Checked) -> Option<Self> {
        Some(Self {
            checks: checked.state,
            pull: checked.pull?,
        })
    }
}
