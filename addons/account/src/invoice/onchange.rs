// SPDX-License-Identifier: MIT OR Apache-2.0

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RoundingTable};
use erp_addon_product::pricelist::convert_price;
use erp_sdk::Command;
use erp_sdk::money::{ExactRatio, Increment};
use erp_sdk::prelude::*;

use super::sync::{compute_line, distribute, load_taxes};
use super::{is_invoice, is_refund, is_sale};
use crate::moves::{AccountMove, AccountMoveLine};
use crate::payterm::{self, compute as terms_compute};
use crate::tax::compute::{BaseLine, TaxDef};

fn amount(cell: &Cell, field: &str) -> Result<Decimal> {
    match cell {
        Cell::Null | Cell::Bool(false) => Ok(Decimal::ZERO),
        Cell::Decimal(value) => Ok(*value),
        Cell::Int(value) => Ok(Decimal::from(*value)),
        Cell::Float(value) => Decimal::try_from(*value)
            .map_err(|e| Error::validation(format!("{field} {value} is not an exact amount: {e}"))),
        other => Err(Error::invariant(format!(
            "{field} holds {other:?} instead of an amount"
        ))),
    }
}

/// A record id of a cell, the origin of a new record included (an onchange works on one).
pub(super) fn id_of(cell: &Cell, field: &str) -> Result<Option<i64>> {
    match cell {
        Cell::Null | Cell::Bool(false) => Ok(None),
        Cell::Id(id) => Ok(RecId::from_raw(*id)
            .and_then(|rec| rec.as_real().or(rec.origin()))
            .map(|rec| rec.get())),
        Cell::Int(id) => Ok(Some(i64::from(*id))),
        other => Err(Error::validation(format!(
            "{field} takes a record id, not {other:?}."
        ))),
    }
}

fn ids_of(cell: &Cell) -> Vec<i64> {
    match cell {
        Cell::Ids(ids) => ids
            .iter()
            .filter_map(|id| id.as_real().or(id.origin()).map(|id| id.get()))
            .collect(),
        _ => Vec::new(),
    }
}

fn date_of(cell: &Cell, field: &str) -> Result<Option<Date>> {
    match cell {
        Cell::Null | Cell::Bool(false) => Ok(None),
        Cell::Date(date) => Ok(Some(*date)),
        other => Err(Error::invariant(format!(
            "{field} holds {other:?} instead of a date"
        ))),
    }
}

fn rec(id: i64) -> Result<RecId> {
    RecId::from_real(id).ok_or_else(|| Error::invariant(format!("record id {id}")))
}

fn add_total(a: Decimal, b: Decimal) -> Result<Decimal> {
    a.checked_add(b)
        .ok_or_else(|| Error::validation("An invoice total exceeds the range of amounts."))
}

struct MoveHead {
    move_type: Option<Arc<str>>,
    price_only_credit: bool,
    company: i64,
    company_currency: i64,
    currency: i64,
    journal: Option<i64>,
    term: Option<i64>,
    invoice_date: Option<Date>,
    due: Option<Date>,
    date: Option<Date>,
}

