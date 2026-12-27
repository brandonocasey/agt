//! `agt review setup`: what a review needs to start, in one result. This layer asks the PR, CI and
//! issue domains, which the review domain cannot import.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::thread;

use serde_json::{Value, json};

use super::DomainGates;
use super::status::run as agt;
use crate::ci;
use crate::core::config::same_location;
use crate::core::error::{Error, ErrorKind, Result, ctx, fail, usage};
use crate::core::output::Output;
use crate::core::parallel::join;
use crate::core::text::prefix;
use crate::forge::auto::Offline;
use crate::forge::{parse_pr, service};
use crate::git::diff::{Change, PlainDiff};
use crate::git::{Repo, Worktree, base};
use crate::issue;
use crate::pr;
use crate::review::cli::{Selection, SetupArgs};
use crate::review::commands::{
    SetupScope, import_pull, rule_paths, setup_status, stored_default_branch,
};
use crate::store::model::Forge;

/// How many of your own open PRs/MRs are searched for a head.
const OWN_PULL_LIMIT: &str = "100";
const SHORT_HEAD: usize = 12;
/// What the target argument names.
enum Request {
    WorkTree,
    Pull(String),
    Branch {
        name: String,
        head: String,
    },
    /// A commit or a range. `range` is what `--range` takes; the base is `None` for a root commit.
    Range {
        range: String,
        base: Option<String>,
        head: String,
    },
}

/// The change under review and where the store keeps it.
struct Pinned {
    kind: &'static str,
    url: Option<String>,
    branch: Option<String>,
    base: Option<String>,
    /// `None` for the work tree.
    head: Option<String>,
    /// The stored target, as the later `agt review` commands select it.
    store: Selection,
}

/// The facts that could not be read, each with why.
#[derive(Default)]
struct Unknown(Vec<Value>);

impl Unknown {
    fn add(&mut self, fact: &str, reason: impl ToString) {
        self.0
            .push(json!({"fact": fact, "reason": reason.to_string()}));
    }

    fn read<T>(&mut self, fact: &str, found: Result<T>) -> Option<T> {
        found.map_err(|error| self.add(fact, error)).ok()
    }
}

/// The facts about the change, as far as they could be read.
#[derive(Default)]
struct Found {
    pr: Value,
    ci: Value,
    issues: Vec<Value>,
    writing_prs: Vec<Value>,
    reviews: Value,
    review_from: Value,
    worktree: Option<Value>,
    unknown: Unknown,
}

impl Found {
    /// Reads the review state of `pinned` and returns the default branch stored with its target.
    fn read_reviews(&mut self, pinned: &Pinned) -> Option<String> {
        let status = setup_status(wanted(pinned));
        let (status, record) = self.unknown.read("reviews", status)?;
        if record.is_none() {
            self.unknown
                .add("reviews", "no review records for this target yet");
        }
        self.reviews = reviews_of(&status, pinned.head.is_none());
        self.review_from = status["review_from"].clone();
        record?.default_branch
    }
}

pub fn run(selection: &Selection, args: &SetupArgs) -> Result<Output> {
    if selection.target.is_some() || selection.range.is_some() || selection.default_branch.is_some()
    {
        return usage(
            "review setup takes its target as an argument; it has no --target, --range or --default-branch",
        );
    }
    let repo = Repo::discover()?;
    let mut found = Found::default();
    let mut pinned = pin(&repo, request(&repo, args.subject.as_deref())?, &mut found)?;
    let packet = match &args.packet_dir {
        Some(directory) => Some(packet_path(&repo, directory, pinned.head.as_deref())?),
        None => None,
    };
    let mut change = Difference::read(&pinned, packet)?;
    // `git status` also lists untracked files in a submodule, which change nothing here.
    if pinned.head.is_none() && change.files.is_empty() {
        pinned = pin(&repo, current_branch(&repo)?, &mut found)?;
        change = Difference::read(&pinned, change.packet)?;
    }
    let stored_default = found.read_reviews(&pinned);
    name_base(&repo, &mut pinned, stored_default.as_deref())?;
    found.worktree = found
        .unknown
        .read("worktree", worktree_of(&repo, &pinned))
        .flatten();
    Ok(report(args, &pinned, change, found))
}

