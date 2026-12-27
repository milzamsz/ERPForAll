// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::prelude::*;
use erp_sdk::{BigInt, Operation, ValueMap};

#[model(name = "sign.template", description = "Signing Template",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"))]
pub struct SignTemplate {
    #[field(char, required, size = 180)]
    pub name: Option<Arc<str>>,
    #[field(many2one, comodel = "res.company", required, ondelete = "restrict")]
    pub company_id: Option<RecId>,
    #[field(boolean, default = true)]
    pub active: bool,
    #[field(
        one2many,
        comodel = "sign.document",
        inverse_name = "template_id",
        readonly
    )]
    pub document_ids: Vec<RecId>,
}

#[model(name = "sign.request", description = "Signing Request", order = "id desc",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"))]
pub struct SignRequest {
    #[field(char, required, size = 180)]
    pub name: Option<Arc<str>>,
    #[field(many2one, comodel = "res.company", required, ondelete = "restrict")]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        required,
        ondelete = "restrict",
        readonly
    )]
    pub sender_id: Option<RecId>,
    #[field(many2one, comodel = "sign.template", ondelete = "set null", readonly)]
    pub template_id: Option<RecId>,
    #[field(selection, selection = [("draft", "Draft"), ("sent", "Awaiting signatures"), ("sealing", "Sealing"), ("completed", "Completed"), ("declined", "Declined"), ("cancelled", "Cancelled"), ("expired", "Expired")], required, default = "draft", readonly)]
    pub state: Option<Arc<str>>,
    #[field(integer, required, default = 14)]
    pub validity_days: i32,
    #[field(bigint, readonly)]
    pub expires_epoch: BigInt,
    #[field(datetime, compute = "_compute_expires_at")]
    pub expires_at: Option<DateTime>,
    /// What the recipient who declined wrote.
    #[field(text, readonly, copy = false)]
    pub decline_reason: Option<Arc<str>>,
    #[field(char, readonly)]
    pub seal_profile: Option<Arc<str>>,
    #[field(char, readonly)]
    pub seal_error: Option<Arc<str>>,
    #[field(many2one, comodel = "ir.attachment", ondelete = "restrict", readonly)]
    pub evidence_attachment_id: Option<RecId>,
    #[field(
        one2many,
        comodel = "sign.document",
        inverse_name = "request_id",
        readonly
    )]
    pub document_ids: Vec<RecId>,
    #[field(
        one2many,
        comodel = "sign.recipient",
        inverse_name = "request_id",
        readonly
    )]
    pub recipient_ids: Vec<RecId>,
    #[field(
        one2many,
        comodel = "sign.evidence",
        inverse_name = "request_id",
        readonly
    )]
    pub evidence_ids: Vec<RecId>,
}

#[model(name = "sign.document", description = "Sign Document", order = "id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [("_one_owner", "CHECK ((request_id IS NULL) <> (template_id IS NULL))", "Choose exactly one Sign document owner.")])]
pub struct SignDocument {
    #[field(char, required, size = 180)]
    pub name: Option<Arc<str>>,
    #[field(many2one, comodel = "res.company", required, ondelete = "restrict")]
    pub company_id: Option<RecId>,
    #[field(many2one, comodel = "sign.request", ondelete = "cascade")]
    pub request_id: Option<RecId>,
    #[field(many2one, comodel = "sign.template", ondelete = "cascade")]
    pub template_id: Option<RecId>,
    #[field(many2one, comodel = "ir.attachment", ondelete = "restrict", readonly)]
    pub source_attachment_id: Option<RecId>,
    #[field(char, readonly)]
    pub source_sha256: Option<Arc<str>>,
    #[field(json, readonly)]
    pub fields: Option<erp_sdk::serde_json::Value>,
    #[field(many2one, comodel = "ir.attachment", ondelete = "restrict", readonly)]
    pub sealed_attachment_id: Option<RecId>,
    #[field(char, readonly)]
    pub sealed_sha256: Option<Arc<str>>,
    #[field(char, readonly)]
    pub certificate_sha256: Option<Arc<str>>,
}

#[model(name = "sign.recipient", description = "Sign Recipient", order = "sequence, id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    keys = [key(name = "_recipient_role", fields = ["request_id", "role"], message = "Assign each Sign role once.")])]
pub struct SignRecipient {
    #[field(char, required, size = 180)]
    pub name: Option<Arc<str>>,
    #[field(char, required, size = 254)]
    pub email: Option<Arc<str>>,
    #[field(char, required, size = 48)]
    pub role: Option<Arc<str>>,
    #[field(integer, required)]
    pub sequence: i32,
    #[field(selection, selection = [("pending", "Pending"), ("invited", "Invited"), ("signed", "Signed"), ("declined", "Declined")], required, default = "pending")]
    pub state: Option<Arc<str>>,
    #[field(many2one, comodel = "sign.request", required, ondelete = "cascade")]
    pub request_id: Option<RecId>,
    #[field(many2one, comodel = "res.company", required, ondelete = "restrict")]
    pub company_id: Option<RecId>,
    #[field(char, groups = ".")]
    pub invitation_nonce: Option<Arc<str>>,
    #[field(char, groups = ".")]
    pub challenge_nonce: Option<Arc<str>>,
    #[field(bigint, groups = ".")]
    pub challenge_expires: BigInt,
    #[field(integer, groups = ".")]
    pub challenge_attempts: i32,
    #[field(integer, groups = ".")]
    pub challenge_count: i32,
    #[field(char, groups = ".")]
    pub session_hash: Option<Arc<str>>,
    #[field(bigint, groups = ".")]
    pub session_expires: BigInt,
    #[field(json, groups = ".")]
    pub field_values: Option<erp_sdk::serde_json::Value>,
}