/// Read header context of a virtual or persisted `account.move` for live `onchange`.
async fn move_head_for_onchange(
    tx: &mut Transaction,
    env: &Env,
    entry: &Records,
) -> Result<Option<MoveHead>> {
    let move_type = if !entry.is_empty() {
        match entry.cell(tx, "move_type").await? {
            Cell::Str(kind) => Some(kind),
            _ => None,
        }
    } else {
        None
    }
    .or_else(|| match env.context().get("default_move_type") {
        Some(Value::Str(kind)) => Some(kind.clone()),
        _ => None,
    });
    let company = if !entry.is_empty() {
        match id_of(&entry.cell(tx, "company_id").await?, "company_id")? {
            Some(c) => Some(c),
            None => env.company_id()?,
        }
    } else {
        env.company_id()?
    };
    let Some(company) = company else {
        return Ok(None);
    };
    let company_currency = id_of(
        &env.records("res.company")?
            .browse([company])?
            .cell(tx, "currency_id")
            .await?,
        "currency_id",
    )?;
    let Some(company_currency) = company_currency else {
        return Ok(None);
    };
    let currency = if !entry.is_empty() {
        id_of(&entry.cell(tx, "currency_id").await?, "currency_id")?
    } else {
        None
    }
    .unwrap_or(company_currency);
    let journal = if !entry.is_empty() {
        id_of(&entry.cell(tx, "journal_id").await?, "journal_id")?
    } else {
        None
    };
    let term = if !entry.is_empty() {
        id_of(
            &entry.cell(tx, "invoice_payment_term_id").await?,
            "invoice_payment_term_id",
        )?
    } else {
        None
    };
    let invoice_date = if !entry.is_empty() {
        date_of(&entry.cell(tx, "invoice_date").await?, "invoice_date")?
    } else {
        None
    };
    let due = if !entry.is_empty() {
        date_of(
            &entry.cell(tx, "invoice_date_due").await?,
            "invoice_date_due",
        )?
    } else {
        None
    };
    let date = if !entry.is_empty() {
        date_of(&entry.cell(tx, "date").await?, "date")?
    } else {
        None
    };
    Ok(Some(MoveHead {
        price_only_credit: !entry.is_empty()
            && entry.cell(tx, "price_only_credit").await? == Cell::Bool(true),
        move_type,
        company,
        company_currency,
        currency,
        journal,
        term,
        invoice_date,
        due,
        date,
    }))
}

