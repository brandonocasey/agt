use std::fmt::Display;

/// What went wrong, for scripts that branch on it. Printed as `error.kind` in JSON mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    NotFound,
    Offline,
    Refused,
    Conflict,
    Timeout,
    Usage,
    Other,
}

impl ErrorKind {
    pub fn name(self) -> &'static str {
        match self {
            ErrorKind::NotFound => "not_found",
            ErrorKind::Offline => "offline",
            ErrorKind::Refused => "refused",
            ErrorKind::Conflict => "conflict",
            ErrorKind::Timeout => "timeout",
            ErrorKind::Usage => "usage",
            ErrorKind::Other => "other",
        }
    }

    /// The exit status of a command that stops on an error of this kind.
    pub fn exit_code(self) -> u8 {
        match self {
            ErrorKind::Usage => super::output::USAGE,
            ErrorKind::Timeout => super::output::TIMED_OUT,
            _ => super::output::RUNTIME_ERROR,
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
}

impl Error {
    /// An error of kind [`ErrorKind::Other`].
    pub fn new(message: impl Into<String>) -> Self {
        Self::of(ErrorKind::Other, message)
    }

    pub fn of(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// `<what> not found`, the one wording every missing thing uses.
    pub fn not_found(what: impl Display) -> Self {
        Self::of(ErrorKind::NotFound, format!("{what} not found"))
    }

    /// `<what> not found in <scope>`.
    pub fn not_found_in(what: impl Display, scope: impl Display) -> Self {
        Self::of(ErrorKind::NotFound, format!("{what} not found in {scope}"))
    }

    /// This error with `; <hint>` after its message.
    pub fn with_hint(mut self, hint: impl Display) -> Self {
        self.message = format!("{}; {hint}", self.message);
        self
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::of(ErrorKind::Usage, message)
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

pub fn fail<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::new(message))
}

/// A usage error: the arguments cannot do what was asked.
pub fn usage<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::usage(message))
}

/// Wraps an error with what was being done. The result has kind [`ErrorKind::Other`];
/// build an [`Error`] with [`Error::of`] to keep a kind.
pub fn ctx<E: Display>(what: impl Display) -> impl FnOnce(E) -> Error {
    move |error| Error::new(format!("{what}: {error}"))
}

/// Like [`ctx`], for input the caller gave that does not parse: the kind is [`ErrorKind::Usage`].
pub fn usage_ctx<E: Display>(what: impl Display) -> impl FnOnce(E) -> Error {
    move |error| Error::usage(format!("{what}: {error}"))
}
