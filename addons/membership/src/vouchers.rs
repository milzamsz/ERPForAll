// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{
    ledger::*,
    models::{Program, Voucher},
    policy,
};
use erp_sdk::prelude::*;

pub(crate) fn code(prefix: &str) -> Result<String> {
    let random = erp_sdk::auth::random_uuid_text()
        .map_err(|_| Error::invariant("Cannot generate a unique benefit code."))?;
    Ok(format!(
        "{prefix}-{}",
        random.replace('-', "").to_uppercase()
    ))
}
pub(crate) async fn issue(
    tx: &mut Transaction,
    program: &Records,
    amount: Decimal,
    card: Option<i64>,
) -> Result<Records> {
    if amount <= Decimal::ZERO {
        return Err(Error::validation("Enter a positive voucher value."));
    }
    let currency = program.related(tx, "currency_id").await?;
    let increment = num(tx, &currency, "rounding").await?;
    if increment <= Decimal::ZERO || amount % increment != Decimal::ZERO {
        return Err(Error::validation(
            "Voucher value must follow the currency rounding.",
        ));
    }
    let days = integer(tx, program, "voucher_days").await?;
    let voucher_code = code("V")?;
    let suffix = &voucher_code[voucher_code.len() - 8..];
    let mut vals = RawVals::new()
        .set_cell("program_id", Cell::Id(program.int()?))
        .set_cell("name", Cell::Str(format!("Voucher · {suffix}").into()))
        .set_cell("bearer_code", Cell::Str(voucher_code.into()))
        .set_cell("currency_id", Cell::Id(currency.int()?))
        .set_cell("issued", Cell::Decimal(amount))
        .set_cell("balance", Cell::Decimal(amount));
    if let Some(id) = card {
        vals = vals.set_cell("card_id", Cell::Id(id));
    }
    if days > 0 {
        let expires = day(tx, program)
            .await?
            .days()
            .checked_add(days)
            .ok_or_else(|| Error::validation("Invalid voucher period."))?;
        vals = vals.set_cell("expires", Cell::Date(Date::from_days(expires)));
    }
    program
        .env()
        .records("membership.voucher")?
        .create(tx, vec![vals])
        .await
}
async fn usable(tx: &mut Transaction, v: &Records, p: &Records, amount: Decimal) -> Result<()> {
    let today = day(tx, p).await?;
    if matches!(v.cell(tx,"expires").await?,Cell::Date(end) if end<today) {
        return Err(Error::validation("Voucher has expired."));
    }
    if amount <= Decimal::ZERO || amount > num(tx, v, "balance").await? {
        return Err(Error::validation(
            "Insufficient voucher balance or invalid amount.",
        ));
    }
    let currency = p.related(tx, "currency_id").await?;
    let increment = num(tx, &currency, "rounding").await?;
    if increment <= Decimal::ZERO || amount % increment != Decimal::ZERO {
        return Err(Error::validation(
            "Voucher amount must follow the program currency rounding.",
        ));
    }
    Ok(())
}
async fn current(tx: &mut Transaction, v: &Records) -> Result<bool> {
    Ok(matches!(v.cell(tx,"reserve_until").await?,Cell::DateTime(t) if t>DateTime::now()))
}
async fn owns(tx: &mut Transaction, v: &Records, reference: &str) -> Result<bool> {
    Ok(
        v.cell(tx, "reservation").await? == Cell::Str(reference.into())
            && v.cell(tx, "holder_company_id").await? == Cell::Id(company(v.env())?)
            && v.cell(tx, "holder_id").await? == Cell::Id(v.env().uid()),
    )
}
fn release() -> RawVals {
    RawVals::new()
        .set_cell("reserve_until", Cell::Null)
        .set_cell("reservation", Cell::Null)
        .set_cell("holder_company_id", Cell::Null)
        .set_cell("holder_id", Cell::Null)
        .set_cell("reserved_amount", Cell::Decimal(Decimal::ZERO))
}
/// Take a voucher back that still has its whole value, so that its points can be returned.
pub(crate) async fn withdraw(tx: &mut Transaction, v: &Records, program: &Records) -> Result<()> {
    v.lock_for_update(tx, true).await?;
    let today = day(tx, program).await?;
    if num(tx, v, "balance").await? != num(tx, v, "issued").await?
        || matches!(v.cell(tx,"expires").await?,Cell::Date(end) if end<today)
        || current(tx, v).await?
    {
        return Err(Error::validation(
            "This voucher was used, has expired or is reserved at a checkout. Only an unused voucher can be exchanged back for points.",
        ));
    }
    v.write(
        tx,
        release().set_cell("balance", Cell::Decimal(Decimal::ZERO)),
    )
    .await
}

