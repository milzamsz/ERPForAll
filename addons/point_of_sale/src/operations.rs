// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{checkout, finance, models::*, pricing, wire::*};
use erp_sdk::prelude::*;
use erp_sdk::{Context, Operation, serde_json::Value as J};

pub(crate) async fn business_date(row: &Records, tx: &mut Transaction) -> Result<Date> {
    let company = row.related(tx, "company_id").await?;
    let dates: std::collections::BTreeMap<i64, Date> =
        company.call(tx, "_business_dates", ()).await?;
    dates
        .get(&company.int()?)
        .copied()
        .ok_or_else(|| Error::invariant("Missing register company calendar."))
}

pub(crate) async fn scope(row: &Records, tx: &mut Transaction, manager: bool) -> Result<Env> {
    row.ensure_one()?;
    row.check_access(tx, Operation::Read).await?;
    let env = row.env();
    let group = if manager {
        "point_of_sale.group_manager"
    } else {
        "point_of_sale.group_cashier"
    };
    if !env.su() && !tx.has_group(env, group).await? {
        return Err(Error::access(
            "This POS operation requires an assigned retail role.",
        ));
    }
    let company = relation(row.cell(tx, "company_id").await?)?;
    if !env.su()
        && !tx
            .companies(env)
            .await?
            .iter()
            .any(|id| id.get() == company)
    {
        return Err(Error::access("Select the register company."));
    }
    Ok(env.with_context_replaced(Context::new().with_company_id(company)))
}

pub(crate) async fn return_env(receipt: &Records, tx: &mut Transaction) -> Result<Env> {
    let env = scope(receipt, tx, false).await?;
    if !env.su() && !tx.has_group(&env, "point_of_sale.group_returns").await? {
        return Err(Error::access(
            "Customer Service Returns access is required to refund a receipt.",
        ));
    }
    Ok(env)
}

pub(crate) async fn session_env(s: &Records, tx: &mut Transaction, manager: bool) -> Result<Env> {
    let env = scope(s, tx, manager).await?;
    if !manager
        && !env.su()
        && s.cell(tx, "cashier_id").await? != Cell::Id(env.uid())
        && !tx.has_group(&env, "point_of_sale.group_manager").await?
    {
        return Err(Error::access("This shift belongs to a different cashier."));
    }
    Ok(env)
}

pub(crate) async fn check_employee_assignment(
    session: &Records,
    tx: &mut Transaction,
    company: i64,
    cashier: i64,
) -> Result<()> {
    if let Cell::Id(id) = session.cell(tx, "employee_id").await? {
        let employee = session.env().records("hr.employee")?.browse([id])?;
        if employee.cell(tx, "company_id").await? != Cell::Id(company)
            || employee.cell(tx, "user_id").await? != Cell::Id(cashier)
        {
            return Err(invalid(
                "The employee must be linked to the scheduled cashier and company.",
            ));
        }
    }
    Ok(())
}

/// Updating this row makes two repeatable-read requests contend on the same row version,
/// including close vs. sale and return vs. another return.
pub(crate) async fn advance(s: &Records, tx: &mut Transaction) -> Result<()> {
    let elevated = s.sudo(true);
    elevated.lock_for_update(tx, true).await?;
    let Cell::Int(rev) = elevated.cell(tx, "revision").await? else {
        return Err(invalid("Missing session revision."));
    };
    elevated
        .write(
            tx,
            RawVals::new().set_cell(
                "revision",
                Cell::Int(
                    rev.checked_add(1)
                        .ok_or_else(|| invalid("Session revision overflow."))?,
                ),
            ),
        )
        .await
}
pub(crate) async fn state(s: &Records, tx: &mut Transaction) -> Result<String> {
    text(s.cell(tx, "state").await?)
}
pub(crate) fn response(j: J) -> Value {
    Value::Json(Arc::new(j))
}