fn is_product_line_display(cell: &Cell) -> bool {
    match cell {
        Cell::Null | Cell::Bool(false) => true,
        Cell::Str(kind) => kind.as_ref() == "product",
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TaxBucketKey {
    Repartition(i64, Option<i64>),
    Tax(i64, Option<i64>),
}

/// Update `price_subtotal` and `price_total` on an in-memory `account.move.line` record.
async fn preview_line_amounts(
    tx: &mut Transaction,
    line: &Records,
    head: &MoveHead,
    refund: bool,
) -> Result<(Decimal, Decimal)> {
    if !is_product_line_display(&line.cell(tx, "display_type").await?) {
        line.write_base(
            tx,
            RawVals::new()
                .set_cell("price_subtotal", Cell::Decimal(Decimal::ZERO))
                .set_cell("price_total", Cell::Decimal(Decimal::ZERO)),
        )
        .await?;
        return Ok((Decimal::ZERO, Decimal::ZERO));
    }
    let company_env = line.env().with_company(head.company)?;
    let tax_ids = ids_of(&line.cell(tx, "tax_ids").await?);
    let tax_set: BTreeSet<i64> = tax_ids.iter().copied().collect();
    let (defs, repartitions, _) = load_taxes(tx, &company_env, &tax_set).await?;
    let table = RoundingTable::load(&company_env, tx, &[rec(head.currency)?]).await?;
    let increment = table.get(rec(head.currency)?)?.increment();
    let taxes: Vec<TaxDef> = tax_ids
        .iter()
        .map(|t| {
            defs.get(t)
                .map(|(def, _)| def.clone())
                .ok_or_else(|| Error::invariant(format!("tax {t} was not loaded")))
        })
        .collect::<Result<_>>()?;
    let result = compute_line(
        head.price_only_credit,
        BaseLine {
            price_unit: amount(&line.cell(tx, "price_unit").await?, "price_unit")?,
            quantity: amount(&line.cell(tx, "quantity").await?, "quantity")?,
            discount: amount(&line.cell(tx, "discount").await?, "discount")?,
            taxes: &taxes,
            increment,
        },
    )?;
    let mut effective_line_tax = Decimal::ZERO;
    for tax in &result.taxes {
        let own_reps = repartitions
            .iter()
            .filter(|r| r.tax == tax.tax_id && r.refund == refund);
        let distributed = distribute(tax.amount, own_reps, increment)?;
        if distributed.is_empty() {
            effective_line_tax = add_total(effective_line_tax, tax.amount)?;
        } else {
            for (_, part) in distributed {
                effective_line_tax = add_total(effective_line_tax, part)?;
            }
        }
    }
    let effective_price_total = add_total(result.total_excluded, effective_line_tax)?;
    line.write_base(
        tx,
        RawVals::new()
            .set_cell("price_subtotal", Cell::Decimal(result.total_excluded))
            .set_cell("price_total", Cell::Decimal(effective_price_total)),
    )
    .await?;
    Ok((result.total_excluded, effective_price_total))
}

/// The sales price or cost of `product` in the currency of the document, per `unit` or else per the
/// product's own unit.
async fn product_price(
    tx: &mut Transaction,
    product: &Records,
    sale: bool,
    head: &MoveHead,
    unit: Option<i64>,
) -> Result<Decimal> {
    let env = product.env();
    let field = if sale { "lst_price" } else { "standard_price" };
    let mut price = amount(&product.cell(tx, field).await?, field)?;
    let own = product.related(tx, "uom_id").await?;
    let unit = unit.filter(|unit| !own.is_empty() && !own.ids().contains(unit));
    let foreign = head.currency != head.company_currency;
    if unit.is_none() && !foreign {
        return Ok(price);
    }
    if foreign {
        let at = match head.invoice_date.or(head.date) {
            Some(d) => d,
            None => erp_addon_base::company_calendar::business_date(tx, head.company).await?,
        };
        price = convert_price(
            env,
            tx,
            price,
            head.company_currency,
            head.currency,
            head.company,
            at,
        )
        .await?;
    }
    let exact: ExactRatio = if let Some(unit) = unit {
        let same_kind: bool = own.call(tx, "_has_common_reference", (unit,)).await?;
        if !same_kind {
            let product = product.cell(tx, "display_name").await?;
            let own = own.cell(tx, "display_name").await?;
            let (Cell::Str(product), Cell::Str(own)) = (product, own) else {
                return Err(Error::user(
                    "Choose a unit of the same kind as the product's.",
                ));
            };
            return Err(Error::user(format!(
                "{product} is counted in {own}. Choose a unit of the same kind."
            )));
        }
        own.call(tx, "_compute_price", (price, unit)).await?
    } else {
        ExactRatio::from_decimal(price)?
    };
    // a unit price keeps the digits of "Product Price"; the amounts round to the currency
    let digits = erp_addon_base::decimal_precision::precision_get(env, tx, "Product Price").await?;
    Ok(exact.quantize(&Increment::from_places(digits)?, CURRENCY_ROUNDING_MODE)?)
}

#[methods(AccountMoveLine, addon = "account")]
impl AccountMoveLine {
    /// Proposes the product's name, unit, sale or purchase price (converted to the invoice
    /// currency when needed), posting account, taxes of the invoice company, and updates
    /// line subtotal/total in memory before Save.
    #[onchange("product_id")]
    async fn _onchange_product_invoice(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let line = this.as_records();
        let entry = line.related(tx, "move_id").await?;
        let Some(head) = move_head_for_onchange(tx, this.env(), &entry).await? else {
            return Ok(OnchangeResult::none());
        };
        let Some(move_type) = head.move_type.as_ref().filter(|k| is_invoice(k)) else {
            return Ok(OnchangeResult::none());
        };
        let refund = is_refund(move_type);
        let Some(product) = id_of(&line.cell(tx, "product_id").await?, "product_id")? else {
            preview_line_amounts(tx, line, &head, refund).await?;
            return Ok(OnchangeResult::none());
        };
        let company_env = this.env().with_company(head.company)?;
        let sale = is_sale(move_type);
        let record = company_env.records("product.product")?.browse([product])?;
        let mut assign = RawVals::new();
        if let Cell::Str(name) = record.cell(tx, "display_name").await? {
            assign.insert("name".into(), Cell::Str(name));
        }
        if let Some(uom) = id_of(&record.cell(tx, "uom_id").await?, "uom_id")? {
            assign.insert("product_uom_id".into(), Cell::Id(uom));
        }
        let price = product_price(tx, &record, sale, &head, None).await?;
        assign.insert("price_unit".into(), Cell::Decimal(price));
        let partner = if entry.is_empty() {
            None
        } else {
            id_of(&entry.cell(tx, "partner_id").await?, "partner_id")?
        };
        let taxes = crate::fpos::product_taxes(tx, &record, sale, partner).await?;
        assign.insert_commands("tax_ids".into(), vec![Command::Set(taxes)]);
        if let Some(account) = crate::product_accounts::propose(
            tx,
            &company_env,
            crate::product_accounts::Document {
                company: head.company,
                sale,
                partner,
                journal: head.journal,
                date: head.date.or(head.invoice_date),
            },
            &BTreeSet::from([product]),
        )
        .await?
        .remove(&product)
        {
            assign.insert("account_id".into(), Cell::Id(account));
        }
        line.write_base(tx, assign).await?;
        preview_line_amounts(tx, line, &head, refund).await?;
        Ok(OnchangeResult::none())
    }

    /// Another unit on an invoice line brings the product's price for that unit. A line that comes
    /// from an order keeps the agreed price, and so does a product without a price.
    #[onchange("product_uom_id")]
    async fn _onchange_unit_price(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let line = this.as_records();
        let entry = line.related(tx, "move_id").await?;
        let Some(head) = move_head_for_onchange(tx, this.env(), &entry).await? else {
            return Ok(OnchangeResult::none());
        };
        let Some(move_type) = head.move_type.as_deref().filter(|k| is_invoice(k)) else {
            return Ok(OnchangeResult::none());
        };
        let from_order = !entry.is_empty()
            && matches!(entry.cell(tx, "invoice_origin").await?, Cell::Str(origin) if !origin.is_empty());
        if !from_order
            && let Some(product) = id_of(&line.cell(tx, "product_id").await?, "product_id")?
            && let Some(unit) = id_of(&line.cell(tx, "product_uom_id").await?, "product_uom_id")?
        {
            let product = this
                .env()
                .with_company(head.company)?
                .records("product.product")?
                .browse([product])?;
            let price = product_price(tx, &product, is_sale(move_type), &head, Some(unit)).await?;
            if !price.is_zero() {
                line.write_base(
                    tx,
                    RawVals::new().set_cell("price_unit", Cell::Decimal(price)),
                )
                .await?;
            }
        }
        preview_line_amounts(tx, line, &head, is_refund(move_type)).await?;
        Ok(OnchangeResult::none())
    }

    /// Recomputes `price_subtotal` and `price_total` in memory when quantity, price, discount,
    /// taxes, unit or display type change on a draft invoice line.
    #[onchange(
        "quantity",
        "price_unit",
        "discount",
        "tax_ids",
        "product_uom_id",
        "display_type"
    )]
    async fn _onchange_line_amounts(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let line = this.as_records();
        let entry = line.related(tx, "move_id").await?;
        let Some(head) = move_head_for_onchange(tx, this.env(), &entry).await? else {
            return Ok(OnchangeResult::none());
        };
        let Some(move_type) = head.move_type.as_deref().filter(|k| is_invoice(k)) else {
            return Ok(OnchangeResult::none());
        };
        preview_line_amounts(tx, line, &head, is_refund(move_type)).await?;
        Ok(OnchangeResult::none())
    }

    /// Live `onchange` for manual journal items: keep `amount_currency` synchronized with
    /// `balance` for company-currency lines without writing read-only generated `debit`/`credit`.
    #[onchange("balance")]
    async fn _onchange_balance_currency(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let line = this.as_records();
        let balance = amount(&line.cell(tx, "balance").await?, "balance")?;
        let line_currency = id_of(&line.cell(tx, "currency_id").await?, "currency_id")?;
        let entry = line.related(tx, "move_id").await?;
        let company_currency = match move_head_for_onchange(tx, this.env(), &entry).await? {
            Some(head) => Some(head.company_currency),
            None => None,
        };
        let same_currency = match (line_currency, company_currency) {
            (Some(lc), Some(cc)) => lc == cc,
            (None, _) | (_, None) => true,
        };
        let mut assign = RawVals::new();
        if same_currency {
            assign.insert("amount_currency".into(), Cell::Decimal(balance));
        } else {
            let cur_amt = amount(&line.cell(tx, "amount_currency").await?, "amount_currency")?;
            let opposite_sign = (cur_amt > Decimal::ZERO && balance < Decimal::ZERO)
                || (cur_amt < Decimal::ZERO && balance > Decimal::ZERO);
            if opposite_sign {
                assign.insert("amount_currency".into(), Cell::Decimal(-cur_amt));
            }
        }
        if !assign.is_empty() {
            line.write_base(tx, assign).await?;
        }
        Ok(OnchangeResult::none())
    }
}

