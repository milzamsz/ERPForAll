// SPDX-License-Identifier: MIT OR Apache-2.0
//! Taxes with an exchange rate of their own (`account.tax.exchange_rate`).
//!
//! On a document in another currency such a tax is calculated in company currency: the line prices
//! at the rate of type `tax` that is valid on the tax date, then the tax. Everything else, the amount
//! due included, stays at the rate of the document, and one generated item books the difference as an
//! exchange result. A credit note gives back what its original booked.
//!
//! While the rate or an exchange account is missing, the tax stays at the rate of the document and the
//! document says what is missing (`tax_rate_note`), which stops posting.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use erp_addon_base::money::RateBook;
use erp_sdk::ErrorKind;
use erp_sdk::money::Increment;
use erp_sdk::prelude::*;

use super::{
    Invoice, InvoiceTaxKey, Line, Repartition, amounts_in, compute_line, direction_sign,
    distribute, id, is_refund, nth, real, text, total,
};
use crate::moves::{Conversion, convert_amounts, unchecked};
use crate::tax::compute::{AmountType, BaseLine, TaxDef, TaxKind};

const EXCHANGE: &str = "tax_exchange";

fn out_of_range() -> Error {
    Error::validation("A tax amount exceeds the range of amounts.")
}

fn db(error: impl std::fmt::Display) -> Error {
    Error::db(format!("The credited taxes could not be read: {error}"))
}

fn times(a: Decimal, b: Decimal) -> Result<Decimal> {
    a.checked_mul(b).ok_or_else(out_of_range)
}

/// A tax with the sign the document shows: in the document currency, and with its base in company
/// currency.
#[derive(Clone, Copy, Default)]
struct Amounts {
    foreign: Decimal,
    tax: Decimal,
    base: Decimal,
}

impl Amounts {
    fn add(&mut self, other: Self) -> Result<()> {
        self.foreign = total(self.foreign, other.foreign)?;
        self.tax = total(self.tax, other.tax)?;
        self.base = total(self.base, other.base)?;
        Ok(())
    }
}

/// One tax distribution line whatever the document kind: the tax and the place in its distribution,
/// which invoices and credit notes share.
type Position = (i64, usize);

/// A document with a tax at its own rate.
struct Document {
    /// Company currency for one unit of the document currency, and the first day of that rate.
    rate: Decimal,
    since: Option<Date>,
    taxes: BTreeSet<i64>,
    original: Option<i64>,
    gain: i64,
    loss: i64,
    items: BTreeMap<InvoiceTaxKey, Amounts>,
}

/// What a credited document booked, and what its other credit notes gave back.
#[derive(Default)]
struct Original {
    tax_date: Option<Date>,
    rate: Option<(Decimal, Option<Date>)>,
    booked: BTreeMap<Position, Amounts>,
    given: BTreeMap<Position, Amounts>,
    /// Whether each of its taxes had a rate of its own.
    taxes: BTreeMap<i64, bool>,
}

/// The documents of one sync whose taxes have a rate of their own.
#[derive(Default)]
pub(super) struct TaxRates {
    documents: BTreeMap<i64, Document>,
    notes: BTreeMap<i64, Arc<str>>,
    originals: BTreeMap<i64, Original>,
    /// The original of each credit note.
    credits: BTreeMap<i64, i64>,
    positions: BTreeMap<i64, Position>,
    /// New tax items at their own rate.
    creates: Vec<RawVals>,
}

/// The values of a tax item at its own rate.
pub(super) struct OwnRate {
    balance: Decimal,
    rate: Decimal,
    since: Option<Date>,
    base: Decimal,
}

impl OwnRate {
    pub(super) fn is_zero(&self) -> bool {
        self.balance.is_zero()
    }

    fn set(&self, vals: &mut RawVals, amount_currency: Decimal) {
        vals.insert("amount_currency".into(), Cell::Decimal(amount_currency));
        vals.insert("balance".into(), Cell::Decimal(self.balance));
        vals.insert("tax_rate".into(), Cell::Decimal(self.rate));
        vals.insert(
            "tax_rate_date".into(),
            self.since.map_or(Cell::Null, Cell::Date),
        );
        vals.insert("tax_rate_base".into(), Cell::Decimal(self.base));
    }
}

