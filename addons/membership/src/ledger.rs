// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{models::Card, policy};
use erp_sdk::Operation;
use erp_sdk::prelude::*;

pub(crate) async fn num(tx: &mut Transaction, rec: &Records, f: &str) -> Result<Decimal> {
    match rec.cell(tx, f).await? {
        Cell::Decimal(d) => Ok(d),
        Cell::Int(i) => Ok(Decimal::from(i)),
        Cell::Null => Ok(Decimal::ZERO),
        _ => Err(Error::invariant(format!("Invalid numeric field {f}."))),
    }
}
pub(crate) async fn integer(tx: &mut Transaction, rec: &Records, f: &str) -> Result<i32> {
    match rec.cell(tx, f).await? {
        Cell::Int(i) => Ok(i),
        Cell::Null => Ok(0),
        _ => Err(Error::invariant(format!("Invalid integer field {f}."))),
    }
}
pub(crate) async fn id(tx: &mut Transaction, rec: &Records, f: &str) -> Result<i64> {
    if let Cell::Id(i) = rec.cell(tx, f).await? {
        Ok(i)
    } else {
        Err(Error::validation(format!("Select {f}.")))
    }
}
pub(crate) fn company(env: &Env) -> Result<i64> {
    env.company_id()?
        .ok_or_else(|| Error::validation("Select the operating company."))
}
pub(crate) fn elevated(env: &Env) -> Env {
    env.with_context_replaced(erp_sdk::Context::new())
        .without_default_overrides()
        .sudo(true)
}
pub(crate) async fn day(tx: &mut Transaction, program: &Records) -> Result<Date> {
    let Cell::Str(zone) = program.cell(tx, "timezone").await? else {
        return Err(Error::validation("Set the program time zone."));
    };
    Date::context_today(&zone)
}
pub(crate) async fn check_operator(tx: &mut Transaction, env: &Env) -> Result<()> {
    if !env.su()
        && !tx
            .has_group(env, "membership.group_member_operator")
            .await?
    {
        return Err(Error::access("Membership access is required."));
    }
    Ok(())
}
pub(crate) async fn admit(tx: &mut Transaction, env: &Env, program: &Records) -> Result<()> {
    check_operator(tx, env).await?;
    let co = company(env)?;
    let listed = matches!(program.cell(tx,"company_ids").await?, Cell::Ids(ids) if ids.iter().any(|id|id.get()==co));
    if program.cell(tx, "manager_id").await? != Cell::Id(co) && !listed {
        return Err(Error::access(
            "This company does not participate in the program.",
        ));
    }
    if program.cell(tx, "active").await? != Cell::Bool(true) {
        return Err(Error::validation("The program is archived."));
    }
    let local = elevated(env).records("res.company")?.browse([co])?;
    if local.cell(tx, "currency_id").await? != program.cell(tx, "currency_id").await? {
        return Err(Error::validation(
            "The store must use the program currency.",
        ));
    }
    Ok(())
}
pub(crate) async fn check_currency(
    tx: &mut Transaction,
    program: &Records,
    currency: i64,
) -> Result<()> {
    if program.cell(tx, "currency_id").await? != Cell::Id(currency) {
        return Err(Error::validation(
            "Currency differs from the membership network.",
        ));
    }
    Ok(())
}
pub(crate) async fn scoped_record(
    tx: &mut Transaction,
    record: &Records,
) -> Result<(Records, Records)> {
    record.ensure_one()?;
    record.check_access(tx, Operation::Read).await?;
    let rec = record.with_env(elevated(record.env()));
    let program = rec.related(tx, "program_id").await?;
    admit(tx, record.env(), &program).await?;
    Ok((rec, program))
}
pub(crate) async fn locked(tx: &mut Transaction, record: &Records) -> Result<(Records, Records)> {
    let (rec, program) = scoped_record(tx, record).await?;
    rec.lock_for_update(tx, true).await?;
    Ok((rec, program))
}
/// A return undoes what this company recorded earlier, so the card or program may be archived and
/// the store may have left the network since. The caller proves the relation with that entry.
pub(crate) async fn return_scope(
    tx: &mut Transaction,
    record: &Records,
) -> Result<(Records, Records)> {
    record.ensure_one()?;
    check_operator(tx, record.env()).await?;
    let rec = record.with_env(elevated(record.env()));
    rec.lock_for_update(tx, true).await?;
    let program = rec.related(tx, "program_id").await?;
    Ok((rec, program))
}
pub(crate) async fn previous(
    tx: &mut Transaction,
    program: &Records,
    kind: &str,
    receipt: &str,
) -> Result<Option<Records>> {
    previous_scoped(tx, program, kind, receipt, None).await
}

