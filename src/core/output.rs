use std::io::{IsTerminal, Write};

use serde_json::Value;

use super::error::{Error, Result, ctx};

/// Exit status of a command that failed on a usage or query error rather than a finding.
pub const FAILED: u8 = 2;

/// Exit status when a wait passes its time limit before the awaited thing happens.
pub const TIMED_OUT: u8 = 3;

/// Exit status of a wait that SIGINT ended: 128 plus the signal.
pub const INTERRUPTED: u8 = 130;

/// Exit status of a wait that SIGTERM ended: 128 plus the signal.
pub const TERMINATED: u8 = 143;

pub enum Output {
    Json(Value),
    Text(String),
    /// Everything is already printed; exit with this status.
    Exit(u8),
    /// Print the inner output, then exit with this status.
    Report(Box<Output>, u8),
    /// Print `agt: error: <message>` to stderr and exit with this status.
    Failure(Error, u8),
}

impl Output {
    /// This output, then exit `code`; a zero code is a plain success.
    pub fn exiting(self, code: u8) -> Output {
        if code == 0 {
            self
        } else {
            Output::Report(Box::new(self), code)
        }
    }
}

/// `value` as indented JSON plus a newline, for output that is always indented.
pub fn pretty(value: &Value) -> Result<String> {
    let mut text = serde_json::to_string_pretty(value).map_err(ctx("serialize output"))?;
    text.push('\n');
    Ok(text)
}

/// The value `path` (dotted keys; a number indexes an array) names in `value`.
fn lookup<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(value, |value, key| match value {
        Value::Object(map) => map.get(key),
        Value::Array(items) => items.get(key.parse::<usize>().ok()?),
        _ => None,
    })
}

/// `output` reduced to the value at `path`, for `--pick`: a string prints raw, a number or a
/// boolean as text and an object or array as compact JSON. Text that is not a JSON document is left as it is.
pub fn pick(output: Output, path: &str) -> Result<Output> {
    match output {
        Output::Json(value) => {
            let found = lookup(&value, path).ok_or_else(|| {
                let keys = match &value {
                    Value::Object(map) => {
                        let keys: Vec<&str> = map.keys().map(String::as_str).collect();
                        format!("top-level keys: {}", keys.join(", "))
                    }
                    _ => "the output is not an object".to_owned(),
                };
                Error(format!("--pick {path}: not found; {keys}"))
            })?;
            Ok(Output::Text(match found {
                Value::String(text) => format!("{text}\n"),
                other => format!("{other}\n"),
            }))
        }
        // Some commands render their JSON document to text first.
        Output::Text(text) => match serde_json::from_str::<Value>(&text) {
            Ok(value @ (Value::Object(_) | Value::Array(_))) => pick(Output::Json(value), path),
            _ => Ok(Output::Text(text)),
        },
        Output::Report(inner, code) => Ok(Output::Report(Box::new(pick(*inner, path)?), code)),
        other => Ok(other),
    }
}

pub fn print(output: Output) -> Result<()> {
    let text = match output {
        // Pretty for a person at a terminal; compact for agents and scripts, which pay per byte.
        Output::Json(value) => {
            let mut text = if std::io::stdout().is_terminal() {
                serde_json::to_string_pretty(&value)
            } else {
                serde_json::to_string(&value)
            }
            .map_err(ctx("serialize output"))?;
            text.push('\n');
            text
        }
        Output::Text(text) => text,
        Output::Report(inner, _) => return print(*inner),
        Output::Exit(_) | Output::Failure(..) => return Ok(()),
    };
    write_stdout(text.as_bytes()).map(drop)
}

/// Returns `false` when the reader closed the pipe, such as `head` stopping early.
pub fn write_stdout(bytes: &[u8]) -> Result<bool> {
    let mut out = std::io::stdout().lock();
    match out.write_all(bytes).and_then(|()| out.flush()) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(false),
        Err(error) => Err(ctx("write stdout")(error)),
    }
}
