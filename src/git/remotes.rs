use super::Repo;
use crate::core::error::{Error, Result};

/// A git remote whose URL names a repository on a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteLocation {
    pub name: String,
    /// Lowercase.
    pub host: String,
    /// `owner/repo`, or a GitLab project path.
    pub repo: String,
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
            (_, error) => Err(Error(error)),
        }
    }

    /// Fetches `refspec` from `remote` and returns the commit it points at. An empty refmap
    /// keeps the fetch from moving remote-tracking branches; FETCH_HEAD is read at once so a
    /// later fetch cannot change it.
    pub fn fetch_commit(&self, remote: &str, refspec: &str) -> Result<String> {
        self.git(&[
            "fetch",
            "--no-tags",
            "--quiet",
            "--refmap=",
            remote,
            refspec,
        ])?;
        self.git(&["rev-parse", "FETCH_HEAD"])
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