fn request(repo: &Repo, given: Option<&str>) -> Result<Request> {
    let Some(given) = given else {
        let is_clean = Repo::discover()?.read_only()?.status(true, &[])?.is_empty();
        return if is_clean {
            current_branch(repo)
        } else {
            Ok(Request::WorkTree)
        };
    };
    if parse_pr(given).is_ok() {
        return Ok(Request::Pull(given.to_owned()));
    }
    if given.contains("...") {
        return usage("symmetric ranges (a...b) are not supported; use <a>..<b>");
    }
    if let Some((from, to)) = given.split_once("..") {
        let [from, to] = [from, to].map(|side| if side.is_empty() { "HEAD" } else { side });
        let (base, head) = (repo.commit(from)?, repo.commit(to)?);
        return Ok(Request::Range {
            range: format!("{base}..{head}"),
            base: Some(base),
            head,
        });
    }
    named(repo, given)
}

fn current_branch(repo: &Repo) -> Result<Request> {
    let Some(name) = repo.current_branch()? else {
        return usage("HEAD is detached; name a PR/MR, branch, commit or range");
    };
    let head = repo.head()?;
    Ok(Request::Branch { name, head })
}

/// The branch or commit `given` names. A branch of a remote is fetched, so it is never stale.
fn named(repo: &Repo, given: &str) -> Result<Request> {
    let remotes = repo.remote_names()?;
    let (asked, name) = remotes
        .iter()
        .find_map(|remote| {
            let name = given.strip_prefix(remote)?.strip_prefix('/')?;
            Some((std::slice::from_ref(remote), name))
        })
        .unwrap_or((&remotes, given));
    // A revision such as `feat~1` is a commit: no branch name holds these. Nor is HEAD a branch,
    // although a clone has `refs/remotes/origin/HEAD`.
    let is_revision = given.contains(['~', '^', ':']) || given.contains("@{") || name == "HEAD";
    if !is_revision && let Some(head) = repo.branch_tip(given)? {
        return Ok(Request::Branch {
            name: given.to_owned(),
            head,
        });
    }
    let commit = repo.commit(given).ok();
    let is_tracked = || {
        asked.iter().any(|remote| {
            let tracking = format!("refs/remotes/{remote}/{name}");
            matches!(repo.ref_commit(&tracking), Ok(Some(_)))
        })
    };
    if let Some(head) = &commit
        && (is_revision || !is_tracked())
    {
        return Ok(Request::Range {
            range: head.clone(),
            base: repo.parent(head)?,
            head: head.clone(),
        });
    }
    let reference = format!("refs/heads/{name}");
    for remote in asked {
        Offline::current().forbid(&format!("fetching branch {name}"))?;
        if repo.remote_has(remote, &reference)? {
            return Ok(Request::Branch {
                name: name.to_owned(),
                head: repo.fetch_commit(remote, &reference)?,
            });
        }
    }
    Err(Error::of(
        ErrorKind::NotFound,
        format!("`{given}` names no PR/MR, branch, commit or range here or on a remote"),
    ))
}

fn pin(repo: &Repo, request: Request, found: &mut Found) -> Result<Pinned> {
    match request {
        Request::Pull(pull) => pin_pull(repo, &pull, found),
        Request::Branch { name, head } => pin_branch(repo, name, head, found),
        Request::WorkTree => Ok(Pinned {
            kind: "worktree",
            url: None,
            branch: repo.current_branch()?,
            base: repo.commit("HEAD").ok(),
            head: None,
            // On a detached HEAD the store has no target for uncommitted work: `--range HEAD`
            // would mark the commit as reviewed.
            store: Selection::default(),
        }),
        Request::Range { range, base, head } => {
            found.writing_prs = writing_pulls(repo, &head, &mut found.unknown);
            Ok(Pinned {
                kind: "range",
                url: None,
                branch: None,
                base,
                head: Some(head),
                store: by_range(range),
            })
        }
    }
}