async fn recompute_move_totals(
    tx: &mut Transaction,
    env: &Env,
    entry: &Records,
) -> Result<OnchangeResult> {
    if let Cell::Str(state) = entry.cell(tx, "state").await?
        && state.as_ref() != "draft"
    {
        return Ok(OnchangeResult::none());
    }
    let Some(head) = move_head_for_onchange(tx, env, entry).await? else {
        return Ok(OnchangeResult::none());
    };
    let move_type = head.move_type.as_deref().unwrap_or("entry");
    if move_type == "entry" {
        let lines = entry.related(tx, "line_ids").await?;
        // The stored total (`moves::refresh_entry_totals`), without a conversion: an amount in
        // another currency than the entry's does not count.
        let home = head.currency == head.company_currency;
        let (mut debit, mut credit) = (Decimal::ZERO, Decimal::ZERO);
        let mut mixed = false;
        for line in lines.iter() {
            // Avoid virtual generated `debit` on in-memory records; derive debit side from stored
            // `balance` and `amount_currency`.
            let balance = amount(&line.cell(tx, "balance").await?, "balance")?;
            let amt_curr = amount(&line.cell(tx, "amount_currency").await?, "amount_currency")?;
            let currency = id_of(&line.cell(tx, "currency_id").await?, "currency_id")?;
            let value = if home && !balance.is_zero() {
                balance
            } else if currency.is_none_or(|currency| currency == head.currency) {
                amt_curr
            } else {
                mixed |= balance > Decimal::ZERO;
                Decimal::ZERO
            };
            if value > Decimal::ZERO {
                debit = add_total(debit, value)?;
            } else {
                credit = add_total(credit, -value)?;
            }
        }
        let total = if mixed { credit } else { debit };
        entry
            .write_base(
                tx,
                RawVals::new().set_cell("amount_total", Cell::Decimal(total)),
            )
            .await?;
        return Ok(OnchangeResult::none());
    }
    if !is_invoice(move_type) {
        return Ok(OnchangeResult::none());
    }
    let company_env = env.with_company(head.company)?;
    let lines = entry.related(tx, "invoice_line_ids").await?;
    let mut tax_ids = BTreeSet::new();
    for line in lines.iter() {
        if is_product_line_display(&line.cell(tx, "display_type").await?) {
            tax_ids.extend(ids_of(&line.cell(tx, "tax_ids").await?));
        }
    }
    let (taxes, repartitions, _) = load_taxes(tx, &company_env, &tax_ids).await?;
    let table = RoundingTable::load(&company_env, tx, &[rec(head.currency)?]).await?;
    let increment = table.get(rec(head.currency)?)?.increment();
    let refund = is_refund(move_type);

    let mut untaxed = Decimal::ZERO;
    let mut by_key: BTreeMap<TaxBucketKey, Decimal> = BTreeMap::new();
    for line in lines.iter() {
        if !is_product_line_display(&line.cell(tx, "display_type").await?) {
            line.write_base(
                tx,
                RawVals::new()
                    .set_cell("price_subtotal", Cell::Decimal(Decimal::ZERO))
                    .set_cell("price_total", Cell::Decimal(Decimal::ZERO)),
            )
            .await?;
            continue;
        }
        let line_tax_ids = ids_of(&line.cell(tx, "tax_ids").await?);
        let defs: Vec<TaxDef> = line_tax_ids
            .iter()
            .map(|t| {
                taxes
                    .get(t)
                    .map(|(def, _)| def.clone())
                    .ok_or_else(|| Error::invariant(format!("tax {t} was not loaded")))
            })
            .collect::<Result<_>>()?;
        let result = compute_line(
            head.price_only_credit,
            BaseLine {
                price_unit: amount(&line.cell(tx, "price_unit").await?, "price_unit")?,
                quantity: amount(&line.cell(tx, "quantity").await?, "quantity")?,
                discount: amount(&line.cell(tx, "discount").await?, "discount")?,
                taxes: &defs,
                increment,
            },
        )?;
        untaxed = add_total(untaxed, result.total_excluded)?;
        let base_account = id_of(&line.cell(tx, "account_id").await?, "account_id")?;
        let mut effective_line_tax = Decimal::ZERO;
        for tax in &result.taxes {
            let own_reps = repartitions
                .iter()
                .filter(|r| r.tax == tax.tax_id && r.refund == refund);
            let distributed = distribute(tax.amount, own_reps, increment)?;
            if distributed.is_empty() {
                effective_line_tax = add_total(effective_line_tax, tax.amount)?;
                let slot = by_key
                    .entry(TaxBucketKey::Tax(tax.tax_id, base_account))
                    .or_insert(Decimal::ZERO);
                *slot = add_total(*slot, tax.amount)?;
            } else {
                for (rep, part) in distributed {
                    effective_line_tax = add_total(effective_line_tax, part)?;
                    let key = TaxBucketKey::Repartition(rep.id, rep.account.or(base_account));
                    let slot = by_key.entry(key).or_insert(Decimal::ZERO);
                    *slot = add_total(*slot, part)?;
                }
            }
        }
        let effective_price_total = add_total(result.total_excluded, effective_line_tax)?;
        line.write_base(
            tx,
            RawVals::new()
                .set_cell("price_subtotal", Cell::Decimal(result.total_excluded))
                .set_cell("price_total", Cell::Decimal(effective_price_total)),
        )
        .await?;
    }
    let mut tax_total = Decimal::ZERO;
    for part in by_key.values() {
        if !part.is_zero() {
            tax_total = add_total(tax_total, *part)?;
        }
    }
    let amount_total = add_total(untaxed, tax_total)?;
    let mut vals = RawVals::new()
        .set_cell("amount_untaxed", Cell::Decimal(untaxed))
        .set_cell("amount_tax", Cell::Decimal(tax_total))
        .set_cell("amount_total", Cell::Decimal(amount_total))
        .set_cell("amount_residual", Cell::Decimal(amount_total));

    let date_ref = head.invoice_date.or(head.date);
    let due = if let (Some(term), Some(date_ref)) = (head.term, date_ref) {
        let terms = payterm::load_terms(tx, &company_env, &[term]).await?;
        let term_lines = terms
            .get(&term)
            .ok_or_else(|| Error::invariant(format!("payment term {term} was not loaded")))?;
        let mut max_due: Option<Date> = None;
        for line in term_lines {
            let d = terms_compute::due_date(line, date_ref)?;
            max_due = Some(max_due.map_or(d, |seen| seen.max(d)));
        }
        max_due
    } else {
        match (head.due, date_ref) {
            (Some(due), Some(start)) if due < start => Some(start),
            (Some(due), _) => Some(due),
            (None, start) => start,
        }
    };
    if let Some(due) = due {
        vals.insert("invoice_date_due".into(), Cell::Date(due));
    }
    entry.write_base(tx, vals).await?;
    Ok(OnchangeResult::none())
}

