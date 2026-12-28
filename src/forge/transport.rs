//! How a [`Request`] reaches a host through a CLI (`gh`, `glab`, `tea`) that holds its own login.
//! Services build requests; the transport parses replies and extracts failure status codes.

mod api;
mod cli;
mod pagination;
pub mod preview;
#[cfg(test)]
pub mod scripted;
mod status;
mod tea;

use std::fmt;

use serde::Deserialize;
use serde_json::Value;

use crate::core::error::{Error, ErrorKind};
use crate::forge::service::Request;

pub use api::CliTransport;
#[cfg(test)]
pub use api::{gh_args, glab_args, tea_args};
pub use cli::{Cli, clear_deadline, set_deadline};
pub use pagination::{GraphqlPager, with_page};
pub use tea::{TEA_LOGINS_LIST, parse_tea_logins, tea_login_for, tea_logins};

/// A successful reply (status 2xx); a non-2xx status is a [`TransportError`].
pub struct Response {
    /// `null` for an empty reply; every item of all pages for a paginated request.
    pub body: Value,
}

#[derive(Debug, Clone)]
pub struct TransportError {
    /// The HTTP status when the host answered, else `None` (the tool or network failed).
    pub status: Option<u16>,
    pub message: String,
    /// The tool ran past its time limit.
    pub timed_out: bool,
}

impl TransportError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            status: None,
            message: message.into(),
            timed_out: false,
        }
    }

    /// Whether the host answered with a refusal that repeating will not change (a 4xx other
    /// than a timeout or rate limit), as opposed to a failure worth retrying.
    pub fn refused(&self) -> bool {
        self.status.is_some_and(|status| {
            (400..500).contains(&status) && !matches!(status, 408 | 425 | 429)
        })
    }
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<TransportError> for Error {
    fn from(error: TransportError) -> Self {
        let kind = match error.status {
            _ if error.timed_out => ErrorKind::Timeout,
            Some(404) => ErrorKind::NotFound,
            Some(409) => ErrorKind::Conflict,
            Some(401 | 403) => ErrorKind::Refused,
            Some(408) => ErrorKind::Timeout,
            _ => ErrorKind::Other,
        };
        Error::of(kind, error.message)
    }
}

/// `value` read as a `T`, or a transport error that names what could not be read.
pub fn parse<'a, T: Deserialize<'a>>(value: &'a Value, what: &str) -> Result<T, TransportError> {
    T::deserialize(value)
        .map_err(|error| TransportError::new(format!("unexpected {what} reply: {error}")))
}

pub trait Transport: Sync {
    fn send(&self, request: &Request) -> std::result::Result<Response, TransportError>;
    /// What a dry run shows for a request; nothing for a transport that has no command line.
    fn render(&self, _request: &Request) -> Vec<String> {
        Vec::new()
    }
}

impl dyn Transport + '_ {
    /// The body of a read that must answer with JSON.
    pub fn json(&self, request: &Request) -> std::result::Result<Value, TransportError> {
        match self.send(request)?.body {
            Value::Null => Err(TransportError::new("the host sent an empty reply")),
            body => Ok(body),
        }
    }
}

impl From<Error> for TransportError {
    fn from(error: Error) -> Self {
        Self::new(error.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind_and_exit(status: Option<u16>, timed_out: bool) -> (&'static str, u8) {
        let error = Error::from(TransportError {
            status,
            message: "refused".to_owned(),
            timed_out,
        });
        (error.kind.name(), error.kind.exit_code())
    }

    #[test]
    fn a_host_status_sets_the_error_kind_and_exit_status() {
        assert_eq!(kind_and_exit(None, true), ("timeout", 3));
        assert_eq!(kind_and_exit(Some(408), false), ("timeout", 3));
        assert_eq!(kind_and_exit(Some(409), false), ("conflict", 6));
        assert_eq!(kind_and_exit(Some(404), false), ("not_found", 6));
        assert_eq!(kind_and_exit(Some(403), false), ("refused", 6));
        assert_eq!(kind_and_exit(Some(500), false), ("other", 6));
    }
}
