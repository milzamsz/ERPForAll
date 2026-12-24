// SPDX-License-Identifier: MIT OR Apache-2.0
//! Taxes with an exchange rate of their own (`account.tax.exchange_rate`), such as a VAT that the
//! law converts at a ministerial rate. The invoice line sync books them at the rate of type `tax`
//! that is valid on the tax date of the document. The other items keep the rate of the books, and
//! so does the receivable or payable: the difference is an exchange result on the document.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RateBook};
use erp_sdk::money::{FxSnapshot, Increment, RateDateRule};
use erp_sdk::prelude::*;
use erp_sdk::{ErrorKind, Operation};

use crate::moves::AccountMove;
use crate::tax::compute::{self, AmountType, BaseLine, LineTaxes, TaxDef, TaxKind};

/// The rate type of these taxes. No other type stands in for it.
const TAX_RATE_TYPE: &str = "tax";
/// The decimals a rate is stored and applied with.
const RATE_DECIMALS: u32 = 16;

/// `account.move.tax.amount`: what a tax of a document amounts to in company currency, at which
/// rate. Written by the invoice line sync for the taxes with a rate of their own; credit notes
/// are negative.
#[model(
    name = "account.move.tax.amount",
    description = "Tax in Company Currency",
    order = "tax_date desc, id desc",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    unique_indexes = [(
        "_document_tax",
        "(move_id, tax_id, COALESCE(origin_move_id, 0))",
        "A tax has one amount per document."
    )]
)]
pub struct AccountMoveTaxAmount {
    /// The document.
    #[field(
        many2one,
        comodel = "account.move",
        required = true,
        ondelete = "cascade",
        index = true,
        string = "Document"
    )]
    pub move_id: Option<RecId>,
    /// Its company.
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict",
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Its partner.
    #[field(
        many2one,
        comodel = "res.partner",
        related = "move_id.partner_id",
        string = "Partner"
    )]
    pub partner_id: Option<RecId>,
    /// The tax.
    #[field(
        many2one,
        comodel = "account.tax",
        required = true,
        ondelete = "restrict",
        index = true,
        string = "Tax"
    )]
    pub tax_id: Option<RecId>,
    /// The document this one credits, whose rate it uses.
    #[field(
        many2one,
        comodel = "account.move",
        ondelete = "restrict",
        index = "btree_not_null",
        string = "Credited Document"
    )]
    pub origin_move_id: Option<RecId>,
    /// The day that counts for the tax return, also of a credit note. It gives the rate as well,
    /// but a credit note takes the rate of the document it credits.
    #[field(date, required = true, index = true, string = "Tax Date")]
    pub tax_date: Option<Date>,
    /// Currency of the document.
    #[field(
        many2one,
        comodel = "res.currency",
        required = true,
        ondelete = "restrict",
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Currency of the company.
    #[field(
        many2one,
        comodel = "res.currency",
        required = true,
        ondelete = "restrict",
        string = "Company Currency"
    )]
    pub company_currency_id: Option<RecId>,
    /// Company currency per unit of the document currency, for the tax.
    #[field(float, digits = 0, string = "Tax Rate")]
    pub rate: Decimal,
    /// The same for the other items of the document.
    #[field(float, digits = 0, string = "Rate of the Books")]
    pub document_rate: Decimal,
    /// The price the tax is calculated on, in the document currency.
    #[field(
        monetary,
        currency_field = "currency_id",
        string = "Price in Document Currency"
    )]
    pub document_base: Decimal,
    /// The tax in the document currency.
    #[field(
        monetary,
        currency_field = "currency_id",
        string = "Tax in Document Currency"
    )]
    pub document_tax: Decimal,
    /// The price at the tax rate.
    #[field(
        monetary,
        currency_field = "company_currency_id",
        string = "Converted Price"
    )]
    pub converted_price: Decimal,
    /// The base on the tax invoice: a part of the price when the law reduces it.
    #[field(monetary, currency_field = "company_currency_id", string = "Tax Base")]
    pub tax_base: Decimal,
    /// The tax, as it is booked.
    #[field(
        monetary,
        currency_field = "company_currency_id",
        string = "Tax Amount"
    )]
    pub tax_amount: Decimal,
    /// The percentage of the tax when the document was calculated.
    #[field(float, digits = 0, string = "Percentage")]
    pub percentage: Decimal,
    /// The tax base is the price times this percentage, divided by the statutory one. A credit note
    /// takes both from the document it credits.
    #[field(float, digits = 0, string = "Percentage of the Tax Base")]
    pub base_percentage: Decimal,
    /// The percentage the tax invoice names. Zero when the price is the base.
    #[field(float, digits = 0, string = "Statutory Percentage")]
    pub statutory_percentage: Decimal,
    /// A part of this tax, or of the price below it, has another exchange rate. Which line had which
    /// rate is not stored, so the document cannot be credited.
    #[field(boolean, default = false, string = "Several Exchange Rates")]
    pub mixed: bool,
}

