//! The plan a preview saves, so that `agt cleanup --yes --plan <id>` acts only on what the
//! preview listed. Files live in `$XDG_STATE_HOME/agents/cleanup/plans/<id>.json`.

use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::Only;
use super::plan::{Action, Item, Plan};
use crate::core::clock;
use crate::core::error::{Error, Result, ctx, fail};
use crate::core::local;
use crate::core::random;
use crate::worktree::cleanup::{Row, Rows, Scope, not_in_plan};

const ID_PREFIX: &str = "cp-";
const ID_CHARS: usize = 8;
/// A saved plan older than this is refused, and the next preview deletes it.
const PLAN_TTL_SECS: i64 = clock::SECS_PER_DAY;

/// One planned item by its identity. A process also carries its start time, so a pid that was
/// reused after the preview is another item.
#[derive(PartialEq, Eq, Hash, Serialize, Deserialize)]
struct ItemId {
    category: String,
    key: String,
    path: PathBuf,
    start_key: Option<u64>,
}

impl ItemId {
    fn of(item: &Item) -> Self {
        Self {
            category: item.category.to_owned(),
            key: item.key.clone(),
            path: item.path.clone(),
            start_key: match &item.action {
                Action::Process(proc) => Some(proc.start_key),
                _ => None,
            },
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Saved {
    id: String,
    /// Unix seconds.
    created: i64,
    kinds: Vec<Only>,
    scope: Scope,
    items: HashSet<ItemId>,
    rows: HashSet<Row>,
}

/// Just the age of a saved plan, readable from any version of the file.
#[derive(Deserialize)]
struct Age {
    created: i64,
}

fn expired(created: i64, now: i64) -> bool {
    now - created > PLAN_TTL_SECS
}

fn plans_dir() -> Result<PathBuf> {
    Ok(local::agents_state()?.join("cleanup").join("plans"))
}

/// The file of plan `id`, after checking that `id` is one this agt made and so cannot leave
/// the plans directory.
fn plan_path(id: &str) -> Result<PathBuf> {
    let name = id.strip_prefix(ID_PREFIX).unwrap_or_default();
    let well_formed = name.len() == ID_CHARS
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
    if !well_formed {
        return fail(format!("{id} is not a cleanup plan id"));
    }
    Ok(plans_dir()?.join(format!("{id}.json")))
}

impl Saved {
    /// A new plan of the preview that listed `plan` and the worktree and backup `rows`, run
    /// with `kinds` and the worktree flags `scope`.
    pub fn new(kinds: &[Only], scope: Scope, plan: &Plan, rows: Vec<Row>) -> Result<Self> {
        Ok(Self {
            id: random::token(ID_PREFIX, ID_CHARS),
            created: clock::now_secs()?,
            kinds: kinds.to_vec(),
            scope,
            items: plan.items.iter().map(ItemId::of).collect(),
            rows: rows.into_iter().collect(),
        })
    }

    /// Reads plan `id`, which must exist, be readable and not be expired at `now`.
    pub fn load(id: &str, now: i64) -> Result<Self> {
        let path = plan_path(id)?;
        let text = fs::read_to_string(&path).map_err(|error| match error.kind() {
            ErrorKind::NotFound => Error(format!(
                "no saved cleanup plan {id}; run `agt cleanup` without --yes to make one"
            )),
            _ => Error(format!("read {}: {error}", path.display())),
        })?;
        let saved: Self = serde_json::from_str(&text).map_err(ctx(format!(
            "{} is not a readable cleanup plan",
            path.display()
        )))?;
        if saved.id != id {
            return fail(format!(
                "{} holds plan {}, not {id}",
                path.display(),
                saved.id
            ));
        }
        if expired(saved.created, now) {
            return fail(format!(
                "cleanup plan {id} is more than a day old; run `agt cleanup` without --yes to make a new one"
            ));
        }
        Ok(saved)
    }

    /// Writes the plan without replacing a file, and deletes the expired plans of earlier
    /// previews; one that cannot be deleted adds a warning.
    pub fn save(&self, warnings: &mut Vec<String>) -> Result<()> {
        let dir = plans_dir()?;
        local::private_dir(&dir)?;
        prune_expired(&dir, self.created, warnings);
        let text = serde_json::to_vec(self).map_err(ctx("serialize the cleanup plan"))?;
        local::write_new(&dir.join(format!("{}.json", self.id)), &text)
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn kinds(&self) -> &[Only] {
        &self.kinds
    }

    pub fn scope(&self) -> Scope {
        self.scope
    }

    pub fn rows(&self) -> Rows {
        Rows::new(self.id.clone(), self.rows.clone())
    }

    /// Why a confirmed run must leave `item` alone, `None` when the preview listed it.
    pub fn refusal(&self, item: &Item) -> Option<String> {
        (!self.items.contains(&ItemId::of(item))).then(|| not_in_plan(&self.id))
    }
}

fn prune_expired(dir: &std::path::Path, now: i64, warnings: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        let age = fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<Age>(&text).ok());
        if age.is_some_and(|age| expired(age.created, now))
            && let Err(error) = fs::remove_file(&path)
            && error.kind() != ErrorKind::NotFound
        {
            warnings.push(format!(
                "expired cleanup plan not deleted: {}: {error}",
                path.display()
            ));
        }
    }
}
