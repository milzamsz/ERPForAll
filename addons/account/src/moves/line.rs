// SPDX-License-Identifier: MIT OR Apache-2.0
//! `account.move.line`: journal items; the items of a posted or cancelled entry keep their
//! accounting fields.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_base::money::{
    CURRENCY_ROUNDING_MODE, MAX_CURRENCIES_PER_CALL, RateBook, RoundingTable,
};
use erp_sdk::GeneratedInput;
use erp_sdk::Operation;
use erp_sdk::money::{Increment, RateDateRule};
use erp_sdk::prelude::*;

use super::AccountMove;
use super::post::LockScope;
use super::{
    TEXT_LINE_TYPES, check_balanced, id_cell, refuse_state, skip_balance_check, unchecked,
};

/// A journal item. `balance` is the only stored amount (company currency); `debit` and `credit`
/// are virtual columns over it and `is_storno`. Header fields read through the entry
/// (`move_name`, `ref`, the company currency) are not stored on the line.
#[model(
    name = "account.move.line",
    description = "Journal Item",
    order = "date desc, move_id desc, id",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    owner_only_stored_fields = [],
    constraints = [
        ("_bill_source_set", "UNIQUE (bill_source_line_id, dimension_set_id)",
            "A commercial bill item has only one posting for each dimension set."),
        ("_bill_ledger_role", "CHECK ((display_type IS NOT DISTINCT FROM 'dimension_expense') =
            (dimension_set_id IS NOT NULL AND bill_source_line_id IS NOT NULL) AND
            ((dimension_set_id IS NULL) = (bill_source_line_id IS NULL)) AND
            (NOT bill_commercial_only OR (display_type = 'product' AND balance=0 AND amount_currency=0)))",
            "Only allocated expense journal items link a bill item to a dimension set."),
        (
            "_check_accountable_required_fields",
            "CHECK (display_type IN ('line_section', 'line_subsection', 'line_note') OR account_id IS NOT NULL)",
            "A journal item that carries an amount needs an account."
        ),
        (
            "_check_non_accountable_fields_null",
            "CHECK (display_type NOT IN ('line_section', 'line_subsection', 'line_note') OR (COALESCE(balance, 0) = 0 AND COALESCE(amount_currency, 0) = 0 AND account_id IS NULL))",
            "A section or note line has no amount and no account."
        ),
    ],
    // the grouped reads of the journal overview: lines of a journal by entry state, and posted
    // lines of an account by date
    indexes = [
        ("_journal_state", "(journal_id, parent_state)"),
        ("_ledger_dim_date", "(company_id, dimension_set_id, date, id) WHERE parent_state='posted' AND dimension_set_id IS NOT NULL"),
        (
            "_posted_account_date",
            "(account_id, date) WHERE parent_state = 'posted'"
        ),
        (
            "_posted_company_date",
            "(company_id, date) WHERE parent_state = 'posted'"
        ),
    ],
)]
pub struct AccountMoveLine {
    /// The entry; a line never moves to another entry and is deleted with it.
    #[field(
        many2one,
        comodel = "account.move",
        required = true,
        ondelete = "cascade",
        string = "Journal Entry"
    )]
    pub move_id: Option<RecId>,
    /// The entry's company.
    #[field(
        many2one,
        comodel = "res.company",
        related = "move_id.company_id",
        store = true,
        index = false,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// The entry's journal.
    #[field(
        many2one,
        comodel = "account.journal",
        related = "move_id.journal_id",
        store = true,
        index = false,
        string = "Journal"
    )]
    pub journal_id: Option<RecId>,
    /// The entry's accounting date.
    #[field(date, related = "move_id.date", store = true, string = "Date")]
    pub date: Option<Date>,
    /// The entry's state, written with it by the posting service. Its values repeat the entry's,
    /// so a form can read it in its modifiers.
    #[field(
        selection,
        selection = [("draft", "Draft"), ("posted", "Posted"), ("cancel", "Cancelled")],
        related = "move_id.state",
        store = true,
        readonly = true,
        string = "Status"
    )]
    pub parent_state: Option<Arc<str>>,
    /// The entry's number, read through the entry.
    #[field(char, related = "move_id.name", string = "Number")]
    pub move_name: Option<Arc<str>>,
    /// The entry's reference, read through the entry.
    #[field(char, related = "move_id.ref", string = "Reference")]
    pub r#ref: Option<Arc<str>>,
    /// The company currency, read through the entry.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "move_id.company_currency_id",
        string = "Company Currency"
    )]
    pub company_currency_id: Option<RecId>,
    /// The account; required on every line that carries an amount.
    #[field(
        many2one,
        comodel = "account.account",
        check_company = true,
        ondelete = "restrict",
        index = "btree_not_null",
        string = "Account"
    )]
    pub account_id: Option<RecId>,
    /// Partner of the line.
    #[field(
        many2one,
        comodel = "res.partner",
        check_company = true,
        ondelete = "restrict",
        index = false,
        string = "Partner"
    )]
    pub partner_id: Option<RecId>,
    /// Optional analytic account / cost center for controlling; generates an analytic item on posting.
    #[field(
        many2one,
        comodel = "account.analytic.account",
        check_company = true,
        ondelete = "set null",
        index = "btree_not_null",
        string = "Cost Center"
    )]
    pub analytic_account_id: Option<RecId>,
    /// Weighted combinations of dimension values. A legacy scalar assignment supplies a single 100% share.
    #[field(json, string = "Analytic Distribution")]
    pub analytic_distribution: Option<erp_sdk::serde_json::Value>,
    /// Commercial allocation in percentage or document currency, including incomplete drafts.
    #[field(json, string = "Split Dimensions")]
    pub bill_dimension_allocation: Option<erp_sdk::serde_json::Value>,
    /// Drives both the standalone form and virtual one-to-many editor.
    #[field(boolean, compute = "_compute_bill_dimension_eligible", readonly = true)]
    pub bill_dimension_eligible: bool,
    /// A draft may retain an assignment after its expense account or the company setting changes.
    #[field(boolean, compute = "_compute_bill_dimension_eligible", readonly = true)]
    pub bill_dimension_clear_only: bool,
    /// True only for a commercial item whose complete bookkeeping is on its generated legs.
    #[field(
        boolean,
        required,
        default = false,
        db_default,
        readonly,
        copy = false,
        string = "Commercial Item Only"
    )]
    pub bill_commercial_only: bool,
    /// Commercial bill item whose cost is carried by this journal item.
    #[field(
        many2one,
        comodel = "account.move.line",
        readonly,
        copy = false,
        ondelete = "cascade",
        index = "btree_not_null",
        string = "Source Bill Item"
    )]
    pub bill_source_line_id: Option<RecId>,
    /// Immutable snapshot of the chosen plan/value intersection.
    #[field(
        many2one,
        comodel = "account.dimension.set",
        readonly,
        copy = false,
        ondelete = "restrict",
        index = "btree_not_null",
        string = "Posted Dimensions"
    )]
    pub dimension_set_id: Option<RecId>,
    /// An explicit label for posted items predating ledger dimensions, also available for export.
    #[field(
        char,
        compute = "_compute_ledger_dimensions",
        readonly = true,
        string = "Posted Dimensions"
    )]
    pub ledger_dimension_label: Option<Arc<str>>,
    /// Set by the reversal workflow after copying a source line.
    #[field(
        many2one,
        comodel = "account.move.line",
        readonly = true,
        copy = false,
        ondelete = "restrict",
        index = "btree_not_null",
        string = "Reversed Journal Item"
    )]
    pub analytic_reversal_line_id: Option<RecId>,
    /// Original advance deduction for each side of its exchange adjustment.
    #[field(
        many2one,
        comodel = "account.move.line",
        readonly = true,
        copy = false,
        ondelete = "restrict",
        index = "btree_not_null",
        string = "Advance exchange source"
    )]
    pub advance_exchange_source_id: Option<RecId>,
    /// Optional CIP or Fixed Asset receiving construction costs from this line.
    #[field(
        many2one,
        comodel = "account.asset",
        check_company = true,
        ondelete = "set null",
        index = "btree_not_null",
        string = "Asset / CIP"
    )]
    pub asset_id: Option<RecId>,
    /// Counterpart group legal entity for intercompany reconciliation & consolidation elimination.
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "set null",
        index = "btree_not_null",
        string = "Trading Partner"
    )]
    pub trading_partner_company_id: Option<RecId>,
    /// Label.
    #[field(char, string = "Label")]
    pub name: Option<Arc<str>>,
    /// Optional return source of a credit item. Inventory rechecks the source at posting.
    #[field(bigint, readonly = true, copy = false)]
    pub delivery_return_id: Option<erp_sdk::BigInt>,
    /// The optional sales delivery integration resolves and validates these choices at posting.
    #[field(text, copy = false, string = "Lots to bill (Name=Quantity per line)")]
    pub delivery_lot_choice: Option<Arc<str>>,
    #[field(boolean, default = false, string = "Hide lots on printed invoice")]
    pub hide_delivery_lots: bool,
    #[field(
        text,
        compute = "_compute_delivery_lots",
        compute_sudo = false,
        readonly = true,
        string = "Lots and serial numbers"
    )]
    pub delivery_lot_details: Option<Arc<str>>,
    /// Order inside the entry.
    #[field(integer, default = 10)]
    pub sequence: i32,
    /// What the line is: an accounting line (`product`), an invoice's tax or receivable/payable
    /// line (`tax`, `payment_term`, kept by the invoice line sync), or a section, subsection or note.
    #[field(
        selection,
        selection = [
            ("product", "Product"),
            ("dimension_expense", "Allocated expense"),
            ("advance_exchange", "Advance exchange difference"),
            ("tax_exchange", "Tax exchange difference"),
            ("tax", "Tax"),
            ("payment_term", "Payment Term"),
            ("line_section", "Section"),
            ("line_subsection", "Subsection"),
            ("line_note", "Note"),
        ],
        required = true,
        default = "product",
        string = "Display Type"
    )]
    pub display_type: Option<Arc<str>>,
    /// Currency of the line; the entry's when none is given.
    #[field(
        many2one,
        comodel = "res.currency",
        required = true,
        index = false,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Amount in the line currency; equal to the balance in the company currency. In another
    /// currency the amount that is not given is converted from the other one at the entry date.
    #[field(
        monetary,
        currency_field = "currency_id",
        string = "Amount in Currency"
    )]
    pub amount_currency: Decimal,
    /// Signed amount in the company currency: debit minus credit.
    #[field(monetary, currency_field = "company_currency_id", string = "Balance")]
    pub balance: Decimal,
    /// Negative amounts kept on their side instead of swapping debit and credit.
    #[field(boolean, copy = false, string = "Storno")]
    pub is_storno: bool,
    /// Debit, generated from the balance.
    #[field(
        monetary,
        currency_field = "company_currency_id",
        generated = "least(balance, 0) if is_storno else greatest(balance, 0)",
        input_adapted = true,
        string = "Debit"
    )]
    pub debit: Decimal,
    /// Credit, generated from the balance.
    #[field(
        monetary,
        currency_field = "company_currency_id",
        generated = "-greatest(balance, 0) if is_storno else -least(balance, 0)",
        input_adapted = true,
        string = "Credit"
    )]
    pub credit: Decimal,
    /// Editable draft values. Generated columns cannot participate in a virtual form record.
    #[field(
        monetary,
        currency_field = "company_currency_id",
        compute = "_compute_entry_sides",
        inverse = "_inverse_entry_sides",
        string = "Debit"
    )]
    pub entry_debit: Decimal,
    /// Credit side of the same signed balance.
    #[field(
        monetary,
        currency_field = "company_currency_id",
        compute = "_compute_entry_sides",
        inverse = "_inverse_entry_sides",
        string = "Credit"
    )]
    pub entry_credit: Decimal,
    /// Due date of the line.
    #[field(date, string = "Due Date")]
    pub date_maturity: Option<Date>,
    /// First day of the period the line's product or service covers. With the last day, a
    /// company that opted in defers the line's amount over it (`recurring::origin`).
    #[field(date, copy = false, string = "Service Start")]
    pub service_start_date: Option<Date>,
    /// Last day of the period the line's product or service covers.
    #[field(date, copy = false, string = "Service End")]
    pub service_end_date: Option<Date>,
    /// The product of an invoice line.
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "restrict",
        index = "btree_not_null",
        string = "Product"
    )]
    pub product_id: Option<RecId>,
    /// Unit of the quantity.
    #[field(many2one, comodel = "uom.uom", ondelete = "restrict", string = "Unit")]
    pub product_uom_id: Option<RecId>,
    /// Quantity of an invoice line.
    #[field(float, digits = "Product Unit", default = 1, string = "Quantity")]
    pub quantity: Decimal,
    /// Unit price, in the line currency.
    #[field(float, digits = "Product Price", string = "Unit Price")]
    pub price_unit: Decimal,
    /// Discount in percent of the unit price.
    #[field(float, digits = "Discount", default = 0, string = "Discount (%)")]
    pub discount: Decimal,
    /// Taxes applied to an invoice line. An archived tax stays on the lines that have it.
    #[field(
        many2many,
        comodel = "account.tax",
        relation = "account_move_line_account_tax_rel",
        column1 = "account_move_line_id",
        column2 = "account_tax_id",
        check_company = true,
        context = [("active_test", false)],
        ondelete = "restrict",
        string = "Taxes"
    )]
    pub tax_ids: Vec<RecId>,
    /// The repartition line a tax line was made from. On a plain entry the user chooses it: the
    /// item then counts as an amount of that tax.
    #[field(
        many2one,
        comodel = "account.tax.repartition.line",
        check_company = true,
        domain = [("repartition_type", "=", "tax"), ("document_type", "=", "invoice")],
        ondelete = "restrict",
        index = "btree_not_null",
        string = "Originator Tax Distribution Line"
    )]
    pub tax_repartition_line_id: Option<RecId>,
    /// Vendor bill line that generated this inventory tax. Keep its tax separate
    /// until posting can distinguish cleared stock from purchases left in expense.
    #[field(
        many2one,
        comodel = "account.move.line",
        check_company = true,
        ondelete = "set null",
        index = "btree_not_null",
        readonly = true,
        copy = false,
        string = "Inventory Tax Base Line"
    )]
    pub stock_tax_base_line_id: Option<RecId>,
    /// The tax of a tax line, from its repartition line.
    #[field(
        many2one,
        comodel = "account.tax",
        related = "tax_repartition_line_id.tax_id",
        store = true,
        index = false,
        string = "Originator Tax"
    )]
    pub tax_line_id: Option<RecId>,
    /// The rate of its own that a tax item was calculated at (`invoice::sync::tax_rate`): company
    /// currency for one unit of the document currency. Empty at the rate of the document.
    #[field(float, digits = 0, readonly = true, copy = false, string = "Tax Rate")]
    pub tax_rate: Decimal,
    /// First day of that rate; with the currency it names the rate of type `tax`.
    #[field(date, readonly = true, copy = false, string = "Rate Valid From")]
    pub tax_rate_date: Option<Date>,
    /// The amount that the tax was calculated on, in company currency at that rate.
    #[field(
        monetary,
        currency_field = "company_currency_id",
        readonly = true,
        copy = false,
        string = "Tax Base"
    )]
    pub tax_rate_base: Decimal,
    /// The balance of a tax item with the sign the document shows.
    #[field(
        monetary,
        currency_field = "company_currency_id",
        compute = "_compute_tax_rate_amount",
        string = "Tax"
    )]
    pub tax_rate_amount: Decimal,
    /// Line amount without taxes, in the line currency.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        string = "Subtotal"
    )]
    pub price_subtotal: Decimal,
    /// Line amount with taxes, in the line currency.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        string = "Total"
    )]
    pub price_total: Decimal,
    /// The settlement of the item once it and every item matched with it are settled; written
    /// only by the reconciliation service (`crate::reconcile`).
    #[field(
        many2one,
        comodel = "account.full.reconcile",
        ondelete = "set null",
        readonly = true,
        copy = false,
        index = "btree_not_null",
        string = "Matching"
    )]
    pub full_reconcile_id: Option<RecId>,
    /// The matches in which the item is the credit side.
    #[field(
        one2many,
        comodel = "account.partial.reconcile",
        inverse_name = "credit_move_id",
        readonly = true,
        copy = false,
        string = "Matched Debits"
    )]
    pub matched_debit_ids: Vec<RecId>,
    /// The matches in which the item is the debit side.
    #[field(
        one2many,
        comodel = "account.partial.reconcile",
        inverse_name = "debit_move_id",
        readonly = true,
        copy = false,
        string = "Matched Credits"
    )]
    pub matched_credit_ids: Vec<RecId>,
    /// What is still due on the item, in the company currency.
    #[field(
        monetary,
        currency_field = "company_currency_id",
        compute = "_compute_amount_residual",
        string = "Residual Amount"
    )]
    pub amount_residual: Decimal,
    /// What is still due on the item, in its currency.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_amount_residual",
        string = "Residual Amount in Currency"
    )]
    pub amount_residual_currency: Decimal,
    /// Residual projection of this item while its matching component is open (at most one).
    #[field(
        one2many,
        comodel = "account.open.item",
        inverse_name = "line_id",
        readonly = true
    )]
    pub open_item_ids: Vec<RecId>,
    /// Both residuals are zero.
    #[field(boolean, compute = "_compute_amount_residual", string = "Reconciled")]
    pub reconciled: bool,
    /// The settlement id, else `P` and the smallest match id of the item's matches, else empty.
    #[field(char, compute = "_compute_amount_residual", string = "Matching #")]
    pub matching_number: Option<Arc<str>>,
}

