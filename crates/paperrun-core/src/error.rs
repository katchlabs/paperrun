//! Error types for `paperrun-core`.

use std::fmt;

/// Error returned when compiling a DOCX template or rendering a merged document fails.
///
/// Display output is always safe, bounded, and human-readable with no internal paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
    message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ErrorKind {
    InvalidPackage,
    InvalidTemplate,
    InvalidData,
    Render,
    Layout,
}

impl Error {
    pub(crate) fn invalid_package(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidPackage, message)
    }

    pub(crate) fn invalid_template(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidTemplate, message)
    }

    pub(crate) fn invalid_data(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidData, message)
    }

    pub(crate) fn render(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Render, message)
    }

    pub(crate) fn layout(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Layout, message)
    }

    fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        let mut msg = message.into();
        const MAX_ERROR_LEN: usize = 350;
        if msg.len() > MAX_ERROR_LEN {
            let mut end = MAX_ERROR_LEN;
            while !msg.is_char_boundary(end) {
                end = end.saturating_sub(1);
            }
            msg.truncate(end);
            msg.push_str("...");
        }
        Self { kind, message: msg }
    }

    /// Returns a machine-friendly category label for diagnostics.
    #[must_use]
    pub fn category(&self) -> &'static str {
        match self.kind {
            ErrorKind::InvalidPackage => "invalid_package",
            ErrorKind::InvalidTemplate => "invalid_template",
            ErrorKind::InvalidData => "invalid_data",
            ErrorKind::Render => "render",
            ErrorKind::Layout => "layout",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}