fn kept_by_sync() -> Error {
    Error::access("The taxes in company currency follow the lines and the tax date of a document.")
}

#[methods(AccountMoveTaxAmount, addon = "account")]
impl AccountMoveTaxAmount {
    #[method(override)]
    async fn create(
        this: &RecordSet<AccountMoveTaxAmount>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if !this.env().su() {
            return Err(kept_by_sync());
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountMoveTaxAmount>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            return Err(kept_by_sync());
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountMoveTaxAmount>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            return Err(kept_by_sync());
        }
        sup.call(tx, this.as_records(), ()).await
    }
}

fn db(error: impl std::fmt::Display) -> Error {
    Error::db(format!(
        "The tax rate of a document could not be read: {error}"
    ))
}

fn range() -> Error {
    Error::validation("A tax in company currency exceeds the range of amounts.")
}

fn plus(a: Decimal, b: Decimal) -> Result<Decimal> {
    a.checked_add(b).ok_or_else(range)
}

fn round(value: Decimal, increment: &Increment) -> Result<Decimal> {
    Ok(increment.quantize(value, CURRENCY_ROUNDING_MODE)?)
}

fn record(id: i64) -> Result<RecId> {
    RecId::from_real(id).ok_or_else(|| Error::invariant(format!("record {id} is not stored")))
}

/// Company currency per unit of the document currency, with [`RATE_DECIMALS`] decimals.
fn unit_rate(snapshot: &FxSnapshot) -> Result<Decimal> {
    let increment = Increment::new(Decimal::new(1, RATE_DECIMALS))?;
    Ok(snapshot
        .convert_exact(Decimal::ONE)?
        .quantize(&increment, CURRENCY_ROUNDING_MODE)?)
}

/// The taxes of a batch that have a rate of their own.
#[derive(Default)]
pub(super) struct OwnTaxes {
    /// By their setting.
    set: BTreeSet<i64>,
    /// By the document a line credits, whatever the setting says by now: `(line, tax)`.
    credited: BTreeSet<(i64, i64)>,
    /// The rate the tax invoice names when the law reduces the base.
    statutory: BTreeMap<i64, Decimal>,
}

impl OwnTaxes {
    /// Whether `tax` on `line` has a rate of its own.
    pub(super) fn has(&self, line: i64, tax: i64) -> bool {
        self.set.contains(&tax) || self.credited.contains(&(line, tax))
    }
}

/// The taxes among `tax_ids` on the product `lines` that have a rate of their own.
pub(super) async fn own_rate_taxes(
    tx: &mut Transaction,
    env: &Env,
    tax_ids: &BTreeSet<i64>,
    lines: &[i64],
) -> Result<OwnTaxes> {
    let mut own = OwnTaxes::default();
    if tax_ids.is_empty() {
        return Ok(own);
    }
    let taxes = env
        .records("account.tax")?
        .browse(tax_ids.iter().copied())?;
    let sources = taxes.cells(tx, "exchange_rate").await?;
    let statutory = taxes.cells(tx, "statutory_rate").await?;
    for ((id, source), statutory) in taxes.ids().into_iter().zip(sources).zip(statutory) {
        if matches!(source, Cell::Str(source) if source.as_ref() == "tax") {
            own.set.insert(id);
        }
        if let Cell::Decimal(rate) = statutory
            && rate > Decimal::ZERO
        {
            own.statutory.insert(id, rate);
        }
    }
    tx.flush().await?;
    for row in &tx
        .query(
            "SELECT DISTINCT l.id::int8, r.tax_id::int8 FROM account_move_line l \
             JOIN account_move_line o ON o.id = l.analytic_reversal_line_id \
             JOIN account_move om ON om.id = o.move_id AND om.state = 'posted' \
             JOIN account_move_tax_amount r ON r.move_id = o.move_id \
             JOIN account_move_line_account_tax_rel t \
                 ON t.account_move_line_id = o.id AND t.account_tax_id = r.tax_id \
             WHERE l.id = ANY($1::int8[])",
            &[&lines],
        )
        .await?
    {
        own.credited
            .insert((row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?));
    }
    Ok(own)
}

/// What the sync knows of a document.
#[derive(Clone, Copy)]
pub(super) struct Document {
    pub id: i64,
    pub company: i64,
    pub currency: i64,
    pub company_currency: i64,
    pub accounting_date: Date,
    pub tax_date: Date,
    pub refund: bool,
}

/// A tax of the credited document, and what its posted credit notes gave back of it.
#[derive(Clone, Copy)]
struct Credited {
    id: i64,
    rate: Decimal,
    document_rate: Decimal,
    document_base: Decimal,
    document_tax: Decimal,
    converted_price: Decimal,
    tax_amount: Decimal,
    /// What is left of the base on its tax return.
    tax_base: Decimal,
    /// The percentage of the document, when its earlier credit notes used the same one.
    percentage: Option<Decimal>,
    /// The percentages that give the base.
    base: [Decimal; 2],
}