pub(crate) async fn previous_scoped(
    tx: &mut Transaction,
    program: &Records,
    kind: &str,
    receipt: &str,
    voucher: Option<i64>,
) -> Result<Option<Records>> {
    policy::key(receipt)?;
    let scope = voucher.map_or_else(|| "receipt".to_owned(), |i| format!("voucher/{i}"));
    let rows = program
        .env()
        .records("membership.entry")?
        .search(
            tx,
            &(Domain::field("program_id")?.eq(program.int()?)
                & Domain::field("company_id")?.eq(company(program.env())?)
                & Domain::field("name")?.eq(receipt.to_owned())
                & Domain::field("kind")?.eq(kind.to_owned())
                & Domain::field("scope")?.eq(scope)),
        )
        .await?;
    if rows.is_empty() {
        Ok(None)
    } else {
        rows.ensure_one()?;
        Ok(Some(rows))
    }
}
pub(crate) async fn record(
    tx: &mut Transaction,
    program: &Records,
    kind: &str,
    reference: &str,
    extra: RawVals,
) -> Result<Records> {
    record_for_company(tx, program, kind, reference, extra, company(program.env())?).await
}

/// Year-end breakage belongs to the legal operator even if the due benefit is discovered at a participant's till.
pub(crate) async fn record_for_company(
    tx: &mut Transaction,
    program: &Records,
    kind: &str,
    reference: &str,
    extra: RawVals,
    company_id: i64,
) -> Result<Records> {
    policy::key(reference)?;
    // Changing the policy and the very first benefit must contend on a row version.
    // Once sealed, independent members can accrue and spend without serializing the program.
    if program.cell(tx, "policy_locked").await? != Cell::Bool(true) {
        program.lock_for_update(tx, true).await?;
        program
            .write(
                tx,
                RawVals::new().set_cell("policy_locked", Cell::Bool(true)),
            )
            .await?;
    }
    let scope = if matches!(kind, "voucher_spend" | "voucher_restore") {
        match extra.get("voucher_id") {
            Some(Cell::Id(id)) => format!("voucher/{id}"),
            _ => return Err(Error::invariant("A voucher tender requires a voucher.")),
        }
    } else {
        "receipt".to_owned()
    };
    let vals = extra
        .set_cell("scope", Cell::Str(scope.into()))
        .set_cell("name", Cell::Str(reference.into()))
        .set_cell("program_id", Cell::Id(program.int()?))
        .set_cell("kind", Cell::Str(kind.into()))
        .set_cell("currency_id", program.cell(tx, "currency_id").await?)
        .set_cell("company_id", Cell::Id(company_id))
        .set_cell("date", Cell::Date(day(tx, program).await?));
    let rows = program
        .env()
        .records("membership.entry")?
        .create(tx, vec![vals])
        .await?;
    crate::settlement::record(tx, &rows, program).await?;
    Ok(rows)
}
pub(crate) async fn delta(
    tx: &mut Transaction,
    card: &Records,
    points: Decimal,
) -> Result<RawVals> {
    let after = num(tx, card, "balance")
        .await?
        .checked_add(points)
        .ok_or_else(|| Error::validation("Point balance overflow."))?;
    card.write(tx, RawVals::new().set_cell("balance", Cell::Decimal(after)))
        .await?;
    Ok(RawVals::new()
        .set_cell("card_id", Cell::Id(card.int()?))
        .set_cell("points", Cell::Decimal(points))
        .set_cell("balance_after", Cell::Decimal(after)))
}
pub(crate) async fn cycle(tx: &mut Transaction, card: &Records, program: &Records) -> Result<()> {
    let year = day(tx, program).await?.ymd().0;
    let old = integer(tx, card, "cycle_year").await?;
    if old >= year {
        return Ok(());
    }
    let balance = num(tx, card, "balance").await?;
    if old != 0
        && balance > Decimal::ZERO
        && program.cell(tx, "annual_reset").await? == Cell::Bool(true)
    {
        let operator = id(tx, program, "manager_id").await?;
        let value = balance
            .checked_mul(num(tx, program, "point_value").await?)
            .ok_or_else(|| Error::validation("Expired benefits overflow."))?;
        let vals = delta(tx, card, -balance)
            .await?
            .set_cell("settlement_value", Cell::Decimal(-value));
        record_for_company(
            tx,
            program,
            "expiry",
            &format!("EXP/{}/{old}", card.int()?),
            vals,
            operator,
        )
        .await?;
    }
    card.write(tx, RawVals::new().set_cell("cycle_year", Cell::Int(year)))
        .await
}
pub(crate) async fn card_scope(tx: &mut Transaction, card: &Records) -> Result<(Records, Records)> {
    let (card, program) = locked(tx, card).await?;
    if card.cell(tx, "active").await? != Cell::Bool(true) {
        return Err(Error::validation("The member card is archived."));
    }
    cycle(tx, &card, &program).await?;
    Ok((card, program))
}
pub(crate) fn mismatch() -> Error {
    Error::validation("This transaction reference has already been used with different details.")
}
#[methods(Card, addon = "membership")]
impl Card {
    #[method]
    async fn _pos_earn_v1(
        this: &RecordSet<Card>,
        tx: &mut Transaction,
        receipt: String,
        eligible_amount: Decimal,
        currency_id: i64,
    ) -> Result<i64> {
        let (card, program) = card_scope(tx, this.as_records()).await?;
        check_currency(tx, &program, currency_id).await?;
        if let Some(old) = previous(tx, &program, "earn", &receipt).await? {
            if old.cell(tx, "card_id").await? != Cell::Id(card.int()?)
                || num(tx, &old, "amount").await? != eligible_amount
            {
                return Err(mismatch());
            }
            return old.int();
        }
        let points = policy::earning(eligible_amount, num(tx, &program, "earn_step").await?)?;
        let rate = num(tx, &program, "point_value").await?;
        let amount = points
            .checked_mul(rate)
            .ok_or_else(|| Error::validation("Network liability overflow."))?;
        let vals = delta(tx, &card, points)
            .await?
            .set_cell("amount", Cell::Decimal(eligible_amount))
            .set_cell("exchange_value", Cell::Decimal(rate))
            .set_cell("settlement_value", Cell::Decimal(amount));
        record(tx, &program, "earn", &receipt, vals).await?.int()
    }
    #[method]
    async fn _pos_refund_v1(
        this: &RecordSet<Card>,
        tx: &mut Transaction,
        refund_receipt: String,
        original_receipt: String,
        refunded_eligible_amount: Decimal,
        currency_id: i64,
    ) -> Result<i64> {
        let (card, program) = return_scope(tx, this.as_records()).await?;
        check_currency(tx, &program, currency_id).await?;
        cycle(tx, &card, &program).await?;
        let origin = previous(tx, &program, "earn", &original_receipt)
            .await?
            .ok_or_else(|| {
                Error::validation("Original member receipt was not found in this company.")
            })?;
        if origin.cell(tx, "card_id").await? != Cell::Id(card.int()?) {
            return Err(mismatch());
        }
        if let Some(old) = previous(tx, &program, "refund", &refund_receipt).await? {
            if old.cell(tx, "source_id").await? != Cell::Id(origin.int()?)
                || num(tx, &old, "amount").await? != refunded_eligible_amount
            {
                return Err(mismatch());
            }
            return old.int();
        }
        let refunded = used(tx, &origin, "refund").await?;
        let points = policy::return_points(
            num(tx, &origin, "amount").await?,
            num(tx, &origin, "points").await?,
            refunded,
            refunded_eligible_amount,
        )?;
        let rate = num(tx, &origin, "exchange_value").await?;
        let covered =
            offset_expired(tx, &program, &card, &origin, points, rate, &refund_receipt).await?;
        let reclaim = points - covered;
        let value = reclaim
            .checked_mul(rate)
            .ok_or_else(|| Error::validation("Refund benefit overflow."))?;
        // Spent points create a deficit. Unused points already released on expiry are not removed again.
        let vals = delta(tx, &card, -reclaim)
            .await?
            .set_cell("source_id", Cell::Id(origin.int()?))
            .set_cell("amount", Cell::Decimal(refunded_eligible_amount))
            .set_cell("settlement_value", Cell::Decimal(-value));
        record(tx, &program, "refund", &refund_receipt, vals)
            .await?
            .int()
    }
}
/// A refund after a calendar reset first exhausts the unused benefits of that earning year.
/// The separate financial reversal settles with the operator's breakage account because its
/// point liability was already released on expiry.
async fn offset_expired(
    tx: &mut Transaction,
    program: &Records,
    card: &Records,
    source: &Records,
    requested: Decimal,
    rate: Decimal,
    reference: &str,
) -> Result<Decimal> {
    let Cell::Date(date) = source.cell(tx, "date").await? else {
        return Err(Error::invariant(
            "Member receipt is missing its business date.",
        ));
    };
    let year = date.ymd().0;
    if requested.is_zero() || year >= integer(tx, card, "cycle_year").await? {
        return Ok(Decimal::ZERO);
    }
    let expiry = program
        .env()
        .records("membership.entry")?
        .search(
            tx,
            &(Domain::field("kind")?.eq("expiry")
                & Domain::field("card_id")?.eq(card.int()?)
                & Domain::field("name")?.eq(format!("EXP/{}/{year}", card.int()?))),
        )
        .await?;
    if expiry.is_empty() {
        return Ok(Decimal::ZERO);
    }
    expiry.ensure_one()?;
    let released = -num(tx, &expiry, "settlement_value").await?;
    let claimed = used(tx, &expiry, "refund_expiry").await?;
    let covered = policy::expired_offset(requested, rate, released, claimed)?;
    if !covered.is_zero() {
        let value = covered
            .checked_mul(rate)
            .ok_or_else(|| Error::validation("Expired return overflow."))?;
        let vals = RawVals::new()
            .set_cell("source_id", Cell::Id(expiry.int()?))
            .set_cell("card_id", Cell::Id(card.int()?))
            .set_cell("amount", Cell::Decimal(value))
            .set_cell("settlement_value", Cell::Decimal(-value));
        record(tx, program, "refund_expiry", reference, vals).await?;
    }
    Ok(covered)
}

pub(crate) async fn used(tx: &mut Transaction, origin: &Records, kind: &str) -> Result<Decimal> {
    let rows = origin
        .env()
        .records("membership.entry")?
        .search(
            tx,
            &(Domain::field("source_id")?.eq(origin.int()?)
                & Domain::field("kind")?.eq(kind.to_owned())),
        )
        .await?;
    let mut total = Decimal::ZERO;
    for row in rows.iter() {
        total = total
            .checked_add(num(tx, &row, "amount").await?)
            .ok_or_else(|| Error::validation("Return amounts overflow."))?;
    }
    Ok(total)
}