/// A branch at `head`, or your open PR/MR with that head.
fn pin_branch(repo: &Repo, name: String, head: String, found: &mut Found) -> Result<Pinned> {
    let (own, base) = thread::scope(|scope| {
        let own = scope.spawn(|| own_pulls(repo));
        let base = newest_base(repo, &head);
        (join(own), base)
    });
    let own = found.unknown.read("pr", own).unwrap_or_default();
    let with_head = || own.iter().filter(|pull| pull["head_sha"] == head.as_str());
    let pull = with_head()
        .find(|pull| pull["head_branch"] == name.as_str())
        .or_else(|| with_head().next())
        .and_then(|pull| pull["url"].as_str());
    if let Some(url) = pull {
        return pin_pull(repo, url, found);
    }
    let (base, stale) = base?;
    if let Some(reason) = stale {
        found.unknown.add("range", reason);
    }
    let detached_here = repo.current_branch()?.is_none() && repo.head()? == head;
    let (base, store) = if detached_here || is_default_branch(repo, &name)? {
        let range = format!("{base}..{head}");
        (base, by_range(range))
    } else {
        let stored = stored_base(repo, &name, &head, &base);
        let stored = found.unknown.read("range", stored).flatten();
        (stored.unwrap_or(base), Selection::default())
    };
    Ok(Pinned {
        kind: "branch",
        url: None,
        branch: Some(name),
        base: Some(base),
        head: Some(head),
        store,
    })
}

/// The merge base of `head` with the default branch that the target of `name` stores.
/// `None` when `base` is closer to `head`.
fn stored_base(repo: &Repo, name: &str, head: &str, base: &str) -> Result<Option<String>> {
    let Some(stored) = stored_default_branch(name, head, base)? else {
        return Ok(None);
    };
    let default = repo
        .default_branch(Some(&stored))
        .map_err(|error| Error::new(format!("the stored base is not used: {error}")))?;
    match repo.merge_base(head, &default)? {
        Some(own) if repo.is_ancestor(base, &own)? => Ok(Some(own)),
        _ => Ok(None),
    }
}

/// The merge base of `head` with the newest default branch. The second value says why it may be
/// stale.
fn newest_base(repo: &Repo, head: &str) -> Result<(String, Option<String>)> {
    let newest = base::candidates(repo, "a range <base>..<branch>", None).and_then(|candidates| {
        let (chosen, _) = base::choose(repo, &candidates)?;
        Ok(candidates[chosen].commit.clone())
    });
    let (commit, stale) = match newest {
        Ok(commit) => {
            let offline = Offline::current().is_set() && !repo.remote_names()?.is_empty();
            let stale =
                offline.then(|| "offline: the base is from the local default branch".to_owned());
            (commit, stale)
        }
        Err(error) => {
            let Some(local) = repo.find_default_branch(None)? else {
                return Err(error);
            };
            let reason = format!("the base is from the local {local}: {error}");
            (repo.commit(&local)?, Some(reason))
        }
    };
    let Some(base) = repo.merge_base(head, &commit)? else {
        return fail(format!("{head} has no merge base with the default branch"));
    };
    Ok((base, stale))
}

fn is_default_branch(repo: &Repo, name: &str) -> Result<bool> {
    Ok(repo.find_default_branch(None)?.is_some_and(|default| {
        [
            format!("refs/heads/{name}"),
            format!("refs/remotes/origin/{name}"),
        ]
        .contains(&default)
    }))
}

