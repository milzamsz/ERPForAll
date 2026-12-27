// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{
    operations::{advance, decimals, session_env, state},
    wire::*,
};
use erp_sdk::{
    Command,
    money::{Increment, RoundingMode},
    prelude::*,
    serde_json::Value as J,
};
use std::collections::BTreeMap;

/// The quantity and unit price that invoice a receipt line for exactly its amount.
///
/// The price of one item after a discount can need more decimals than an invoice keeps. The line
/// is then invoiced as a single amount. A tax per unit needs the quantity, so it is refused.
pub(crate) fn invoiced(
    l: &J,
    price: &Increment,
    currency: &Increment,
) -> Result<(Decimal, Decimal)> {
    let mode = RoundingMode::HalfAwayFromZero;
    let qty = positive(&l["qty"])?;
    let unit = decimal(&l["taxable_unit"])?;
    let kept = price.quantize(unit, mode)?;
    let sum = |unit: Decimal| -> Result<Decimal> {
        let value = qty
            .checked_mul(unit)
            .ok_or_else(|| invalid("POS total exceeds the supported range."))?;
        Ok(currency.quantize(value, mode)?)
    };
    let whole = sum(unit)?;
    if sum(kept)? == whole {
        return Ok((qty, kept));
    }
    let taxes = json(l["taxes"].as_str().unwrap_or("[]"))?;
    if array(&taxes, 256)?.iter().any(|tax| tax["kind"] == "fixed") {
        return Err(invalid(format!(
            "An invoice cannot show the price of {} after this discount, because it has a tax per unit. Change the quantity or the discount, or continue without an invoice.",
            l["name"].as_str().unwrap_or("this item")
        )));
    }
    Ok((Decimal::ONE, whole))
}

pub(crate) async fn invoice(
    tx: &mut Transaction,
    cfg: &Records,
    r: &Records,
    q: &J,
    refund: bool,
) -> Result<i64> {
    let env = cfg.env().sudo(true);
    let price = Increment::from_places(decimals(&env, tx, "Product Price").await?)?;
    let currency = Increment::new(decimal(&q["rounding"])?)?;
    let mut lines = Vec::new();
    for (i, l) in array(&q["lines"], 512)?.iter().enumerate() {
        let (qty, unit) = invoiced(l, &price, &currency)?;
        let mut name = l["name"]
            .as_str()
            .ok_or_else(|| invalid("Missing product description."))?
            .to_owned();
        let sold = positive(&l["qty"])?;
        if qty != sold {
            let uom = env.records("uom.uom")?.browse([id(&l["uom_id"])?])?;
            let uom = text(uom.cell(tx, "name").await?)?;
            name = format!("{name} ({} {uom})", sold.normalize());
        }
        // Gifts have zero tax in the paid receipt. In particular a fixed-per-unit tax on the
        // product must not create a new liability when invoicing a free gift.
        let taxes = if l["is_gift"] == true {
            Vec::new()
        } else {
            array(&l["tax_ids"], 256)?
                .iter()
                .map(|tax| RecId::from_real(id(tax)?).ok_or_else(|| invalid("Invalid tax ID.")))
                .collect::<Result<Vec<_>>>()?
        };
        lines.push(Command::create(
            RawVals::new()
                .set_cell(
                    "sequence",
                    Cell::Int(
                        i32::try_from(i + 1).map_err(|_| invalid("Too many invoice lines."))?,
                    ),
                )
                .set_cell("name", Cell::Str(name.into()))
                .set_cell("product_id", Cell::Id(id(&l["product_id"])?))
                .set_cell("product_uom_id", Cell::Id(id(&l["uom_id"])?))
                .set_cell("quantity", Cell::Decimal(qty))
                .set_cell("price_unit", Cell::Decimal(unit))
                .set_cell("account_id", Cell::Id(id(&l["income_account_id"])?))
                .set_commands("tax_ids", [Command::set(taxes)]),
        ));
    }
    let vals = RawVals::new()
        .set_cell("company_id", r.cell(tx, "company_id").await?)
        .set_cell("currency_id", r.cell(tx, "currency_id").await?)
        .set_cell(
            "move_type",
            Cell::Str(if refund { "out_refund" } else { "out_invoice" }.into()),
        )
        .set_cell("ref", r.cell(tx, "name").await?)
        .set_cell("invoice_origin", r.cell(tx, "name").await?)
        .set_cell("journal_id", cfg.cell(tx, "sale_journal_id").await?)
        .set_cell("partner_id", r.cell(tx, "partner_id").await?)
        .set_cell("invoice_date", r.cell(tx, "business_date").await?)
        .set_commands("invoice_line_ids", lines);
    let m = env.records("account.move")?.create(tx, vec![vals]).await?;
    verify_invoice(tx, &m, q, refund).await?;
    m.call::<(), ()>(tx, "_post_generated", ()).await?;
    m.int()
}
/// Comparing a grand total alone would allow a changed rate or account to move tax between
/// ledger lines, even when the amount collected from the customer stays exactly the same.
type TaxAmounts = BTreeMap<(i64, i64), Decimal>;

