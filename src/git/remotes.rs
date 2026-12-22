use super::Repo;
use std::fs;

use crate::core::error::{Error, Result, ctx};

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

    /// Fetches `refspec` from `remote` and returns the commit it points at. An empty refmap
    /// keeps the fetch from moving remote-tracking branches; FETCH_HEAD is read at once so a
    /// later fetch cannot change it.
    pub fn fetch_commit(&self, remote: &str, refspec: &str) -> Result<String> {
        self.fetch_without_tracking(remote, &[refspec])?;
        self.git(&["rev-parse", "FETCH_HEAD"])
    }

    /// Fetches `refspecs` from `remote` into FETCH_HEAD only. It sets no tags. An empty refmap
    /// keeps remote-tracking branches where they are.
    fn fetch_without_tracking(&self, remote: &str, refspecs: &[&str]) -> Result<()> {
        let mut args = vec!["fetch", "--no-tags", "--quiet", "--refmap=", remote];
        args.extend(refspecs);
        self.git(&args).map(drop)
    }

    /// Reads HEAD's symref and `refs/heads/<branch>` of `remote` with one `ls-remote`. Unless
    /// the remote-tracking branches already hold both commits, it then fetches both refs with one
    /// `fetch`. Their commits are read from FETCH_HEAD at once, before another fetch replaces it.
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
        let has_branch = listing
            .lines()
            .any(|line| line.split_once('\t').is_some_and(|(_, name)| name == heads));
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
        let advertised = |name: &str| {
            listing
                .lines()
                .filter_map(|line| line.split_once('\t'))
                .find(|(commit, found)| *found == name && !commit.starts_with("ref: "))
                .map(|(commit, _)| commit.to_owned())
        };
        let tips = RemoteTips {
            branch: advertised(&heads),
            default: default_branch
                .clone()
                .and_then(|name| Some((name, advertised("HEAD")?))),
        };
        let is_complete = tips.default.is_some() == default_branch.is_some();
        if is_complete && self.tracks(remote, branch, &tips)? {
            return Ok(tips);
        }
        let refspecs: Vec<String> = wanted
            .iter()
            .map(|name| format!("refs/heads/{name}"))
            .collect();
        let refspecs: Vec<&str> = refspecs.iter().map(String::as_str).collect();
        self.fetch_without_tracking(remote, &refspecs)?;
        let fetched = fs::read_to_string(self.git_dir()?.join("FETCH_HEAD"))
            .map_err(ctx("read FETCH_HEAD"))?;
        let commit_of = |name: &str| {
            fetched.lines().find_map(|line| {
                let (commit, rest) = line.split_once('\t')?;
                let described = rest.split_once('\t')?.1.strip_prefix("branch '")?;
                (described.split_once("' of ")?.0 == name).then(|| commit.to_owned())
            })
        };
        let missing = |name: &str| {
            Error::new(format!(
                "fetch of {name} from {remote} left no FETCH_HEAD line for it"
            ))
        };
        let branch_commit = if has_branch {
            Some(commit_of(branch).ok_or_else(|| missing(branch))?)
        } else {
            None
        };
        let default = match default_branch {
            Some(name) => {
                let commit = commit_of(&name).ok_or_else(|| missing(&name))?;
                Some((name, commit))
            }
            None => None,
        };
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
        let mut found = Vec::new();
        for name in names {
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
