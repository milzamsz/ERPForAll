// SPDX-License-Identifier: MIT OR Apache-2.0
//! The tax items of one invoice whose taxes have an exchange rate of their own.
use super::{Allocation, Invoice, InvoiceTaxKey, Line, Repartition, distribute, total};
use crate::invoice::tax_rate::{self, Document, Given, OwnTaxes, Part, Rates};
use crate::tax::compute::{AmountType, BaseLine, LineTaxes, TaxKind};
use erp_sdk::money::Increment;
use erp_sdk::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

/// The account of an invoice line and its analytic shares: where a tax without an account of its
/// own is booked.
type Place = (i64, Allocation);

/// What the sync writes: the company amount of tax items, unsigned, and the item with the
/// difference to the rate of the document.
#[derive(Default)]
pub(super) struct Booked {
    pub taxes: BTreeMap<InvoiceTaxKey, Decimal>,
    pub exchange: Option<(i64, Decimal)>,
}

/// The tax definitions of a batch, as the sync loaded them.
pub(super) struct Setup<'a> {
    pub repartitions: &'a [Repartition],
    pub analytic: &'a BTreeSet<i64>,
}

pub(super) struct OwnRates<'a> {
    document: Document,
    rates: Rates,
    own: &'a OwnTaxes,
    company: &'a Increment,
    foreign: &'a Increment,
    parts: Vec<Part<Place>>,
    /// The taxes at the rate of the books, with their amount in the document currency: one of them
    /// can share a tax item with the same tax at a rate of its own.
    at_books: Vec<(i64, Decimal, Place)>,
    /// Why there is no rate.
    problem: Option<String>,
}

impl<'a> OwnRates<'a> {
    /// `None` when no product line of `invoice` has such a tax.
    pub(super) async fn load(
        tx: &mut Transaction,
        env: &Env,
        invoice: &Invoice,
        lines: &[&Line],
        (own, increments): (&'a OwnTaxes, &'a BTreeMap<i64, Increment>),
        refund: bool,
        given: &Given,
    ) -> Result<Option<Self>> {
        let taxed: Vec<(i64, Vec<i64>)> = lines
            .iter()
            .filter(|l| l.kind.as_ref() == "product")
            .map(|l| {
                let taxes = l.taxes.iter().copied().filter(|t| own.has(l.id, *t));
                (l.id, taxes.collect::<Vec<_>>())
            })
            .filter(|(_, taxes)| !taxes.is_empty())
            .collect();
        if taxed.is_empty() {
            return Ok(None);
        }
        let document = document(invoice, refund)?;
        let increment = |currency: i64| {
            increments
                .get(&currency)
                .ok_or_else(|| Error::invariant("an invoice currency has no loaded rounding"))
        };
        Ok(Some(Self {
            document,
            rates: Rates::load(tx, env, document, &taxed, given).await?,
            own,
            company: increment(invoice.company_currency)?,
            foreign: increment(invoice.currency)?,
            parts: Vec::new(),
            at_books: Vec::new(),
            problem: None,
        }))
    }

    /// Takes the taxes of one line, computed in the document currency as `result`. `kept` says
    /// that the line keeps the company amount of the line it credits.
    pub(super) fn add(
        &mut self,
        line: i64,
        kept: bool,
        priced: &BaseLine<'_>,
        result: &LineTaxes,
        place: &Place,
    ) -> Result<()> {
        let mut computed: Vec<(Decimal, LineTaxes)> = Vec::new();
        for tax in &result.taxes {
            let rate = self
                .own
                .has(line, tax.tax_id)
                .then(|| self.rates.of(line, tax.tax_id, kept));
            let rate = match rate.flatten() {
                None => {
                    self.at_books.push((tax.tax_id, tax.amount, place.clone()));
                    continue;
                }
                Some(Err(problem)) => {
                    self.problem.get_or_insert(problem);
                    continue;
                }
                Some(Ok(rate)) => rate,
            };
            if !computed.iter().any(|(known, _)| *known == rate.tax) {
                computed.push((
                    rate.tax,
                    tax_rate::converted(priced, rate.tax, self.company)?,
                ));
            }
            let own = computed
                .iter()
                .find(|(known, _)| *known == rate.tax)
                .and_then(|(_, taxes)| taxes.taxes.iter().find(|t| t.tax_id == tax.tax_id))
                .ok_or_else(|| Error::invariant("a converted tax was left out"))?;
            // one currency, one amount: that of the document
            let (price, amount) = if self.document.currency == self.document.company_currency {
                (tax.base, tax.amount)
            } else {
                (own.base, own.amount)
            };
            let kind = priced
                .taxes
                .iter()
                .find(|def| def.id == tax.tax_id)
                .map(|def| (&def.kind, def.amount));
            self.parts.push(Part {
                tax: tax.tax_id,
                fixed: matches!(kind, Some((TaxKind::Simple(AmountType::Fixed), _))),
                percentage: match kind {
                    Some((TaxKind::Simple(AmountType::Percent | AmountType::Division), amount)) => {
                        amount
                    }
                    _ => Decimal::ZERO,
                },
                reducible: matches!(kind, Some((TaxKind::Simple(AmountType::Percent), _))),
                rate,
                document_base: tax.base,
                document_tax: tax.amount,
                price,
                amount,
                place: place.clone(),
            });
        }
        Ok(())
    }