/// What the documents of one batch give back of each tax of an original: they are posted together,
/// so none of them sees the others as posted.
pub(super) type Given = BTreeMap<(i64, i64), [Decimal; 5]>;

/// The rate of a tax on one line.
#[derive(Clone, Copy)]
pub(super) struct Rate {
    pub tax: Decimal,
    /// The rate the other items of the line keep, when it is not the one of today's books.
    pub kept: Option<Decimal>,
    pub origin: Option<i64>,
}

/// The rates of one document.
pub(super) struct Rates {
    document: Document,
    /// The credited document of a line with the taxes the credited line had, and the taxes of
    /// that document with a rate of their own.
    origins: BTreeMap<i64, (i64, Vec<i64>)>,
    credited: BTreeMap<(i64, i64), Credited>,
    /// The taxes a credited document has at two exchange rates: which line had which is not stored.
    ambiguous: BTreeSet<(i64, i64)>,
    /// The rate of the tax date, or why there is none.
    tax: std::result::Result<Decimal, String>,
    books: Option<FxSnapshot>,
}

impl Rates {
    /// Reads the rates of `document` for its product `lines` with their taxes that have a rate of
    /// their own.
    pub(super) async fn load(
        tx: &mut Transaction,
        env: &Env,
        document: Document,
        lines: &[(i64, Vec<i64>)],
        given: &Given,
    ) -> Result<Self> {
        let mut origins = BTreeMap::new();
        let mut credited = BTreeMap::new();
        let mut ambiguous = BTreeSet::new();
        tx.flush().await?;
        for row in &tx
            .query(
                "SELECT l.id::int8, o.move_id::int8, r.tax_id::int8, r.rate, r.document_rate, \
                        r.document_tax + COALESCE(c.document_tax, 0), \
                        r.document_base + COALESCE(c.document_base, 0), \
                        r.converted_price + COALESCE(c.converted_price, 0), \
                        r.tax_amount + COALESCE(c.tax_amount, 0), \
                        ARRAY(SELECT t.account_tax_id::int8 \
                              FROM account_move_line_account_tax_rel t \
                              WHERE t.account_move_line_id = o.id), r.id::int8, r.mixed, \
                        r.tax_base + COALESCE(c.tax_base, 0), r.percentage, \
                        r.base_percentage, r.statutory_percentage, \
                        COALESCE(c.changed, false) \
                 FROM account_move_line l \
                 JOIN account_move_line o ON o.id = l.analytic_reversal_line_id \
                 JOIN account_move om ON om.id = o.move_id AND om.state = 'posted' \
                     AND om.move_type <> 'entry' \
                 LEFT JOIN account_move_tax_amount r ON r.move_id = o.move_id \
                 LEFT JOIN LATERAL (SELECT SUM(c.document_tax) AS document_tax, \
                         SUM(c.document_base) AS document_base, \
                         SUM(c.converted_price) AS converted_price, SUM(c.tax_amount) AS tax_amount, \
                         SUM(c.tax_base) AS tax_base, \
                         bool_or(c.percentage IS DISTINCT FROM r.percentage) AS changed \
                     FROM account_move_tax_amount c JOIN account_move cm ON cm.id = c.move_id \
                     WHERE c.origin_move_id = o.move_id AND c.tax_id = r.tax_id \
                       AND cm.state = 'posted') c ON true \
                 WHERE l.id = ANY($1::int8[])",
                &[&lines.iter().map(|(line, _)| *line).collect::<Vec<_>>()],
            )
            .await?
        {
            let origin: i64 = row.try_get(1).map_err(db)?;
            origins.insert(
                row.try_get(0).map_err(db)?,
                (origin, row.try_get(9).map_err(db)?),
            );
            if let Some(tax) = row.try_get::<_, Option<i64>>(2).map_err(db)? {
                let batch = given.get(&(origin, tax)).copied().unwrap_or_default();
                let left = |index: usize, batch: Decimal| -> Result<Decimal> {
                    plus(row.try_get(index).map_err(db)?, batch)
                };
                let id: i64 = row.try_get(10).map_err(db)?;
                let found = Credited {
                    id,
                    rate: row.try_get(3).map_err(db)?,
                    document_rate: row.try_get(4).map_err(db)?,
                    document_base: left(6, batch[0])?,
                    document_tax: left(5, batch[1])?,
                    converted_price: left(7, batch[2])?,
                    tax_amount: left(8, batch[3])?,
                    tax_base: left(12, batch[4])?,
                    percentage: if row.try_get(16).map_err(db)? {
                        None
                    } else {
                        Some(row.try_get(13).map_err(db)?)
                    },
                    base: [
                        row.try_get(14).map_err(db)?,
                        row.try_get(15).map_err(db)?,
                    ],
                };
                let known = credited.insert((origin, tax), found);
                if row.try_get::<_, Option<bool>>(11).map_err(db)? == Some(true)
                    || known.is_some_and(|known: Credited| known.id != id)
                {
                    ambiguous.insert((origin, tax));
                }
            }
        }
        let mut rates = Self {
            document,
            origins,
            credited,
            ambiguous,
            tax: Ok(Decimal::ONE),
            books: None,
        };
        if document.currency != document.company_currency {
            if lines
                .iter()
                .any(|(line, taxes)| taxes.iter().any(|tax| !rates.credits(*line, *tax)))
            {
                rates.tax = valid_rate(tx, env, document).await?;
            }
            let currencies = [
                record(document.currency)?,
                record(document.company_currency)?,
            ];
            rates.books = Some(
                RateBook::load(
                    env,
                    tx,
                    record(document.company)?,
                    document.accounting_date,
                    RateDateRule::OnOrBefore,
                    &currencies,
                )
                .await?
                .snapshot(currencies[0], currencies[1])?,
            );
        }
        Ok(rates)
    }

