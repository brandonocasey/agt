//! `agt status` with the host's view of the branch: its PR/MR, the state of its checks, and
//! whether it is pushed and landable. The review domain cannot import the PR, CI and branch
//! domains, so this layer asks them through their own commands.

use serde_json::Value;

use crate::ci;
use crate::core::config::same_location;
use crate::core::error::{Error, ErrorKind, Result};
use crate::core::output::Output;
use crate::core::parallel::join;
use crate::forge::auto::Offline;
use crate::forge::{PrRef, parse_pr};
use crate::git::Repo;
use crate::review::cli::{Selection, StatusCli};
use crate::review::commands::stored_pull_url;

/// What the command line asks a report about.
#[derive(PartialEq, Eq)]
pub enum Subject {
    CurrentBranch,
    /// A PR/MR, by number or URL.
    Pull(String),
    /// A stored target, by key.
    Target,
    /// Another branch or worktree, a range, or every PR/MR.
    Other,
}

impl Subject {
    pub fn of(args: &StatusCli) -> Self {
        let report = &args.status.report;
        match &report.name {
            _ if args.selection.target.is_some() => Self::Target,
            Some(name) if parse_pr(name).is_ok() => Self::Pull(name.clone()),
            None if !report.all && args.selection.range.is_none() => Self::CurrentBranch,
            _ => Self::Other,
        }
    }

    /// Whether the command line asks for the PR/MR at `url` and no other.
    fn names(&self, url: &str) -> bool {
        match self {
            Self::Target => true,
            Self::Pull(name) => is_pull_at(name, url),
            Self::CurrentBranch | Self::Other => false,
        }
    }
}

/// Whether `name`, a number or URL, is the PR/MR at `url`.
fn is_pull_at(name: &str, url: &str) -> bool {
    let (Ok(named), Ok(pull)) = (parse_pr(name), parse_pr(url)) else {
        return false;
    };
    named.number == pull.number && (named.location.is_none() || share_repository(&named, &pull))
}

/// Whether the PR/MR `other` is newer than `pr`. Numbers of two repositories say nothing.
fn is_newer(other: &Value, pr: &Value) -> bool {
    let reference = |pr: &Value| pr["url"].as_str().and_then(|url| parse_pr(url).ok());
    reference(other)
        .zip(reference(pr))
        .is_some_and(|(other, pr)| share_repository(&other, &pr) && other.number > pr.number)
}

fn share_repository(a: &PrRef, b: &PrRef) -> bool {
    a.location
        .as_ref()
        .zip(b.location.as_ref())
        .is_some_and(|(a, b)| same_location((&a.0, &a.1), (&b.0, &b.1)))
}

/// `output` with `pr`, `ci`, `pushed` and `landable` added when it reports one branch. A field
/// is null when it cannot be read: offline, without a tracker, or with no PR/MR for the branch.
/// A text report names no branch, so it gets the lines only when it is about the current one.
pub fn with_forge(output: Output, subject: &Subject, selection: Selection) -> Output {
    match output {
        Output::Json(Value::Object(mut report)) => {
            let Some(branch) = report
                .get("branch")
                .and_then(Value::as_str)
                .map(str::to_owned)
            else {
                return Output::Json(Value::Object(report));
            };
            let stored = report
                .get("review")
                .and_then(|review| review["url"].as_str())
                .map(str::to_owned);
            report.extend(Forge::read(&branch, stored.as_deref(), subject).fields());
            Output::Json(Value::Object(report))
        }
        Output::Text(mut text) => {
            if *subject == Subject::CurrentBranch
                && let Some(branch) = current_branch()
            {
                let stored = stored_pull_url(selection).ok().flatten();
                text.push_str(&Forge::read(&branch, stored.as_deref(), subject).lines());
            }
            Output::Text(text)
        }
        Output::Report(inner, code) => {
            Output::Report(Box::new(with_forge(*inner, subject, selection)), code)
        }
        other => other,
    }
}

fn current_branch() -> Option<String> {
    Repo::try_discover()
        .ok()
        .flatten()?
        .current_branch()
        .ok()
        .flatten()
}

/// The PR/MR of a report about `branch`, whose target has the PR/MR `stored`.
fn find_pull(branch: &str, stored: Option<&str>, subject: &Subject) -> Result<Value> {
    let of_branch = || run(&["pr", "show", "--branch", branch]);
    let is_named = stored.is_some_and(|url| subject.names(url));
    // The store can lack the PR/MR that a number or URL names. The number can also be the name of
    // the branch or its worktree, so only a PR/MR of the branch counts.
    if !is_named
        && let Subject::Pull(name) = subject
        && let Ok(pr) = run(&["pr", "show", name])
        && pr["head_branch"] == branch
    {
        return Ok(pr);
    }
    // Several PRs/MRs can have a branch of this name, forks included, so the stored one wins.
    let Some(stored) = stored else {
        return of_branch();
    };
    let pr = run(&["pr", "show", stored])?;
    if is_named || is_open(&pr) {
        return Ok(pr);
    }
    // The branch may have a later PR/MR that the store does not know yet.
    let later = of_branch()
        .ok()
        .filter(|other| is_open(other) || is_newer(other, &pr));
    Ok(later.unwrap_or(pr))
}