/// Adds `--default-branch` to the store flags when later commands would use another base. Those
/// measure from the `stored` default branch, else from the one of the repository.
fn name_base(repo: &Repo, pinned: &mut Pinned, stored: Option<&str>) -> Result<()> {
    let (Some(base), Some(head), None) = (&pinned.base, &pinned.head, &pinned.store.range) else {
        return Ok(());
    };
    // When the stored branch is gone, later commands fail without the flag.
    let measured = match repo.find_default_branch(stored).ok().flatten() {
        Some(default) => repo.merge_base(head, &default)?,
        None => None,
    };
    if measured.as_ref() != Some(base) {
        pinned.store.default_branch = Some(base.clone());
    }
    Ok(())
}

fn by_range(range: String) -> Selection {
    Selection {
        range: Some(range),
        ..Selection::default()
    }
}

/// `selection` as the flags that give it to a later command.
fn flags(selection: &Selection) -> Vec<&str> {
    [
        ("--target", &selection.target),
        ("--range", &selection.range),
        ("--default-branch", &selection.default_branch),
    ]
    .into_iter()
    .filter_map(|(flag, value)| Some([flag, value.as_deref()?]))
    .flatten()
    .collect()
}

/// Pins a PR/MR by its own ends and imports it into the review store. Every fact is read by its
/// number or URL, never by its branch.
fn pin_pull(repo: &Repo, given: &str, found: &mut Found) -> Result<Pinned> {
    let (facts, repository_squash) = thread::scope(|scope| {
        let squash = scope.spawn(|| pr::repository_squash(given, &DomainGates));
        (pr::facts(given, &DomainGates), join(squash))
    });
    let mut facts = facts?;
    let url = text(&facts, "url")?;
    let head = text(&facts, "head_sha")?;
    if facts["squash"] == "unknown" {
        let squash = found.unknown.read("squash", repository_squash);
        facts["squash"] = json!(squash.unwrap_or("unknown"));
    }
    let reference = parse_pr(&url)?;
    let number = reference.number;
    let forge = reference.forge.unwrap_or(Forge::Github);
    let remote = remote_of(repo, reference.location.as_ref())?;
    let kind = service::kind(forge);
    let head_reference = format!("{}{number}/head", kind.head_ref_prefix);

    let (imported, ci, issues) = thread::scope(|scope| {
        let ci = scope.spawn(|| ci::jobs_of(&url));
        let issues = scope.spawn(|| issue::linked_to(&url));
        let imported =
            fetch_missing(repo, &remote, &head, &head_reference).map(|()| import_pull(&url));
        (imported, join(ci), join(issues))
    });
    let imported = found.unknown.read("reviews", imported?);
    if let Some((jobs, unread)) = found.unknown.read("ci", ci) {
        found.ci = jobs;
        if let Some(reason) = unread {
            found.unknown.add("ci", reason);
        }
    }
    if let Some((listed, is_synced)) = found.unknown.read("issues", issues) {
        let listed = listed["issues"].as_array().into_iter().flatten();
        found.issues = listed
            .map(|issue| json!({"key": issue["key"], "title": issue["title"], "url": issue["url"]}))
            .collect();
        if !is_synced {
            found
                .unknown
                .add("issues", "no issue tracker was synced here yet");
        }
    }

    let review = imported.as_ref().map(|imported| &imported["review"]);
    facts["own"] = review.map_or(Value::Null, |review| {
        let by_login = |author: &str| {
            review["login"]
                .as_str()
                .is_some_and(|login| login.eq_ignore_ascii_case(author))
        };
        json!(review["author"].as_str().is_some_and(by_login))
    });
    let base_sha = review.and_then(|review| review["base_sha"].as_str());
    let (base, stale) = pull_base(repo, &facts, &remote, base_sha)?;
    if let Some(reason) = stale {
        found.unknown.add("range", reason);
    }

    let key = imported
        .as_ref()
        .and_then(|imported| imported["target"].as_str())
        .map_or_else(|| format!("{}-{number}", kind.key_prefix), str::to_owned);
    let branch = facts["head_branch"].as_str().map(str::to_owned);
    found.pr = facts;
    Ok(Pinned {
        kind: "pull",
        url: Some(url),
        branch,
        base: Some(base),
        head: Some(head),
        store: Selection {
            target: Some(key),
            ..Selection::default()
        },
    })
}