#[methods(AccountMove, addon = "account")]
impl AccountMove {
    /// Live `onchange` when `partner_id` changes on a draft invoice: takes the partner's
    /// company-scoped payment terms, or none, and refreshes totals and due date before Save.
    #[onchange("partner_id")]
    async fn _onchange_partner_payment_term(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let entry = this.as_records();
        if let Cell::Str(state) = entry.cell(tx, "state").await?
            && state.as_ref() != "draft"
        {
            return Ok(OnchangeResult::none());
        }
        if let Some(head) = move_head_for_onchange(tx, this.env(), entry).await?
            && let Some(move_type) = head.move_type.as_deref().filter(|k| is_invoice(k))
            && let Some(partner) = id_of(&entry.cell(tx, "partner_id").await?, "partner_id")?
        {
            let term =
                super::partner_terms(tx, this.env(), head.company, is_sale(move_type), partner)
                    .await?;
            // a new form with terms of its own opens with this method too
            let given = this
                .env()
                .context()
                .contains("default_invoice_payment_term_id");
            if term.is_some() || !given {
                let term = term.map_or(Cell::Null, Cell::Id);
                entry
                    .write_base(tx, RawVals::new().set_cell("invoice_payment_term_id", term))
                    .await?;
            }
        }
        recompute_move_totals(tx, this.env(), entry).await
    }