/// The amounts of an existing tax item, at its own rate or at the one of the document. An item that
/// loses its own rate is converted again.
pub(super) fn update_item(
    update: &mut RawVals,
    line: &Line,
    invoice: &Invoice,
    amount_currency: Decimal,
    reconvert: bool,
    own: Option<&OwnRate>,
) {
    if let Some(own) = own {
        if line.currency != Some(invoice.currency) {
            update.insert("currency_id".into(), Cell::Id(invoice.currency));
        }
        if !update.is_empty()
            || line.amount_currency != amount_currency
            || line.balance != own.balance
            || line.tax_rate != own.rate
            || line.tax_rate_date != own.since
            || line.tax_rate_base != own.base
        {
            own.set(update, amount_currency);
        }
        return;
    }
    let lost = !line.tax_rate.is_zero();
    amounts_in(update, line, invoice, amount_currency, reconvert || lost);
    if lost {
        for field in ["tax_rate", "tax_rate_date", "tax_rate_base"] {
            update.insert(field.into(), Cell::Null);
        }
    }
}

/// Finds the rates of the documents among `invoices` that need one. Documents in company currency
/// read nothing.
pub(super) async fn load(
    tx: &mut Transaction,
    env: &Env,
    invoices: &[Invoice],
    lines: &[Line],
    repartitions: &[Repartition],
) -> Result<TaxRates> {
    let mut rates = TaxRates::default();
    let foreign: Vec<&Invoice> = invoices
        .iter()
        .filter(|i| i.currency != i.company_currency && i.issued_tax.is_none())
        .collect();
    if foreign.is_empty() {
        return Ok(rates);
    }
    let mut places = BTreeMap::<(i64, bool), usize>::new();
    for rep in repartitions {
        let place = places.entry((rep.tax, rep.refund)).or_default();
        rates.positions.insert(rep.id, (rep.tax, *place));
        *place += 1;
    }
    load_originals(tx, &foreign, &mut rates).await?;
    let mut used = BTreeMap::<i64, BTreeSet<i64>>::new();
    for line in lines.iter().filter(|l| l.kind.as_ref() == "product") {
        used.entry(line.move_id)
            .or_default()
            .extend(line.taxes.iter().copied());
    }
    let taxes = env.records("account.tax")?.browse(
        foreign
            .iter()
            .filter_map(|i| used.get(&i.id))
            .flatten()
            .copied()
            .collect::<BTreeSet<_>>(),
    )?;
    let settings = taxes.cells(tx, "exchange_rate").await?;
    let mut own = BTreeSet::new();
    for (i, tax) in taxes.ids().into_iter().enumerate() {
        if text(nth(&settings, i, "exchange_rate")?, "exchange_rate")?.as_deref() == Some("tax") {
            own.insert(tax);
        }
    }
    let mut found = BTreeMap::new();
    for invoice in foreign {
        let original = rates.credits.get(&invoice.id).copied();
        let booked = original.and_then(|id| rates.originals.get(&id));
        let taxes: BTreeSet<i64> = used
            .get(&invoice.id)
            .into_iter()
            .flatten()
            .copied()
            .filter(|tax| {
                booked
                    .and_then(|o| o.taxes.get(tax).copied())
                    .unwrap_or_else(|| own.contains(tax))
            })
            .collect();
        if taxes.is_empty() {
            continue;
        }
        let rate = match booked.and_then(|o| o.rate) {
            Some(rate) => Ok(rate),
            None => {
                let day = invoice
                    .tax_date
                    .or(invoice.invoice_date)
                    .or(invoice.date)
                    .ok_or_else(|| {
                        Error::invariant(format!("draft invoice {} has no date", invoice.id))
                    })?;
                let key = (invoice.company, invoice.currency, day);
                if let Entry::Vacant(slot) = found.entry(key) {
                    slot.insert(unit_rate(tx, env, invoice, day).await?);
                }
                found[&key].clone()
            }
        };
        let accounts = exchange_accounts(tx, env, invoice.company).await?;
        match (rate, accounts) {
            (Ok((rate, since)), Some((gain, loss))) => {
                let document = Document {
                    rate,
                    since,
                    taxes,
                    original,
                    gain,
                    loss,
                    items: BTreeMap::new(),
                };
                rates.documents.insert(invoice.id, document);
            }
            (Err(missing), _) => {
                rates.notes.insert(invoice.id, missing);
            }
            (_, None) => {
                rates.notes.insert(
                    invoice.id,
                    "Configure the company's exchange gain and loss accounts.".into(),
                );
            }
        }
    }
    Ok(rates)
}