#[methods(PosConfig, addon = "point_of_sale")]
impl PosConfig {
    #[method]
    #[rpc(effect=read)]
    async fn action_sessions(this: &RecordSet<PosConfig>, tx: &mut Transaction) -> Result<Value> {
        let c = this.ensure_one()?.as_records();
        scope(c, tx, false).await?;
        Ok(response(
            erp_sdk::serde_json::json!({"type":"ir.actions.act_window","name":"Register shifts","target":"current","res_model":"pos.session","views":[[false,"list"],[false,"form"]],"domain":[["config_id","=",c.int()?]],"context":{"default_config_id":c.int()?}}),
        ))
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_schedule(this: &RecordSet<PosConfig>, tx: &mut Transaction) -> Result<Value> {
        let c = this.ensure_one()?.as_records();
        scope(c, tx, true).await?;
        Ok(response(
            erp_sdk::serde_json::json!({"type":"ir.actions.act_window","name":"Schedule shift","target":"new","res_model":"pos.session","views":[[false,"form"]],"context":{"default_config_id":c.int()?}}),
        ))
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<PosConfig>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        this.as_records().check_access(tx, Operation::Write).await?;
        let binding_only = vals.len() == 1
            && (vals.contains("event_reader_ids") || vals.commands("event_reader_ids").is_some());
        let revision_only = vals.len() == 1 && vals.contains("revision") && this.env().su();
        if !binding_only && !revision_only {
            for register in this.as_records().iter() {
                if let Some(company) = vals.get("company_id")
                    && *company != register.cell(tx, "company_id").await?
                    && !register
                        .sudo(true)
                        .related(tx, "session_ids")
                        .await?
                        .is_empty()
                {
                    return Err(invalid(
                        "Create a new register when transferring operations to another company.",
                    ));
                }
                inactive_register(&register, tx).await?;
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[constrains(
        "company_id",
        "pricelist_id",
        "picking_type_id",
        "return_type_id",
        "journal_id",
        "sale_journal_id",
        "income_account_id",
        "difference_account_id",
        "cash_account_id",
        "cash_transfer_account_id",
        "product_ids"
    )]
    async fn _valid_setup(this: &RecordSet<PosConfig>, tx: &mut Transaction) -> Result<()> {
        for c in this.as_records().iter() {
            let company = relation(c.cell(tx, "company_id").await?)?;
            let currency = c
                .related(tx, "company_id")
                .await?
                .cell(tx, "currency_id")
                .await?;
            if c.related(tx, "pricelist_id")
                .await?
                .cell(tx, "currency_id")
                .await?
                != currency
            {
                return Err(invalid(
                    "Use a pricelist in the register company's currency.",
                ));
            }
            for f in [
                "picking_type_id",
                "return_type_id",
                "journal_id",
                "sale_journal_id",
                "pricelist_id",
            ] {
                let row = c.related(tx, f).await?;
                if matches!(row.cell(tx,"company_id").await?,Cell::Id(id) if id!=company) {
                    return Err(invalid(format!(
                        "The register and {f} must share a company."
                    )));
                }
            }
            if c.related(tx, "picking_type_id")
                .await?
                .cell(tx, "code")
                .await?
                != Cell::Str("outgoing".into())
                || c.related(tx, "return_type_id")
                    .await?
                    .cell(tx, "code")
                    .await?
                    != Cell::Str("incoming".into())
            {
                return Err(invalid(
                    "Choose an outgoing sales operation and an incoming returns operation.",
                ));
            }
            if c.related(tx, "journal_id").await?.cell(tx, "type").await?
                != Cell::Str("general".into())
                || c.related(tx, "sale_journal_id")
                    .await?
                    .cell(tx, "type")
                    .await?
                    != Cell::Str("sale".into())
            {
                return Err(invalid(
                    "Choose a general closing journal and a sales invoice journal.",
                ));
            }
            for f in [
                "income_account_id",
                "difference_account_id",
                "cash_account_id",
                "cash_transfer_account_id",
            ] {
                check_account(&c.related(tx, f).await?, tx, company).await?;
            }
        }
        Ok(())
    }
}
pub(crate) async fn check_account(
    account: &Records,
    tx: &mut Transaction,
    company: i64,
) -> Result<()> {
    if !matches!(account.cell(tx,"company_ids").await?,Cell::Ids(ids) if ids.iter().any(|r|r.get()==company))
    {
        return Err(invalid(
            "The posting account must belong to the register company.",
        ));
    }
    Ok(())
}

// A configuration update and a shift opening both change the register row. This
// serializes the check even when the two operations start in different snapshots.
async fn inactive_register(register: &Records, tx: &mut Transaction) -> Result<()> {
    advance(register, tx).await?;
    let open = Domain::condition("live_register_id", Operator::Eq, register.int()?)?;
    if register
        .env()
        .sudo(true)
        .records("pos.session")?
        .search_count(tx, &open, Some(1))
        .await?
        > 0
    {
        return Err(invalid(
            "Close the active shift before changing this register or its payment methods.",
        ));
    }
    Ok(())
}
#[methods(PosPaymentMethod, addon = "point_of_sale")]
impl PosPaymentMethod {
    #[method(override)]
    async fn write(
        this: &RecordSet<PosPaymentMethod>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        this.as_records().check_access(tx, Operation::Write).await?;
        for m in this.as_records().iter() {
            let c = m.related(tx, "config_id").await?;
            if let Some(v) = vals.get("config_id")
                && *v != Cell::Id(c.int()?)
            {
                return Err(invalid("Create a new method for a different register."));
            }
            inactive_register(&c, tx).await?;
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[constrains("account_id", "config_id", "kind", "active")]
    async fn _check_account(
        this: &RecordSet<PosPaymentMethod>,
        tx: &mut Transaction,
    ) -> Result<()> {
        for m in this.as_records().iter() {
            let c = m.related(tx, "config_id").await?;
            let company = relation(c.cell(tx, "company_id").await?)?;
            check_account(&m.related(tx, "account_id").await?, tx, company).await?;
            if m.cell(tx, "kind").await? == Cell::Str("voucher".into())
                && m.cell(tx, "active").await? == Cell::Bool(true)
            {
                check_voucher_account(&c, tx, &m).await?;
            }
            if m.cell(tx, "kind").await? == Cell::Str("cash".into())
                && m.cell(tx, "account_id").await? != c.cell(tx, "cash_account_id").await?
            {
                return Err(invalid("Use the register cash account for cash payments."));
            }
        }
        Ok(())
    }
}

pub(crate) async fn check_voucher_account(
    cfg: &Records,
    tx: &mut Transaction,
    method: &Records,
) -> Result<()> {
    let company = relation(cfg.cell(tx, "company_id").await?)?;
    let currency = relation(cfg.cell(tx, "currency_id").await?)?;
    let program = cfg.related(tx, "membership_program_id").await?;
    if program.is_empty() {
        return Err(invalid(
            "Select a membership program to accept or issue vouchers.",
        ));
    }
    let scoped = program.with_env(
        cfg.env()
            .with_context_replaced(Context::new().with_company_id(company)),
    );
    let expected: i64 = scoped
        .call(tx, "_pos_voucher_clearing_v1", (company, currency))
        .await?;
    if method.cell(tx, "account_id").await? != Cell::Id(expected) {
        return Err(invalid(
            "Use the program's voucher clearing account for this register company.",
        ));
    }
    Ok(())
}

pub(crate) async fn refund_voucher_method(cfg: &Records, tx: &mut Transaction) -> Result<Records> {
    let methods = cfg
        .env()
        .records("pos.payment.method")?
        .search(
            tx,
            &(Domain::field("config_id")?.eq(cfg.int()?)
                & Domain::field("kind")?.eq("voucher")
                & Domain::field("active")?.eq(true)),
        )
        .await?;
    if methods.len() != 1 {
        return Err(invalid(
            "Configure one active refund voucher method on this register.",
        ));
    }
    check_voucher_account(cfg, tx, &methods).await?;
    Ok(methods)
}
#[methods(PosSession, addon = "point_of_sale")]
impl PosSession {
    #[method(override)]
    async fn create(
        this: &RecordSet<PosSession>,
        tx: &mut Transaction,
        vals: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if !this.env().su()
            && !tx
                .has_group(this.env(), "point_of_sale.group_manager")
                .await?
        {
            return Err(Error::access("Only a POS manager may schedule shifts."));
        }
        let mut sanitized = Vec::new();
        for v in vals {
            let mut safe = RawVals::new();
            for f in [
                "name",
                "config_id",
                "cashier_id",
                "employee_id",
                "starts_at",
                "ends_at",
                "opening_cash",
                "company_id",
            ] {
                if let Some(c) = v.get(f) {
                    safe.insert(f.into(), c.clone());
                }
            }
            if safe.len() != v.len() {
                return Err(invalid(
                    "Schedule only the assignment, dates and opening cash. Operational totals are maintained by the shift.",
                ));
            }
            let Some(Cell::Id(cid)) = v.get("config_id") else {
                return Err(invalid("Select a register to schedule the shift."));
            };
            let cfg = this.env().records("pos.config")?.browse([*cid])?;
            let env = scope(&cfg, tx, true).await?;
            safe.insert(
                "company_id".into(),
                Cell::Id(
                    env.company_id()?
                        .ok_or_else(|| invalid("Missing register company."))?,
                ),
            );
            safe.insert("state".into(), Cell::Str("scheduled".into()));
            safe.insert("revision".into(), Cell::Int(0));
            sanitized.push(safe);
        }
        sup.call(
            tx,
            &this
                .as_records()
                .with_env(this.env().without_default_overrides()),
            (sanitized,),
        )
        .await
    }
    #[constrains("cashier_id", "employee_id", "company_id", "opening_cash")]
    async fn _check_assignment(this: &RecordSet<PosSession>, tx: &mut Transaction) -> Result<()> {
        for s in this.as_records().iter() {
            let company = relation(s.cell(tx, "company_id").await?)?;
            let user = s.related(tx, "cashier_id").await?;
            if !matches!(user.sudo(true).cell(tx,"company_ids").await?,Cell::Ids(ids) if ids.iter().any(|id|id.get()==company))
            {
                return Err(invalid(
                    "The cashier must have access to the register company.",
                ));
            }
            check_employee_assignment(&s, tx, company, user.int()?).await?;
            if amount(s.cell(tx, "opening_cash").await?)? < Decimal::ZERO {
                return Err(invalid("Opening cash must be nonnegative."));
            }
        }
        Ok(())
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_open(this: &RecordSet<PosSession>, tx: &mut Transaction) -> Result<()> {
        tx.savepoint(async |tx| {
            let s = this.ensure_one()?.as_records();
            let env = session_env(s, tx, false).await?;
            let s = s.with_env(env);
            advance(&s, tx).await?;
            if state(&s, tx).await? != "scheduled" {
                return Err(invalid("Open a scheduled session."));
            }
            let config = s.related(tx, "config_id").await?;
            let currency = s.related(tx, "currency_id").await?;
            let opening = amount(s.cell(tx, "opening_cash").await?)?;
            cash_amount(tx, &currency, &opening.to_string()).await?;
            config.lock_for_update(tx, true).await?;
            if config.cell(tx, "active").await? != Cell::Bool(true) {
                return Err(invalid("This register is archived."));
            }
            s.sudo(true)
                .write(
                    tx,
                    RawVals::new()
                        .set_cell("state", Cell::Str("open".into()))
                        .set_cell("live_register_id", Cell::Id(config.int()?)),
                )
                .await?;
            crate::events::append(tx, &s, crate::events::Fact::Opened).await
        })
        .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn cash_movement_v1(
        this: &RecordSet<PosSession>,
        tx: &mut Transaction,
        reason: String,
        delta: String,
    ) -> Result<i64> {
        tx.savepoint(async |tx| {
            let s = this.ensure_one()?.as_records();
            let env = session_env(s, tx, false).await?;
            let s = s.with_env(env.clone());
            let currency = s.related(tx, "currency_id").await?;
            let delta = cash_amount(tx, &currency, &delta).await?;
            advance(&s, tx).await?;
            if state(&s, tx).await? != "open"
                || delta.is_zero()
                || reason.trim().is_empty()
                || reason.len() > 256
            {
                return Err(invalid(
                    "Enter a cash amount and a reason on an open shift.",
                ));
            }
            let movement = env
                .sudo(true)
                .records("pos.cash.event")?
                .create(
                    tx,
                    vec![
                        RawVals::new()
                            .set_cell("session_id", Cell::Id(s.int()?))
                            .set_cell("user_id", Cell::Id(env.uid()))
                            .set_cell("amount", Cell::Decimal(delta))
                            .set_cell("name", Cell::Str(reason.trim().into())),
                    ],
                )
                .await?
                .int()?;
            crate::events::append(tx, &s, crate::events::Fact::CashMoved(movement)).await?;
            Ok(movement)
        })
        .await
    }
    #[method]
    async fn _pos_before_close_v1(
        this: &RecordSet<PosSession>,
        tx: &mut Transaction,
    ) -> Result<()> {
        if crate::replay::has_pending(this.ensure_one()?.as_records(), tx).await? {
            return Err(invalid(
                "Finish the pending offline receipt batch before closing the shift.",
            ));
        }
        Ok(())
    }
    #[method]
    #[rpc(effect=write)]
    async fn close_v1(
        this: &RecordSet<PosSession>,
        tx: &mut Transaction,
        counted: String,
        note: String,
    ) -> Result<()> {
        let s = this.ensure_one()?.as_records();
        session_env(s, tx, false).await?;
        let currency = s.related(tx, "currency_id").await?;
        let counted = cash_amount(tx, &currency, &counted).await?;
        tx.savepoint(async |tx| {
            finance::close(this.ensure_one()?.as_records(), tx, counted, &note).await
        })
        .await
    }
    #[method]
    #[rpc(effect=read)]
    async fn quote_v1(
        this: &RecordSet<PosSession>,
        tx: &mut Transaction,
        payload: String,
    ) -> Result<Value> {
        let s = this.ensure_one()?.as_records();
        let e = session_env(s, tx, false).await?;
        let s = s.with_env(e);
        if state(&s, tx).await? != "open" {
            return Err(invalid("Quote on an open shift."));
        }
        let c = Cart::parse(&payload)?;
        Ok(response(pricing::public_quote(
            pricing::quote(&s, tx, &c.0, None).await?,
        )?))
    }
    #[method]
    #[rpc(effect=write)]
    async fn submit_v1(
        this: &RecordSet<PosSession>,
        tx: &mut Transaction,
        payload: String,
    ) -> Result<Value> {
        let c = Cart::parse(&payload)?;
        tx.savepoint(async |tx| {
            checkout::submit(this.ensure_one()?.as_records(), tx, &c.0)
                .await
                .map(response)
        })
        .await
    }
    /// Catalog protocol with frozen, customer-selectable kit components for capable terminals.
    #[method]
    #[rpc(effect=write)]
    async fn catalog_v2(
        this: &RecordSet<PosSession>,
        tx: &mut Transaction,
        previous_id: Option<i64>,
    ) -> Result<Value> {
        let s = this.ensure_one()?.as_records();
        let env = session_env(s, tx, false).await?;
        let s = s.with_env(env);
        if state(&s, tx).await? != "open" {
            return Err(invalid("Refresh the catalog from an open shift."));
        }
        pricing::catalog(&s, tx, previous_id, true)
            .await
            .map(response)
    }
    #[method]
    #[rpc(effect=write)]
    async fn catalog_v1(this: &RecordSet<PosSession>, tx: &mut Transaction) -> Result<Value> {
        let s = this.ensure_one()?.as_records();
        let env = session_env(s, tx, false).await?;
        let s = s.with_env(env);
        if state(&s, tx).await? != "open" {
            return Err(invalid("Download the catalog from an open register."));
        }
        pricing::catalog(&s, tx, None, false).await.map(response)
    }
    #[method]
    #[rpc(effect=write)]
    async fn catalog_changes_v1(
        this: &RecordSet<PosSession>,
        tx: &mut Transaction,
        previous_id: i64,
    ) -> Result<Value> {
        let s = this.ensure_one()?.as_records();
        let env = session_env(s, tx, false).await?;
        let s = s.with_env(env);
        if state(&s, tx).await? != "open" {
            return Err(invalid("Refresh the catalog from an open shift."));
        }
        pricing::catalog(&s, tx, Some(previous_id), false)
            .await
            .map(response)
    }
}