#[methods(Voucher, addon = "membership")]
impl Voucher {
    /// The POS receipt may reveal the code once it has matched an authorized issuance.
    #[method]
    async fn _pos_issued_code_v1(
        this: &RecordSet<Voucher>,
        tx: &mut Transaction,
        receipt: String,
    ) -> Result<String> {
        // Issuance entries are immutable. Receipt reads can run in a READ ONLY transaction.
        let (v, program) = scoped_record(tx, this.as_records()).await?;
        for kind in ["refund_voucher", "point_voucher"] {
            if let Some(entry) = previous(tx, &program, kind, &receipt).await?
                && entry.cell(tx, "voucher_id").await? == Cell::Id(v.int()?)
                && (this.env().su()
                    || entry.cell(tx, "create_uid").await? == Cell::Id(this.env().uid())
                    || tx
                        .has_group(this.env(), "membership.group_member_service")
                        .await?)
            {
                if let Cell::Str(code) = v.cell(tx, "bearer_code").await? {
                    return Ok(code.to_string());
                }
                return Err(Error::invariant("The issued voucher has no code."));
            }
        }
        Err(Error::access(
            "Only the issuing cashier or member services desk may retrieve the code for this receipt.",
        ))
    }

    /// One live reservation per voucher, bound to the authenticated cashier and operating company.
    #[method]
    #[rpc(effect=write,model)]
    async fn reserve_v1(
        this: &RecordSet<Voucher>,
        tx: &mut Transaction,
        code: String,
        reference: String,
        amount: String,
    ) -> Result<i64> {
        let amount = Decimal::from_str_exact(&amount)
            .map_err(|_| Error::validation("Provide an exact decimal voucher amount."))?;
        policy::key(&reference)?;
        if code.len() > 64 || code.is_empty() {
            return Err(Error::validation("Enter the voucher code."));
        }
        check_operator(tx, this.env()).await?;
        let candidates = elevated(this.env())
            .records("membership.voucher")?
            .search(tx, &Domain::field("bearer_code")?.eq(code))
            .await?;
        if candidates.is_empty() {
            return Err(Error::validation("Voucher unavailable."));
        }
        let candidate = this
            .env()
            .records("membership.voucher")?
            .browse(candidates.ids())?;
        let (v, p) = locked(tx, &candidate).await?;
        usable(tx, &v, &p, amount).await?;
        if current(tx, &v).await? {
            if !owns(tx, &v, &reference).await? {
                return Err(Error::validation(
                    "Voucher is reserved at another checkout.",
                ));
            }
            if num(tx, &v, "reserved_amount").await? != amount {
                return Err(mismatch());
            }
            return v.int();
        }
        let until = DateTime::from_micros(DateTime::now().micros() + 15 * 60 * 1_000_000);
        v.write(
            tx,
            RawVals::new()
                .set_cell("reservation", Cell::Str(reference.into()))
                .set_cell("holder_id", Cell::Id(v.env().uid()))
                .set_cell("holder_company_id", Cell::Id(company(v.env())?))
                .set_cell("reserve_until", Cell::DateTime(until))
                .set_cell("reserved_amount", Cell::Decimal(amount)),
        )
        .await?;
        v.int()
    }
    #[method]
    #[rpc(effect=write)]
    async fn release_v1(
        this: &RecordSet<Voucher>,
        tx: &mut Transaction,
        reference: String,
    ) -> Result<()> {
        policy::key(&reference)?;
        let (v, _) = locked(tx, this.as_records()).await?;
        if current(tx, &v).await? && !owns(tx, &v, &reference).await? {
            return Err(Error::access(
                "Only the reserving cashier may release this voucher.",
            ));
        }
        v.write(tx, release()).await
    }
    #[method]
    async fn _pos_consume_v1(
        this: &RecordSet<Voucher>,
        tx: &mut Transaction,
        receipt: String,
        reservation: String,
        amount: Decimal,
        currency_id: i64,
    ) -> Result<i64> {
        policy::key(&reservation)?;
        let (v, p) = locked(tx, this.as_records()).await?;
        check_currency(tx, &p, currency_id).await?;
        if let Some(row) =
            previous_scoped(tx, &p, "voucher_spend", &receipt, Some(v.int()?)).await?
        {
            if row.cell(tx, "voucher_id").await? != Cell::Id(v.int()?)
                || num(tx, &row, "amount").await? != amount
                || row.cell(tx, "reservation").await? != Cell::Str(reservation.as_str().into())
            {
                return Err(mismatch());
            }
            return row.int();
        }
        usable(tx, &v, &p, amount).await?;
        if !current(tx, &v).await?
            || !owns(tx, &v, &reservation).await?
            || num(tx, &v, "reserved_amount").await? != amount
        {
            return Err(Error::validation(
                "Reserve this amount online before tendering the voucher.",
            ));
        }
        let left = num(tx, &v, "balance").await? - amount;
        v.write(tx, release().set_cell("balance", Cell::Decimal(left)))
            .await?;
        let vals = RawVals::new()
            .set_cell("voucher_id", Cell::Id(v.int()?))
            .set_cell("card_id", v.cell(tx, "card_id").await?)
            .set_cell("reservation", Cell::Str(reservation.into()))
            .set_cell("amount", Cell::Decimal(amount))
            .set_cell("settlement_value", Cell::Decimal(-amount));
        record(tx, &p, "voucher_spend", &receipt, vals).await?.int()
    }
    #[method]
    async fn _pos_restore_v1(
        this: &RecordSet<Voucher>,
        tx: &mut Transaction,
        refund_receipt: String,
        original_receipt: String,
        amount: Decimal,
        currency_id: i64,
    ) -> Result<i64> {
        let (v, p) = return_scope(tx, this.as_records()).await?;
        check_currency(tx, &p, currency_id).await?;
        let original = previous_scoped(tx, &p, "voucher_spend", &original_receipt, Some(v.int()?))
            .await?
            .ok_or_else(|| {
                Error::validation("Original voucher payment does not exist in this company.")
            })?;
        if original.cell(tx, "voucher_id").await? != Cell::Id(v.int()?) {
            return Err(mismatch());
        }
        if let Some(prior) =
            previous_scoped(tx, &p, "voucher_restore", &refund_receipt, Some(v.int()?)).await?
        {
            if prior.cell(tx, "source_id").await? != Cell::Id(original.int()?)
                || num(tx, &prior, "amount").await? != amount
            {
                return Err(mismatch());
            }
            return prior.int();
        }
        let max =
            num(tx, &original, "amount").await? - used(tx, &original, "voucher_restore").await?;
        let currency = p.related(tx, "currency_id").await?;
        let increment = num(tx, &currency, "rounding").await?;
        if amount <= Decimal::ZERO
            || amount > max
            || increment <= Decimal::ZERO
            || amount % increment != Decimal::ZERO
        {
            return Err(Error::validation(
                "Restore a valid amount up to the original voucher tender.",
            ));
        }
        // A returned payment is spendable again. Expire only the old unused balance before
        // refreshing validity on the restored funds, using the program's current policy.
        let today = day(tx, &p).await?;
        if matches!(v.cell(tx,"expires").await?,Cell::Date(end) if end<today) {
            crate::expiry::expire_voucher(tx, &v, &p).await?;
            let days = integer(tx, &p, "voucher_days").await?;
            let new_end = if days == 0 {
                Cell::Null
            } else {
                Cell::Date(Date::from_days(
                    today
                        .days()
                        .checked_add(days)
                        .ok_or_else(|| Error::validation("Invalid voucher validity."))?,
                ))
            };
            v.write(tx, RawVals::new().set_cell("expires", new_end))
                .await?;
        }
        let restored = num(tx, &v, "balance")
            .await?
            .checked_add(amount)
            .ok_or_else(|| Error::validation("Voucher amount overflow."))?;
        v.write(
            tx,
            RawVals::new().set_cell("balance", Cell::Decimal(restored)),
        )
        .await?;
        let vals = RawVals::new()
            .set_cell("source_id", Cell::Id(original.int()?))
            .set_cell("voucher_id", Cell::Id(v.int()?))
            .set_cell("card_id", v.cell(tx, "card_id").await?)
            .set_cell("amount", Cell::Decimal(amount))
            .set_cell("settlement_value", Cell::Decimal(amount));
        record(tx, &p, "voucher_restore", &refund_receipt, vals)
            .await?
            .int()
    }
}