/// The rate of type `tax` on `day`, or the text that says which one is missing.
async fn unit_rate(
    tx: &mut Transaction,
    env: &Env,
    invoice: &Invoice,
    day: Date,
) -> Result<std::result::Result<(Decimal, Option<Date>), Arc<str>>> {
    let (from, to) = (real(invoice.currency)?, real(invoice.company_currency)?);
    let company = real(invoice.company)?;
    let book = RateBook::load_typed(env, tx, company, day, "tax", &[from, to]).await?;
    match book.unit_rate(from, to) {
        Ok(rate) => Ok(Ok(rate)),
        Err(error) if error.kind() == ErrorKind::UserError => {
            let currency = env.records("res.currency")?.browse([invoice.currency])?;
            let code = text(&currency.cell(tx, "name").await?, "name")?
                .ok_or_else(|| Error::invariant("a currency has no code"))?;
            Ok(Err(format!(
                "No tax exchange rate is valid for {code} on {day}. An accountant can add it under \
                 Accounting > Configuration > Tax Exchange Rates."
            )
            .into()))
        }
        Err(error) => Err(error),
    }
}

async fn exchange_accounts(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
) -> Result<Option<(i64, i64)>> {
    let company = env.records("res.company")?.browse([company])?;
    let mut accounts = Vec::new();
    for field in [
        "income_currency_exchange_account_id",
        "expense_currency_exchange_account_id",
    ] {
        accounts.extend(id(&company.cell(tx, field).await?, field)?);
    }
    Ok(match accounts[..] {
        [gain, loss] => Some((gain, loss)),
        _ => None,
    })
}

/// Reads what the originals of the credit notes among `foreign` booked, and what the posted credit
/// notes of the same originals gave back.
async fn load_originals(
    tx: &mut Transaction,
    foreign: &[&Invoice],
    rates: &mut TaxRates,
) -> Result<()> {
    // a reversal always has a settlement account, unless its original was worth nothing
    let ids: Vec<i64> = foreign
        .iter()
        .filter(|i| i.reversal_account.is_some() || is_refund(&i.move_type))
        .map(|i| i.id)
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let links = tx
        .query(
            "SELECT DISTINCT l.move_id::int8, o.move_id::int8, s.tax_date \
             FROM account_move_line l \
             JOIN account_move_line o ON o.id = l.analytic_reversal_line_id \
             JOIN account_move s ON s.id = o.move_id \
             WHERE l.move_id = ANY($1::int8[]) AND l.display_type = 'product'",
            &[&ids],
        )
        .await?;
    if links.is_empty() {
        return Ok(());
    }
    for link in &links {
        let original: i64 = link.try_get(1).map_err(db)?;
        rates.credits.insert(link.try_get(0).map_err(db)?, original);
        rates.originals.entry(original).or_default().tax_date = link.try_get(2).map_err(db)?;
    }
    let sources: Vec<i64> = rates.originals.keys().copied().collect();
    let rows = tx
        .query(
            "SELECT d.original::int8, d.id = d.original, m.move_type::text, \
                    t.tax_repartition_line_id::int8, SUM(t.amount_currency), SUM(t.balance), \
                    SUM(COALESCE(t.tax_rate_base, 0)), MAX(COALESCE(t.tax_rate, 0)), \
                    MAX(t.tax_rate_date) \
             FROM (SELECT id AS original, id FROM unnest($1::int8[]) s(id) \
                   UNION \
                   SELECT o.move_id, c.move_id FROM account_move_line o \
                   JOIN account_move_line c ON c.analytic_reversal_line_id = o.id \
                    AND c.parent_state = 'posted' \
                   WHERE o.move_id = ANY($1::int8[]) AND o.display_type = 'product') d \
             JOIN account_move m ON m.id = d.id \
             JOIN account_move_line t ON t.move_id = d.id AND t.display_type = 'tax' \
              AND t.tax_repartition_line_id IS NOT NULL \
             GROUP BY d.original, d.id, m.move_type, t.tax_repartition_line_id",
            &[&sources],
        )
        .await?;
    for row in &rows {
        let rep: i64 = row.try_get(3).map_err(db)?;
        // a tax that no credit note here uses
        let Some(&position) = rates.positions.get(&rep) else {
            continue;
        };
        let original = rates
            .originals
            .get_mut(&row.try_get(0).map_err(db)?)
            .ok_or_else(|| Error::invariant("a credited document was not asked for"))?;
        let sign = direction_sign(row.try_get(2).map_err(db)?);
        let amounts = Amounts {
            foreign: sign * row.try_get::<_, Decimal>(4).map_err(db)?,
            tax: sign * row.try_get::<_, Decimal>(5).map_err(db)?,
            base: row.try_get(6).map_err(db)?,
        };
        if row.try_get(1).map_err(db)? {
            let rate: Decimal = row.try_get(7).map_err(db)?;
            let own = !rate.is_zero();
            original.taxes.insert(position.0, own);
            if own {
                original.rate = Some((rate, row.try_get(8).map_err(db)?));
            }
            original.booked.entry(position).or_default().add(amounts)?;
        } else {
            original.given.entry(position).or_default().add(amounts)?;
        }
    }
    Ok(())
}

