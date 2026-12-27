// SPDX-License-Identifier: MIT OR Apache-2.0
//! Document request lifecycle, recipient authorization and sealing jobs.
erp_sdk::addon!(
    name = "sign",
    exact_only = true,
    depends = ["base", "web", "mail"]
);

mod jobs;
mod model;
pub mod recipient;
mod sender;
mod workflow;

use erp_sdk::serde_json::Value;
use erp_sdk::{BoxFuture, Error, Result};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use zeroize::Zeroizing;

pub use model::{SignRequest, SignTemplate};
pub use workflow::{BatchInput, RecipientInput};

/// A placement on the displayed crop box. Coordinates are fractions of the
/// displayed page from its upper-left corner, after the page's built-in rotation.
#[derive(Debug, Clone, Deserialize, Serialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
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

/// The sealed output of one document. The certificate fingerprint names the
/// exact organization certificate used by the worker.
#[derive(Deserialize, Serialize)]
pub struct SealedPdf {
    pub bytes: Vec<u8>,
    pub certificate_sha256: String,
}

/// Operator-selected profile is versioned and frozen into each request on send.
///
/// A `Validation` error is a refusal of the PDF or of a value: trying again gives the same
/// answer. Every other error means that the signing service could not answer.
pub trait Sealer: Send + Sync {
    fn profile(&self, company: i64) -> Result<String>;

    /// Stamp the PDF without sealing it, with `marks` and with a sample value in every one of
    /// `fields`, so that nothing is accepted that `seal` refuses later.
    fn validate<'a>(
        &'a self,
        pdf: Vec<u8>,
        fields: Vec<Placement>,
        marks: Vec<Mark>,
    ) -> BoxFuture<'a, Result<()>>;

    fn seal<'a>(
        &'a self,
        company: i64,
        profile: &'a str,
        pdf: Vec<u8>,
        marks: Vec<Mark>,
    ) -> BoxFuture<'a, Result<SealedPdf>>;
}

/// Trust configuration for the installed registry generation.
pub struct SignRuntime {
    origin: String,
    key: Zeroizing<[u8; 32]>,
    sealer: Arc<dyn Sealer>,
}

impl SignRuntime {
    pub fn new(origin: String, invite_key: [u8; 32], sealer: Arc<dyn Sealer>) -> Result<Self> {
        let url = url::Url::parse(&origin)
            .map_err(|_| Error::validation("Configure Sign with a canonical HTTPS origin."))?;
        let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if (url.scheme() != "https" && !(url.scheme() == "http" && loopback))
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
            || invite_key.iter().all(|byte| *byte == 0)
        {
            return Err(Error::validation(
                "Configure an HTTPS Sign origin and an independent invitation key.",
            ));
        }
        let origin = url.origin().ascii_serialization();
        Ok(Self {
            origin,
            key: Zeroizing::new(invite_key),
            sealer,
        })
    }
}

fn serialize<T: Serialize>(value: &T) -> Result<Value> {
    erp_sdk::serde_json::to_value(value).map_err(|_| Error::internal("Cannot encode signing data."))
}

pub(crate) const MAX_DOCUMENT_BYTES: u64 = 16 * 1024 * 1024;
pub(crate) const MAX_DOCUMENTS: usize = 12;
pub(crate) const MAX_FIELDS: usize = 128;
pub(crate) const MAX_RECIPIENTS: usize = 32;

/// Keep the signing job registrations linked in the server binary.
pub fn job_kinds() -> &'static [erp_sdk::jobs::JobKindRequirement] {
    jobs::requirements()
}

erp_sdk::mcp_business_model!(
    "sign.request",
    [
        "id",
        "name",
        "company_id",
        "state",
        "validity_days",
        "expires_epoch"
    ],
    ["name", "validity_days"],
    ["default_get", "create", "write"]
);

erp_sdk::mcp_business_model!(
    "sign.template",
    ["id", "name", "active", "company_id"],
    [],
    []
);