/// The merge base of the PR/MR of `facts` with its own base, `base_sha`. Without that, the tip of
/// its base branch on `remote` is used, with the reason.
fn pull_base(
    repo: &Repo,
    facts: &Value,
    remote: &str,
    base_sha: Option<&str>,
) -> Result<(String, Option<String>)> {
    let url = text(facts, "url")?;
    let base_reference = format!("refs/heads/{}", text(facts, "base_branch")?);
    let mut stale = None;
    let base_commit = match base_sha {
        Some(commit) => {
            if !has_commit(repo, commit)? {
                // The base branch can be gone, as a merged parent of a stack is.
                if let Err(error) = repo.fetch_commit(remote, &base_reference) {
                    eprintln!("warning: could not fetch {base_reference}: {error}");
                }
                fetch_missing(repo, remote, commit, commit)?;
            }
            commit.to_owned()
        }
        // The tip of a merged PR's base holds its head, so it gives no range.
        None if facts["state"] != "open" => {
            return fail(format!("cannot read the base commit of {url}"));
        }
        None => {
            stale = Some(format!(
                "the base is from the tip of {base_reference}, not from the PR/MR"
            ));
            repo.fetch_commit(remote, &base_reference)?
        }
    };
    match repo.merge_base(&base_commit, &text(facts, "head_sha")?)? {
        Some(base) => Ok((base, stale)),
        None => fail(format!("{url} has no merge base with its base branch")),
    }
}

/// The remote whose URL names the repository at `location`, else the first one.
fn remote_of(repo: &Repo, location: Option<&(String, String)>) -> Result<String> {
    let named = location.and_then(|(host, path)| {
        let locations = repo.remote_locations().ok()?;
        locations
            .into_iter()
            .find(|remote| same_location((&remote.host, &remote.repo), (host, path)))
    });
    match named {
        Some(remote) => Ok(remote.name),
        None => match repo.remote_names()?.into_iter().next() {
            Some(name) => Ok(name),
            None => fail("this repository has no remote to fetch the PR/MR from"),
        },
    }
}

fn has_commit(repo: &Repo, commit: &str) -> Result<bool> {
    repo.object_exists(&format!("{commit}^{{commit}}"))
}

/// Fetches `commit` when the repository lacks it: by `reference`, then by its id.
fn fetch_missing(repo: &Repo, remote: &str, commit: &str, reference: &str) -> Result<()> {
    if has_commit(repo, commit)? {
        return Ok(());
    }
    let by_reference = repo.fetch_commit(remote, reference);
    if has_commit(repo, commit)? {
        return Ok(());
    }
    repo.fetch_commit(remote, commit).map_err(|error| {
        let first = by_reference.err().unwrap_or(error);
        Error::new(format!("cannot fetch {commit} from {remote}: {first}"))
    })?;
    Ok(())
}

/// Your open PRs/MRs, or none without a remote to have them on.
fn own_pulls(repo: &Repo) -> Result<Vec<Value>> {
    if repo.remote_names()?.is_empty() {
        return Ok(Vec::new());
    }
    let listed = agt(&["pr", "list", "--mine", "--limit", OWN_PULL_LIMIT])?;
    Ok(listed["prs"].as_array().cloned().unwrap_or_default())
}

/// The URLs of your open PRs/MRs that end at `head`.
fn writing_pulls(repo: &Repo, head: &str, unknown: &mut Unknown) -> Vec<Value> {
    unknown
        .read("writing_prs", own_pulls(repo))
        .unwrap_or_default()
        .into_iter()
        .filter(|pull| pull["head_sha"] == head)
        .map(|pull| pull["url"].clone())
        .collect()
}