    /// Whether `line` credits a line with `tax`.
    fn credits(&self, line: i64, tax: i64) -> bool {
        self.origins
            .get(&line)
            .is_some_and(|(_, taxes)| taxes.contains(&tax))
    }

    /// The rate of `tax` on `line`: the one of the credited document, else the one of the tax
    /// date. `None` when the credited document booked the tax at the rate of its books. `kept`
    /// says that the line keeps the company amount of the credited one.
    ///
    /// # Errors
    ///
    /// The reason in the inner result, when there is no valid rate.
    pub(super) fn of(
        &self,
        line: i64,
        tax: i64,
        kept: bool,
    ) -> Option<std::result::Result<Rate, String>> {
        if let Some((origin, _)) = self.origins.get(&line).filter(|_| self.credits(line, tax)) {
            let credited = self.credited.get(&(*origin, tax))?;
            // in the company currency every rate is one
            if self.books.is_some() && self.ambiguous.contains(&(*origin, tax)) {
                return Some(Err(
                    "The document this one credits has a tax at two exchange rates, so the rate of each \
                     line is not known. Enter a new document instead of a credit note."
                        .to_owned(),
                ));
            }
            return Some(Ok(Rate {
                tax: credited.rate,
                kept: kept.then_some(credited.document_rate),
                origin: Some(*origin),
            }));
        }
        Some(self.tax.clone().map(|rate| Rate {
            tax: rate,
            kept: None,
            origin: None,
        }))
    }

    /// `amount` of the document currency at the rate of the books.
    pub(super) fn booked(
        &self,
        amount: Decimal,
        kept: Option<Decimal>,
        to: &Increment,
    ) -> Result<Decimal> {
        match (kept, &self.books) {
            (Some(rate), _) => round(amount.checked_mul(rate).ok_or_else(range)?, to),
            (None, Some(books)) => Ok(books
                .convert_exact(amount)?
                .quantize(to, CURRENCY_ROUNDING_MODE)?),
            (None, None) => Ok(amount),
        }
    }

    fn book_rate(&self, kept: Option<Decimal>) -> Result<Decimal> {
        match (kept, &self.books) {
            (Some(rate), _) => Ok(rate),
            (None, Some(books)) => unit_rate(books),
            (None, None) => Ok(Decimal::ONE),
        }
    }
}

/// The rate of type `tax` that is valid on the tax date, or why there is none.
async fn valid_rate(
    tx: &mut Transaction,
    env: &Env,
    document: Document,
) -> Result<std::result::Result<Decimal, String>> {
    let currencies = [
        record(document.currency)?,
        record(document.company_currency)?,
    ];
    let loaded = RateBook::load_typed(
        env,
        tx,
        record(document.company)?,
        document.tax_date,
        TAX_RATE_TYPE,
        &currencies,
    )
    .await
    .and_then(|book| book.snapshot(currencies[0], currencies[1]));
    let snapshot = match loaded {
        Ok(snapshot) => snapshot,
        Err(error) if matches!(error.kind(), ErrorKind::Missing | ErrorKind::UserError) => {
            return Ok(Err(format!(
                "There is no tax rate for {}. {error}",
                document.tax_date
            )));
        }
        Err(error) => return Err(error),
    };
    let used: Vec<i64> = snapshot
        .rates()
        .into_iter()
        .flat_map(|(from, to)| [from.rate_id(), to.rate_id()])
        .flatten()
        .collect();
    let expired = tx
        .query(
            "SELECT c.name::text, r.name, v.last FROM res_currency_rate r \
             JOIN res_currency c ON c.id = r.currency_id \
             JOIN res_currency_rate_type t ON t.id = r.rate_type_id \
             CROSS JOIN LATERAL (SELECT COALESCE(r.valid_until, \
                 CASE WHEN t.validity_days > 0 THEN r.name + (t.validity_days - 1) END) AS last) v \
             WHERE r.id = ANY($1::int8[]) AND v.last < $2 ORDER BY v.last LIMIT 1",
            &[&used, &document.tax_date],
        )
        .await?;
    if let Some(row) = expired.first() {
        let (currency, first, last): (String, Date, Date) = (
            row.try_get(0).map_err(db)?,
            row.try_get(1).map_err(db)?,
            row.try_get(2).map_err(db)?,
        );
        return Ok(Err(format!(
            "The tax rate of {currency} from {first} was valid until {last}. Enter the tax rate \
             for {}.",
            document.tax_date
        )));
    }
    Ok(Ok(unit_rate(&snapshot)?))
}