    /// Live `onchange` when `invoice_payment_term_id` is emptied on a draft invoice: the due date
    /// of the former terms goes back to the invoice date. No other change touches a due date that
    /// was typed without terms, so this stays out of the totals.
    #[onchange("invoice_payment_term_id")]
    async fn _onchange_payment_terms_removed(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let entry = this.as_records();
        if let Some(head) = move_head_for_onchange(tx, this.env(), entry).await?
            && head.move_type.as_deref().is_some_and(is_invoice)
            && head.term.is_none()
            && !this.env().context().contains("default_invoice_date_due")
            && let Some(start) = head.invoice_date.or(head.date)
        {
            entry
                .write_base(
                    tx,
                    RawVals::new().set_cell("invoice_date_due", Cell::Date(start)),
                )
                .await?;
        }
        Ok(OnchangeResult::none())
    }

    /// Live `onchange` when `journal_id` or `company_id` changes on a draft entry/invoice: takes
    /// the currency of the journal. A journal without one keeps the currency of the entry, because
    /// no price is converted. Without either, and after a change of the company, it is the
    /// company's currency.
    #[onchange("journal_id", "company_id")]
    async fn _onchange_journal_currency(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let entry = this.as_records();
        if let Cell::Str(state) = entry.cell(tx, "state").await?
            && state.as_ref() != "draft"
        {
            return Ok(OnchangeResult::none());
        }
        let env = this.env();
        let mut currency = None;
        let mut keep = env.context().contains("default_currency_id");
        if let Some(jid) = id_of(&entry.cell(tx, "journal_id").await?, "journal_id")? {
            let jrec = env.records("account.journal")?.browse([jid])?;
            currency = id_of(&jrec.cell(tx, "currency_id").await?, "currency_id")?;
            let company = id_of(&entry.cell(tx, "company_id").await?, "company_id")?;
            if let Some(jcomp) = id_of(&jrec.cell(tx, "company_id").await?, "company_id")? {
                if let Some(company) = company {
                    // a journal of another company is left from before the company changed
                    keep |= super::company_line(tx, env, company)
                        .await?
                        .contains(&jcomp);
                } else {
                    entry
                        .write_base(tx, RawVals::new().set_cell("company_id", Cell::Id(jcomp)))
                        .await?;
                }
            }
        }
        if currency.is_none() && keep {
            currency = id_of(&entry.cell(tx, "currency_id").await?, "currency_id")?;
        }
        if currency.is_none() {
            let company = match id_of(&entry.cell(tx, "company_id").await?, "company_id")? {
                Some(c) => Some(c),
                None => env.company_id()?,
            };
            if let Some(cid) = company {
                let crec = env.records("res.company")?.browse([cid])?;
                currency = id_of(&crec.cell(tx, "currency_id").await?, "currency_id")?;
            }
        }
        if let Some(cur) = currency {
            entry
                .write_base(tx, RawVals::new().set_cell("currency_id", Cell::Id(cur)))
                .await?;
        }
        recompute_move_totals(tx, env, entry).await
    }