/// Decides the outcome, writes the packet of a `ready` review, and gives the result.
fn report(args: &SetupArgs, pinned: &Pinned, change: Difference, mut found: Found) -> Output {
    let outcome = if change.files.is_empty() {
        "empty"
    } else if args.skip_reviewed && needs_no_review(&found.pr, &found.reviews) {
        "skip"
    } else {
        "ready"
    };
    let packet = match change.packet {
        Some(path) if outcome == "ready" => {
            found.unknown.read("packet", write_packet(pinned, &path))
        }
        _ => None,
    };
    let lines: u64 = change
        .files
        .iter()
        .filter_map(|file| file.lines)
        .map(|(added, deleted)| added + deleted)
        .sum();
    let files: Vec<Value> = change
        .files
        .iter()
        .map(|file| {
            json!({
                "path": String::from_utf8_lossy(&file.path),
                "added": file.lines.map_or(0, |(added, _)| added),
                "deleted": file.lines.map_or(0, |(_, deleted)| deleted),
            })
        })
        .collect();
    Output::Json(json!({
        "outcome": outcome,
        "target": {
            "kind": pinned.kind,
            "given": args.subject,
            "url": pinned.url,
            "branch": pinned.branch,
        },
        "range": {"base": pinned.base, "head": pinned.head},
        "store": {"flags": flags(&pinned.store), "review_from": found.review_from},
        "worktree": found.worktree,
        "reviews": found.reviews,
        "pr": found.pr,
        "writing_prs": found.writing_prs,
        "ci": found.ci,
        "issues": found.issues,
        "changed": {"lines": lines, "files": files},
        "rules": change.rules,
        "packet": packet,
        "unknown": found.unknown.0,
    }))
}

/// Your own PR/MR with everything reviewed and no open thread.
fn needs_no_review(pr: &Value, reviews: &Value) -> bool {
    let is_own = pr["own"] == true;
    let is_reviewed = reviews["reviewed"] == true;
    let nothing_left = is_empty_list(&reviews["unreviewed_commits"]);
    let nothing_open = is_empty_list(&reviews["open_threads"]);
    is_own && is_reviewed && nothing_left && nothing_open
}

/// What `status` is asked for `pinned`.
fn wanted(pinned: &Pinned) -> SetupScope {
    let mut selection = pinned.store.clone();
    let by_branch = selection.target.is_none() && selection.range.is_none();
    let ends = pinned
        .head
        .as_ref()
        .map(|head| (pinned.base.clone(), head.clone()));
    // A PR/MR or branch is judged from its own base, also without the flag.
    if ends.is_some() && selection.range.is_none() {
        selection.default_branch.clone_from(&pinned.base);
    }
    let branch = pinned.branch.clone().filter(|_| by_branch);
    SetupScope {
        selection,
        branch,
        ends,
    }
}

/// What `status` says about the head, or about the work tree when `in_work_tree`.
fn reviews_of(status: &Value, in_work_tree: bool) -> Value {
    let ids = |field: &str, id: &str| -> Vec<Value> {
        status[field]
            .as_array()
            .into_iter()
            .flatten()
            .map(|entry| entry[id].clone())
            .collect()
    };
    let work_tree = &status["worktree"];
    let (reviewed, at_head) = if in_work_tree && work_tree.is_object() {
        (&work_tree["reviewed"], &work_tree["reviews"])
    } else {
        (&status["reviewed"], &status["reviews_at_head"])
    };
    json!({
        "reviewed": reviewed,
        "reviews_at_head": at_head,
        "unreviewed_commits": status["unreviewed_commits"],
        "open_threads": ids("open_threads", "id"),
        "runs": ids("runs", "id"),
    })
}