/// The taxes of `line` in company currency, calculated from its price at `rate`. The amounts of
/// the document currency are not converted: they are rounded already.
pub(super) fn converted(
    line: &BaseLine<'_>,
    rate: Decimal,
    increment: &Increment,
) -> Result<LineTaxes> {
    let price = compute::line_price(line)?
        .checked_mul(rate)
        .ok_or_else(range)?;
    // The line becomes one unit at the converted price. A fixed tax follows the sign of the unit
    // price and the quantity, which one unit cannot show when the price is zero.
    let negative = |value: Decimal| value < Decimal::ZERO;
    let flipped = negative(line.price_unit) && line.discount < Decimal::ONE_HUNDRED
        || negative(-line.price_unit) && line.discount > Decimal::ONE_HUNDRED;
    let units = if flipped == negative(price) {
        line.quantity
    } else {
        -line.quantity
    };
    let per_line = units.checked_mul(rate).ok_or_else(range)?;
    let taxes = line
        .taxes
        .iter()
        .map(|tax| {
            let mut tax: TaxDef = tax.clone();
            if matches!(tax.kind, TaxKind::Simple(AmountType::Fixed)) {
                tax.amount = tax.amount.checked_mul(per_line).ok_or_else(range)?;
            }
            Ok(tax)
        })
        .collect::<Result<Vec<_>>>()?;
    compute::compute(&BaseLine {
        price_unit: price,
        quantity: Decimal::ONE,
        discount: Decimal::ZERO,
        taxes: &taxes,
        increment,
    })
}

/// A tax of one line. `K` says where it is booked.
pub(super) struct Part<K> {
    pub tax: i64,
    /// A fixed amount per unit does not follow the price.
    pub fixed: bool,
    /// Zero for a fixed tax.
    pub percentage: Decimal,
    /// Whether the law can name another base for it: a percentage of the price before tax.
    pub reducible: bool,
    pub rate: Rate,
    pub document_base: Decimal,
    pub document_tax: Decimal,
    pub price: Decimal,
    pub amount: Decimal,
    pub place: K,
}

/// The stored amounts of one tax of a document.
#[derive(Clone, PartialEq)]
struct Stored {
    tax_date: Date,
    rate: Decimal,
    document_rate: Decimal,
    document_base: Decimal,
    document_tax: Decimal,
    converted_price: Decimal,
    tax_base: Decimal,
    tax_amount: Decimal,
    percentage: Decimal,
    base: [Decimal; 2],
    mixed: bool,
}

/// Gives the last credit note of a tax what is left of it, so that nothing remains of the
/// original amounts. The price decides which one is the last: a small tax can round to its whole
/// in the document currency before the price is credited. A fixed tax follows the units, so there
/// the tax itself decides. Adds the document to `given`.
pub(super) fn settle<K>(rates: &Rates, parts: &mut [Part<K>], given: &mut Given) -> Result<()> {
    let sign = if rates.document.refund {
        -Decimal::ONE
    } else {
        Decimal::ONE
    };
    // in the company currency the document and the books have one tax amount
    if rates.books.is_none() {
        return Ok(());
    }
    for ((origin, tax), left) in &rates.credited {
        if rates.ambiguous.contains(&(*origin, *tax)) {
            continue;
        }
        let own: Vec<usize> = parts
            .iter()
            .enumerate()
            .filter(|(_, part)| part.tax == *tax && part.rate.origin == Some(*origin))
            .map(|(index, _)| index)
            .collect();
        let Some(last) = own.last().copied() else {
            continue;
        };
        let sum = |parts: &[Part<K>], value: fn(&Part<K>) -> Decimal| {
            own.iter()
                .filter_map(|index| parts.get(*index))
                .try_fold(Decimal::ZERO, |sum, part| plus(sum, value(part)))
        };
        let base = sum(parts, |p| p.document_base)?;
        let taxed = sum(parts, |p| p.document_tax)?;
        let (price, amount) = (sum(parts, |p| p.price)?, sum(parts, |p| p.amount)?);
        let last_price = !base.is_zero() && left.document_base == -sign * base;
        let part = parts
            .get_mut(last)
            .ok_or_else(|| Error::invariant("a tax of a credit note is out of range"))?;
        // The last part takes the cents of rounding. After a new percentage, what is left is a tax
        // that is not given back in the document currency either.
        let last_tax = if part.fixed {
            !taxed.is_zero() && left.document_tax == -sign * taxed
        } else {
            last_price && left.percentage == Some(part.percentage)
        };
        if last_price {
            part.price = plus(part.price, -sign * left.converted_price - price)?;
        }
        if last_tax {
            part.amount = plus(part.amount, -sign * left.tax_amount - amount)?;
        }
        let batch = given.entry((*origin, *tax)).or_default();
        for (slot, value) in batch.iter_mut().zip([
            base,
            taxed,
            sum(parts, |p| p.price)?,
            sum(parts, |p| p.amount)?,
        ]) {
            *slot = plus(*slot, sign * value)?;
        }
    }
    Ok(())
}

