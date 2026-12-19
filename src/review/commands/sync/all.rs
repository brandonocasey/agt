//! `agt review sync`: pull, then push. Without `--pr` and `--target` it refreshes every review
//! already in the local store, on whichever tracker each belongs to, and never imports a PR/MR
//! the store does not have. `--pr` (or a `--target` with a review) names the one to sync, and
//! may start a new local review. Every synced review is then published when its tracker's
//! `push` is `manual` or `auto`; with `push = "off"` it stays local and the report says so.
//! With `--dry-run` nothing is pulled and each review's publish is only printed.

use serde_json::{Value, json};

use super::{connection_of, sync, sync_with};
use crate::core::config::{Config, Kind};
use crate::core::error::{Error, Result, fail};
use crate::forge::select::select_tracker;
use crate::review::cli::SyncArgs;
use crate::review::commands::publish::{self, Options};
use crate::review::commands::{Ctx, Selection};
use crate::store::model::Review;

/// The stored reviews, by target key, on the tracker `remote` names or on any.
fn stored_reviews(ctx: &Ctx, remote: Option<&str>) -> Result<Vec<(String, Review)>> {
    let config = Config::load_for_repo(&ctx.repo)?;
    let only = match remote {
        Some(_) => select_tracker(&ctx.repo, &config, Kind::PullRequests, remote, None)?,
        None => None,
    };
    let mut reviews: Vec<_> = ctx
        .store
        .targets(&ctx.dir)?
        .into_iter()
        .filter_map(|target| target.review.map(|review| (target.key, review)))
        .filter(|(_, review)| {
            only.as_ref().is_none_or(|selected| {
                selected.host.eq_ignore_ascii_case(&review.host)
                    && selected.repo.eq_ignore_ascii_case(&review.repo)
            })
        })
        .collect();
    reviews.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(reviews)
}

/// Whether the sync names its one review with `--pr` or `--target`.
fn names_one(ctx: &Ctx, args: &SyncArgs) -> bool {
    args.pr.is_some() || ctx.selection.target.is_some()
}

/// The publish a dry run previews for the one review `--pr` or `--target` names. It runs the
/// steps the real sync runs to find that review, reading the forge and writing nothing, so a
/// PR/MR that is missing or a target that is not stored fails the same way.
fn dry_run_named(ctx: &Ctx, args: &SyncArgs) -> Result<Value> {
    if args.pr.is_none()
        && let Some(key) = &ctx.selection.target
        && ctx.store.load(&ctx.dir, key)?.is_none()
    {
        return Err(Error::not_found(format!("target {key}")));
    }
    let mut sub = sub_ctx(
        ctx,
        ctx.selection.target.as_deref(),
        ctx.selection.range.as_deref(),
        SubCtx::Push { dry_run: true },
    )?;
    publish::publish(
        &mut sub,
        args.pr.as_deref(),
        args.remote.as_deref(),
        &push_options(true),
    )
}

pub(in crate::review::commands) fn run(ctx: &Ctx, args: &SyncArgs) -> Result<Value> {
    let (pr, remote, dry_run) = (args.pr.as_deref(), args.remote.as_deref(), args.dry_run);
    let mut failed: Vec<String> = Vec::new();
    let mut pulled = Vec::new();
    let mut keys = Vec::new();
    if dry_run {
        if !names_one(ctx, args) {
            keys = stored_reviews(ctx, remote)?
                .into_iter()
                .map(|(key, _)| key)
                .collect();
        }
    } else if names_one(ctx, args) {
        let value = sync(ctx, pr, remote)?;
        if let Some(key) = value["target"].as_str() {
            keys.push(key.to_owned());
        }
        pulled.push(value);
    } else {
        for (key, review) in stored_reviews(ctx, remote)? {
            let result = refresh(ctx, &key, &review);
            match result {
                Ok(value) => {
                    keys.push(value["target"].as_str().unwrap_or(&key).to_owned());
                    pulled.push(value);
                }
                Err(error) => {
                    eprintln!("agt: review sync {key}: {error}");
                    failed.push(format!("{key}: {error}"));
                }
            }
        }
    }
    let mut pushed = Vec::new();
    if dry_run && names_one(ctx, args) {
        pushed.push(dry_run_named(ctx, args)?);
    }
    for key in &keys {
        match push(ctx, key, dry_run) {
            Ok(value) => pushed.push(value),
            Err(error) => {
                eprintln!("agt: review publish {key}: {error}");
                failed.push(format!("{key}: {error}"));
            }
        }
    }
    if !failed.is_empty() {
        return fail(format!(
            "review sync failed for {} of its reviews: {}",
            failed.len(),
            failed.join("; ")
        ));
    }
    let kept = pushed
        .iter()
        .filter(|value| value.get("kept_local").is_some())
        .count();
    let mut report = match pulled.as_slice() {
        [only] => only.clone(),
        _ => json!({}),
    };
    report["dry_run"] = json!(dry_run);
    report["synced"] = json!(pulled);
    report["push"] = json!({
        "published": pushed,
        "kept_local": kept > 0 && kept == pushed.len(),
    });
    Ok(report)
}

/// Pulls the stored review of target `key`.
fn refresh(ctx: &Ctx, key: &str, review: &crate::store::model::Review) -> Result<Value> {
    let sub = sub_ctx(ctx, Some(key), None, SubCtx::Pull)?;
    sync_with(&sub, &connection_of(review)?)
}

/// Publishes target `key` when its tracker sends; a review of someone else's PR/MR stays local.
/// With `dry_run` it prints the payloads and writes nothing.
fn push(ctx: &Ctx, key: &str, dry_run: bool) -> Result<Value> {
    let mut sub = sub_ctx(ctx, Some(key), None, SubCtx::Push { dry_run })?;
    let review = sub
        .store
        .load(&sub.dir, key)?
        .and_then(|target| target.review);
    if let Some(review) = review
        && review.author.as_deref() != Some(review.login.as_str())
    {
        return Ok(publish::skipped_not_own(key));
    }
    publish::publish(&mut sub, None, None, &push_options(dry_run))
}

/// The `publish` flags of the push half of a sync.
fn push_options(dry_run: bool) -> Options {
    Options {
        dry_run,
        not_own: false,
        keep_not_own_local: true,
        only: Vec::new(),
        approval: None,
        run: None,
        what: "push",
    }
}

/// What a repository opened for one review's pull or push does.
enum SubCtx {
    Pull,
    /// Publish writes no git objects and needs `merge-tree` for its records' coverage; a dry run
    /// also writes nothing to the store.
    Push {
        dry_run: bool,
    },
}

fn sub_ctx(ctx: &Ctx, key: Option<&str>, range: Option<&str>, opening: SubCtx) -> Result<Ctx> {
    let (read_only, scratch_git) = match opening {
        SubCtx::Pull => (false, false),
        SubCtx::Push { dry_run } => (dry_run, true),
    };
    Ctx::new(
        Selection {
            target: key.map(str::to_owned),
            range: range.map(str::to_owned),
            default_branch: ctx.selection.default_branch.clone(),
        },
        read_only,
        scratch_git,
        read_only,
    )
}