#[model(name = "sign.evidence", description = "Sign Evidence", order = "id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"))]
pub struct SignEvidence {
    #[field(char, required)]
    pub name: Option<Arc<str>>,
    #[field(many2one, comodel = "sign.request", required, ondelete = "restrict")]
    pub request_id: Option<RecId>,
    #[field(many2one, comodel = "sign.recipient", ondelete = "restrict")]
    pub recipient_id: Option<RecId>,
    #[field(many2one, comodel = "res.company", required, ondelete = "restrict")]
    pub company_id: Option<RecId>,
    #[field(bigint, required)]
    pub occurred_epoch: BigInt,
    #[field(datetime, compute = "_compute_occurred_at")]
    pub occurred_at: Option<DateTime>,
    #[field(json)]
    pub details: Option<erp_sdk::serde_json::Value>,
}

/// The moment of a number of seconds since 1970, or nothing when it is not set.
fn moment(epoch: BigInt) -> Option<DateTime> {
    (epoch.get() > 0)
        .then(|| epoch.get().checked_mul(1_000_000))
        .flatten()
        .map(DateTime::from_micros)
}

fn validate_draft_fields(vals: &RawVals, creating: bool) -> Result<()> {
    let count = vals.iter().count();
    if count != vals.len()
        || !vals.iter().all(|(key, _)| {
            matches!(key, "name" | "validity_days") || (creating && key == "company_id")
        })
    {
        return Err(Error::access(
            "Use Sign actions to change request documents, recipients and state.",
        ));
    }
    if let Some(Cell::Int(days)) = vals.get("validity_days")
        && !(1..=90).contains(days)
    {
        return Err(Error::validation("Set validity between 1 and 90 days."));
    }
    Ok(())
}

#[methods(SignEvidence)]
impl SignEvidence {
    #[compute(depends = ["occurred_epoch"])]
    fn _compute_occurred_at(batch: &mut Batch<'_, SignEvidence>) -> Result<()> {
        for i in batch.indices() {
            let at = moment(batch.get(i, Self::OCCURRED_EPOCH)?);
            batch.set(i, Self::OCCURRED_AT, at)?;
        }
        Ok(())
    }
}

#[methods(SignRequest)]
impl SignRequest {
    #[compute(depends = ["expires_epoch"])]
    fn _compute_expires_at(batch: &mut Batch<'_, SignRequest>) -> Result<()> {
        for i in batch.indices() {
            let at = moment(batch.get(i, Self::EXPIRES_EPOCH)?);
            batch.set(i, Self::EXPIRES_AT, at)?;
        }
        Ok(())
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<SignRequest>,
        tx: &mut Transaction,
        vals: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let mut values = Vec::with_capacity(vals.len());
        for vals in vals {
            validate_draft_fields(&vals, true)?;
            let company = this
                .env()
                .company_id()?
                .ok_or_else(|| Error::access("Select a company."))?;
            if let Some(provided) = vals.get("company_id")
                && provided != &Cell::Id(company)
            {
                return Err(Error::access(
                    "Select the Sign company's active workspace first.",
                ));
            }
            values.push(
                vals.set_cell("sender_id", Cell::Id(this.env().uid()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("state", Cell::Str("draft".into())),
            );
        }
        let records = this
            .as_records()
            .with_env(this.env().without_default_overrides());
        sup.call(tx, &records, (values,)).await
    }

    #[method(override)]
    async fn copy(
        this: &RecordSet<SignRequest>,
        tx: &mut Transaction,
        default: Option<ValueMap>,
        _sup: Super,
    ) -> Result<Records> {
        if default.is_some_and(|values| !values.is_empty()) {
            return Err(Error::validation(
                "Duplicate a signing request without other values, then change the draft.",
            ));
        }
        let records = this.as_records();
        records.check_access(tx, Operation::Read).await?;
        let mut copies = Vec::with_capacity(records.len());
        for id in records.ids() {
            copies.push(crate::workflow::duplicate(tx, records.env(), id).await?);
        }
        records.browse(copies)
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<SignRequest>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        validate_draft_fields(&vals, false)?;
        this.as_records().check_access(tx, Operation::Write).await?;
        for id in this.as_records().ids() {
            crate::workflow::lock_draft(tx, id).await?;
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[method(override)]
    async fn unlink(this: &RecordSet<SignRequest>, tx: &mut Transaction, sup: Super) -> Result<()> {
        this.as_records()
            .check_access(tx, Operation::Unlink)
            .await?;
        for id in this.as_records().ids() {
            crate::workflow::lock_draft(tx, id).await?;
        }
        sup.call(tx, this.as_records(), ()).await
    }
}

#[methods(SignDocument)]
impl SignDocument {
    #[method(override)]
    async fn write(
        _this: &RecordSet<SignDocument>,
        _tx: &mut Transaction,
        _vals: RawVals,
        _sup: Super,
    ) -> Result<()> {
        Err(Error::access(
            "Only Sign workflows can change a signing document.",
        ))
    }
}

#[methods(SignTemplate)]
impl SignTemplate {
    #[method(override)]
    async fn copy(
        this: &RecordSet<SignTemplate>,
        tx: &mut Transaction,
        default: Option<ValueMap>,
        sup: Super,
    ) -> Result<Records> {
        let copies: Records = sup.call(tx, this.as_records(), (default,)).await?;
        for (source, copy) in this.as_records().ids().into_iter().zip(copies.ids()) {
            crate::workflow::copy_template_files(tx, source, copy).await?;
        }
        Ok(copies)
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<SignTemplate>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.iter().count() != vals.len()
            || vals
                .iter()
                .any(|(key, _)| !matches!(key, "name" | "active"))
        {
            return Err(Error::access(
                "The company and documents of a Sign template change only through Sign actions.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
}
