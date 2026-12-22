//! Read-only evidence that a branch landed: the PRs/MRs of a repository whose source branch is
//! that branch, in every state.

mod forgejo;
mod github;
mod gitlab;

use crate::core::config::{Config, Kind};
use crate::core::error::{Error, Result};
use crate::forge::select::{self, Selected};
use crate::forge::transport::Transport;
use crate::forge::{self, PullNode, hosts, service};
use crate::git::Repo;
use crate::store::model::{Forge, ReviewState};

/// A forge repository that serves pull requests, and the git remote that fetches from it.
pub struct Source {
    pub forge: Forge,
    pub host: String,
    pub repo: String,
    /// `None` for a tracker no git remote points at.
    pub remote: Option<String>,
}

pub struct Pull {
    pub number: u64,
    pub url: String,
    pub title: String,
    /// When it was closed, as the forge wrote it.
    pub closed_at: Option<String>,
    /// `None` for a state this build does not know, or a merged one without a timestamp.
    pub state: Option<ReviewState>,
    pub base: String,
    pub head_branch: String,
    pub head_sha: String,
    /// The head branch lives in the repository itself, not in a fork.
    pub same_repo: bool,
    pub created_at: Option<String>,
    pub author: Option<String>,
    pub draft: bool,
}

/// The PR/MR reads of one forge.
trait Lookup {
    /// Like [`Source::pulls`]; without a `branch`, like [`Source::open_pulls`].
    fn list(
        &self,
        transport: &dyn Transport,
        repo: &str,
        branch: Option<&str>,
    ) -> Result<Vec<Pull>>;

    /// Like [`Source::pull`].
    fn one(&self, transport: &dyn Transport, repo: &str, number: u64) -> Result<Option<Pull>>;

    /// Like [`Source::counts`].
    fn counts(&self, _pull: &Pull) -> bool {
        true
    }
}

fn lookup(forge: Forge) -> &'static dyn Lookup {
    match forge {
        Forge::Github => &github::Github,
        Forge::Gitlab => &gitlab::Gitlab,
        Forge::Forgejo => &forgejo::Forgejo,
    }
}

impl Source {
    /// The repository a selected tracker names, on the forge of its tracker or, for a repository
    /// no tracker names, the forge agt identifies from its host.
    pub fn of(selected: &Selected) -> Result<Self> {
        let forge = match &selected.tracker {
            Some(tracker) => tracker.forge,
            None => service::detect(&selected.host, hosts::named(&selected.host)?, None)
                .ok_or_else(|| {
                    Error::new(format!(
                        "origin is not a GitHub or GitLab host that gh or glab is logged in to, or a Forgejo host that tea is logged in to ({} is an unknown forge, or gh/glab/tea is not authenticated for it)",
                        selected.host
                    ))
                })?,
        };
        Ok(Self {
            forge,
            host: selected.host.clone(),
            repo: selected.repo.clone(),
            remote: selected.tracker.as_ref().and_then(|t| t.remote.clone()),
        })
    }

    /// The pull request tracker a command picks without `--remote` or a PR/MR URL: `origin` by
    /// default, as `agt pr` does. `None` when no tracker serves pull requests, or agt cannot
    /// identify the host's service.
    pub fn chosen(repo: &Repo) -> Result<Option<Self>> {
        let config = Config::load_for_repo(repo)?;
        let Some(selected) = select::select_tracker(repo, &config, Kind::PullRequests, None, None)?
        else {
            return Ok(None);
        };
        Ok(Self::of(&selected).ok())
    }

    /// Every tracker that serves pull requests, one source each.
    ///
    /// Besides them, `origin` when only a CLI login identifies its host (GitHub Enterprise, a
    /// self-hosted GitLab), as for every other command acting on pull requests.
    pub fn trackers(repo: &Repo, config: &Config) -> Result<Vec<Self>> {
        let mut sources: Vec<Self> = config
            .trackers_for(repo, Kind::PullRequests)?
            .into_iter()
            .map(|tracker| Self {
                forge: tracker.forge,
                host: tracker.host,
                repo: tracker.repo,
                remote: tracker.remote,
            })
            .collect();
        if let Some(origin) = select::origin_fallback(repo, config, Kind::PullRequests)?
            && !sources.iter().any(|source| {
                source.host.eq_ignore_ascii_case(&origin.host)
                    && source.repo.eq_ignore_ascii_case(&origin.repo)
            })
            && let Ok(source) = Self::of(&origin)
        {
            sources.push(Self {
                remote: Some("origin".into()),
                ..source
            });
        }
        Ok(sources)
    }

    /// The PRs/MRs of the repository whose source branch is `branch`, all pages: every state on
    /// GitHub and GitLab; on Forgejo the open ones, and every state only when none of them is the
    /// repository's own.
    pub fn pulls(&self, branch: &str) -> Result<Vec<Pull>> {
        self.list(Some(branch))
    }

    /// Whether `pull` counts as the branch's open or closed PR; Forgejo ignores fork PRs there,
    /// GitHub and GitLab count them.
    pub fn counts(&self, pull: &Pull) -> bool {
        lookup(self.forge).counts(pull)
    }

    /// Every open PR/MR of the repository, all pages.
    pub fn open_pulls(&self) -> Result<Vec<Pull>> {
        self.list(None)
    }

    /// `branch` limits the list to one source branch in every state; `None` lists the open ones.
    fn list(&self, branch: Option<&str>) -> Result<Vec<Pull>> {
        let service = (forge::service::kind(self.forge).connect)(&self.host);
        lookup(self.forge).list(service.transport(), &self.repo, branch)
    }

    /// PR/MR `number` in any state; `None` when the repository has no such number.
    pub fn pull(&self, number: u64) -> Result<Option<Pull>> {
        let service = (forge::service::kind(self.forge).connect)(&self.host);
        lookup(self.forge).one(service.transport(), &self.repo, number)
    }

    /// The ref on its git remote that holds the head of PR/MR `number`.
    pub fn head_ref(&self, number: u64) -> String {
        format!(
            "{}{number}/head",
            forge::service::kind(self.forge).head_ref_prefix
        )
    }
}

/// A merged state needs a merge timestamp, and a head branch counts as in the repository only
/// when the node says so.
fn pull(node: PullNode, no_number: &str) -> Result<Pull> {
    Ok(Pull {
        number: node.number.ok_or_else(|| Error::new(no_number))?,
        url: node.url,
        title: node.title,
        closed_at: node.closed_at,
        state: node
            .state
            .filter(|state| node.merged || *state != ReviewState::Merged),
        base: node.base,
        head_branch: node.head_branch,
        head_sha: node.head_sha,
        same_repo: node.same_repo == Some(true),
        created_at: node.created_at,
        author: node.author,
        draft: node.draft,
    })
}
