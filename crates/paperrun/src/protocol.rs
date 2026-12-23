//! Process boundaries use length-prefixed headers and bytes, never files.
pub use paperrun_core::sha256_hex as digest;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DOCX_LIMIT: usize = 8 * 1024 * 1024;
pub const JSON_LIMIT: usize = 1024 * 1024;
pub const OUTPUT_LIMIT: usize = 64 * 1024 * 1024;
pub const DOCX: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Bundle,
    Pdf,
    Docx,
    Manifest,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Action {
    Inspect,
    Prepare,
    Render(Format),
    Preview { page: usize },
}

#[derive(Serialize, Deserialize)]
pub struct Request {
    pub action: Action,
    pub data: Value,
    pub mapping: Option<Value>,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Failure {
    pub code: String,
    pub message: String,
}

impl Failure {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid_input", message)
    }
    pub fn internal() -> Self {
        Self::new("engine_failed", "Could not generate a verified document.")
    }
    pub fn limit() -> Self {
        Self::new(
            "limit_exceeded",
            "The request or result exceeds the configured limits.",
        )
    }
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for Failure {}
pub type Result<T> = std::result::Result<T, Failure>;

#[derive(Serialize, Deserialize)]
pub struct Outcome {
    pub length: usize,
    pub error: Option<Failure>,
}

pub fn json(input: &[u8]) -> Result<Value> {
    paperrun_contract::parse_object(input).map_err(Failure::invalid)
}
