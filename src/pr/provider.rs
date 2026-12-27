//! What `agt pr` asks of a provider: the PR/MR host, with one implementation per forge. The
//! shared flow in `mod.rs` names no forge.
//! It reads no field that only one host sets.

use std::fmt;

use super::remote::Remote;
use super::upload::Uploader;
use super::{Changes, How, Pr, State, memo};
use crate::core::error::{Result, fail};
use crate::store::model::ReviewState;

/// How a PR/MR is addressed: by number on a forge, by branch name locally.
#[derive(Clone)]
pub enum At {
    Number(u64),
    Branch(String),
}

impl At {
    /// The number or the branch name alone, for keys.
    pub fn id(&self) -> String {
        match self {
            Self::Number(number) => number.to_string(),
            Self::Branch(branch) => branch.clone(),
        }
    }
}

impl fmt::Display for At {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(number) => write!(out, "#{number}"),
            Self::Branch(branch) => write!(out, "branch {branch}"),
        }
    }
}

/// What a merge or an auto-merge request came to.
pub enum Outcome {
    /// The request went through.
    /// A forge may only have queued it, so the PR/MR is read again to tell.
    Done,
    /// The provider waited on gates and gave up: these still fail.
    Pending(Vec<String>),
}

/// What a provider can do that the shared flow must know before it calls.
#[derive(Default)]
pub struct Capabilities {
    /// `auto-merge on` over an auto-merge that is on does nothing.
    /// A provider that waits on gates itself waits again instead.
    pub resumes_auto_merge: bool,
    /// Why `create`, `update` and `upload` are refused.
    /// It is for a provider with nothing to store a title, body or label in.
    pub no_text: Option<&'static str>,
}

/// The PRs/MRs `list` keeps.
pub struct Filter<'a> {
    pub branch: Option<&'a str>,
    pub state: State,
    /// Only those the signed-in user opened.
    pub mine: bool,
    /// Only those this login opened (case does not matter).
    pub author: Option<&'a str>,
    /// Only those that have every one of these labels.
    pub labels: &'a [String],
}

impl<'a> Filter<'a> {
    /// The PRs/MRs of `state`, on `branch` when given, by anyone and with any labels.
    pub fn on(branch: Option<&'a str>, state: State) -> Self {
        Self {
            branch,
            state,
            mine: false,
            author: None,
            labels: &[],
        }
    }
}

/// A PR/MR to open.
pub struct NewPr<'a> {
    pub head: &'a str,
    pub base: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    pub draft: bool,
}

pub trait Provider {
    /// The forge repository the provider works on. `None` for the local provider, which
    /// overrides the methods below that read it.
    fn remote(&self) -> Option<&Remote>;

    /// The address `text` (what the user typed) names.
    /// A forge refuses a PR/MR of another repository.
    fn at(&self, text: &str) -> Result<At> {
        match self.remote() {
            Some(remote) => remote.at(text),
            None => Ok(At::Branch(text.to_owned())),
        }
    }

    /// Whether the repository merges by squash: `yes`, `no` or `unknown`.
    fn repository_squash(&self) -> Result<&'static str> {
        Ok("unknown")
    }

    /// Names the PR/MR in the paused auto-merge records.
    fn key(&self, at: &At) -> String {
        self.remote()
            .map_or_else(|| at.id(), |remote| remote.key(at))
    }

    /// Where the PRs/MRs are, for messages.
    fn place(&self) -> String {
        self.remote().map_or_else(
            || "this repository".to_owned(),
            |remote| remote.origin.repo.clone(),
        )
    }

    /// Refuses `what` where writes are switched off.
    fn allow_write(&self, what: &str) -> Result<()> {
        self.remote()
            .map_or(Ok(()), |remote| remote.allow_write(what))
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn view(&self, at: &At) -> Result<Pr>;

    fn list(&self, filter: &Filter) -> Result<Vec<Pr>>;

    /// The open PR/MR of `branch`, else the newest of any state.
    fn of_branch(&self, branch: &str) -> Result<Option<Pr>> {
        let found = self.list(&Filter::on(Some(branch), State::All))?;
        Ok(open_first(found))
    }

    fn create(&self, _new: &NewPr) -> Result<At> {
        fail("this provider cannot create a PR")
    }

    fn update(&self, _current: &Pr, _changes: &Changes) -> Result<()> {
        fail("this provider cannot update a PR")
    }

    /// Closes `pr` without merging it, or opens it again.
    fn set_open(&self, _pr: &Pr, _open: bool) -> Result<()> {
        fail("this provider cannot close or reopen a PR")
    }

    /// Posts `body` as a comment on `pr`.
    fn comment(&self, _pr: &Pr, _body: &str) -> Result<()> {
        fail("this provider cannot comment on a PR")
    }

    /// Refuses before any file is read when the host cannot take uploads.
    fn upload_check(&self) -> Result<()> {
        Ok(())
    }

    /// Uploads one image per call.
    /// The one lookup the host needs happens here, not per image.
    fn uploader(&self) -> Result<Uploader<'_>> {
        fail("this provider cannot upload images")
    }

    /// Merges now, without auto-merge.
    fn merge(&self, pr: &Pr, sha: &str, how: Option<How>) -> Result<Outcome>;

    fn enable_auto(&self, pr: &Pr, sha: &str, how: Option<How>) -> Result<Outcome>;

    /// Turns auto-merge off.
    /// False when it was off already, which only Forgejo can tell.
    fn disable_auto(&self, pr: &Pr) -> Result<bool>;

    /// The auto-merge method of `pr`, which `off` records, or `None` when it is off.
    /// `recorded` is what an earlier call left for a host that cannot say.
    fn auto_method(&self, pr: &Pr, recorded: Option<&str>) -> Option<String>;

    /// The title and body that closing keywords are read from once `after` is merged.
    fn merged_text(&self, _before: &Pr, after: &Pr) -> String {
        format!("{}\n{}", after.title, after.body)
    }

    /// The command that turns auto-merge on for `pr` when `at` has no paused one.
    fn enable_auto_command(&self, _at: &At, _pr: &Pr) -> String {
        "agt pr merge --auto".to_owned()
    }

    /// The method a paused auto-merge of `at` was left with.
    fn recorded(&self, at: &At) -> Result<Option<String>> {
        memo::recorded(&self.key(at))
    }

    fn record(&self, at: &At, method: &str) -> Result<()> {
        memo::record(&self.key(at), method)
    }

    fn forget(&self, at: &At) -> Result<()> {
        memo::forget(&self.key(at))
    }
}

/// The open PR/MR of the repository itself (not a fork).
/// Else the newest of any state.
pub fn open_first(mut found: Vec<Pr>) -> Option<Pr> {
    found.retain(|pr| pr.same_repo);
    let at = found
        .iter()
        .position(|pr| pr.state == ReviewState::Open)
        .unwrap_or(0);
    if found.is_empty() {
        return None;
    }
    Some(found.swap_remove(at))
}