impl TaxRates {
    /// The taxes of a product line that have their own rate: tax and base in company currency by
    /// distribution line. The line is calculated once more with its prices at the tax rate, so a
    /// price that includes the tax and a tax on another tax work as in the document currency.
    pub(super) fn line(
        &self,
        invoice: &Invoice,
        line: &Line,
        defs: &[TaxDef],
        repartitions: &[Repartition],
        increments: &BTreeMap<i64, Increment>,
    ) -> Result<BTreeMap<i64, (Decimal, Decimal)>> {
        let mut shares = BTreeMap::new();
        let Some(document) = self.documents.get(&invoice.id) else {
            return Ok(shares);
        };
        let increment = company_increment(invoice, increments)?;
        let mut taxes = defs.to_vec();
        for tax in &mut taxes {
            if matches!(tax.kind, TaxKind::Simple(AmountType::Fixed)) {
                tax.amount = times(tax.amount, document.rate)?;
            }
        }
        let result = compute_line(
            invoice.price_only_credit,
            BaseLine {
                price_unit: times(line.price_unit, document.rate)?,
                quantity: line.quantity,
                discount: line.discount,
                taxes: &taxes,
                increment,
            },
        )?;
        let refund = is_refund(&invoice.move_type);
        for tax in result
            .taxes
            .iter()
            .filter(|tax| document.taxes.contains(&tax.tax_id))
        {
            let split = |amount| {
                let own = repartitions
                    .iter()
                    .filter(|r| r.tax == tax.tax_id && r.refund == refund);
                distribute(amount, own, increment)
            };
            for ((rep, amount), (_, base)) in split(tax.amount)?.into_iter().zip(split(tax.base)?) {
                shares.insert(rep.id, (amount, base));
            }
        }
        Ok(shares)
    }

    /// Adds the share of a line to its tax item. Does nothing for a tax at the rate of the document.
    pub(super) fn add(
        &mut self,
        invoice: &Invoice,
        key: &InvoiceTaxKey,
        foreign: Decimal,
        share: Option<&(Decimal, Decimal)>,
    ) -> Result<()> {
        if let Some(&(tax, base)) = share
            && let Some(document) = self.documents.get_mut(&invoice.id)
        {
            document
                .items
                .entry(key.clone())
                .or_default()
                .add(Amounts { foreign, tax, base })?;
        }
        Ok(())
    }

