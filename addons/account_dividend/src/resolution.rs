// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_addon_base::money::RoundingTable;
use erp_sdk::money::Increment;

const CONTROLLED: &[&str] = &[
    "state",
    "register_id",
    "submitted_by_id",
    "approved_by_id",
    "move_id",
    "reversal_id",
    "line_ids",
    "group_amount",
    "external_amount",
    "tax_amount",
    "net_amount",
];

fn protect(vals: &RawVals) -> Result<()> {
    if vals.commands("line_ids").is_some() || CONTROLLED.iter().any(|name| vals.contains(name)) {
        return Err(Error::validation(
            "Use the dividend actions to change status, entitlements or journals.",
        ));
    }
    Ok(())
}

pub(crate) async fn increment(env: &Env, tx: &mut Transaction, currency: i64) -> Result<Increment> {
    let id = RecId::from_real(currency)
        .ok_or_else(|| Error::validation("Set the issuing company's currency."))?;
    Ok(RoundingTable::load(env, tx, &[id])
        .await?
        .get(id)?
        .increment()
        .clone())
}

pub(crate) async fn amount(record: &Records, tx: &mut Transaction, field: &str) -> Result<Decimal> {
    match record.cell(tx, field).await? {
        Cell::Decimal(d) => Ok(d),
        _ => Err(Error::validation(format!(
            "Missing dividend amount: {field}."
        ))),
    }
}

pub(crate) async fn state(record: &Records, tx: &mut Transaction) -> Result<Arc<str>> {
    record.int()?;
    lock(tx, record, Operation::Write, false).await?;
    match record.cell(tx, "state").await? {
        Cell::Str(s) => Ok(s),
        _ => Err(Error::invariant("Missing dividend state.")),
    }
}

async fn submit(tx: &mut Transaction, record: &Records) -> Result<()> {
    let id = record.int()?;
    let env = record.env();
    if state(record, tx).await?.as_ref() != "draft" {
        return Err(Error::user("Only a draft can be submitted."));
    }
    let company = record.related(tx, "company_id").await?.int()?;
    register::serialize(tx, env, company).await?;
    let Cell::Date(day) = record.cell(tx, "record_date").await? else {
        return Err(Error::validation("A record date is required."));
    };
    let register = register::effective(tx, env, company, day)
        .await?
        .ok_or_else(|| Error::user("Confirm a register effective on or before the record date."))?;
    let owners = register::owners(tx, env, register).await?;
    register::validate_links(tx, register).await?;
    let currency = record.related(tx, "currency_id").await?.int()?;
    let step = increment(env, tx, currency).await?;
    let gross = amount(record, tx, "gross_amount").await?;
    let mut lines = Vec::with_capacity(owners.len());
    let mut tax = Decimal::ZERO;
    let mut group = Decimal::ZERO;
    for part in allocation::allocate(&owners, gross, &step)? {
        let owner = part.owner;
        tax += part.tax;
        if owner.company.is_some() {
            group += part.gross;
        }
        lines.push(
            RawVals::new()
                .set_cell("dividend_id", Cell::Id(id))
                .set_cell("partner_id", Cell::Id(owner.partner))
                .set_cell(
                    "holder_company_id",
                    owner.company.map_or(Cell::Null, Cell::Id),
                )
                .set_cell("percentage", Cell::Decimal(owner.share))
                .set_cell("withholding_pct", Cell::Decimal(owner.withholding))
                .set_cell("currency_id", Cell::Id(currency))
                .set_cell("gross_amount", Cell::Decimal(part.gross))
                .set_cell("tax_amount", Cell::Decimal(part.tax))
                .set_cell("net_amount", Cell::Decimal(part.gross - part.tax)),
        );
    }
    // Only derived rows use elevated rights. The caller can read but cannot create them.
    env.without_default_overrides()
        .sudo(true)
        .records("account.dividend.line")?
        .create(tx, lines)
        .await?;
    transition(
        tx,
        record,
        RawVals::new()
            .set_cell("state", Cell::Str("review".into()))
            .set_cell("submitted_by_id", Cell::Id(env.uid()))
            .set_cell("register_id", Cell::Id(register))
            .set_cell("tax_amount", Cell::Decimal(tax))
            .set_cell("net_amount", Cell::Decimal(gross - tax))
            .set_cell("group_amount", Cell::Decimal(group))
            .set_cell("external_amount", Cell::Decimal(gross - group)),
    )
    .await?;
    if env.registry().model("approval.workflow").is_some() {
        let _: bool = env
            .records("approval.request.view")?
            .call(
                tx,
                "_native_submit",
                (
                    record.model_name().to_owned(),
                    id,
                    format!("Dividend resolution #{id}"),
                    "account.group_account_manager".to_owned(),
                    0_i64,
                ),
            )
            .await?;
    }
    Ok(())
}