/// An amount cell as an exact decimal; empty is zero.
fn amount_of(cell: Option<&Cell>, field: &str) -> Result<Option<Decimal>> {
    match cell {
        None => Ok(None),
        Some(Cell::Null | Cell::Bool(false)) => Ok(Some(Decimal::ZERO)),
        Some(Cell::Decimal(value)) => Ok(Some(*value)),
        Some(Cell::Int(value)) => Ok(Some(Decimal::from(*value))),
        Some(other) => Err(Error::validation(format!(
            "{field} takes an exact amount, not {other:?}."
        ))),
    }
}

fn is_text_line(vals: &RawVals) -> bool {
    matches!(vals.get("display_type"), Some(Cell::Str(kind)) if TEXT_LINE_TYPES.contains(&kind.as_ref()))
}

/// The balance a row's debit and credit stand. `stored`
/// is the persisted (debit, credit) of a written line: a side written as zero keeps the other
/// side's stored amount, a non-zero side clears the other one (the reference's inverses).
fn balance_of(
    debit: Option<Decimal>,
    credit: Option<Decimal>,
    stored: Option<(Decimal, Decimal)>,
) -> Result<Decimal> {
    let overflow = || Error::validation("The debit and credit of a journal item are too large.");
    let (stored_debit, stored_credit) = stored.unwrap_or((Decimal::ZERO, Decimal::ZERO));
    match (debit, credit) {
        (Some(debit), Some(credit)) if !debit.is_zero() && !credit.is_zero() => {
            Err(Error::validation(format!(
                "A journal item cannot have both a debit and a credit (debit {debit}, credit \
                 {credit}): use two lines."
            )))
        }
        (Some(debit), Some(credit)) => debit.checked_sub(credit).ok_or_else(overflow),
        (Some(debit), None) if debit.is_zero() => Ok(-stored_credit),
        (Some(debit), None) => Ok(debit),
        (None, Some(credit)) if credit.is_zero() => Ok(stored_debit),
        (None, Some(credit)) => Ok(-credit),
        (None, None) => Err(Error::internal(
            "a journal item's debit and credit were translated without either",
        )),
    }
}

