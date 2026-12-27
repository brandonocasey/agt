use super::Repo;

use crate::core::error::{Error, Result};
use crate::core::random;

/// A git remote whose URL names a repository on a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteLocation {
    pub name: String,
    /// Lowercase.
    pub host: String,
    /// `owner/repo`, or a GitLab project path.
    pub repo: String,
}

/// What `remote` advertised for HEAD and one branch, and the commits one fetch brought in.
pub struct RemoteTips {
    /// The default branch HEAD points at, with its commit; `None` when HEAD advertises no symref.
    pub default: Option<(String, String)>,
    /// The commit of the asked branch; `None` when the remote lacks it.
    pub branch: Option<String>,
}

/// The default branch an `ls-remote --symref <remote> HEAD` listing advertises.
pub fn symref_default_branch(listing: &str) -> Option<&str> {
    listing
        .lines()
        .find_map(|line| line.strip_prefix("ref: refs/heads/")?.split('\t').next())
}

/// Splits a remote URL into its lowercase host and its `owner/repo` path (GitLab subgroups kept).
fn split_remote(url: &str) -> Option<(String, String)> {
    let (authority, path) = match url.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?,
        None => {
            let (authority, path) = url.split_once(':')?;
            if authority.contains('/') {
                return None;
            }
            (authority, path)
        }
    };
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = host.split(':').next().unwrap_or_default();
    if host.is_empty() {
        return None;
    }
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    if segments.len() < 2 {
        return None;
    }
    Some((host.to_ascii_lowercase(), segments.join("/")))
}

pub(super) fn remote_key(url: &str) -> Option<String> {
    split_remote(url).map(|(host, path)| format!("{host}/{path}"))
}

impl Repo {
    /// Whether `remote` has `reference` (a full ref name). The error is git's own text when it
    /// could not ask.
    pub fn remote_has(&self, remote: &str, reference: &str) -> Result<bool> {
        // `ls-remote --exit-code` exits 2 when the ref is absent and otherwise non-zero only on
        // failure, whatever the language of git's messages.
        match self.probe(&[
            "ls-remote",
            "--exit-code",
            "--end-of-options",
            remote,
            reference,
        ])? {
            (Some(0), _) => Ok(true),
            (Some(2), _) => Ok(false),
            (_, error) => Err(Error::new(error)),
        }
    }

    /// Fetches `reference` (a full ref name) from `remote` and returns the commit it points at.
    pub fn fetch_commit(&self, remote: &str, reference: &str) -> Result<String> {
        let mut commits = self.fetch_commits(remote, &[reference])?;
        Ok(commits.remove(0))
    }

    /// Fetches `references` (full ref names) from `remote` and returns their commits in order.
    /// It reads them from refs of its own, because another process can replace FETCH_HEAD.
    fn fetch_commits(&self, remote: &str, references: &[&str]) -> Result<Vec<String>> {
        let private = random::token("refs/agt/fetch/", 12);
        let held: Vec<String> = (0..references.len())
            .map(|index| format!("{private}/{index}"))
            .collect();
        let refspecs: Vec<String> = references
            .iter()
            .zip(&held)
            .map(|(reference, held)| format!("+{reference}:{held}"))
            .collect();
        let mut fetch = vec![
            "fetch",
            "--no-tags",
            "--quiet",
            "--no-write-fetch-head",
            "--refmap=",
            remote,
        ];
        fetch.extend(refspecs.iter().map(String::as_str));
        let mut read = vec!["rev-parse"];
        read.extend(held.iter().map(String::as_str));
        // A failed fetch is reported only after the refs are deleted.
        let commits = self.git(&fetch).and_then(|_| self.git(&read));
        let deletions: String = held.iter().map(|held| format!("delete {held}\n")).collect();
        if let Err(error) = self.checked(
            &["update-ref", "--stdin"],
            Some(deletions.into_bytes()),
            &[],
        ) {
            eprintln!("warning: could not delete the temporary refs under {private}: {error}");
        }
        Ok(commits?.lines().map(str::to_owned).collect())
    }

