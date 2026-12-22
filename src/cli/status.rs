//! `agt status` with the host's view of the branch: its PR/MR, the state of its checks, and
//! whether it is pushed and landable. The review domain cannot import the PR, CI and branch
//! domains, so this layer asks them through their own commands.

use serde_json::Value;

use crate::ci;
use crate::core::error::ErrorKind;
use crate::core::output::Output;
use crate::forge::auto::Offline;
use crate::git::Repo;

/// `output` with `pr`, `ci`, `pushed` and `landable` added when it reports one branch. A field
/// is null when it cannot be read: offline, without a tracker, or with no PR/MR for the branch.
/// A text report names no branch, so it gets the lines only when `current` says it is about the
/// current branch.
pub fn with_forge(output: Output, current: bool) -> Output {
    match output {
        Output::Json(Value::Object(mut report)) => {
            let Some(branch) = report
                .get("branch")
                .and_then(Value::as_str)
                .map(str::to_owned)
            else {
                return Output::Json(Value::Object(report));
            };
            report.extend(Forge::read(&branch).fields());
            Output::Json(Value::Object(report))
        }
        Output::Text(mut text) => {
            if let Some(branch) = current.then(current_branch).flatten() {
                text.push_str(&Forge::read(&branch).lines());
            }
            Output::Text(text)
        }
        Output::Report(inner, code) => Output::Report(Box::new(with_forge(*inner, current)), code),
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
    fn read(branch: &str) -> Self {
        // `landable` needs no host; the rest do.
        let online = !Offline::current().is_set();
        let checks = if online {
            "pushed,landable"
        } else {
            "landable"
        };
        // Each waits on the network and neither needs the other.
        let ((pr, missing_pr, ci), reports) = std::thread::scope(|scope| {
            let pull = scope.spawn(|| Self::read_pull(branch, online));
            let reports = run(&["branch", "check", branch, "--checks", checks]).ok();
            let pull = pull
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            (pull, reports)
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

    /// The PR of the branch, what the text report prints without one, and its CI state.
    fn read_pull(branch: &str, online: bool) -> (Option<Value>, &'static str, Option<Value>) {
        // "none" only when the host answered that there is no PR, or no host is configured.
        let (pr, missing_pr) = if online {
            match run(&["pr", "show", "--branch", branch]) {
                Ok(pr) => (Some(pr), "-"),
                Err(ErrorKind::NotFound) => (None, "none"),
                Err(_) => (None, "-"),
            }
        } else {
            (None, "-")
        };
        let ci = pr
            .as_ref()
            .and_then(|pr| pr["number"].as_u64())
            .and_then(|number| ci::state_of(number).ok());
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

/// The JSON a command of this program prints, or the kind of error it stops on.
fn run(args: &[&str]) -> std::result::Result<Value, ErrorKind> {
    let line = std::iter::once("agt").chain(args.iter().copied());
    let cli = super::try_parse(line).map_err(|_| ErrorKind::Usage)?;
    let mut output = super::dispatch(cli.command).map_err(|error| error.kind)?;
    while let Output::Report(inner, _) = output {
        output = *inner;
    }
    match output {
        Output::Json(value) => Ok(value),
        _ => Err(ErrorKind::Other),
    }
}
