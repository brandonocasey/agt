//! The repository of the selected tracker, with the service that talks to its forge.
//! The GitHub, GitLab and Forgejo providers share it.

use serde_json::json;

use super::provider::At;
use crate::core::config::{Config, Kind, same_location};
use crate::core::error::{Result, fail, usage};
use crate::forge::auto::pr_write_allowed;
use crate::forge::landed::Source;
use crate::forge::select::{Selected, require_tracker};
use crate::forge::service::{Method, Request, ReviewService, kind};
use crate::forge::transport::Transport;
use crate::forge::{PrRef, parse_pr};
use crate::git::Repo;

pub struct Remote {
    pub origin: Source,
    pub service: Box<dyn ReviewService>,
    selected: Selected,
}

impl Remote {
    pub fn connect(
        repo: &Repo,
        config: &Config,
        remote: Option<&str>,
        pr: Option<&PrRef>,
    ) -> Result<Self> {
        let selected = require_tracker(repo, config, Kind::PullRequests, remote, pr)?;
        let origin = Source::of(&selected)?;
        let service = (kind(origin.forge).connect)(&origin.host);
        Ok(Self {
            origin,
            service,
            selected,
        })
    }

    /// The transport and the `owner/name` every forge call takes.
    pub fn api(&self) -> (&dyn Transport, &str) {
        (self.service.transport(), self.origin.repo.as_str())
    }

    pub fn at(&self, text: &str) -> Result<At> {
        let PrRef {
            number, location, ..
        } = parse_pr(text)?;
        if let Some((host, repo)) = location
            && !same_location((&host, &repo), (&self.origin.host, &self.origin.repo))
        {
            return fail(format!(
                "{text} is not in this repository ({}/{})",
                self.origin.host, self.origin.repo
            ));
        }
        Ok(At::Number(number))
    }

    /// Refuses `what` when the tracker's `push` is `off`.
    pub fn allow_write(&self, what: &str) -> Result<()> {
        pr_write_allowed(what, &self.selected.name(), self.selected.push)
    }

    pub fn key(&self, at: &At) -> String {
        format!("{}/{}#{}", self.origin.host, self.origin.repo, at.id())
    }
}

/// The number a forge call names.
pub fn number(at: &At) -> Result<u64> {
    match at {
        At::Number(number) => Ok(*number),
        At::Branch(branch) => usage(format!(
            "{branch} is a branch; a forge addresses a PR/MR by number"
        )),
    }
}

/// Closes PR `number` or opens it again through the pulls route GitHub and Forgejo share.
pub fn set_open(t: &dyn Transport, repo: &str, number: u64, open: bool) -> Result<()> {
    let state = if open { "open" } else { "closed" };
    t.send(&Request::rest(
        Method::Patch,
        format!("repos/{repo}/pulls/{number}"),
        Some(json!({ "state": state })),
    ))?;
    Ok(())
}

/// Comments on PR `number` through the issues route GitHub and Forgejo share.
pub fn comment(t: &dyn Transport, repo: &str, number: u64, body: &str) -> Result<()> {
    t.send(&Request::rest(
        Method::Post,
        format!("repos/{repo}/issues/{number}/comments"),
        Some(json!({ "body": body })),
    ))?;
    Ok(())
}

/// Retargets PR `number` to `base` through the pulls route GitHub and Forgejo share.
pub fn change_base(t: &dyn Transport, repo: &str, number: u64, base: &str) -> Result<()> {
    t.send(&Request::rest(
        Method::Patch,
        format!("repos/{repo}/pulls/{number}"),
        Some(json!({ "base": base })),
    ))?;
    Ok(())
}