    /// Reads HEAD's symref and `refs/heads/<branch>` of `remote` with one `ls-remote`. One `fetch`
    /// gets both unless the remote-tracking branches hold their commits.
    pub fn remote_tips(&self, remote: &str, branch: &str) -> Result<RemoteTips> {
        let heads = format!("refs/heads/{branch}");
        let listing = self.git(&[
            "ls-remote",
            "--symref",
            "--end-of-options",
            remote,
            "HEAD",
            &heads,
        ])?;
        let default_branch = symref_default_branch(&listing).map(str::to_owned);
        let advertised = |name: &str| {
            listing
                .lines()
                .filter_map(|line| line.split_once('\t'))
                .find(|(commit, found)| *found == name && !commit.starts_with("ref: "))
                .map(|(commit, _)| commit.to_owned())
        };
        let branch_tip = advertised(&heads);
        let has_branch = branch_tip.is_some();
        let mut wanted: Vec<&str> = Vec::new();
        if has_branch {
            wanted.push(branch);
        }
        if let Some(default) = &default_branch
            && !wanted.contains(&default.as_str())
        {
            wanted.push(default);
        }
        if wanted.is_empty() {
            return Ok(RemoteTips {
                default: None,
                branch: None,
            });
        }
        let tips = RemoteTips {
            branch: branch_tip,
            default: default_branch
                .clone()
                .and_then(|name| Some((name, advertised("HEAD")?))),
        };
        let is_complete = tips.default.is_some() == default_branch.is_some();
        if is_complete && self.tracks(remote, branch, &tips)? {
            return Ok(tips);
        }
        let references: Vec<String> = wanted
            .iter()
            .map(|name| format!("refs/heads/{name}"))
            .collect();
        let references: Vec<&str> = references.iter().map(String::as_str).collect();
        let commits = self.fetch_commits(remote, &references)?;
        let commit_of = |name: &str| {
            let index = wanted.iter().position(|wanted| *wanted == name)?;
            commits.get(index).cloned()
        };
        let branch_commit = commit_of(branch).filter(|_| has_branch);
        let default = default_branch.clone().and_then(|name| {
            let commit = commit_of(&name)?;
            Some((name, commit))
        });
        Ok(RemoteTips {
            default,
            branch: branch_commit,
        })
    }

    /// Whether the remote-tracking branches of `remote` hold every commit of `tips`, whose
    /// branch is `branch`.
    fn tracks(&self, remote: &str, branch: &str, tips: &RemoteTips) -> Result<bool> {
        let tracked: Vec<(String, &str)> = tips
            .default
            .iter()
            .map(|(name, commit)| (name.as_str(), commit))
            .chain(tips.branch.iter().map(|commit| (branch, commit)))
            .map(|(name, commit)| (format!("refs/remotes/{remote}/{name}"), commit.as_str()))
            .collect();
        let refs: Vec<&str> = tracked.iter().map(|(name, _)| name.as_str()).collect();
        let held = self.commit_ids(&refs)?;
        Ok(tracked
            .iter()
            .all(|(name, commit)| held.get(name.as_str()).is_some_and(|id| id == commit)))
    }

    /// The names of the remotes: `origin` first, then `upstream`, then the rest by name.
    pub fn remote_names(&self) -> Result<Vec<String>> {
        let mut names: Vec<String> = self
            .git_opt(&["remote"])?
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        names.sort_by_key(|name| {
            let rank = match name.as_str() {
                "origin" => 0,
                "upstream" => 1,
                _ => 2,
            };
            (rank, name.clone())
        });
        Ok(names)
    }

    /// Whether the repository has a remote called `name`, whatever its URL.
    pub fn has_remote(&self, name: &str) -> Result<bool> {
        Ok(self
            .git_opt(&["remote"])?
            .is_some_and(|names| names.lines().any(|line| line == name)))
    }

    /// The URL of `origin` as git expands it, `None` without an origin.
    pub fn origin_url(&self) -> Result<Option<String>> {
        self.git_opt(&["remote", "get-url", "origin"])
    }

    /// The lowercase host and `owner/repo` path of `origin`; `None` without an origin or when no
    /// URL of it names a repository. The URL git expands (`insteadOf`) is tried first, then the
    /// one written in the config, so a rewritten URL that no longer parses still resolves.
    pub fn origin_location(&self) -> Result<Option<(String, String)>> {
        if let Some(location) = self.origin_url()?.and_then(|url| split_remote(&url)) {
            return Ok(Some(location));
        }
        let written = self.git_opt(&["config", "--get", "remote.origin.url"])?;
        Ok(written.and_then(|url| split_remote(&url)))
    }

    /// The host and `owner/repo` path of every remote whose URL names a repository, as
    /// [`Repo::origin_location`] reads `origin`: `origin` first, then `upstream`, then the rest
    /// by name.
    pub fn remote_locations(&self) -> Result<Vec<RemoteLocation>> {
        let mut found = Vec::new();
        for name in self.remote_names()? {
            let expanded = self.git_opt(&["remote", "get-url", &name])?;
            let location = match expanded.and_then(|url| split_remote(&url)) {
                Some(location) => Some(location),
                None => self
                    .git_opt(&["config", "--get", &format!("remote.{name}.url")])?
                    .and_then(|url| split_remote(&url)),
            };
            if let Some((host, repo)) = location {
                found.push(RemoteLocation { name, host, repo });
            }
        }
        Ok(found)
    }
}
