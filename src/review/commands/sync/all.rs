//! `agt review sync`: pull, then push. Without `--pr` and `--target` it refreshes every review
//! already in the local store, on whichever tracker each belongs to, and never imports a PR/MR
//! the store does not have. `--pr` (or a `--target` with a review) names the one to sync, and
//! may start a new local review. Every synced review is then published when its tracker's
//! `push` is `manual` or `auto`; with `push = "off"` it stays local and the report says so.
//! With `--dry-run` nothing is pulled and each review's publish is only printed.

use serde_json::{Value, json};

use super::{connect, connection_of, sync, sync_with};
use crate::core::config::{Config, Kind};
use crate::core::error::{Result, fail};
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

/// The target keys a dry run publishes: the one `--pr` or `--target` names, else every stored
/// review's. A key with no stored target is left out, since a dry run imports nothing.
fn dry_run_keys(ctx: &Ctx, args: &SyncArgs) -> Result<Vec<String>> {
    let named = if let Some(pr) = args.pr.as_deref() {
        let config = Config::load_for_repo(&ctx.repo)?;
        Some(connect(ctx, &config, Some(pr), args.remote.as_deref())?.key)
    } else {
        ctx.selection.target.clone()
    };
    let Some(key) = named else {
        let reviews = stored_reviews(ctx, args.remote.as_deref())?;
        return Ok(reviews.into_iter().map(|(key, _)| key).collect());
    };
    let stored = ctx.store.load(&ctx.dir, &key)?.is_some();
    Ok(if stored { vec![key] } else { Vec::new() })
}

pub(in crate::review::commands) fn run(ctx: &Ctx, args: &SyncArgs) -> Result<Value> {
    let (pr, remote, dry_run) = (args.pr.as_deref(), args.remote.as_deref(), args.dry_run);
    let mut failed: Vec<String> = Vec::new();
    let mut pulled = Vec::new();
    let mut keys = Vec::new();
    if dry_run {
        keys = dry_run_keys(ctx, args)?;
    } else if pr.is_some() || ctx.selection.target.is_some() {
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
    let mut kept = 0;
    for key in &keys {
        match push(ctx, key, dry_run) {
            Ok(value) => {
                if value.get("kept_local").is_some() {
                    kept += 1;
                }
                pushed.push(value);
            }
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
    let sub = sub_ctx(ctx, key, SubCtx::Pull)?;
    sync_with(&sub, &connection_of(review)?)
}

/// Publishes target `key` when its tracker sends; a review of someone else's PR/MR stays local.
/// With `dry_run` it prints the payloads and writes nothing.
fn push(ctx: &Ctx, key: &str, dry_run: bool) -> Result<Value> {
    let mut sub = sub_ctx(ctx, key, SubCtx::Push { dry_run })?;
    let review = sub
        .store
        .load(&sub.dir, key)?
        .and_then(|target| target.review);
    if let Some(review) = review
        && review.author.as_deref() != Some(review.login.as_str())
    {
        return Ok(json!({
            "target": key,
            "skipped": "not your PR/MR",
        }));
    }
    publish::publish(
        &mut sub,
        None,
        None,
        &Options {
            dry_run,
            not_own: false,
            only: Vec::new(),
            approval: None,
            run: None,
            what: "push",
        },
    )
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

fn sub_ctx(ctx: &Ctx, key: &str, opening: SubCtx) -> Result<Ctx> {
    let (read_only, scratch_git) = match opening {
        SubCtx::Pull => (false, false),
        SubCtx::Push { dry_run } => (dry_run, true),
    };
    Ctx::new(
        Selection {
            target: Some(key.to_owned()),
            range: None,
            default_branch: ctx.selection.default_branch.clone(),
        },
        read_only,
        scratch_git,
        read_only,
    )
}