    /// Live `onchange` when `invoice_date` changes on an invoice: the accounting date follows it, as
    /// on create and write. The form sends both dates, so the server no longer derives this one.
    /// Without payment terms the due date moves along while it still is the former date.
    #[onchange("invoice_date")]
    async fn _onchange_invoice_date(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let entry = this.as_records();
        if let Some(head) = move_head_for_onchange(tx, this.env(), entry).await?
            && head.move_type.as_deref().is_some_and(is_invoice)
            && let Some(date) = head.invoice_date
        {
            let mut vals = RawVals::new().set_cell("date", Cell::Date(date));
            if head.term.is_none() && head.due.is_some() && head.due == head.date {
                vals.insert("invoice_date_due".into(), Cell::Date(date));
            }
            entry.write_base(tx, vals).await?;
        }
        Ok(OnchangeResult::none())
    }

    /// Live `onchange` for `account.move`: recomputes draft invoice line amounts, tax totals
    /// (with repartition rounding), `amount_untaxed`, `amount_tax`, `amount_total`,
    /// `amount_residual` and `invoice_date_due` (and `amount_total` on plain entries) before Save.
    #[onchange(
        "invoice_line_ids",
        "line_ids",
        "currency_id",
        "invoice_payment_term_id",
        "invoice_date",
        "date"
    )]
    async fn _onchange_move_totals(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        recompute_move_totals(tx, this.env(), this.as_records()).await
    }
}