/// A linked worktree at the head of `pinned`. The branch's own and a clean one go first. For the
/// work tree, it is the current checkout. The main checkout never counts.
fn worktree_of(repo: &Repo, pinned: &Pinned) -> Result<Option<Value>> {
    let current = canonical(repo.root());
    let mut best: Option<((bool, bool), Value)> = None;
    let usable = |tree: &Worktree| !tree.bare && !tree.prunable && !tree.locked;
    for tree in repo.worktrees()?.into_iter().skip(1).filter(usable) {
        let matches = match &pinned.head {
            Some(head) => tree.head == *head,
            None => canonical(&tree.path) == current,
        };
        if !matches {
            continue;
        }
        let clean = Repo::at(tree.path.clone())
            .read_only()?
            .status(true, &[])?
            .is_empty();
        let rank = (tree.branch != pinned.branch, !clean);
        if best.as_ref().is_none_or(|(known, _)| rank < *known) {
            let shown = json!({"path": tree.path, "branch": tree.branch, "clean": clean});
            best = Some((rank, shown));
        }
    }
    Ok(best.map(|(_, shown)| shown))
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// The changed files, the rule files for them, and where the packet goes.
struct Difference {
    files: Vec<Change>,
    rules: BTreeSet<String>,
    packet: Option<PathBuf>,
}

impl Difference {
    /// An earlier packet at the path of this one is not part of the change.
    fn read(pinned: &Pinned, packet: Option<PathBuf>) -> Result<Self> {
        let reader = Repo::discover()?.read_only()?;
        let from = match &pinned.base {
            Some(base) => base.clone(),
            None => reader.empty_tree()?,
        };
        let to = match &pinned.head {
            Some(head) => head.clone(),
            None => reader.worktree_tree()?,
        };
        let mut files = PlainDiff::new(&reader)?.changes(&from, &to)?;
        if pinned.head.is_none()
            && let Some(packet) = &packet
            && let Ok(own) = packet.strip_prefix(canonical(reader.root()))
        {
            files.retain(|file| {
                file.status != 'A' || file.path != own.as_os_str().as_encoded_bytes()
            });
        }
        let rules = rule_paths(&reader, &to, files.iter().flat_map(Change::paths))?;
        Ok(Self {
            files,
            rules,
            packet,
        })
    }
}

/// `<directory>/packet-<short head>.md`, absolute; the work tree is named by its HEAD.
fn packet_path(repo: &Repo, directory: &Path, head: Option<&str>) -> Result<PathBuf> {
    std::fs::create_dir_all(directory).map_err(ctx(format!("create {}", directory.display())))?;
    let directory = directory
        .canonicalize()
        .map_err(ctx(format!("resolve {}", directory.display())))?;
    let head = match head {
        Some(head) => head.to_owned(),
        None => repo.commit("HEAD").unwrap_or_else(|_| "unborn".to_owned()),
    };
    Ok(directory.join(format!("packet-{}.md", prefix(&head, SHORT_HEAD))))
}

/// The packet of `review packet`, without its file list and range.
fn write_packet(pinned: &Pinned, path: &Path) -> Result<Value> {
    let Some(path) = path.to_str() else {
        return fail(format!("{} is not UTF-8", path.display()));
    };
    let output = format!("--output={path}");
    let mut args = vec!["review", "packet", &output];
    let range = match (&pinned.base, &pinned.head) {
        (Some(base), Some(head)) => Some(format!("{base}..{head}")),
        (None, Some(_)) => return fail("a root commit has no range to write a packet of"),
        (_, None) => None,
    };
    args.extend(range.as_deref());
    let written = agt(&args)?;
    Ok(json!({
        "path": written["path"],
        "bytes": written["bytes"],
        "reduced": written["reduced"],
    }))
}

fn text(facts: &Value, field: &str) -> Result<String> {
    match facts[field].as_str() {
        Some(value) => Ok(value.to_owned()),
        None => fail(format!("the PR/MR has no {field}")),
    }
}

fn is_empty_list(value: &Value) -> bool {
    value.as_array().is_some_and(Vec::is_empty)
}
