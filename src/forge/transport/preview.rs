//! The dry run of a command that writes to a forge. While it is on, [`CliTransport`] records each
//! write request and answers with an empty reply instead of sending it; reads go through.
//!
//! [`CliTransport`]: super::CliTransport

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use crate::core::error::Result;

static ON: AtomicBool = AtomicBool::new(false);
static WRITES: Mutex<Vec<Value>> = Mutex::new(Vec::new());

/// Turns the dry run on for the rest of the process.
pub fn start() {
    ON.store(true, Ordering::Relaxed);
}

pub fn active() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Keeps what a write would have sent: the tool's arguments and the request body.
pub(super) fn record(call: Vec<String>, input: Option<&Value>) {
    WRITES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(json!({ "call": call, "input": input }));
}

/// The dry-run report of a command that ran its write step under [`start`]. `written` is that
/// step's result: an empty reply can make the code after the write fail, so an error counts only
/// when no write was recorded.
pub fn report<T>(written: Result<T>) -> Result<Value> {
    let writes = std::mem::take(
        &mut *WRITES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    if writes.is_empty() {
        written?;
    }
    Ok(json!({ "dry_run": true, "writes": writes }))
}