/// Translates a written debit or credit into the balance; a balance given with them must agree.
fn adapt_row(row: &mut RawVals, stored: Option<(Decimal, Decimal)>) -> Result<()> {
    let debit = amount_of(row.remove("debit").as_ref(), "debit")?;
    let credit = amount_of(row.remove("credit").as_ref(), "credit")?;
    if debit.is_none() && credit.is_none() {
        return Ok(());
    }
    let balance = balance_of(debit, credit, stored)?;
    match amount_of(row.get("balance"), "balance")? {
        Some(given) if given != balance => Err(Error::validation(format!(
            "The balance {given} of a journal item contradicts its debit and credit (balance \
             {balance})."
        ))),
        _ => {
            row.insert("balance".into(), Cell::Decimal(balance));
            Ok(())
        }
    }
}

fn entry_sides(balance: Decimal, storno: bool) -> (Decimal, Decimal) {
    let (positive, negative) = (balance.max(Decimal::ZERO), balance.min(Decimal::ZERO));
    if storno {
        (negative, -positive)
    } else {
        (positive, -negative)
    }
}

// Normalize before the existing currency, reconciliation and posting checks run.
fn entry_input(vals: &mut RawVals, stored: Option<(Decimal, Decimal)>) -> Result<()> {
    for (source, side) in [("entry_debit", "debit"), ("entry_credit", "credit")] {
        if let Some(value) = vals.remove(source) {
            vals.insert(side.into(), value);
        }
    }
    adapt_row(vals, stored)
}

/// The amounts of a company-currency line agree: the written one sets the other.
fn align_company_amounts(vals: &mut RawVals) -> Result<()> {
    let balance = amount_of(vals.get("balance"), "balance")?;
    let amount = amount_of(vals.get("amount_currency"), "amount_currency")?;
    match (balance, amount) {
        (Some(balance), Some(amount)) if balance != amount => Err(Error::validation(format!(
            "In the company currency the amount in currency equals the balance (balance \
             {balance}, amount in currency {amount})."
        ))),
        (Some(balance), None) => {
            vals.insert("amount_currency".into(), Cell::Decimal(balance));
            Ok(())
        }
        (None, Some(amount)) => {
            vals.insert("balance".into(), Cell::Decimal(amount));
            Ok(())
        }
        _ => Ok(()),
    }
}

/// One amount to convert between a line currency and the company currency of an entry.
pub(crate) struct Conversion {
    pub(crate) company: i64,
    pub(crate) date: Date,
    pub(crate) company_currency: i64,
    pub(crate) from: i64,
    pub(crate) to: i64,
    pub(crate) amount: Decimal,
}

fn real_id(id: i64) -> Result<RecId> {
    RecId::from_real(id)
        .ok_or_else(|| Error::invariant(format!("record id {id} is not a stored record id")))
}

/// Converts each amount through the `spot` rate strictly before its entry date for the entry's
/// company, rounded half away from zero on the target currency's increment (
/// 025, 032, 034;/D3). One rate book per (company, date) and chunk of currencies,
/// never one per line; a currency without any rate fails with base's `UserError`.
pub(crate) async fn convert_amounts(
    env: &Env,
    tx: &mut Transaction,
    conversions: &[Conversion],
) -> Result<Vec<Decimal>> {
    if conversions.is_empty() {
        return Ok(Vec::new());
    }
    let targets: Vec<i64> = conversions
        .iter()
        .map(|c| c.to)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut increments: BTreeMap<i64, Increment> = BTreeMap::new();
    for chunk in targets.chunks(MAX_CURRENCIES_PER_CALL) {
        let ids = chunk
            .iter()
            .map(|id| real_id(*id))
            .collect::<Result<Vec<_>>>()?;
        let table = RoundingTable::load(env, tx, &ids).await?;
        for id in ids {
            increments.insert(id.get(), table.get(id)?.increment().clone());
        }
    }
    // the company currency is one side of every conversion, the other side is foreign
    type Group<'a> = BTreeMap<i64, Vec<(usize, &'a Conversion)>>;
    let mut groups: BTreeMap<(i64, Date, i64), Group<'_>> = BTreeMap::new();
    for (index, c) in conversions.iter().enumerate() {
        let foreign = if c.from == c.company_currency {
            c.to
        } else {
            c.from
        };
        groups
            .entry((c.company, c.date, c.company_currency))
            .or_default()
            .entry(foreign)
            .or_default()
            .push((index, c));
    }
    let mut amounts = vec![None; conversions.len()];
    for ((company, date, company_currency), by_foreign) in groups {
        let by_foreign: Vec<_> = by_foreign.into_iter().collect();
        // one slot of each book is the company currency
        for chunk in by_foreign.chunks(MAX_CURRENCIES_PER_CALL - 1) {
            let mut ids = vec![real_id(company_currency)?];
            for (id, _) in chunk {
                ids.push(real_id(*id)?);
            }
            let book = RateBook::load(
                env,
                tx,
                real_id(company)?,
                date,
                RateDateRule::StrictlyBefore,
                &ids,
            )
            .await?;
            for (index, c) in chunk.iter().flat_map(|(_, items)| items) {
                let increment = increments.get(&c.to).ok_or_else(|| {
                    Error::invariant(format!("currency {} has no loaded rounding", c.to))
                })?;
                let exact = book
                    .snapshot(real_id(c.from)?, real_id(c.to)?)?
                    .convert_exact(c.amount)?;
                let slot = amounts
                    .get_mut(*index)
                    .ok_or_else(|| Error::invariant("a conversion index is out of range"))?;
                *slot = Some(exact.quantize(increment, CURRENCY_ROUNDING_MODE)?);
            }
        }
    }
    amounts
        .into_iter()
        .map(|amount| amount.ok_or_else(|| Error::invariant("a currency conversion was skipped")))
        .collect()
}

