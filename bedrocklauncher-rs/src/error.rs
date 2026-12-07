//! The single error type used across the launcher.
//!
//! The C# launcher had a tree of exception classes (`PackageDownloadFailedException`,
//! `GdkPipelineExceptions`, ...). This rewrite keeps one enum with a [`Error::kind`] tag so the
//! categories survive without forty types nobody matches on.

use std::fmt;
use std::io;

use crate::util::json::JsonError;

/// Broad category of a failure, mirroring the old exception families.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// Local file system work failed.
    Io,
    /// A JSON document was malformed or had an unexpected shape.
    Json,
    /// Input validation failed (bad argument, missing field, invalid identity, ...).
    Invalid,
    /// Something the caller asked for does not exist.
    NotFound,
    /// A child process failed or could not be started.
    Process,
    /// A remote resource could not be retrieved.
    Network,
    /// The caller passed a configuration that cannot be acted upon.
    State,
}

/// Launcher error.
#[derive(Debug)]
pub struct Error {
    kind: ErrorKind,
    message: String,
    source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Error {
            kind,
            message: message.into(),
            source: None,
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Error::new(ErrorKind::Invalid, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Error::new(ErrorKind::NotFound, message)
    }

    pub fn state(message: impl Into<String>) -> Self {
        Error::new(ErrorKind::State, message)
    }

    pub fn network(message: impl Into<String>) -> Self {
        Error::new(ErrorKind::Network, message)
    }

    pub fn process(message: impl Into<String>) -> Self {
        Error::new(ErrorKind::Process, message)
    }

    /// Wraps an I/O failure, keeping `NotFound` as [`ErrorKind::NotFound`] so callers can tell a
    /// missing file (perfectly normal for settings and catalogues) from a real failure.
    pub fn io(context: impl AsRef<str>, error: io::Error) -> Self {
        let kind = if error.kind() == io::ErrorKind::NotFound {
            ErrorKind::NotFound
        } else {
            ErrorKind::Io
        };
        Error {
            kind,
            message: format!("{}: {}", context.as_ref(), error),
            source: Some(Box::new(error)),
        }
    }

    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    /// Adds context to the front of the message without changing the kind.
    pub fn context(self, context: impl AsRef<str>) -> Self {
        Error {
            kind: self.kind,
            message: format!("{}: {}", context.as_ref(), self.message),
            source: self.source,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.source {
            Some(source) => Some(source.as_ref()),
            None => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        let kind = if error.kind() == io::ErrorKind::NotFound {
            ErrorKind::NotFound
        } else {
            ErrorKind::Io
        };
        Error {
            kind,
            message: error.to_string(),
            source: Some(Box::new(error)),
        }
    }
}

impl From<JsonError> for Error {
    fn from(error: JsonError) -> Self {
        Error {
            kind: ErrorKind::Json,
            message: error.to_string(),
            source: None,
        }
    }
}

/// Result alias used everywhere in the crate.
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_errors_keep_kind_and_context() {
        let error = Error::from(io::Error::new(io::ErrorKind::NotFound, "missing"))
            .context("reading settings");
        assert_eq!(error.kind(), ErrorKind::NotFound);
        assert_eq!(error.to_string(), "reading settings: missing");
        let failed = Error::from(io::Error::new(io::ErrorKind::PermissionDenied, "denied"));
        assert_eq!(failed.kind(), ErrorKind::Io);
    }

    #[test]
    fn json_errors_convert() {
        let json_error = crate::util::json::Json::parse("{").unwrap_err();
        let error = Error::from(json_error);
        assert_eq!(error.kind(), ErrorKind::Json);
    }
}