/// The amounts to store per tax and credited document.
#[derive(Default)]
pub(super) struct Amounts(BTreeMap<(i64, Option<i64>), Stored>);

/// Adds up `parts` per tax. `at_books` holds the taxes the document also has at the rate of the
/// books.
pub(super) fn amounts<K>(
    rates: &Rates,
    (parts, at_books): (&[Part<K>], &BTreeSet<i64>),
    own: &OwnTaxes,
    increment: &Increment,
    given: &mut Given,
) -> Result<Amounts> {
    let sign = if rates.document.refund {
        -Decimal::ONE
    } else {
        Decimal::ONE
    };
    let mut rows: BTreeMap<(i64, Option<i64>), Stored> = BTreeMap::new();
    for part in parts {
        let book_rate = rates.book_rate(part.rate.kept)?;
        let row = match rows.entry((part.tax, part.rate.origin)) {
            std::collections::btree_map::Entry::Occupied(row) => row.into_mut(),
            std::collections::btree_map::Entry::Vacant(slot) => slot.insert(Stored {
                tax_date: rates.document.tax_date,
                rate: part.rate.tax,
                document_rate: book_rate,
                document_base: Decimal::ZERO,
                document_tax: Decimal::ZERO,
                converted_price: Decimal::ZERO,
                tax_base: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                percentage: part.percentage,
                base: [
                    if part.reducible {
                        part.percentage
                    } else {
                        Decimal::ZERO
                    },
                    Decimal::ZERO,
                ],
                mixed: rates.books.is_some() && at_books.contains(&part.tax),
            }),
        };
        row.mixed |= row.document_rate != book_rate;
        row.document_base = plus(row.document_base, sign * part.document_base)?;
        row.document_tax = plus(row.document_tax, sign * part.document_tax)?;
        row.converted_price = plus(row.converted_price, sign * part.price)?;
        row.tax_amount = plus(row.tax_amount, sign * part.amount)?;
    }
    for ((tax, origin), row) in &mut rows {
        let credited = origin
            .filter(|origin| !rates.ambiguous.contains(&(*origin, *tax)))
            .and_then(|origin| Some((origin, rates.credited.get(&(origin, *tax))?)));
        row.base = match credited {
            // the base goes back as it was reported, whatever the tax says by now
            Some((_, left)) => left.base,
            None => [
                row.base[0],
                own.statutory.get(tax).copied().unwrap_or_default(),
            ],
        };
        let [percentage, statutory] = row.base;
        row.tax_base = if percentage.is_zero() || statutory.is_zero() {
            row.converted_price
        } else {
            round(
                row.converted_price
                    .checked_mul(percentage)
                    .and_then(|value| value.checked_div(statutory))
                    .ok_or_else(range)?,
                increment,
            )?
        };
        if let Some((origin, left)) = credited {
            if left.converted_price == -row.converted_price {
                row.tax_base = -left.tax_base;
            }
            let batch = given.entry((origin, *tax)).or_default();
            if rates.books.is_none() {
                // `settle` counts the price of a foreign document
                batch[2] = plus(batch[2], row.converted_price)?;
            }
            batch[4] = plus(batch[4], row.tax_base)?;
        }
    }
    Ok(Amounts(rows))
}

/// What the tax items lack to the value of the books, as the balance of one more item. `places`
/// holds, per tax item, its amount in the document currency by rate, and its company amount.
/// `direction` is the sign of the product and tax items of the document.
pub(super) fn difference<'a>(
    rates: &Rates,
    places: impl Iterator<Item = (&'a BTreeMap<Option<Decimal>, Decimal>, Decimal)>,
    direction: Decimal,
    increment: &Increment,
) -> Result<Decimal> {
    let mut lacking = Decimal::ZERO;
    for (documents, amount) in places {
        for (kept, document) in documents {
            lacking = plus(lacking, rates.booked(*document, *kept, increment)?)?;
        }
        lacking = plus(lacking, -amount)?;
    }
    Ok(direction * lacking)
}