/// The fields of an item only the reconciliation service writes.
const RECONCILE_OWNED: [&str; 3] = [
    "full_reconcile_id",
    "matched_debit_ids",
    "matched_credit_ids",
];

// A draft override supersedes both PO-derived fields, including when the user clears every row.
fn clear_replaced_allocation(vals: &mut RawVals) {
    if matches!(vals.get("bill_dimension_allocation"),Some(Cell::Json(v)) if !v.is_null()) {
        vals.insert("analytic_account_id".into(), Cell::Null);
        vals.insert("analytic_distribution".into(), Cell::Null);
    }
}

fn refuse_line_inputs(vals: &RawVals) -> Result<()> {
    if [
        "dimension_set_id",
        "advance_exchange_source_id",
        "bill_source_line_id",
        "bill_commercial_only",
    ]
    .iter()
    .any(|name| vals.contains(name))
        || matches!(vals.get("display_type"), Some(Cell::Str(kind)) if matches!(kind.as_ref(), "dimension_expense" | "advance_exchange"))
    {
        return Err(Error::access(
            "Posted ledger assignments are managed by the posting workflow.",
        ));
    }
    if let Some(Cell::Json(input)) = vals.get("bill_dimension_allocation") {
        crate::bill_allocation::validate_draft(input)?;
    }
    if vals.contains("analytic_reversal_line_id") {
        return Err(Error::access(
            "The reversal source is set by the reversal workflow.",
        ));
    }
    if let Some(Cell::Json(json)) = vals.get("analytic_distribution") {
        erp_addon_analytic::dimensions::parse_distribution(Some(json), None)?;
    }
    refuse_state(vals, "parent_state")?;
    let owned = RECONCILE_OWNED
        .iter()
        .find(|f| vals.contains(f) || vals.commands(f).is_some());
    if let Some(field) = owned {
        return Err(Error::user(format!(
            "The field {field} of a journal item is set by matching items; use Reconcile or \
             Unreconcile instead."
        )));
    }
    Ok(())
}

/// The fields of a tax item that only the invoice line sync writes.
const TAX_RATE_FIELDS: [&str; 3] = ["tax_rate", "tax_rate_date", "tax_rate_base"];

/// The rate of a tax and the exchange item it leaves come from the invoice line sync, which writes
/// them as the system.
fn refuse_tax_rate(env: &Env, vals: &RawVals) -> Result<()> {
    if !env.su()
        && (TAX_RATE_FIELDS.iter().any(|field| vals.contains(field))
            || matches!(vals.get("display_type"), Some(Cell::Str(kind)) if kind.as_ref() == "tax_exchange"))
    {
        return Err(Error::access(TAX_RATE_OWNED));
    }
    Ok(())
}

/// Gives the posted invoices of `items` the last due date of their receivable or payable items, as
/// the sync does for drafts. Without dated items, keep the due date agreed under payment
/// terms. On a plain invoice, clearing the only manual date restores the invoice day.
async fn show_last_due_date(tx: &mut Transaction, items: &Records) -> Result<()> {
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT m.id::int8, COALESCE(MAX(l.date_maturity), \
                    CASE WHEN m.invoice_payment_term_id IS NOT NULL THEN m.invoice_date_due END, \
                    m.invoice_date, m.date) \
             FROM account_move m \
             JOIN account_move_line l ON l.move_id = m.id AND l.display_type = 'payment_term' \
             WHERE m.state = 'posted' AND m.move_type = ANY($2::text[]) \
               AND EXISTS (SELECT 1 FROM account_move_line i \
                           WHERE i.move_id = m.id AND i.id = ANY($1) \
                             AND i.display_type = 'payment_term') \
             GROUP BY m.id",
            &[&items.ids(), &crate::invoice::INVOICE_TYPES.to_vec()],
        )
        .await?;
    let moves = items.env().records("account.move")?;
    for row in &rows {
        let read = |e| Error::db(format!("A due date could not be read: {e}"));
        let invoice: i64 = row.try_get(0).map_err(read)?;
        let due: Date = row.try_get(1).map_err(read)?;
        moves
            .browse([invoice])?
            .write_base(
                tx,
                RawVals::new().set_cell("invoice_date_due", Cell::Date(due)),
            )
            .await?;
    }
    Ok(())
}

async fn refuse_exchange_items(
    lines: &RecordSet<AccountMoveLine>,
    tx: &mut Transaction,
) -> Result<()> {
    if !lines.env().su()
        && lines
            .mapped(tx, AccountMoveLine::DISPLAY_TYPE)
            .await?
            .iter()
            .any(|kind| kind.as_deref() == Some("tax_exchange"))
    {
        return Err(Error::access(TAX_RATE_OWNED));
    }
    Ok(())
}

const TAX_RATE_OWNED: &str =
    "The tax rate and its exchange difference follow the lines and the tax date of the document.";

async fn check_storno_enabled(tx: &mut Transaction, move_ids: &[i64]) -> Result<()> {
    if move_ids.is_empty() {
        return Ok(());
    }
    let blocked: i64 = tx
        .query(
            "SELECT count(*)::int8 FROM account_move m \
             JOIN res_company c ON c.id = m.company_id \
             WHERE m.id = ANY($1::int8[]) AND COALESCE(c.account_storno, false) IS FALSE",
            &[&move_ids],
        )
        .await?[0]
        .try_get(0)
        .map_err(|e| Error::db(format!("storno setting read: {e}")))?;
    if blocked > 0 {
        return Err(Error::validation(
            "Storno journal items require enabling the storno setting ('Storno Accounting') in Company Accounting settings.",
        ));
    }
    Ok(())
}

/// The fields of a matched item whose change would move what its matches settle: the amounts,
/// the account, the currency and the partner, which its open-item row copies. Observed: the
/// reference drops the matches of such an item; modified: the change is refused until the item is
/// unmatched, on a draft as on a posted entry, for every caller.
const MATCHED_ITEM_FIELDS: [&str; 7] = [
    "account_id",
    "balance",
    "debit",
    "credit",
    "amount_currency",
    "currency_id",
    "partner_id",
];

/// Refuses a change of [`MATCHED_ITEM_FIELDS`] on an item of `ids` that has matches: a settled
/// item carries its settlement, a partly matched one its open-item row (both written only by the
/// reconciliation service), so one indexed read finds them.
async fn refuse_matched_items(tx: &mut Transaction, ids: &[i64], vals: &RawVals) -> Result<()> {
    let fields: Vec<&str> = MATCHED_ITEM_FIELDS
        .iter()
        .copied()
        .filter(|f| vals.contains(f))
        .collect();
    if fields.is_empty() || ids.is_empty() {
        return Ok(());
    }
    let rows = tx
        .query(
            "SELECT l.id::int8, COALESCE(m.name, m.id::text) FROM account_move_line l \
             JOIN account_move m ON m.id = l.move_id \
             WHERE l.id = ANY($1::int8[]) AND (l.full_reconcile_id IS NOT NULL \
               OR EXISTS (SELECT 1 FROM account_open_item o WHERE o.line_id = l.id)) \
             ORDER BY l.id LIMIT 1",
            &[&ids],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(());
    };
    let read = |e: &dyn std::fmt::Display| {
        Error::db(format!("A matched journal item could not be read: {e}"))
    };
    let id: i64 = row.try_get(0).map_err(|e| read(&e))?;
    let entry: String = row.try_get(1).map_err(|e| read(&e))?;
    Err(Error::user(format!(
        "Journal item {id} of entry {entry} is matched with other items, so its {} cannot \
         change; unmatch it first (Unreconcile).",
        fields.join(", ")
    )))
}