    /// A credit note gives back the tax its original booked, in proportion to the tax in the document
    /// currency. The one that gives back the last of that takes the rest, so nothing stays behind.
    pub(super) fn give_back(
        &mut self,
        invoice: &Invoice,
        increments: &BTreeMap<i64, Increment>,
    ) -> Result<()> {
        let Some(document) = self.documents.get_mut(&invoice.id) else {
            return Ok(());
        };
        let Some(original) = document.original.and_then(|id| self.originals.get_mut(&id)) else {
            return Ok(());
        };
        let increment = company_increment(invoice, increments)?;
        let share = |amount: Decimal, part: Decimal, whole: Decimal| -> Result<Decimal> {
            if whole.is_zero() {
                return Ok(Decimal::ZERO);
            }
            let exact = times(amount, part)?
                .checked_div(whole)
                .ok_or_else(out_of_range)?;
            Ok(increment.quantize(exact, erp_addon_base::money::CURRENCY_ROUNDING_MODE)?)
        };
        let mut groups = BTreeMap::<Position, Vec<&mut Amounts>>::new();
        for ((rep, ..), item) in &mut document.items {
            if let Some(position) = self.positions.get(rep) {
                groups.entry(*position).or_default().push(item);
            }
        }
        for (position, mut items) in groups {
            let Some(booked) = original.booked.get(&position) else {
                continue;
            };
            let given = original.given.entry(position).or_default();
            let foreign = items
                .iter()
                .try_fold(Decimal::ZERO, |sum, item| total(sum, item.foreign))?;
            let open = booked.foreign - given.foreign - foreign;
            let mut left =
                if open.is_zero() || open.is_sign_negative() != booked.foreign.is_sign_negative() {
                    Amounts {
                        foreign,
                        tax: booked.tax - given.tax,
                        base: booked.base - given.base,
                    }
                } else {
                    Amounts {
                        foreign,
                        tax: share(booked.tax, foreign, booked.foreign)?,
                        base: share(booked.base, foreign, booked.foreign)?,
                    }
                };
            // the next credit note of the same batch goes on from here
            given.add(left)?;
            let whole = left;
            let last = items.pop();
            for item in items {
                item.tax = share(whole.tax, item.foreign, foreign)?;
                item.base = share(whole.base, item.foreign, foreign)?;
                left.tax -= item.tax;
                left.base -= item.base;
            }
            if let Some(last) = last {
                last.tax = left.tax;
                last.base = left.base;
            }
        }
        Ok(())
    }

    /// The values of the tax item `key`; `None` for a tax at the rate of the document.
    pub(super) fn item(&self, invoice: &Invoice, key: &InvoiceTaxKey) -> Option<OwnRate> {
        let document = self.documents.get(&invoice.id)?;
        let item = document.items.get(key)?;
        Some(OwnRate {
            balance: direction_sign(&invoice.move_type) * item.tax,
            rate: document.rate,
            since: document.since,
            base: item.base,
        })
    }

    /// Leaves a new tax item to [`Self::book`].
    pub(super) fn create(&mut self, own: &OwnRate, mut vals: RawVals, amount_currency: Decimal) {
        own.set(&mut vals, amount_currency);
        self.creates.push(vals);
    }

    /// The header values that differ from what is stored. A credit note shows the day that chose the
    /// rate of its original.
    pub(super) fn header(&self, invoice: &Invoice) -> RawVals {
        let mut vals = RawVals::new();
        let note = self.notes.get(&invoice.id);
        let own = note.is_some() || self.documents.contains_key(&invoice.id);
        if invoice.own_tax_rate != own {
            vals.insert("own_tax_rate".into(), Cell::Bool(own));
        }
        if invoice.tax_rate_note.as_ref() != note {
            vals.insert(
                "tax_rate_note".into(),
                note.map_or(Cell::Null, |note| Cell::Str(note.clone())),
            );
        }
        let original = self
            .documents
            .get(&invoice.id)
            .and_then(|document| self.originals.get(&document.original?));
        if let Some(original) = original.filter(|o| o.rate.is_some())
            && invoice.tax_date != original.tax_date
        {
            vals.insert(
                "tax_date".into(),
                original.tax_date.map_or(Cell::Null, Cell::Date),
            );
        }
        vals
    }

    /// What the taxes of `document` are worth at its rate by the stored items: the taxes and the
    /// exchange item together. `None` when their amounts in the document currency changed. Like the
    /// other items, they are not converted again because a rate was entered after them.
    fn stored(
        &self,
        invoice: &Invoice,
        document: &Document,
        lines: &[Line],
    ) -> Result<Option<Decimal>> {
        let mut worth = Decimal::ZERO;
        let mut before = Vec::new();
        for line in lines.iter().filter(|l| l.move_id == invoice.id) {
            match line.kind.as_ref() {
                EXCHANGE => {}
                "tax" => {
                    let position = line.repartition.and_then(|rep| self.positions.get(&rep));
                    if position.is_some_and(|(tax, _)| document.taxes.contains(tax)) {
                        before.push(line.amount_currency);
                    } else if line.tax_rate.is_zero() {
                        continue;
                    } else {
                        // the exchange item counts a tax that is gone or lost its own rate
                        return Ok(None);
                    }
                }
                _ => continue,
            }
            if line.currency != Some(invoice.currency) {
                return Ok(None);
            }
            worth = total(worth, line.balance)?;
        }
        let sign = direction_sign(&invoice.move_type);
        let mut now: Vec<_> = document.items.values().map(|i| sign * i.foreign).collect();
        for amounts in [&mut before, &mut now] {
            amounts.retain(|amount| !amount.is_zero());
            amounts.sort();
        }
        Ok((before == now).then_some(worth))
    }