/// What the host says about a branch.
struct Forge {
    /// What the text report prints when `pr` is null.
    missing_pr: &'static str,
    pr: Option<Value>,
    ci: Option<Value>,
    pushed: Option<Value>,
    landable: Option<Value>,
}

impl Forge {
    /// `stored` is the URL of the PR/MR that the reported target has in the store.
    fn read(branch: &str, stored: Option<&str>, subject: &Subject) -> Self {
        // `landable` needs no host; the rest do.
        let online = !Offline::current().is_set();
        let checks = if online {
            "pushed,landable"
        } else {
            "landable"
        };
        // Each waits on the network and neither needs the other.
        let ((pr, missing_pr, ci), reports) = std::thread::scope(|scope| {
            let pull = scope.spawn(|| {
                if online {
                    Self::read_pull(branch, stored, subject)
                } else {
                    (None, "-", None)
                }
            });
            let reports = run(&["branch", "check", branch, "--checks", checks]).ok();
            (join(pull), reports)
        });
        let report = |name: &str| reports.as_ref().map(|all| all["checks"][name].clone());
        Self {
            missing_pr,
            pr,
            ci,
            pushed: report("pushed").filter(|value| !value.is_null()),
            landable: report("landable").filter(|value| !value.is_null()),
        }
    }

    /// The PR of the report, what the text report prints without one, and its CI state.
    fn read_pull(
        branch: &str,
        stored: Option<&str>,
        subject: &Subject,
    ) -> (Option<Value>, &'static str, Option<Value>) {
        // Most reports are about the stored PR/MR, so its checks are read beside the lookup.
        let (found, stored_ci) = std::thread::scope(|scope| {
            let ci = stored.map(|url| scope.spawn(|| ci::state_of(url).ok()));
            (find_pull(branch, stored, subject), ci.and_then(join))
        });
        // "none" only when the host answered that there is no PR, or no host is configured.
        let missing_pr = match &found {
            Err(error) if error.kind == ErrorKind::NotFound => "none",
            _ => "-",
        };
        let pr = found.ok();
        let ci = pr
            .as_ref()
            .and_then(|pr| pr["url"].as_str())
            .and_then(|url| {
                if Some(url) == stored {
                    stored_ci
                } else {
                    ci::state_of(url).ok()
                }
            });
        (pr, missing_pr, ci)
    }

    fn fields(self) -> impl Iterator<Item = (String, Value)> {
        [
            ("pr", self.pr),
            ("ci", self.ci),
            ("pushed", self.pushed),
            ("landable", self.landable),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.unwrap_or(Value::Null)))
    }

    fn lines(self) -> String {
        let pr = self.pr.map_or_else(
            || self.missing_pr.to_owned(),
            |pr| format!("#{} {}", pr["number"], pr["state"].as_str().unwrap_or("-")),
        );
        let ci = self.ci.map_or_else(
            || "-".to_owned(),
            |ci| {
                format!(
                    "{} {}",
                    ci["status"].as_str().unwrap_or("-"),
                    ci["reason"].as_str().unwrap_or("")
                )
            },
        );
        let check = |value: Option<Value>, yes: &str, no: &str| match value {
            None => "-".to_owned(),
            Some(value) if value["status"] == 0 => yes.to_owned(),
            Some(value) if value["error"].is_string() => "error".to_owned(),
            Some(_) => no.to_owned(),
        };
        format!(
            "pr: {pr}\nci: {}\npushed: {}\nlandable: {}\n",
            ci.trim_end(),
            check(self.pushed, "yes", "no"),
            check(self.landable, "yes", "conflicts"),
        )
    }
}

fn is_open(pr: &Value) -> bool {
    pr["state"] == "open"
}

/// The JSON a command of this program prints.
pub(super) fn run(args: &[&str]) -> Result<Value> {
    let line = std::iter::once("agt").chain(args.iter().copied());
    let cli = super::try_parse(line).map_err(|error| Error::usage(error.to_string()))?;
    let mut output = super::dispatch(cli.command)?;
    while let Output::Report(inner, _) = output {
        output = *inner;
    }
    match output {
        Output::Json(value) => Ok(value),
        _ => Err(Error::new("the command printed no JSON")),
    }
}