fn tax_bucket(totals: &mut TaxAmounts, tax: i64, account: i64, value: Decimal) -> Result<()> {
    let slot = totals.entry((tax, account)).or_default();
    *slot = add(*slot, value)?;
    Ok(())
}

fn receipt_taxes(lines: &[J]) -> Result<TaxAmounts> {
    let mut taxes = TaxAmounts::new();
    for line in lines {
        let base = id(&line["income_account_id"])?;
        for entry in array(&line["entries"], 256)? {
            // Accounting uses the product's base account for a repartition without an account.
            let account = optional_id(&entry["account_id"])?.unwrap_or(base);
            tax_bucket(
                &mut taxes,
                id(&entry["tax_id"])?,
                account,
                decimal(&entry["amount"])?,
            )?;
        }
    }
    taxes.retain(|_, value| !value.is_zero());
    Ok(taxes)
}

async fn verify_invoice(
    tx: &mut Transaction,
    invoice: &Records,
    quote: &J,
    refund: bool,
) -> Result<()> {
    let mismatch = || {
        invalid(
            "The invoice no longer matches the receipt's product or tax allocations. Review the invoice and tax configuration with Accounting.",
        )
    };
    let lines = array(&quote["lines"], 512)?;
    let expected_taxes = receipt_taxes(lines)?;
    let mut actual_taxes = TaxAmounts::new();
    let mut seen = std::collections::BTreeSet::new();
    if amount(invoice.cell(tx, "amount_total").await?)? != decimal(&quote["total"])?
        || amount(invoice.cell(tx, "amount_tax").await?)? != decimal(&quote["tax"])?
    {
        return Err(mismatch());
    }
    for line in invoice.related(tx, "line_ids").await?.iter() {
        match text(line.cell(tx, "display_type").await?)?.as_str() {
            "tax" => {
                let balance = amount(line.cell(tx, "amount_currency").await?)?;
                tax_bucket(
                    &mut actual_taxes,
                    relation(line.cell(tx, "tax_line_id").await?)?,
                    relation(line.cell(tx, "account_id").await?)?,
                    if refund { balance } else { -balance },
                )?;
            }
            "product" => {
                let Cell::Int(seq) = line.cell(tx, "sequence").await? else {
                    return Err(mismatch());
                };
                let index = usize::try_from(seq)
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .ok_or_else(mismatch)?;
                let stored = lines.get(index).ok_or_else(mismatch)?;
                if !seen.insert(index)
                    || line.cell(tx, "product_id").await? != Cell::Id(id(&stored["product_id"])?)
                    || line.cell(tx, "account_id").await?
                        != Cell::Id(id(&stored["income_account_id"])?)
                    || amount(line.cell(tx, "price_subtotal").await?)? != decimal(&stored["net"])?
                    || amount(line.cell(tx, "price_total").await?)? != decimal(&stored["total"])?
                {
                    return Err(mismatch());
                }
            }
            "payment_term" => {}
            _ => return Err(mismatch()),
        }
    }
    actual_taxes.retain(|_, value| !value.is_zero());
    if seen.len() != lines.len() || expected_taxes != actual_taxes {
        return Err(mismatch());
    }
    Ok(())
}