#[methods(Dividend, addon = "account_dividend")]
impl Dividend {
    #[compute(depends=["state"],depends_context=["uid","allowed_company_ids"])]
    async fn _approval_visible(
        this: &RecordSet<Dividend>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Dividend>,
    ) -> Result<()> {
        let source = this.as_records();
        let visible: Vec<i64> = if this.env().registry().model("approval.workflow").is_some() {
            this.env()
                .records("approval.request.view")?
                .call(
                    tx,
                    "_native_visible",
                    (source.model_name().to_owned(), source.ids()),
                )
                .await?
        } else {
            Vec::new()
        };
        for (i, id) in source.rec_ids().iter().enumerate() {
            out.set(
                i,
                Dividend::APPROVAL_VISIBLE,
                visible.binary_search(&id.get()).is_ok(),
            )?;
        }
        Ok(())
    }

    #[method]
    #[rpc(effect=read)]
    async fn action_approval_history(
        this: &RecordSet<Dividend>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let source = this.as_records();
        if this.env().registry().model("approval.workflow").is_none() {
            return Err(Error::validation(
                "Enable shared reviews before opening approval history.",
            ));
        }
        this.env()
            .records("approval.request.view")?
            .call(
                tx,
                "_native_open",
                (source.model_name().to_owned(), source.int()?),
            )
            .await
    }