    /// Stores the amounts per tax and returns what to book.
    pub(super) async fn book(
        mut self,
        tx: &mut Transaction,
        env: &Env,
        invoice: &Invoice,
        setup: &Setup<'_>,
        sign: Decimal,
        given: &mut Given,
    ) -> Result<Booked> {
        tax_rate::settle(&self.rates, &mut self.parts, given)?;
        let mut taxes: BTreeMap<InvoiceTaxKey, Decimal> = BTreeMap::new();
        let mut documents: BTreeMap<InvoiceTaxKey, BTreeMap<Option<Decimal>, Decimal>> =
            BTreeMap::new();
        let refund = self.document.refund;
        let shares = |tax: i64, amount: Decimal, increment: &Increment, place: &Place| {
            let own = setup
                .repartitions
                .iter()
                .filter(|r| r.tax == tax && r.refund == refund);
            let shares: Vec<(InvoiceTaxKey, Decimal)> = distribute(amount, own, increment)?
                .into_iter()
                .map(|(rep, share)| {
                    let allocation = if setup.analytic.contains(&tax) {
                        place.1.clone()
                    } else {
                        Vec::new()
                    };
                    let key = (rep.id, rep.account.unwrap_or(place.0), allocation);
                    (key, share)
                })
                .collect();
            Ok::<_, Error>(shares)
        };
        for part in &self.parts {
            for (key, document) in shares(part.tax, part.document_tax, self.foreign, &part.place)? {
                let slot = documents
                    .entry(key)
                    .or_default()
                    .entry(part.rate.kept)
                    .or_default();
                *slot = total(*slot, document)?;
            }
            for (key, amount) in shares(part.tax, part.amount, self.company, &part.place)? {
                let slot = taxes.entry(key).or_default();
                *slot = total(*slot, amount)?;
            }
        }
        // both kinds of one tax share an item
        let mut at_books: BTreeMap<InvoiceTaxKey, Decimal> = BTreeMap::new();
        for (tax, amount, place) in &self.at_books {
            for (key, document) in shares(*tax, *amount, self.foreign, place)? {
                let slot = at_books.entry(key).or_default();
                *slot = total(*slot, document)?;
            }
        }
        for (key, document) in at_books {
            if let Some(slot) = taxes.get_mut(&key) {
                *slot = total(*slot, self.rates.booked(document, None, self.company)?)?;
                let slot = documents.entry(key).or_default().entry(None).or_default();
                *slot = total(*slot, document)?;
            }
        }
        let mut booked = Booked {
            taxes,
            exchange: None,
        };
        if self.problem.is_none() && invoice.currency != invoice.company_currency {
            let difference = tax_rate::difference(
                &self.rates,
                booked
                    .taxes
                    .iter()
                    .filter_map(|(key, amount)| Some((documents.get(key)?, *amount))),
                sign,
                self.company,
            )?;
            if !difference.is_zero() {
                match tax_rate::exchange_account(tx, invoice.company, difference).await? {
                    Ok(account) => booked.exchange = Some((account, difference)),
                    Err(problem) => self.problem = Some(problem),
                }
            }
        }
        let at_books = self.at_books.iter().map(|(tax, _, _)| *tax).collect();
        let parts = if self.problem.is_none() {
            self.parts
        } else {
            booked = Booked::default();
            Vec::new()
        };
        let amounts = tax_rate::amounts(
            &self.rates,
            (&parts, &at_books),
            self.own,
            self.company,
            given,
        )?;
        tax_rate::store(tx, env, self.document, &amounts).await?;
        mark(tx, env, invoice, true, self.problem).await?;
        Ok(booked)
    }
}

fn document(invoice: &Invoice, refund: bool) -> Result<Document> {
    let accounting_date = invoice.date.ok_or_else(|| {
        Error::invariant(format!(
            "draft invoice {} has no accounting date",
            invoice.id
        ))
    })?;
    Ok(Document {
        id: invoice.id,
        company: invoice.company,
        currency: invoice.currency,
        company_currency: invoice.company_currency,
        accounting_date,
        tax_date: invoice
            .tax_date
            .or(invoice.invoice_date)
            .unwrap_or(accounting_date),
        refund,
    })
}

/// Clears what an invoice kept while one of its taxes had a rate of its own.
pub(super) async fn forget(
    tx: &mut Transaction,
    env: &Env,
    invoice: &Invoice,
    refund: bool,
) -> Result<()> {
    tax_rate::store(
        tx,
        env,
        document(invoice, refund)?,
        &tax_rate::Amounts::default(),
    )
    .await?;
    mark(tx, env, invoice, false, None).await
}

async fn mark(
    tx: &mut Transaction,
    env: &Env,
    invoice: &Invoice,
    own: bool,
    problem: Option<String>,
) -> Result<()> {
    if invoice.own_tax_rate == own && invoice.tax_rate_note.as_deref() == problem.as_deref() {
        return Ok(());
    }
    env.records("account.move")?
        .browse([invoice.id])?
        .write_base(
            tx,
            RawVals::new()
                .set_cell("own_tax_rate", Cell::Bool(own))
                .set_cell(
                    "tax_rate_note",
                    problem.map_or(Cell::Null, |problem| Cell::Str(problem.into())),
                ),
        )
        .await
}