/// What a line reads from its entry: currency, company currency, company and date.
#[derive(Clone, Copy)]
struct EntryInfo {
    currency: Option<i64>,
    company_currency: Option<i64>,
    company: Option<i64>,
    date: Option<Date>,
}

fn date_cell(cell: &Cell, field: &str) -> Result<Option<Date>> {
    match cell {
        Cell::Null | Cell::Bool(false) => Ok(None),
        Cell::Date(date) => Ok(Some(*date)),
        other => Err(Error::validation(format!(
            "{field} takes a date, not {other:?}."
        ))),
    }
}

/// The [`EntryInfo`] of the entries of `move_ids`, by entry.
async fn move_entries(
    tx: &mut Transaction,
    env: &Env,
    move_ids: &[i64],
) -> Result<BTreeMap<i64, EntryInfo>> {
    let moves = env
        .records("account.move")?
        .browse(move_ids.iter().copied())?;
    let currencies = moves.cells(tx, "currency_id").await?;
    let company_currencies = moves.cells(tx, "company_currency_id").await?;
    let companies = moves.cells(tx, "company_id").await?;
    let dates = moves.cells(tx, "date").await?;
    let mut by_move = BTreeMap::new();
    let rows = moves
        .ids()
        .into_iter()
        .zip(currencies)
        .zip(company_currencies)
        .zip(companies)
        .zip(dates);
    for ((((id, currency), company_currency), company), date) in rows {
        by_move.insert(
            id,
            EntryInfo {
                currency: id_cell(Some(&currency), "currency_id")?,
                company_currency: id_cell(Some(&company_currency), "company_currency_id")?,
                company: id_cell(Some(&company), "company_id")?,
                date: date_cell(&date, "date")?,
            },
        );
    }
    Ok(by_move)
}

/// The conversion that fills the amount a foreign-currency row lacks: the balance from the amount
/// in currency, or the amount in currency from the balance. None when both or neither are given.
fn missing_amount(
    vals: &RawVals,
    entry: EntryInfo,
    currency: i64,
) -> Result<Option<(&'static str, Conversion)>> {
    let balance = amount_of(vals.get("balance"), "balance")?;
    let amount = amount_of(vals.get("amount_currency"), "amount_currency")?;
    let (target, given, foreign_to_company) = match (balance, amount) {
        (None, Some(amount)) => ("balance", amount, true),
        (Some(balance), None) => ("amount_currency", balance, false),
        _ => return Ok(None),
    };
    let (Some(company), Some(date), Some(company_currency)) =
        (entry.company, entry.date, entry.company_currency)
    else {
        return Err(Error::invariant(
            "a journal entry lacks the company, date or company currency its line converts at",
        ));
    };
    let (from, to) = if foreign_to_company {
        (currency, company_currency)
    } else {
        (company_currency, currency)
    };
    Ok(Some((
        target,
        Conversion {
            company,
            date,
            company_currency,
            from,
            to,
            amount: given,
        },
    )))
}

async fn edit_side(
    line: &Records,
    tx: &mut Transaction,
    side: &str,
    other: &'static str,
) -> Result<OnchangeResult> {
    let value = amount_of(Some(&line.cell(tx, side).await?), side)?.unwrap_or_default();
    let mut changes = RawVals::new();
    if !value.is_zero() {
        changes.insert(other.into(), Cell::Decimal(Decimal::ZERO));
    }
    let opposite = if value.is_zero() {
        amount_of(Some(&line.cell(tx, other).await?), other)?.unwrap_or_default()
    } else {
        Decimal::ZERO
    };
    let balance = if side == "entry_debit" {
        value - opposite
    } else {
        opposite - value
    };
    changes.insert("balance".into(), Cell::Decimal(balance));
    line.write_base(tx, changes).await?;
    Ok(OnchangeResult::none())
}

// A parent form can refresh while its inline editor is still waiting for the
// line onchange. Seed the same balance before the ORM computes either side,
// otherwise a virtual row with no balance would replace a typed debit with zero.
fn draft_amount(value: &Value) -> Result<Decimal> {
    match value {
        Value::False | Value::Bool(false) => Ok(Decimal::ZERO),
        Value::Decimal(n) => Ok(*n),
        Value::Int(n) => Ok(Decimal::from(*n)),
        Value::Float(n) => n
            .to_string()
            .parse()
            .map_err(|_| Error::validation("Invalid journal amount")),
        Value::Str(n) => n
            .parse()
            .map_err(|_| Error::validation("Invalid journal amount")),
        _ => Err(Error::validation("Invalid journal amount")),
    }
}

fn seed_draft_balance(
    input: &mut erp_sdk::ValueMap,
    stored: Option<(Decimal, Decimal)>,
) -> Result<Decimal> {
    let debit = input.get("entry_debit").map(draft_amount).transpose()?;
    let credit = input.get("entry_credit").map(draft_amount).transpose()?;
    let balance = balance_of(debit, credit, stored)?;
    input.insert("balance".to_owned(), Value::Decimal(balance));
    Ok(balance)
}

#[methods(AccountMove, addon = "account")]
impl AccountMove {
    #[method(override)]
    async fn onchange(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        mut values: erp_sdk::ValueMap,
        field_names: Vec<String>,
        spec: erp_sdk::web::Spec,
        sup: Super,
    ) -> Result<Value> {
        if let Some(Value::List(commands)) = values.get_mut("line_ids") {
            let mut edits = Vec::new();
            let mut partial = BTreeSet::new();
            for command in Arc::make_mut(commands) {
                let Value::List(parts) = command else {
                    continue;
                };
                let [Value::Int(kind @ (0 | 1)), key, Value::Map(input)] = Arc::make_mut(parts)
                else {
                    continue;
                };
                let debit = input.contains_key("entry_debit");
                let credit = input.contains_key("entry_credit");
                if !debit && !credit {
                    continue;
                }
                if *kind == 1
                    && debit != credit
                    && let Value::Int(id) = &*key
                    && *id > 0
                {
                    partial.insert(*id);
                }
                edits.push((&*key, input));
            }
            // A zero on one side preserves the stored opposite side. Fetch the
            // affected rows together under the caller's normal access rules.
            let mut stored = BTreeMap::new();
            if !partial.is_empty() {
                let lines = this.env().records("account.move.line")?.browse(partial)?;
                lines.check_access(tx, Operation::Read).await?;
                let lines = RecordSet::<AccountMoveLine>::try_from(lines)?;
                let balances = lines.mapped(tx, AccountMoveLine::BALANCE).await?;
                let stornos = lines.mapped(tx, AccountMoveLine::IS_STORNO).await?;
                stored.extend(
                    lines
                        .ids()
                        .into_iter()
                        .zip(balances.into_iter().zip(stornos)),
                );
            }
            let mut drafts = BTreeMap::new();
            for (key, input) in edits {
                let previous = match key {
                    Value::Int(id) => stored.get_mut(id),
                    Value::Str(name) => {
                        Some(drafts.entry(name.clone()).or_insert((Decimal::ZERO, false)))
                    }
                    _ => None,
                };
                let sides = previous
                    .as_deref()
                    .map(|&(balance, storno)| entry_sides(balance, storno));
                let balance = seed_draft_balance(Arc::make_mut(input), sides)?;
                if let Some(row) = previous {
                    row.0 = balance;
                    if let Some(Value::Bool(storno)) = input.get("is_storno") {
                        row.1 = *storno;
                    }
                }
            }
        }
        sup.call(tx, this.as_records(), (values, field_names, spec))
            .await
    }
}

const CURRENCY_ONLY_REFUSED: &str = "Changing only the currency of a journal item that has an amount would keep its \
     amounts under the new currency: give the amount in currency (the balance is converted at the entry's rate) or \
     both amounts.";