#[methods(Program, addon = "membership")]
impl Program {
    /// A till may check its own voucher clearing account without exposing accounting profiles.
    #[method]
    async fn _pos_voucher_clearing_v1(
        this: &RecordSet<Program>,
        tx: &mut Transaction,
        company_id: i64,
        currency_id: i64,
    ) -> Result<i64> {
        let program = this.ensure_one()?.as_records();
        check_operator(tx, this.env()).await?;
        if company(this.env())? != company_id {
            return Err(Error::access(
                "Check voucher clearing in the active register company.",
            ));
        }
        // Returned vouchers need this account also after the program was archived or the store left
        // it. Reserving, spending and issuing a voucher check that themselves.
        let program = program.with_env(elevated(this.env()));
        check_currency(tx, &program, currency_id).await?;
        let finance =
            crate::settlement::profile(tx, program.env(), program.int()?, company_id).await?;
        let account = finance.related(tx, "voucher_clearing_id").await?;
        if !matches!(account.cell(tx,"company_ids").await?,Cell::Ids(ids) if ids.iter().any(|id|id.get()==company_id))
        {
            return Err(Error::validation(
                "The voucher clearing account must belong to the register company.",
            ));
        }
        account.int()
    }

    #[method]
    async fn _pos_issue_refund_v1(
        this: &RecordSet<Program>,
        tx: &mut Transaction,
        receipt: String,
        amount: Decimal,
        currency_id: i64,
        card_id: Option<i64>,
    ) -> Result<i64> {
        let p = this.as_records();
        p.ensure_one()?;
        p.check_access(tx, erp_sdk::Operation::Read).await?;
        let p = p.with_env(elevated(p.env()));
        admit(tx, this.env(), &p).await?;
        check_currency(tx, &p, currency_id).await?;
        if let Some(i) = card_id {
            let card = this.env().records("membership.card")?.browse([i])?;
            card.check_access(tx, erp_sdk::Operation::Read).await?;
            if card.cell(tx, "program_id").await? != Cell::Id(p.int()?) {
                return Err(mismatch());
            }
        }
        p.lock_for_update(tx, true).await?;
        if let Some(old) = previous(tx, &p, "refund_voucher", &receipt).await? {
            if num(tx, &old, "amount").await? != amount
                || old.cell(tx, "card_id").await? != card_id.map_or(Cell::Null, Cell::Id)
            {
                return Err(mismatch());
            }
            return id(tx, &old, "voucher_id").await;
        }
        let voucher = issue(tx, &p, amount, card_id).await?;
        let vals = RawVals::new()
            .set_cell("card_id", card_id.map_or(Cell::Null, Cell::Id))
            .set_cell("voucher_id", Cell::Id(voucher.int()?))
            .set_cell("amount", Cell::Decimal(amount))
            .set_cell("settlement_value", Cell::Decimal(amount));
        record(tx, &p, "refund_voucher", &receipt, vals).await?;
        voucher.int()
    }
}