    #[method(override)]
    async fn default_get(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        default_company(this.as_records(), tx, names, sup).await
    }
    #[method(override)]
    async fn create(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut vals_list {
            protect(vals)?;
            vals.insert("state".into(), Cell::Str("draft".into()));
            for field in [
                "register_id",
                "submitted_by_id",
                "approved_by_id",
                "move_id",
                "reversal_id",
            ] {
                vals.insert(field.into(), Cell::Null);
            }
            for field in [
                "group_amount",
                "external_amount",
                "tax_amount",
                "net_amount",
            ] {
                vals.insert(field.into(), Cell::Decimal(Decimal::ZERO));
            }
            vals.insert_commands("line_ids".into(), Vec::new());
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !internal(tx, this.as_records()) {
            protect(&vals)?;
            drafts(tx, this.as_records(), Operation::Write, false).await?;
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Self>, tx: &mut Transaction, sup: Super) -> Result<()> {
        drafts(tx, this.as_records(), Operation::Unlink, false).await?;
        sup.call(tx, this.as_records(), ()).await
    }
    #[method]
    #[rpc(effect=write)]
    pub async fn action_submit(this: &RecordSet<Self>, tx: &mut Transaction) -> Result<()> {
        tx.savepoint(async |tx| submit(tx, this.as_records()).await)
            .await
    }
    #[method]
    #[rpc(effect=write)]
    pub async fn action_return(this: &RecordSet<Self>, tx: &mut Transaction) -> Result<()> {
        return_to_draft(this.as_records(), tx, true).await
    }
    #[method]
    #[rpc(effect=write)]
    pub async fn action_approve(this: &RecordSet<Self>, tx: &mut Transaction) -> Result<()> {
        let record = this.as_records();
        if this.env().registry().model("approval.workflow").is_some()
            && this
                .env()
                .records("approval.request.view")?
                .call::<_, bool>(
                    tx,
                    "_native_decide",
                    (
                        record.model_name().to_owned(),
                        record.int()?,
                        true,
                        String::new(),
                    ),
                )
                .await?
        {
            return Ok(());
        }
        approve_resolution(record, tx).await
    }
    #[method]
    async fn _approval_apply(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        step: i64,
        approve: bool,
        _reason: String,
    ) -> Result<()> {
        if step != 1 {
            return Err(Error::validation("Invalid dividend review stage."));
        }
        if approve {
            approve_resolution(this.as_records(), tx).await
        } else {
            manager(this.env(), tx).await?;
            if state(this.as_records(), tx).await?.as_ref() != "review" {
                return Err(Error::validation(
                    "Only a submitted dividend can be declined.",
                ));
            }
            return_to_draft(this.as_records(), tx, false).await
        }
    }
    #[method]
    #[rpc(effect=write)]
    pub async fn action_post(this: &RecordSet<Self>, tx: &mut Transaction) -> Result<()> {
        tx.savepoint(async |tx| posting::post(tx, this.as_records()).await)
            .await
    }
    #[method]
    #[rpc(effect=write)]
    pub async fn action_reverse(this: &RecordSet<Self>, tx: &mut Transaction) -> Result<()> {
        tx.savepoint(async |tx| posting::reverse(tx, this.as_records()).await)
            .await
    }
    #[compute(depends=["register_id","gross_amount","record_date","state"],depends_context=["uid","allowed_company_ids"])]
    async fn _compute_exposure(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Self>,
    ) -> Result<()> {
        let registers = this.mapped(tx, Self::REGISTER_ID).await?;
        let days = this.mapped(tx, Self::RECORD_DATE).await?;
        let amounts = this.mapped(tx, Self::GROSS_AMOUNT).await?;
        for (i, ((register, day), gross)) in
            registers.into_iter().zip(days).zip(amounts).enumerate()
        {
            let report = if let (Some(register), Some(day)) = (register, day) {
                Some(
                    analysis::describe(this.env(), tx, register.get(), day, gross)
                        .await?
                        .into(),
                )
            } else {
                None
            };
            out.set(i, Self::EXPOSURE, report)?;
        }
        Ok(())
    }
}

async fn return_to_draft(record: &Records, tx: &mut Transaction, withdraw: bool) -> Result<()> {
    tx.savepoint(async |tx| {
        let status = state(record, tx).await?;
        if status.as_ref() != "review" && status.as_ref() != "approved" {
            return Err(Error::user(
                "Only an unposted review or approval can return to draft.",
            ));
        }
        if status.as_ref() == "approved" {
            manager(record.env(), tx).await?;
        }
        if withdraw && record.env().registry().model("approval.workflow").is_some() {
            let _: bool = record
                .env()
                .records("approval.request.view")?
                .call(
                    tx,
                    "_native_cancel",
                    (
                        record.model_name().to_owned(),
                        record.int()?,
                        "Dividend returned to draft".to_owned(),
                    ),
                )
                .await?;
        }
        let lines = record.related(tx, "line_ids").await?;
        lines
            .with_env(record.env().without_default_overrides().sudo(true))
            .unlink(tx)
            .await?;
        let mut vals = RawVals::new().set_cell("state", Cell::Str("draft".into()));
        for field in ["register_id", "submitted_by_id", "approved_by_id"] {
            vals.insert(field.into(), Cell::Null);
        }
        for field in [
            "group_amount",
            "external_amount",
            "tax_amount",
            "net_amount",
        ] {
            vals.insert(field.into(), Cell::Decimal(Decimal::ZERO));
        }
        transition(tx, record, vals).await
    })
    .await
}

async fn approve_resolution(record: &Records, tx: &mut Transaction) -> Result<()> {
    manager(record.env(), tx).await?;
    if state(record, tx).await?.as_ref() != "review" {
        return Err(Error::user(
            "Submit the dividend for review before approval.",
        ));
    }
    let approver = record.env().uid();
    if record.cell(tx, "submitted_by_id").await? == Cell::Id(approver) {
        return Err(Error::access(
            "A different person must approve the dividend.",
        ));
    }
    transition(
        tx,
        record,
        RawVals::new()
            .set_cell("state", Cell::Str("approved".into()))
            .set_cell("approved_by_id", Cell::Id(approver)),
    )
    .await
}