/// The exchange loss (`difference` positive) or gain account of `company` or its nearest parent
/// that sets it.
pub(super) async fn exchange_account(
    tx: &mut Transaction,
    company: i64,
    difference: Decimal,
) -> Result<std::result::Result<i64, String>> {
    let (column, label) = if difference > Decimal::ZERO {
        (
            "expense_currency_exchange_account_id",
            "exchange loss account",
        )
    } else {
        (
            "income_currency_exchange_account_id",
            "exchange gain account",
        )
    };
    tx.flush().await?;
    let rows = tx
        .query(
            &format!(
                "SELECT a.{column}::int8 FROM res_company c JOIN res_company a \
                     ON starts_with(c.parent_path, a.parent_path) \
                 WHERE c.id = $1 AND a.{column} IS NOT NULL \
                 ORDER BY length(a.parent_path) DESC LIMIT 1"
            ),
            &[&company],
        )
        .await?;
    match rows.first() {
        Some(row) => Ok(Ok(row.try_get(0).map_err(db)?)),
        None => Ok(Err(format!(
            "The tax rate and the rate of the books differ. Set the {label} of the company in the \
             accounting settings."
        ))),
    }
}

/// Replaces the stored amounts of `document` when they changed.
pub(super) async fn store(
    tx: &mut Transaction,
    env: &Env,
    document: Document,
    wanted: &Amounts,
) -> Result<()> {
    let mut stored = BTreeMap::new();
    let mut ids = Vec::new();
    let mut same = true;
    for row in &tx
        .query(
            "SELECT id::int8, tax_id::int8, origin_move_id::int8, tax_date, rate, document_rate, \
                    document_base, document_tax, converted_price, tax_base, tax_amount, \
                    company_id = $2 AND currency_id = $3 AND company_currency_id = $4, mixed, \
                    percentage, base_percentage, statutory_percentage \
             FROM account_move_tax_amount WHERE move_id = $1",
            &[
                &document.id,
                &document.company,
                &document.currency,
                &document.company_currency,
            ],
        )
        .await?
    {
        same &= row.try_get::<_, bool>(11).map_err(db)?;
        ids.push(row.try_get::<_, i64>(0).map_err(db)?);
        stored.insert(
            (row.try_get(1).map_err(db)?, row.try_get(2).map_err(db)?),
            Stored {
                tax_date: row.try_get(3).map_err(db)?,
                rate: row.try_get(4).map_err(db)?,
                document_rate: row.try_get(5).map_err(db)?,
                document_base: row.try_get(6).map_err(db)?,
                document_tax: row.try_get(7).map_err(db)?,
                converted_price: row.try_get(8).map_err(db)?,
                tax_base: row.try_get(9).map_err(db)?,
                tax_amount: row.try_get(10).map_err(db)?,
                mixed: row.try_get(12).map_err(db)?,
                percentage: row.try_get(13).map_err(db)?,
                base: [row.try_get(14).map_err(db)?, row.try_get(15).map_err(db)?],
            },
        );
    }
    if same && stored == wanted.0 {
        return Ok(());
    }
    let model = crate::moves::post::strip_default_context(env)
        .sudo(true)
        .records("account.move.tax.amount")?;
    if !ids.is_empty() {
        model.browse(ids)?.unlink(tx).await?;
    }
    let rows: Vec<RawVals> = wanted
        .0
        .iter()
        .map(|((tax, origin), row)| {
            RawVals::new()
                .set_cell("move_id", Cell::Id(document.id))
                .set_cell("company_id", Cell::Id(document.company))
                .set_cell("tax_id", Cell::Id(*tax))
                .set_cell("origin_move_id", origin.map_or(Cell::Null, Cell::Id))
                .set_cell("tax_date", Cell::Date(row.tax_date))
                .set_cell("currency_id", Cell::Id(document.currency))
                .set_cell("company_currency_id", Cell::Id(document.company_currency))
                .set_cell("rate", Cell::Decimal(row.rate))
                .set_cell("document_rate", Cell::Decimal(row.document_rate))
                .set_cell("document_base", Cell::Decimal(row.document_base))
                .set_cell("document_tax", Cell::Decimal(row.document_tax))
                .set_cell("converted_price", Cell::Decimal(row.converted_price))
                .set_cell("tax_base", Cell::Decimal(row.tax_base))
                .set_cell("tax_amount", Cell::Decimal(row.tax_amount))
                .set_cell("mixed", Cell::Bool(row.mixed))
                .set_cell("percentage", Cell::Decimal(row.percentage))
                .set_cell("base_percentage", Cell::Decimal(row.base[0]))
                .set_cell("statutory_percentage", Cell::Decimal(row.base[1]))
        })
        .collect();
    if !rows.is_empty() {
        model.create(tx, rows).await?;
    }
    tx.invalidate_records(
        &env.records("account.move")?.browse([document.id])?,
        Some(&["tax_amount_ids"]),
    )
    .await
}

