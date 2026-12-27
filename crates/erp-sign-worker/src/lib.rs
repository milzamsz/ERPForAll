// SPDX-License-Identifier: MIT OR Apache-2.0
//! Isolated PDF processing and organization signing.
mod protocol;
mod seal;
mod stamp;

pub use protocol::{Client, run_stdio};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const MAX_PDF_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_OUTPUT_BYTES: usize = 32 * 1024 * 1024;
const MAX_MARKS: usize = 128;
const REPRINT: &str = "Print it to a new PDF file and use that file.";

#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    #[error("Signing worker configuration is invalid: {0}")]
    Config(&'static str),
    #[error("Signing worker protocol is invalid.")]
    Protocol,
    #[error("Signing worker I/O failed.")]
    Io(#[from] std::io::Error),
    #[error("Signing worker deadline elapsed.")]
    Timeout,
    #[error("The PDF is damaged or uses features that signing does not support. {REPRINT}")]
    Pdf,
    #[error("The PDF is encrypted or protected with a password. {REPRINT}")]
    Encrypted,
    #[error("The PDF has fields to fill in or is signed already. {REPRINT}")]
    Form,
    #[error(
        "The PDF runs scripts or actions, or contains other files, so signers may not see what they sign. {REPRINT}"
    )]
    Active,
    #[error("The PDF has comments, attachments or other notes on its pages. {REPRINT}")]
    Annotation,
    #[error("The PDF has layers that can be shown or hidden. {REPRINT}")]
    Layers,
    #[error("The PDF is in an archive format (PDF/A) that must not be changed. {REPRINT}")]
    Archive,
    #[error(
        "The text of a field on page {page} does not fit. Make the field larger or the text shorter."
    )]
    Fit { page: u32 },
    #[error("A signing value could not be written to its PDF field.")]
    Mark,
    #[error("The organization signing key or certificate is unavailable.")]
    Credential,
    #[error("The organization signature or trusted timestamp failed verification.")]
    Signature,
}

impl WorkerError {
    /// The PDF or a value is refused. The same request is refused again; the other errors come
    /// from the worker, the key or the timestamp service and can pass later.
    pub fn is_refusal(&self) -> bool {
        matches!(
            self,
            Self::Pdf
                | Self::Encrypted
                | Self::Form
                | Self::Active
                | Self::Annotation
                | Self::Layers
                | Self::Archive
                | Self::Fit { .. }
                | Self::Mark
        )
    }
}

pub type Result<T> = std::result::Result<T, WorkerError>;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub key: String,
    pub role: String,
    pub page: u32,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub kind: FieldKind,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    Signature,
    Initials,
    Text,
    Date,
    Checkbox,
    Selection,
    Radio,
    Stamp,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Mark {
    pub placement: Placement,
    pub value: String,
}

pub struct SealedPdf {
    pub bytes: Vec<u8>,
    pub certificate_sha256: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub profiles: Vec<Profile>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub company: i64,
    pub id: String,
    #[serde(default)]
    pub active: bool,
    pub certificate: PathBuf,
    pub signer_roots: PathBuf,
    #[serde(default)]
    pub certificate_chain: Option<PathBuf>,
    pub credential: Credential,
    pub tsa_url: String,
    pub tsa_roots: PathBuf,
    #[serde(default)]
    pub tsa_intermediates: Option<PathBuf>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Credential {
    Pkcs12 {
        bundle: PathBuf,
        password_file: PathBuf,
    },
    Pkcs11 {
        module: PathBuf,
        token_serial: String,
        key_id: String,
        pin_file: PathBuf,
    },
}