type Balances = BTreeMap<(i64, Option<i64>, Option<i64>), Decimal>;
fn book(
    map: &mut Balances,
    account: i64,
    partner: Option<i64>,
    invoice: Option<i64>,
    value: Decimal,
) -> Result<()> {
    let item = map.entry((account, partner, invoice)).or_default();
    *item = add(*item, value)?;
    Ok(())
}
/// The distribution line that puts a tax amount of the closing entry in the tax report. A deleted
/// tax has none, and the report has no row for it either.
async fn tax_part(env: &Env, tx: &mut Transaction, tax: i64, account: i64) -> Result<Option<i64>> {
    let parts = env
        .records("account.tax.repartition.line")?
        .search(
            tx,
            &(Domain::condition("tax_id", Operator::Eq, tax)?
                & Domain::condition("document_type", Operator::Eq, "invoice")?
                & Domain::condition("repartition_type", Operator::Eq, "tax")?),
        )
        .await?;
    for part in parts.iter() {
        if part.cell(tx, "account_id").await? == Cell::Id(account) {
            return part.int().map(Some);
        }
    }
    Ok(parts.ids().first().copied())
}
/// What the closing posts for one business day. It balances by itself, as each receipt does.
#[derive(Default)]
struct Day {
    totals: Balances,
    taxes: TaxAmounts,
}
async fn receivable(env: &Env, tx: &mut Transaction, invoice: i64) -> Result<Records> {
    env.records("account.move.line")?
        .search(
            tx,
            &(Domain::condition("move_id", Operator::Eq, invoice)?
                & Domain::condition("display_type", Operator::Eq, "payment_term")?),
        )
        .await
}
/// What the drawer must hold: the opening float, the cash kept from receipts and the cash movements.
/// Pass the shift with full access, because a receipt that the caller may not see counts as well.
pub(crate) async fn expected_cash(shift: &Records, tx: &mut Transaction) -> Result<Decimal> {
    let id = shift.int()?;
    let mut expected = amount(shift.cell(tx, "opening_cash").await?)?;
    for (model, field, domain) in [
        (
            "pos.payment",
            "net_amount",
            Domain::field("order_id.settlement_session_id")?.eq(id)
                & Domain::field("method_id.kind")?.eq("cash"),
        ),
        (
            "pos.cash.event",
            "amount",
            Domain::field("session_id")?.eq(id),
        ),
    ] {
        let rows = shift.env().records(model)?.search(tx, &domain).await?;
        for value in rows.cells(tx, field).await? {
            expected = add(expected, amount(value)?)?;
        }
    }
    Ok(expected)
}
/// Post one business day of a shift and settle the invoices of its receipts. A day whose amounts
/// cancel out has no entry.
async fn post_day(
    s: &Records,
    tx: &mut Transaction,
    svc: &Env,
    date: Date,
    day: Day,
) -> Result<Option<RecId>> {
    let Day { totals, taxes } = day;
    let check = totals
        .values()
        .chain(taxes.values())
        .try_fold(Decimal::ZERO, |sum, v| add(sum, *v))?;
    if !check.is_zero() {
        return Err(invalid("Receipt debits and credits do not balance."));
    }
    let cur = relation(s.cell(tx, "currency_id").await?)?;
    let item = |name: String, account: i64, value: Decimal| {
        RawVals::new()
            .set_cell("name", Cell::Str(name.into()))
            .set_cell("account_id", Cell::Id(account))
            .set_cell("balance", Cell::Decimal(value))
            .set_cell("amount_currency", Cell::Decimal(value))
            .set_cell("currency_id", Cell::Id(cur))
    };
    let shift = text(s.cell(tx, "name").await?)?;
    let mut commands = Vec::new();
    let mut matches = Vec::new();
    for ((acc, party, inv), v) in totals {
        if v.is_zero() {
            continue;
        }
        let name = if let Some(id) = inv {
            matches.push((id, acc));
            format!("POS invoice {id}")
        } else {
            shift.clone()
        };
        commands.push(Command::create(
            item(name, acc, v)
                .set_cell("partner_id", party.map_or(Cell::Null, Cell::Id))
                .set_cell(
                    "date_maturity",
                    if inv.is_some() {
                        Cell::Date(date)
                    } else {
                        Cell::Null
                    },
                ),
        ));
    }
    for ((tax, account), v) in taxes {
        if v.is_zero() {
            continue;
        }
        let part = tax_part(svc, tx, tax, account).await?;
        commands.push(Command::create(item(shift.clone(), account, v).set_cell(
            "tax_repartition_line_id",
            part.map_or(Cell::Null, Cell::Id),
        )));
    }
    if commands.is_empty() {
        return Ok(None);
    }
    let journal = s
        .related(tx, "config_id")
        .await?
        .cell(tx, "journal_id")
        .await?;
    let entry = RawVals::new()
        .set_cell("journal_id", journal)
        .set_cell("ref", Cell::Str(shift.into()))
        .set_cell("company_id", s.cell(tx, "company_id").await?)
        .set_cell("currency_id", Cell::Id(cur))
        .set_cell("date", Cell::Date(date))
        .set_cell("move_type", Cell::Str("entry".into()))
        .set_commands("line_ids", commands);
    let move_ = svc.records("account.move")?.create(tx, vec![entry]).await?;
    move_.call::<(), ()>(tx, "_post_generated", ()).await?;
    for (invoice, acc) in matches {
        let terms = receivable(svc, tx, invoice).await?;
        let mut ids = Vec::new();
        for t in terms.iter() {
            if t.cell(tx, "account_id").await? == Cell::Id(acc) {
                ids.push(t.int()?);
            }
        }
        let items = svc.records("account.move.line")?;
        let other = items
            .search(
                tx,
                &(Domain::condition("move_id", Operator::Eq, move_.int()?)?
                    & Domain::condition("account_id", Operator::Eq, acc)?
                    & Domain::condition("name", Operator::Eq, format!("POS invoice {invoice}"))?),
            )
            .await?;
        ids.push(other.int()?);
        items
            .browse(ids)?
            .call::<(), ()>(tx, "reconcile", ())
            .await?;
        for term in terms.iter() {
            if term.cell(tx, "account_id").await? == Cell::Id(acc)
                && !amount(term.cell(tx, "amount_residual").await?)?.is_zero()
            {
                return Err(invalid(
                    "The closing entry did not fully settle the POS invoice.",
                ));
            }
        }
    }
    Ok(RecId::from_real(move_.int()?))
}
pub(crate) async fn close(
    s: &Records,
    tx: &mut Transaction,
    counted: Decimal,
    note: &str,
) -> Result<()> {
    let env = session_env(s, tx, false).await?;
    let s = s.with_env(env.clone());
    let svc = env.sudo(true);
    advance(&s, tx).await?;
    if state(&s, tx).await? != "open" || counted < Decimal::ZERO || note.len() > 500 {
        return Err(invalid(
            "Close an open shift with a nonnegative cash count.",
        ));
    }
    s.call::<(), ()>(tx, "_pos_before_close_v1", ()).await?;
    let cfg = s.related(tx, "config_id").await?;
    let closing_date = crate::operations::business_date(&s, tx).await?;
    let cash_acc = relation(cfg.cell(tx, "cash_account_id").await?)?;
    let currency = s.related(tx, "currency_id").await?;
    let increment = Increment::new(amount(currency.cell(tx, "rounding").await?)?)?;
    if increment.quantize(counted, RoundingMode::HalfAwayFromZero)? != counted {
        return Err(invalid(
            "Enter counted cash on the currency rounding increment.",
        ));
    }
    let mut days = BTreeMap::<Date, Day>::new();
    let expected = expected_cash(&s.sudo(true), tx).await?;
    let receipts = svc
        .records("pos.order")?
        .search(
            tx,
            &Domain::condition("settlement_session_id", Operator::Eq, s.int()?)?,
        )
        .await?;
    for r in receipts.iter() {
        let refund = state(&r, tx).await? == "refund";
        let direction = if refund { -Decimal::ONE } else { Decimal::ONE };
        let Cell::Date(date) = r.cell(tx, "business_date").await? else {
            return Err(invalid("A receipt of this shift has no business date."));
        };
        let Day { totals, taxes } = days.entry(date).or_default();
        let payment = r.related(tx, "payment_ids").await?;
        for p in payment.iter() {
            let m = p.related(tx, "method_id").await?;
            book(
                totals,
                relation(m.cell(tx, "account_id").await?)?,
                None,
                None,
                amount(p.cell(tx, "net_amount").await?)?,
            )?;
        }
        if !r.cell(tx, "voucher_id").await?.is_null() {
            book(
                totals,
                relation(r.sudo(true).cell(tx, "refund_clearing_id").await?)?,
                None,
                None,
                amount(r.cell(tx, "total").await?)?,
            )?;
        }
        let invoice = r.cell(tx, "invoice_id").await?;
        let adjustment = amount(r.cell(tx, "cash_rounding").await?)?;
        let q: J = if invoice.is_null() || !adjustment.is_zero() {
            erp_sdk::serde_json::from_str(&text(r.cell(tx, "pricing").await?)?)
                .map_err(|_| invalid("Invalid saved pricing."))?
        } else {
            J::Null
        };
        if !adjustment.is_zero() {
            // Reverse the original account on a return. Invoices settle at face value.
            let account = id(&q["cash_rule"]["posting_account_id"])?;
            book(totals, account, None, None, -adjustment)?;
        }
        if let Cell::Id(id) = invoice {
            let terms = receivable(&svc, tx, id).await?;
            // A fully discounted zero-total invoice legitimately has no receivable.
            if terms.is_empty() && !amount(r.cell(tx, "total").await?)?.is_zero() {
                return Err(invalid("The invoice has no receivable lines."));
            }
            for term in terms.iter() {
                if term.cell(tx, "amount_residual").await? != term.cell(tx, "balance").await? {
                    return Err(invalid(
                        "A POS invoice was matched outside this register. Clear the external payment match before closing.",
                    ));
                }
                book(
                    totals,
                    relation(term.cell(tx, "account_id").await?)?,
                    Some(relation(term.cell(tx, "partner_id").await?)?),
                    Some(id),
                    -amount(term.cell(tx, "balance").await?)?,
                )?;
            }
        } else {
            for l in array(&q["lines"], 512)? {
                let income = id(&l["income_account_id"])?;
                book(totals, income, None, None, -direction * decimal(&l["net"])?)?;
                for e in array(&l["entries"], 256)? {
                    tax_bucket(
                        taxes,
                        id(&e["tax_id"])?,
                        optional_id(&e["account_id"])?.unwrap_or(income),
                        -direction * decimal(&e["amount"])?,
                    )?;
                }
            }
        }
    }
    let zone = text(s.related(tx, "company_id").await?.cell(tx, "tz").await?)?;
    for ev in s.related(tx, "cash_events").await?.iter() {
        let n = amount(ev.cell(tx, "amount").await?)?;
        let Cell::DateTime(at) = ev.cell(tx, "create_date").await? else {
            return Err(invalid("A cash movement of this shift has no date."));
        };
        let day = days.entry(Date::context_today_at(&zone, at)?).or_default();
        book(&mut day.totals, cash_acc, None, None, n)?;
        book(
            &mut day.totals,
            relation(cfg.cell(tx, "cash_transfer_account_id").await?)?,
            None,
            None,
            -n,
        )?;
    }
    let diff = counted
        .checked_sub(expected)
        .ok_or_else(|| invalid("Cash difference exceeds the currency range."))?;
    if diff.abs() > amount(cfg.cell(tx, "cash_tolerance").await?)? {
        if !env.su() && !tx.has_group(&env, "point_of_sale.group_manager").await? {
            return Err(Error::access(
                "The count differs from the expected cash by more than the register allows. Count again, or ask a Retail Manager to close the shift.",
            ));
        }
        if note.trim().is_empty() {
            return Err(invalid(format!(
                "Counted {}, expected {}: a difference of {}. Count again, or enter the reason for this difference as the closing note.",
                counted.normalize(),
                expected.normalize(),
                diff.normalize()
            )));
        }
    }
    if !diff.is_zero() {
        let totals = &mut days.entry(closing_date).or_default().totals;
        book(totals, cash_acc, None, None, diff)?;
        book(
            totals,
            relation(cfg.cell(tx, "difference_account_id").await?)?,
            None,
            None,
            -diff,
        )?;
    }
    let mut entries = Vec::new();
    for (date, day) in days {
        entries.extend(post_day(&s, tx, &svc, date, day).await?);
    }
    let last = entries.pop();
    let closed = RawVals::new()
        .set_cell("state", Cell::Str("closed".into()))
        .set_cell("live_register_id", Cell::Null)
        .set_cell("counted_cash", Cell::Decimal(counted))
        .set_cell("expected_cash", Cell::Decimal(expected))
        .set_cell("cash_difference", Cell::Decimal(diff))
        .set_cell("closing_note", Cell::Str(note.into()))
        .set_cell("move_id", last.map_or(Cell::Null, |m| Cell::Id(m.get())))
        .set_commands("earlier_entry_ids", [Command::set(entries)]);
    s.sudo(true).write(tx, closed).await?;
    crate::events::append(tx, &s, crate::events::Fact::Closed).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use erp_sdk::serde_json::json;
    #[test]
    fn matching_grand_totals_do_not_hide_changed_tax_accounts() {
        let sample = |account| {
            json!({"income_account_id":14,"entries":[
            {"tax_id":1,"account_id":account,"amount":"2.50"},
            {"tax_id":1,"account_id":null,"amount":"0.50"}]})
        };
        let original = receipt_taxes(&[sample(55)]).unwrap();
        assert_eq!(original[&(1, 55)], Decimal::new(250, 2));
        assert_eq!(original[&(1, 14)], Decimal::new(50, 2));
        assert_ne!(original, receipt_taxes(&[sample(56)]).unwrap());
    }
    #[test]
    fn an_invoice_line_always_totals_the_discounted_receipt_line() {
        let cent = Increment::from_places(2).unwrap();
        let line = |unit: &str, kind: &str| {
            json!({"name":"Beans","qty":"3","taxable_unit":unit,
                "taxes":json!([{"id":1,"kind":kind}]).to_string()})
        };
        let sold = |unit: &str, kind: &str| invoiced(&line(unit, kind), &cent, &cent);
        assert_eq!(
            sold("8000.5", "fixed").unwrap(),
            (Decimal::from(3), Decimal::new(80005, 1))
        );
        let uneven = "8333.333333333333333333333333";
        assert_eq!(
            sold(uneven, "percent").unwrap(),
            (Decimal::ONE, Decimal::from(25_000))
        );
        let refusal = sold(uneven, "fixed").unwrap_err();
        assert!(refusal.to_string().contains("tax per unit"), "{refusal}");
    }
}