/// Checks the documents among `moves` with such a tax before they post, and fixes their tax date.
///
/// # Errors
///
/// `UserError` without a valid rate, when the tax date is in a period that is locked for tax, or
/// when the vendor's tax invoice shows another amount that nobody confirmed.
pub(crate) async fn before_post(tx: &mut Transaction, env: &Env, moves: &[i64]) -> Result<()> {
    let rows = tx
        .query(
            "SELECT m.id::int8, m.company_id::int8, m.tax_rate_note, \
                    COALESCE(m.tax_date, m.invoice_date, m.date), m.tax_date IS NULL \
             FROM account_move m WHERE m.id = ANY($1::int8[]) AND m.own_tax_rate \
             ORDER BY m.id",
            &[&moves],
        )
        .await?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut dates = Vec::with_capacity(rows.len());
    for row in &rows {
        if let Some(note) = row.try_get::<_, Option<String>>(2).map_err(db)?
            && !note.is_empty()
        {
            return Err(Error::user(note));
        }
        dates.push((
            row.try_get::<_, i64>(1).map_err(db)?,
            row.try_get::<_, Date>(3).map_err(db)?,
        ));
    }
    for unconfirmed in vendor_differences(tx, moves).await? {
        if unconfirmed.difference != unconfirmed.confirmed {
            return Err(Error::user(format!(
                "The vendor's tax invoice shows a tax of {}, and the tax date gives {}. Correct \
                 the tax date, or confirm the difference.",
                unconfirmed.shown.normalize(),
                unconfirmed.calculated.normalize()
            )));
        }
    }
    crate::moves::post::refuse_locked_tax_dates(tx, env, &dates).await?;
    let records = env.records("account.move")?;
    for row in &rows {
        if row.try_get(4).map_err(db)? {
            records
                .browse([row.try_get::<_, i64>(0).map_err(db)?])?
                .write_base(
                    tx,
                    RawVals::new().set_cell("tax_date", Cell::Date(row.try_get(3).map_err(db)?)),
                )
                .await?;
        }
    }
    Ok(())
}

/// Checks the posted documents among `moves` with such a tax before they go back to draft: they
/// leave the tax return of their tax date.
///
/// # Errors
///
/// `UserError` when the tax date is in a period that is locked for tax.
pub(crate) async fn before_reset(tx: &mut Transaction, env: &Env, moves: &[i64]) -> Result<()> {
    let dates = tx
        .query(
            "SELECT DISTINCT m.company_id::int8, t.tax_date FROM account_move_tax_amount t \
             JOIN account_move m ON m.id = t.move_id WHERE m.id = ANY($1::int8[]) ORDER BY 1, 2",
            &[&moves],
        )
        .await?
        .iter()
        .map(|row| Ok((row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?)))
        .collect::<Result<Vec<(i64, Date)>>>()?;
    crate::moves::post::refuse_locked_tax_dates(tx, env, &dates).await
}

/// A vendor's tax invoice next to the calculated tax of its bill.
struct VendorDifference {
    id: i64,
    shown: Decimal,
    calculated: Decimal,
    difference: Decimal,
    confirmed: Decimal,
}

async fn vendor_differences(tx: &mut Transaction, moves: &[i64]) -> Result<Vec<VendorDifference>> {
    tx.query(
        "SELECT m.id::int8, abs(COALESCE(m.tax_invoice_amount, 0)), a.tax, \
                COALESCE(m.tax_confirmed_difference, 0) \
         FROM account_move m \
         CROSS JOIN LATERAL (SELECT abs(COALESCE(SUM(t.tax_amount), 0)) AS tax \
             FROM account_move_tax_amount t WHERE t.move_id = m.id) a \
         WHERE m.id = ANY($1::int8[]) AND m.own_tax_rate AND m.tax_invoice_received \
         ORDER BY m.id",
        &[&moves],
    )
    .await?
    .iter()
    .map(|row| {
        let (shown, calculated): (Decimal, Decimal) =
            (row.try_get(1).map_err(db)?, row.try_get(2).map_err(db)?);
        Ok(VendorDifference {
            id: row.try_get(0).map_err(db)?,
            shown,
            calculated,
            difference: plus(shown, -calculated)?,
            confirmed: row.try_get(3).map_err(db)?,
        })
    })
    .collect()
}

#[methods(AccountMove, addon = "account")]
impl AccountMove {
    /// Accepts that the vendor's tax invoice shows another tax than the calculated one. It holds
    /// for this difference only: another amount, rate or price needs another confirmation.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_confirm_tax_difference(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let bill = this.ensure_one()?;
        bill.as_records().check_access(tx, Operation::Write).await?;
        if bill.get(tx, AccountMove::STATE).await?.as_deref() != Some("draft") {
            return Err(Error::user("Confirm the difference before posting."));
        }
        tx.flush().await?;
        for found in vendor_differences(tx, &bill.as_records().ids()).await? {
            bill.as_records()
                .browse([found.id])?
                .write_base(
                    tx,
                    RawVals::new()
                        .set_cell("tax_confirmed_difference", Cell::Decimal(found.difference)),
                )
                .await?;
        }
        Ok(())
    }
}