#[methods(AccountMoveLine, addon = "account")]
impl AccountMoveLine {
    /// The accounting addon can run without stock, sales or inventory accounting.
    #[compute(
        depends = ["move_id", "parent_state", "quantity", "delivery_lot_choice"],
        depends_context = ["uid", "allowed_company_ids"]
    )]
    async fn _compute_delivery_lots(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountMoveLine>,
    ) -> Result<()> {
        let records = this.as_records();
        let ids: Vec<_> = records
            .rec_ids()
            .iter()
            .filter_map(|id| id.as_real().or(id.origin()).map(|key| key.get()))
            .collect();
        let details: erp_sdk::ValueMap = if !ids.is_empty()
            && tx
                .exposure()
                .get(records.model_id(), "_delivery_lot_summary")
                .is_some()
        {
            records
                .browse(ids)?
                .call(tx, "_delivery_lot_summary", ())
                .await?
        } else {
            Default::default()
        };
        for (index, id) in records.rec_ids().iter().enumerate() {
            let value = id
                .as_real()
                .or(id.origin())
                .and_then(|key| details.get(key.get().to_string().as_str()))
                .and_then(|v| match v {
                    Value::Str(text) => Some(text.clone()),
                    _ => None,
                });
            out.set(index, AccountMoveLine::DELIVERY_LOT_DETAILS, value)?;
        }
        Ok(())
    }

    #[compute(depends = ["balance", "move_id.move_type"])]
    fn _compute_tax_rate_amount(batch: &mut Batch<'_, AccountMoveLine>) -> Result<()> {
        for i in batch.indices() {
            let kind = match batch.get(i, AccountMoveLine::MOVE_ID)? {
                Some(entry) => batch.value_of(AccountMove::MOVE_TYPE, entry)?,
                None => None,
            };
            let sign = crate::invoice::direction_sign(kind.as_deref().unwrap_or_default());
            let balance = batch.get(i, AccountMoveLine::BALANCE)?;
            batch.set(i, AccountMoveLine::TAX_RATE_AMOUNT, sign * balance)?;
        }
        Ok(())
    }

    #[compute(depends = ["balance", "is_storno"])]
    fn _compute_entry_sides(batch: &mut Batch<'_, AccountMoveLine>) -> Result<()> {
        for i in batch.indices() {
            let (debit, credit) = entry_sides(
                batch.get(i, AccountMoveLine::BALANCE)?,
                batch.get(i, AccountMoveLine::IS_STORNO)?,
            );
            batch.set(i, AccountMoveLine::ENTRY_DEBIT, debit)?;
            batch.set(i, AccountMoveLine::ENTRY_CREDIT, credit)?;
        }
        Ok(())
    }

    #[method]
    async fn _inverse_entry_sides(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        for line in this.iter() {
            let debit = line.get(tx, AccountMoveLine::ENTRY_DEBIT).await?;
            let credit = line.get(tx, AccountMoveLine::ENTRY_CREDIT).await?;
            line.set(
                tx,
                AccountMoveLine::BALANCE,
                balance_of(Some(debit), Some(credit), None)?,
            )
            .await?;
        }
        Ok(())
    }

    #[onchange("entry_debit")]
    async fn _onchange_entry_debit(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        edit_side(this.as_records(), tx, "entry_debit", "entry_credit").await
    }

    #[onchange("entry_credit")]
    async fn _onchange_entry_credit(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        edit_side(this.as_records(), tx, "entry_credit", "entry_debit").await
    }

    /// Turns written debits and credits into balances before the generated-column guard.
    /// On a write, a side written as zero keeps the stored amount of the other side.
    #[method]
    async fn _adapt_generated_input(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
        input: GeneratedInput,
    ) -> Result<Vec<RawVals>> {
        let create = input.is_create();
        let mut rows = input.into_rows();
        if create {
            for row in &mut rows {
                adapt_row(row, None)?;
            }
            return Ok(rows);
        }
        let balances = this.mapped(tx, AccountMoveLine::BALANCE).await?;
        let stornos = this.mapped(tx, AccountMoveLine::IS_STORNO).await?;
        for ((row, balance), storno) in rows.iter_mut().zip(balances).zip(stornos) {
            let stored = entry_sides(balance, storno);
            adapt_row(row, Some(stored))?;
        }
        Ok(rows)
    }

    /// Fills the line currency from the entry, keeps company-currency amounts equal and converts
    /// the missing amount of a foreign-currency line at the entry date (one rate read per company
    /// and date); the entries are checked for balance after the lines exist (unless skipped).
    #[method(override)]
    async fn create(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let env = this.env().clone();
        let skip = skip_balance_check(&env)?;
        super::refuse_context_defaults(
            &env,
            &[
                "move_id",
                "parent_state",
                "analytic_reversal_line_id",
                "stock_tax_base_line_id",
                "advance_exchange_source_id",
                "dimension_set_id",
                "bill_source_line_id",
                "bill_commercial_only",
                "is_storno",
                "full_reconcile_id",
                "matched_debit_ids",
                "matched_credit_ids",
                "tax_rate",
                "tax_rate_date",
                "tax_rate_base",
            ],
        )?;
        if matches!(env.context().get("default_display_type"), Some(Value::Str(kind)) if kind.as_ref() == "tax_exchange")
        {
            return Err(Error::access(TAX_RATE_OWNED));
        }
        if matches!(env.context().get("default_display_type"), Some(Value::Str(kind)) if matches!(kind.as_ref(), "dimension_expense" | "advance_exchange"))
        {
            return Err(Error::access(
                "Allocated expenses can only be created by posting a bill.",
            ));
        }
        let mut move_ids = Vec::with_capacity(vals_list.len());
        let mut storno_moves = Vec::new();
        for vals in &mut vals_list {
            entry_input(vals, None)?;
            clear_replaced_allocation(vals);
            refuse_line_inputs(vals)?;
            refuse_tax_rate(&env, vals)?;
            if vals.contains("stock_tax_base_line_id") && !env.su() {
                return Err(Error::access(
                    "Only the invoice calculation can set the inventory tax source.",
                ));
            }
            if let Some(id) = id_cell(vals.get("move_id"), "move_id")? {
                move_ids.push(id);
                if matches!(vals.get("is_storno"), Some(Cell::Bool(true))) {
                    storno_moves.push(id);
                }
            }
        }
        move_ids.sort_unstable();
        move_ids.dedup();
        storno_moves.sort_unstable();
        storno_moves.dedup();
        check_storno_enabled(tx, &storno_moves).await?;
        // adding an item changes its entry: the caller needs write access on it
        super::post::hold_draft_entries(
            tx,
            &env,
            &move_ids,
            Operation::Write,
            "add items to",
            LockScope::Tax,
        )
        .await?;
        crate::product_accounts::fill_new(tx, &env, &mut vals_list).await?;
        let entries = move_entries(tx, &env, &move_ids).await?;
        let mut conversions = Vec::new();
        let mut targets = Vec::new();
        for (index, vals) in vals_list.iter_mut().enumerate() {
            let entry =
                id_cell(vals.get("move_id"), "move_id")?.and_then(|id| entries.get(&id).copied());
            let Some(entry) = entry else {
                continue; // the required check names the missing entry
            };
            let currency = match id_cell(vals.get("currency_id"), "currency_id")? {
                Some(currency) => Some(currency),
                None => {
                    if let Some(currency) = entry.currency {
                        vals.insert("currency_id".into(), Cell::Id(currency));
                    }
                    entry.currency
                }
            };
            if is_text_line(vals) {
                continue; // the CHECK refuses an amount or an account on a section or note
            }
            if currency == entry.company_currency {
                align_company_amounts(vals)?;
            } else if let Some(currency) = currency
                && let Some((field, conversion)) = missing_amount(vals, entry, currency)?
            {
                conversions.push(conversion);
                targets.push((index, field));
            }
            // a line without any currency is refused by the required check of currency_id
        }
        let converted = convert_amounts(&env, tx, &conversions).await?;
        for ((index, field), amount) in targets.into_iter().zip(converted) {
            let vals = vals_list
                .get_mut(index)
                .ok_or_else(|| Error::invariant("a converted line is out of range"))?;
            vals.insert(field.into(), Cell::Decimal(amount));
        }
        let created = sup.call(tx, this.as_records(), (vals_list,)).await?;
        if !skip {
            super::refresh_entry_totals(tx, &move_ids).await?;
            check_balanced(tx, &move_ids).await?;
        }
        Ok(created)
    }

    /// A line stays in its entry (/096); on a posted or cancelled entry only
    /// [`super::post::POSTED_LINE_WRITABLE`] may be written; a new product of an invoice line brings
    /// its taxes and its account unless the write gives them; amounts are aligned per currency, an
    /// amount in currency written alone on a foreign line re-derives its balance at the entry date,
    /// and the entries are checked for balance after the write.
    #[method(override)]
    async fn write(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
        mut vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let mut derive_currency = false;
        if vals.contains("entry_debit") || vals.contains("entry_credit") {
            let rec = this.ensure_one()?;
            let balance = rec.get(tx, AccountMoveLine::BALANCE).await?;
            let stored = entry_sides(balance, rec.get(tx, AccountMoveLine::IS_STORNO).await?);
            entry_input(&mut vals, Some(stored))?;
            // Resubmitting the empty side must not replace a negotiated foreign
            // amount with the spot conversion of the unchanged balance.
            if !vals.contains("amount_currency") {
                derive_currency = amount_of(vals.get("balance"), "balance")? != Some(balance);
                if !derive_currency
                    && let Some(id) = id_cell(vals.get("currency_id"), "currency_id")?
                {
                    let original = rec.get(tx, AccountMoveLine::CURRENCY_ID).await?;
                    derive_currency =
                        original.and_then(|id| id.as_real()).map(|id| id.get()) != Some(id);
                }
            }
        }
        clear_replaced_allocation(&mut vals);
        refuse_line_inputs(&vals)?;
        if vals.contains("stock_tax_base_line_id") {
            return Err(Error::access(
                "Only the invoice calculation can set the inventory tax source.",
            ));
        }
        let env = this.env().clone();
        // a new product on an invoice line takes that product's taxes unless the write gives some
        if matches!(vals.get("product_id"), Some(Cell::Id(_)))
            && !vals.contains("tax_ids")
            && vals.commands("tax_ids").is_none()
            && let Some(context) = crate::invoice::line_tax_context(tx, this.as_records()).await?
        {
            crate::invoice::fill_line_taxes(tx, &env, &mut vals, &context).await?;
        }
        let skip = skip_balance_check(&env)?;
        refuse_tax_rate(&env, &vals)?;
        // a cost center or project is all that a user can add to the exchange item of a tax
        if vals
            .iter()
            .any(|(field, _)| !matches!(field, "analytic_account_id" | "analytic_distribution"))
        {
            refuse_exchange_items(this, tx).await?;
        }
        let entries = this.mapped(tx, AccountMoveLine::MOVE_ID).await?;
        let mut move_ids: Vec<i64> = entries
            .iter()
            .filter_map(|id| id.and_then(|id| id.as_real()).map(|id| id.get()))
            .collect();
        if let Some(target) = id_cell(vals.get("move_id"), "move_id")? {
            if move_ids.iter().any(|id| *id != target) || move_ids.len() != this.len() {
                return Err(Error::validation(
                    "A journal item stays in the entry it was created in: delete it and add a new \
                     line to the other entry.",
                ));
            }
            vals.remove("move_id");
        }
        move_ids.sort_unstable();
        move_ids.dedup();
        if matches!(vals.get("is_storno"), Some(Cell::Bool(true))) {
            check_storno_enabled(tx, &move_ids).await?;
        }
        let closed = super::post::closed_fields(&vals, &super::post::POSTED_LINE_WRITABLE);
        if closed.is_empty() && (vals.contains("name") || vals.contains("date_maturity")) {
            crate::asset::history::protect_original_moves(tx, &move_ids).await?;
        }
        if !closed.is_empty() {
            let what = format!("change {} on the items of", closed.join(", "));
            let scope = super::post::line_lock_scope(&closed);
            super::post::hold_draft_entries(tx, &env, &move_ids, Operation::Write, &what, scope)
                .await?;
        }
        let redated = closed.is_empty() && vals.contains("date_maturity");
        if !vals.contains("account_id")
            && let Some(product) = id_cell(vals.get("product_id"), "product_id")?
        {
            let groups =
                crate::product_accounts::on_new_product(tx, this.as_records(), product).await?;
            if groups.len() > 1 {
                for (account, lines) in groups {
                    let mut vals = vals.clone();
                    if let Some(account) = account {
                        vals.insert("account_id".into(), Cell::Id(account));
                    }
                    this.as_records().browse(lines)?.write(tx, vals).await?;
                }
                return Ok(());
            }
            if let Some(account) = groups.into_keys().next().flatten() {
                vals.insert("account_id".into(), Cell::Id(account));
            }
        }
        if redated
            && !tx.query("SELECT 1 FROM account_move_line l JOIN account_move m ON m.id=l.move_id
                 WHERE l.id=ANY($1) AND l.display_type='payment_term' AND m.issued_installments IS NOT NULL LIMIT 1",
                    &[&this.ids()]).await?.is_empty()
        {
            return Err(Error::user("The original issued installment dates are immutable."));
        }
        if [
            "display_type",
            "account_id",
            "currency_id",
            "balance",
            "amount_currency",
            "debit",
            "credit",
            "tax_repartition_line_id",
            "analytic_account_id",
            "analytic_distribution",
        ]
        .iter()
        .any(|f| vals.contains(f))
        {
            Box::pin(crate::invoice::issued_tax::protect_items(
                tx,
                this.as_records(),
                &move_ids,
            ))
            .await?;
        }
        refuse_matched_items(tx, &this.ids(), &vals).await?;
        let amounts = ["balance", "amount_currency", "currency_id"]
            .iter()
            .any(|f| vals.contains(f));
        // Parent move writes and the invoice synchronizer both use unchecked lines. Only a
        // standalone edit owns the rebuild, once for all affected draft invoices.
        let sync_invoice = !skip
            && ([
                "quantity",
                "price_unit",
                "discount",
                "tax_ids",
                "analytic_account_id",
                "analytic_distribution",
                "asset_id",
            ]
            .iter()
            .any(|field| vals.contains(field))
                || vals.commands("tax_ids").is_some());
        if !amounts {
            sup.call(tx, this.as_records(), (vals,)).await?;
            if redated {
                show_last_due_date(tx, this.as_records()).await?;
            }
            if sync_invoice {
                crate::invoice::sync_lines(tx, &env, &move_ids).await?;
                check_balanced(tx, &move_ids).await?;
            }
            return Ok(());
        }
        // one write per (company currency or not, stored balance when only the currency changes,
        // derived balance of a foreign line)
        let currencies = match id_cell(vals.get("currency_id"), "currency_id")? {
            Some(currency) => vec![Some(currency); this.len()],
            None => this
                .mapped(tx, AccountMoveLine::CURRENCY_ID)
                .await?
                .into_iter()
                .map(|id| id.and_then(|id| id.as_real()).map(|id| id.get()))
                .collect(),
        };
        let company_currencies = this
            .mapped(tx, AccountMoveLine::COMPANY_CURRENCY_ID)
            .await?;
        let text_lines = this.mapped(tx, AccountMoveLine::DISPLAY_TYPE).await?;
        let currency_only = !vals.contains("balance") && !vals.contains("amount_currency");
        let balances = if currency_only {
            this.mapped(tx, AccountMoveLine::BALANCE).await?
        } else {
            vec![Decimal::ZERO; this.len()]
        };
        // an amount in currency written without a balance re-derives the balance of each foreign
        // line at its entry's company and date
        let derive =
            derive_currency || (vals.contains("amount_currency") && !vals.contains("balance"));
        let (companies, dates) = if derive {
            (
                this.mapped(tx, AccountMoveLine::COMPANY_ID).await?,
                this.mapped(tx, AccountMoveLine::DATE).await?,
            )
        } else {
            (vec![None; this.len()], vec![None; this.len()])
        };
        let mut lines = Vec::with_capacity(this.len());
        let mut conversions = Vec::new();
        let rows = this
            .ids()
            .into_iter()
            .zip(text_lines)
            .zip(company_currencies)
            .zip(currencies)
            .zip(balances)
            .zip(companies.into_iter().zip(dates));
        for (((((id, kind), company_currency), currency), balance), (company, date)) in rows {
            let text = kind
                .as_deref()
                .is_some_and(|kind| TEXT_LINE_TYPES.contains(&kind));
            let company_currency = company_currency
                .and_then(|id| id.as_real())
                .map(|id| id.get());
            let same = !text && currency == company_currency;
            // a currency-only write would keep the stored amounts under the new currency
            // (a silent rate); the caller gives the amount in currency (converted) or both amounts.
            if currency_only && !text && !same && !balance.is_zero() {
                return Err(Error::validation(CURRENCY_ONLY_REFUSED));
            }
            let mut converted = false;
            if derive && !text && !same {
                let entry = EntryInfo {
                    currency,
                    company_currency,
                    company: company.and_then(|id| id.as_real()).map(|id| id.get()),
                    date,
                };
                let currency = currency.ok_or_else(|| {
                    Error::invariant(format!("journal item {id} has no currency"))
                })?;
                if let Some((_, conversion)) = missing_amount(&vals, entry, currency)? {
                    conversions.push(conversion);
                    converted = true;
                }
            }
            lines.push((id, same, balance, converted));
        }
        let mut derived = convert_amounts(&env, tx, &conversions).await?.into_iter();
        let mut groups: BTreeMap<(bool, Decimal, Option<Decimal>), Vec<i64>> = BTreeMap::new();
        for (id, same, balance, converted) in lines {
            let derived = if converted {
                Some(derived.next().ok_or_else(|| {
                    Error::invariant("a derived balance is missing for a journal item")
                })?)
            } else {
                None
            };
            groups.entry((same, balance, derived)).or_default().push(id);
        }
        // the chain continues once; further groups re-enter the public write with aligned values
        // (or both amounts), which form a single group there (the balance check runs once below)
        let mut sup = Some(sup);
        for ((same, stored_balance, derived), ids) in groups {
            let mut group_vals = vals.clone();
            if same {
                if currency_only {
                    group_vals.insert("amount_currency".into(), Cell::Decimal(stored_balance));
                } else {
                    align_company_amounts(&mut group_vals)?;
                }
            } else if let Some(amount) = derived {
                let target = if derive_currency {
                    "amount_currency"
                } else {
                    "balance"
                };
                group_vals.insert(target.into(), Cell::Decimal(amount));
            }
            let records = this.as_records().browse(ids)?;
            match sup.take() {
                Some(next) => next.call(tx, &records, (group_vals,)).await?,
                None => unchecked(&records).write(tx, group_vals).await?,
            }
        }
        if sync_invoice {
            crate::invoice::sync_lines(tx, &env, &move_ids).await?;
        }
        if !skip {
            super::refresh_entry_totals(tx, &move_ids).await?;
        }
        if !skip && (sync_invoice || vals.contains("balance") || vals.contains("amount_currency")) {
            check_balanced(tx, &move_ids).await?;
        }
        Ok(())
    }

    /// Deleting lines of a draft rechecks the balance of what remains of their entries.
    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let skip = skip_balance_check(this.env())?;
        refuse_exchange_items(this, tx).await?;
        let mut move_ids: Vec<i64> = this
            .mapped(tx, AccountMoveLine::MOVE_ID)
            .await?
            .into_iter()
            .filter_map(|id| id.and_then(|id| id.as_real()).map(|id| id.get()))
            .collect();
        move_ids.sort_unstable();
        move_ids.dedup();
        super::post::hold_draft_entries(
            tx,
            this.env(),
            &move_ids,
            Operation::Write,
            "delete the items of",
            LockScope::Tax,
        )
        .await?;
        Box::pin(crate::invoice::issued_tax::protect_items(
            tx,
            this.as_records(),
            &move_ids,
        ))
        .await?;
        sup.call(tx, this.as_records(), ()).await?;
        if !skip {
            super::refresh_entry_totals(tx, &move_ids).await?;
            check_balanced(tx, &move_ids).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(value: i64) -> Decimal {
        Decimal::from(value)
    }

    #[test]
    fn only_posting_can_assign_ledger_links() {
        for field in [
            "dimension_set_id",
            "bill_source_line_id",
            "bill_commercial_only",
        ] {
            assert!(refuse_line_inputs(&RawVals::new().set_cell(field, Cell::Null)).is_err());
        }
        assert!(
            refuse_line_inputs(
                &RawVals::new().set_cell("display_type", Cell::Str("dimension_expense".into()))
            )
            .is_err()
        );
    }

    #[test]
    fn a_partial_native_draft_supersedes_purchase_defaults() {
        let draft =
            erp_sdk::serde_json::json!({"mode":"percent","rows":[{"accounts":[3],"value":"30"}]});
        let mut vals = RawVals::new()
            .set_cell("analytic_account_id", Cell::Id(7))
            .set_cell(
                "analytic_distribution",
                Cell::Json(Arc::new(erp_sdk::serde_json::json!({"7":100}))),
            )
            .set_cell("bill_dimension_allocation", Cell::Json(Arc::new(draft)));
        clear_replaced_allocation(&mut vals);
        assert!(matches!(vals.get("analytic_account_id"), Some(Cell::Null)));
        assert!(matches!(
            vals.get("analytic_distribution"),
            Some(Cell::Null)
        ));
        assert!(refuse_line_inputs(&vals).is_ok());
    }

    #[test]
    fn draft_entry_sides_preserve_currency_and_normalize_balance() {
        for (field, expected) in [("entry_debit", 125), ("entry_credit", -125)] {
            let mut row = RawVals::new()
                .set_cell("currency_id", Cell::Int(10))
                .set_cell(field, Cell::Decimal(d(125)));
            entry_input(&mut row, None).unwrap();
            assert!(!row.contains(field));
            assert!(matches!(row.get("currency_id"), Some(Cell::Int(10))));
            assert_eq!(
                amount_of(row.get("balance"), "balance").unwrap(),
                Some(d(expected))
            );
        }
        let mut both = RawVals::new()
            .set_cell("entry_debit", Cell::Decimal(d(1)))
            .set_cell("entry_credit", Cell::Decimal(d(1)));
        assert!(entry_input(&mut both, None).is_err());
    }

    #[test]
    fn partial_entry_preview_matches_saved_balance() {
        for (side, before, typed, expected) in [
            ("entry_debit", -125, 0, -125),
            ("entry_credit", 125, 0, 125),
            ("entry_debit", 125, 0, 0),
            ("entry_credit", -125, 0, 0),
            ("entry_debit", -125, 40, 40),
            ("entry_credit", 125, 40, -40),
        ] {
            for storno in [false, true] {
                let before = if storno { -before } else { before };
                let typed = if storno { -typed } else { typed };
                let expected = if storno { -expected } else { expected };
                let stored = Some(entry_sides(d(before), storno));
                let mut input = erp_sdk::ValueMap::from_iter([
                    (side.to_owned(), Value::Int(typed)),
                    ("currency_id".to_owned(), Value::Int(10)),
                ]);
                let mut saved = RawVals::new().set_cell(side, Cell::Decimal(d(typed)));
                entry_input(&mut saved, stored).unwrap();
                let preview = seed_draft_balance(&mut input, stored).unwrap();
                assert_eq!(preview, d(expected));
                assert_eq!(input["balance"], Value::Decimal(preview));
                assert_eq!(input["currency_id"], Value::Int(10));
                assert_eq!(saved.get("balance"), Some(&Cell::Decimal(preview)));
            }
        }
    }

    #[test]
    fn one_side_written_keeps_or_clears_the_other() {
        assert_eq!(balance_of(Some(d(150)), None, None).unwrap(), d(150));
        assert_eq!(balance_of(None, Some(d(150)), None).unwrap(), d(-150));
        assert_eq!(
            balance_of(Some(d(10)), None, Some((d(0), d(20)))).unwrap(),
            d(10)
        );
        assert_eq!(
            balance_of(Some(d(0)), None, Some((d(0), d(20)))).unwrap(),
            d(-20)
        );
        assert_eq!(
            balance_of(None, Some(d(0)), Some((d(7), d(0)))).unwrap(),
            d(7)
        );
        assert_eq!(balance_of(Some(d(0)), Some(d(30)), None).unwrap(), d(-30));
        assert!(balance_of(Some(d(1)), Some(d(1)), None).is_err());
    }
}