    /// Creates the new tax items, and creates, corrects or removes the exchange item of every document
    /// of the sync. The documents `reconverted` have another date or currency.
    pub(super) async fn book(
        &mut self,
        tx: &mut Transaction,
        env: &Env,
        invoices: &[Invoice],
        lines: &[Line],
        reconverted: &BTreeSet<i64>,
    ) -> Result<()> {
        let mut conversions = Vec::new();
        let mut converted = Vec::new();
        let mut results = BTreeMap::<i64, Decimal>::new();
        for invoice in invoices {
            let Some(document) = self.documents.get(&invoice.id) else {
                continue;
            };
            let sign = direction_sign(&invoice.move_type);
            let date = invoice.date.ok_or_else(|| {
                Error::invariant(format!("draft invoice {} has no date", invoice.id))
            })?;
            let stored = if reconverted.contains(&invoice.id) {
                None
            } else {
                self.stored(invoice, document, lines)?
            };
            let result = results.entry(invoice.id).or_default();
            *result = stored.unwrap_or_default();
            for item in document.items.values() {
                *result = total(*result, -sign * item.tax)?;
                if stored.is_some() {
                    continue;
                }
                converted.push(invoice.id);
                conversions.push(Conversion {
                    company: invoice.company,
                    date,
                    company_currency: invoice.company_currency,
                    from: invoice.currency,
                    to: invoice.company_currency,
                    amount: sign * item.foreign,
                });
            }
        }
        let at_document_rate = convert_amounts(env, tx, &conversions).await?;
        for (invoice, amount) in converted.into_iter().zip(at_document_rate) {
            let result = results.entry(invoice).or_default();
            *result = total(*result, amount)?;
        }
        // only the system writes these items (`moves/line.rs`)
        let items = unchecked(&env.sudo(true).records("account.move.line")?);
        let mut creates = std::mem::take(&mut self.creates);
        let mut deletes = Vec::new();
        for invoice in invoices {
            let mut existing = lines
                .iter()
                .filter(|l| l.move_id == invoice.id && l.kind.as_ref() == EXCHANGE);
            let result = results.get(&invoice.id).copied().unwrap_or_default();
            if let Some(document) = self.documents.get(&invoice.id)
                && !result.is_zero()
            {
                let account = if result.is_sign_negative() {
                    document.gain
                } else {
                    document.loss
                };
                let line = existing.next();
                let same = line.is_some_and(|l| {
                    l.balance == result
                        && l.amount_currency.is_zero()
                        && l.account == Some(account)
                        && l.currency == Some(invoice.currency)
                        && l.partner == invoice.ledger_partner
                });
                let vals = RawVals::new()
                    .set_cell("account_id", Cell::Id(account))
                    .set_cell(
                        "partner_id",
                        invoice.ledger_partner.map_or(Cell::Null, Cell::Id),
                    )
                    .set_cell("currency_id", Cell::Id(invoice.currency))
                    .set_cell("amount_currency", Cell::Decimal(Decimal::ZERO))
                    .set_cell("balance", Cell::Decimal(result));
                match line {
                    Some(_) if same => {}
                    Some(line) => items.browse([line.id])?.write(tx, vals).await?,
                    None => creates.push(
                        vals.set_cell("move_id", Cell::Id(invoice.id))
                            .set_cell("display_type", Cell::Str(EXCHANGE.into()))
                            .set_cell("name", Cell::Str("Tax exchange difference".into())),
                    ),
                }
            }
            deletes.extend(existing.map(|l| l.id));
        }
        if !deletes.is_empty() {
            items.browse(deletes)?.unlink(tx).await?;
        }
        if !creates.is_empty() {
            items.create(tx, creates).await?;
        }
        Ok(())
    }
}

fn company_increment<'a>(
    invoice: &Invoice,
    increments: &'a BTreeMap<i64, Increment>,
) -> Result<&'a Increment> {
    increments
        .get(&invoice.company_currency)
        .ok_or_else(|| Error::invariant("a company currency has no loaded rounding"))
}
