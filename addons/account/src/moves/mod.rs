// SPDX-License-Identifier: MIT OR Apache-2.0
//! An entry ([`AccountMove`]) is the header: journal, company, currency, date and state. Its items
//! ([`AccountMoveLine`]) carry one stored amount, `balance` in the company currency; `debit` and
//! `credit` are virtual generated columns derived from it, and a written debit or
//! credit is turned into a balance by the line's generated-input adapter before the
//! ordinary write runs. On a line in another currency than the company's, the amount that is not
//! given is converted through the rate at the entry date (see the guide's
//! "Lines in another currency").
//!
//! An entry is created and edited as a draft, checked for balance and deleted while it is one.
//! Its state changes only through the posting service in [`post`]: `action_post`, `button_draft`
//! and `button_cancel`; a caller-written state is refused. A posted or cancelled entry
//! and its items keep their accounting fields. Rules the database will enforce with the posted-row
//! guards (company of accounts and journals, the line's entry never changing, amount in currency
//! equal to the balance in the company currency) are checked by the ORM for now.

pub(crate) mod bill_ledger;
pub(crate) mod credit;
pub use credit::DiscountBase;
mod display;
pub(crate) use display::draft_label;
mod line;
mod payment_block;
pub(crate) mod post;
mod reversal;

pub use line::AccountMoveLine;
pub(crate) use line::{Conversion, convert_amounts};
use post::db;
pub(crate) use post::refuse_locked_items;
pub use post::{POSTED_LINE_WRITABLE, POSTED_MOVE_WRITABLE};
pub use post::{POSTER_GROUP, cancel_document_drafts, cancel_moves, post_moves, reset_moves};
pub(crate) use reversal::take_back;

use erp_sdk::Operation;
use erp_sdk::ValueMap;
use erp_sdk::prelude::*;

/// The context key that skips the balance check of drafts (`check_move_validity`).
pub const CHECK_KEY: &str = "check_move_validity";

/// Sales and Purchase supply an `items` CTE scoped to the requested order lines and
/// active product items. Reserve draft refunds against their precise invoice item,
/// after posted credits. Preserve signed posted history and independent refunds.
/// The first item identifies the same immutable commercial allocation as its credits.
pub const INVOICED_UNITS_SQL: &str = "
    SELECT line_id, item_id, linked,
           CASE WHEN sign(booked) = sign(requested)
                THEN sign(booked) * greatest(abs(booked) - abs(requested), 0)
                ELSE booked END AS quantity
    FROM (
        SELECT line_id, min(id) AS item_id, count(*) AS linked,
               sum(CASE WHEN NOT refund THEN quantity
                        WHEN state='posted' OR analytic_reversal_line_id IS NULL THEN -quantity
                        ELSE 0 END) AS booked,
               sum(CASE WHEN refund AND state='draft' AND analytic_reversal_line_id IS NOT NULL
                        THEN quantity ELSE 0 END) AS requested
        FROM items
        GROUP BY line_id, CASE WHEN refund THEN coalesce(analytic_reversal_line_id,id) ELSE id END
    ) by_source";

/// The selection keys of a line's `display_type` that carry no amount and no account.
pub(crate) const TEXT_LINE_TYPES: [&str; 3] = ["line_section", "line_subsection", "line_note"];

/// `account.move`: a journal entry, draft, posted or cancelled.
#[model(
    name = "account.move",
    description = "Journal Entry",
    order = "date desc, name desc, id desc",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    owner_only_stored_fields = [],
    indexes = [(
        "_vendor_number",
        "(company_id, lower(regexp_replace(ref, '\\s', '', 'g'))) WHERE ref IS NOT NULL AND move_type IN ('in_invoice', 'in_receipt')"
    )],
    unique_indexes = [(
        "_full_reversal",
        "(full_reversal_of_id) WHERE full_reversal_of_id IS NOT NULL AND state <> 'cancel'",
        "A full reversal already exists for this entry."
    )],
)]
pub struct AccountMove {
    /// Number of the entry; empty on a draft that was never numbered, given at posting.
    #[field(char, copy = false, string = "Number")]
    pub name: Option<Arc<str>>,
    /// The kind of a draft, then its number, with the reference in brackets (`display.rs`).
    #[field(char, compute = "_compute_display_name")]
    pub display_name: Option<Arc<str>>,
    /// Reference of the entry.
    #[field(char, copy = false, string = "Reference")]
    pub r#ref: Option<Arc<str>>,
    /// Receivable/payable taken from the posted original when creating a credit note.
    #[field(
        many2one,
        comodel = "account.account",
        readonly = true,
        copy = false,
        check_company = true,
        string = "Original Settlement Account"
    )]
    pub reversal_control_account_id: Option<RecId>,
    /// The original to reconcile on posting, including after a full refund waits for review.
    #[field(
        many2one,
        comodel = "account.move",
        readonly = true,
        copy = false,
        check_company = true,
        ondelete = "restrict",
        string = "Full reversal of"
    )]
    pub full_reversal_of_id: Option<RecId>,
    /// The asset retains both sides of an undo after its schedule or disposal is cleared.
    #[field(
        many2one,
        comodel = "account.asset",
        readonly = true,
        copy = false,
        check_company = true,
        ondelete = "restrict",
        string = "Undone Asset Operation"
    )]
    pub undone_asset_id: Option<RecId>,
    /// The draft or posted entry that reverses this journal entry.
    #[field(
        many2one,
        comodel = "account.move",
        compute = "_compute_reversal_id",
        string = "Reversed By"
    )]
    pub reversal_id: Option<RecId>,
    /// A correction to the line amount that leaves the billed units unchanged.
    #[field(
        boolean,
        required,
        default = false,
        db_default,
        readonly = true,
        copy = false,
        string = "Price-only credit",
        help = "Enter the total correction for each line in Unit Price. Keep Quantity and Discount at zero."
    )]
    pub price_only_credit: bool,
    /// Accounting date; today when none is given.
    #[field(date, required = true, string = "Date")]
    pub date: Option<Date>,
    /// Draft, posted or cancelled; only the posting service changes it (`action_post`,
    /// `button_draft`, `button_cancel`).
    #[field(
        selection,
        selection = [("draft", "Draft"), ("posted", "Posted"), ("cancel", "Cancelled")],
        required = true,
        readonly = true,
        copy = false,
        default = "draft",
        string = "Status"
    )]
    pub state: Option<Arc<str>>,
    /// Plain journal entry or a sales or purchase invoice, credit note or receipt.
    #[field(
        selection,
        selection = [
            ("entry", "Journal Entry"),
            ("out_invoice", "Customer Invoice"),
            ("out_refund", "Customer Credit Note"),
            ("in_invoice", "Vendor Bill"),
            ("in_refund", "Vendor Credit Note"),
            ("out_receipt", "Sales Receipt"),
            ("in_receipt", "Purchase Receipt"),
        ],
        required = true,
        default = "entry",
        string = "Type"
    )]
    pub move_type: Option<Arc<str>>,
    /// A fiscal-year transfer to equity. Posting verifies the balances before reports exclude it.
    #[field(
        boolean,
        required,
        default = false,
        db_default,
        copy = false,
        string = "Closing Entry",
        help = "Transfer year-end income and expense balances to equity without reducing profit in the closed year."
    )]
    pub is_closing_entry: bool,
    /// The journal; the first miscellaneous journal of the company when none is given.
    #[field(
        many2one,
        comodel = "account.journal",
        required = true,
        check_company = true,
        ondelete = "restrict",
        string = "Journal"
    )]
    pub journal_id: Option<RecId>,
    /// The company; follows the journal when none is given.
    #[field(many2one, comodel = "res.company", required = true, string = "Company")]
    pub company_id: Option<RecId>,
    /// Currency of the entry: the journal's, else the company's.
    #[field(
        many2one,
        comodel = "res.currency",
        required = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// The company currency, read through the company.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        string = "Company Currency"
    )]
    pub company_currency_id: Option<RecId>,
    /// Partner of the entry.
    #[field(
        many2one,
        comodel = "res.partner",
        check_company = true,
        ondelete = "restrict",
        index = "btree_not_null",
        string = "Partner"
    )]
    pub partner_id: Option<RecId>,
    /// The bank account the amount is paid to: one of the company's own accounts on a customer
    /// invoice or vendor credit note, one of the partner's on a vendor bill or customer credit
    /// note (`crate::invoice::bank`).
    #[field(
        many2one,
        comodel = "res.partner.bank",
        check_company = true,
        copy = false,
        ondelete = "restrict",
        index = "btree_not_null",
        string = "Recipient Bank"
    )]
    pub partner_bank_id: Option<RecId>,
    /// The live account for a draft document preview. Issued reports never prefetch its live bank.
    #[field(
        many2one,
        comodel = "res.partner.bank",
        compute = "_compute_draft_recipient_bank",
        string = "Draft Receiving Bank"
    )]
    pub draft_recipient_bank_id: Option<RecId>,
    /// Payment instructions fixed when the customer invoice was issued.
    #[field(
        text,
        readonly = true,
        copy = false,
        string = "Issued Bank Instructions"
    )]
    pub issued_bank_instructions: Option<Arc<str>>,
    /// Whose bank accounts `partner_bank_id` may hold: the company's partner on a customer
    /// invoice or vendor credit note, the commercial partner otherwise.
    #[field(
        many2one,
        comodel = "res.partner",
        compute = "_compute_bank_partner_id",
        check_company = false,
        string = "Bank Account Holder"
    )]
    pub bank_partner_id: Option<RecId>,
    /// The payment whose entry this is; written by the payment service only.
    #[field(
        many2one,
        comodel = "account.payment",
        readonly = true,
        copy = false,
        ondelete = "set null",
        index = "btree_not_null",
        string = "Payment"
    )]
    pub origin_payment_id: Option<RecId>,
    /// The journal items; deleted with the entry.
    #[field(
        one2many,
        comodel = "account.move.line",
        inverse_name = "move_id",
        copy = true,
        string = "Journal Items"
    )]
    pub line_ids: Vec<RecId>,
    /// Whether the bill's company has opted into posting native ledger dimensions.
    #[field(
        boolean,
        related = "company_id.native_bill_dimensions",
        readonly = true
    )]
    pub native_bill_dimensions: bool,
    /// Only financial journal items, including historical entries created before this feature.
    #[field(one2many, comodel = "account.move.line", inverse_name = "move_id",
        domain = [("bill_commercial_only", "!=", true)], readonly = true, copy = false, string="Journal Items")]
    pub posting_line_ids: Vec<RecId>,
    /// Invoice or bill date; a customer document confirmed without one takes today.
    #[field(date, copy = false, string = "Invoice/Bill Date")]
    pub invoice_date: Option<Date>,
    /// The day that chooses the rate of the taxes with a rate of their own, and nothing else; empty
    /// means the invoice date. Posting stores it.
    #[field(
        date,
        copy = false,
        string = "Tax Date",
        help = "The day the tax becomes due. It chooses the tax rate. Leave it empty to use the invoice date."
    )]
    pub tax_date: Option<Date>,
    /// Whether the document is in another currency and has a tax with a rate of its own.
    #[field(
        boolean,
        default = false,
        readonly = true,
        copy = false,
        string = "Own Tax Rate"
    )]
    pub own_tax_rate: bool,
    /// What such a tax still needs. The document cannot be posted with it.
    #[field(text, readonly = true, copy = false, string = "Missing for the Tax")]
    pub tax_rate_note: Option<Arc<str>>,
    /// The tax items with a rate of their own.
    #[field(
        one2many,
        comodel = "account.move.line",
        inverse_name = "move_id",
        domain = [("tax_rate", ">", 0)],
        readonly = true,
        copy = false,
        string = "Taxes at the Tax Rate"
    )]
    pub tax_rate_line_ids: Vec<RecId>,
    /// Due date: the last instalment of the payment terms; without terms the one set by hand,
    /// else the invoice date.
    #[field(
        date,
        string = "Due Date",
        help = "With payment terms, the date of the last instalment. Without terms, the date set by hand, else the invoice date."
    )]
    pub invoice_date_due: Option<Date>,
    /// Issued dates and original control-item identities of an imported posted document.
    #[field(json, readonly = true, copy = false, string = "Original Installments")]
    pub issued_installments: Option<erp_sdk::serde_json::Value>,
    /// Verified original tax items and their issued posting accounts.
    #[field(json, readonly = true, copy = false, string = "Original Tax Items")]
    pub issued_tax_items: Option<erp_sdk::serde_json::Value>,
    /// Terms that split the amount due into instalments; a new invoice takes the partner's.
    #[field(
        many2one,
        comodel = "account.payment.term",
        copy = true,
        ondelete = "restrict",
        index = "btree_not_null",
        check_company = true,
        string = "Payment Terms"
    )]
    pub invoice_payment_term_id: Option<RecId>,
    /// The lines a user edits on an invoice: products, sections and notes (the tax and
    /// receivable/payable lines of `line_ids` are kept in step by the invoice line sync).
    #[field(
        one2many,
        comodel = "account.move.line",
        inverse_name = "move_id",
        domain = [("display_type", "in", ["product", "line_section", "line_subsection", "line_note"])],
        copy = false,
        string = "Invoice Lines"
    )]
    pub invoice_line_ids: Vec<RecId>,
    /// Total without taxes, in the document currency, signed so an invoice reads positive.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        string = "Untaxed Amount"
    )]
    pub amount_untaxed: Decimal,
    /// Total of the taxes, in the document currency.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        string = "Tax"
    )]
    pub amount_tax: Decimal,
    /// Untaxed amount plus taxes, in the document currency.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        string = "Total"
    )]
    pub amount_total: Decimal,
    /// Amount still due: what remains on the receivable or payable items once matched with
    /// payments, written by the reconciliation service (`crate::reconcile`).
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        string = "Amount Due"
    )]
    pub amount_residual: Decimal,
    /// Payment status, written with the amount due by the reconciliation service.
    #[field(
        selection,
        selection = [
            ("not_paid", "Not Paid"),
            ("in_payment", "In Payment"),
            ("paid", "Paid"),
            ("partial", "Partially Paid"),
            ("reversed", "Reversed"),
            ("blocked", "Blocked"),
        ],
        readonly = true,
        copy = false,
        default = "not_paid",
        string = "Payment Status"
    )]
    pub payment_state: Option<Arc<str>>,
    /// True while Reset to Draft would be refused: the entry is not cancelled (a posted entry is
    /// corrected by a reversal under the posting policy, a draft already is one), an item of it is
    /// matched, or it is a payment's entry. A form hides the button with it.
    #[field(
        boolean,
        compute = "_compute_reset_blocked",
        string = "Reset to Draft Blocked"
    )]
    pub reset_blocked: bool,
    /// Readable payments linked to or reconciled with this move.
    #[field(integer, compute = "_compute_payment_count", string = "Payment Count")]
    pub payment_count: i32,
    /// Readable deferral schedules made from this document's lines.
    #[field(
        integer,
        compute = "_compute_deferral_count",
        string = "Deferral Count"
    )]
    pub deferral_count: i32,
    /// Salesperson of a customer invoice or credit note: the partner's, else its commercial
    /// partner's, else the internal user who creates it (`invoice::header`). Empty elsewhere.
    #[field(
        many2one,
        comodel = "res.users",
        copy = false,
        check_company = false,
        ondelete = "set null",
        index = "btree_not_null",
        string = "Salesperson"
    )]
    pub invoice_user_id: Option<RecId>,
    /// The order or receipt the invoice or bill was made from, written by the flow that made it.
    #[field(
        char,
        copy = false,
        readonly = true,
        string = "Source Document",
        help = "The document(s) the invoice or bill was made from."
    )]
    pub invoice_origin: Option<Arc<str>>,
}

#[methods(AccountMove, addon = "account")]
impl AccountMove {
    /// A new entry shows its company, journal, date and currency before it is saved, in the same
    /// order `create` derives them.
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let mut values: ValueMap = sup.call(tx, this.as_records(), (names.clone(),)).await?;
        let env = this.env();
        let company = match values
            .get("company_id")
            .cloned()
            .or_else(|| env.context().get("default_company_id"))
        {
            Some(Value::Int(company)) => Some(company),
            _ => env.company_id()?,
        };
        if names.iter().any(|n| n == "company_id")
            && !values.contains_key("company_id")
            && let Some(company) = company
        {
            values.insert("company_id".to_owned(), Value::Int(company));
        }
        let move_type_val = values
            .get("move_type")
            .cloned()
            .or_else(|| env.context().get("default_move_type"));
        let move_type = match move_type_val.as_ref() {
            Some(Value::Str(s)) => s.as_ref(),
            _ => "entry",
        };
        let mut journal = match values
            .get("journal_id")
            .cloned()
            .or_else(|| env.context().get("default_journal_id"))
        {
            Some(Value::Int(j)) => Some(j),
            _ => None,
        };
        if journal.is_none()
            && names.iter().any(|n| n == "journal_id")
            && let Some(company) = company
        {
            let jtype = match move_type {
                "out_invoice" | "out_refund" | "out_receipt" => "sale",
                "in_invoice" | "in_refund" | "in_receipt" => "purchase",
                _ => "general",
            };
            let found = env
                .records("account.journal")?
                .search_with(
                    tx,
                    &Domain::and([
                        Domain::condition("type", Operator::Eq, jtype)?,
                        Domain::condition("company_id", Operator::ParentOf, company)?,
                    ]),
                    &SearchOptions::new().limit(1),
                )
                .await?;
            if let Some(jid) = found.ids().first().copied() {
                journal = Some(jid);
                values.insert("journal_id".to_owned(), Value::Int(jid));
            }
        }
        if names.iter().any(|n| n == "date")
            && !values.contains_key("date")
            && let Some(company) = company
        {
            let days = erp_addon_base::company_calendar::business_days(tx, env, &[company]).await?;
            let day = days
                .get(&company)
                .ok_or_else(|| Error::missing(format!("Company {company} is unavailable.")))?;
            values.insert("date".to_owned(), Value::Date(day.date));
        }
        if names.iter().any(|n| n == "currency_id") && !values.contains_key("currency_id") {
            let mut currency = None;
            if let Some(jid) = journal {
                let jrec = env.records("account.journal")?.browse([jid])?;
                currency = id_cell(Some(&jrec.cell(tx, "currency_id").await?), "currency_id")?;
            }
            if currency.is_none()
                && let Some(company) = company
            {
                let crec = env.records("res.company")?.browse([company])?;
                currency = id_cell(Some(&crec.cell(tx, "currency_id").await?), "currency_id")?;
            }
            if let Some(currency) = currency {
                values.insert("currency_id".to_owned(), Value::Int(currency));
            }
        }
        // a new customer invoice or vendor credit note proposes the company's bank account; only
        // for the move type defaulted here, never for a type the caller gives with the record
        let defaulted_type = match values.get("move_type") {
            Some(Value::Str(kind)) if names.iter().any(|n| n == "move_type") => Some(kind.clone()),
            _ => None,
        };
        if names.iter().any(|n| n == "partner_bank_id")
            && !values.contains_key("partner_bank_id")
            && let Some(company) = company
            && let Some(kind) = defaulted_type
            && let Some(bank) =
                crate::invoice::bank::company_default_bank(tx, env, company, &kind).await?
        {
            values.insert("partner_bank_id".to_owned(), Value::Int(bank));
        }
        Ok(values)
    }
    /// Fills the defaults of a draft (a customer document without a given salesperson takes one,
    /// `invoice::header`) and checks the balance of the new entries once, after their lines.
    #[method(override)]
    async fn create(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let env = this.env().clone();
        let skip = skip_balance_check(&env)?;
        refuse_context_defaults(
            &env,
            &[
                "state",
                "name",
                PAYMENT_LINK,
                "issued_bank_instructions",
                "issued_installments",
                "issued_tax_items",
                "reversal_control_account_id",
                "full_reversal_of_id",
                "undone_asset_id",
                "price_only_credit",
            ],
        )?;
        refuse_sync_owned_defaults(&env)?;
        let mut bank_defaults = crate::invoice::bank::DefaultBanks::new();
        for vals in &mut vals_list {
            refuse_state(vals, "state")?;
            refuse_number(vals)?;
            refuse_sync_owned(vals)?;
            refuse_payment_link(vals)?;
            refuse_service_owned_links(vals)?;
            vals.insert("name".into(), Cell::Null);
            vals.insert("issued_bank_instructions".into(), Cell::Null);
            vals.insert("full_reversal_of_id".into(), Cell::Null);
            vals.insert("undone_asset_id".into(), Cell::Null);
            vals.insert("price_only_credit".into(), Cell::Bool(false));
            if !vals.contains("is_closing_entry") {
                vals.insert("is_closing_entry".into(), Cell::Bool(false));
            }
            vals.insert("issued_installments".into(), Cell::Null);
            vals.insert("issued_tax_items".into(), Cell::Null);
            // given with the record, so no default (context or stored) can stand in for Post
            if !vals.contains("state") {
                vals.insert("state".into(), Cell::Str("draft".into()));
            }
            crate::invoice::prepare_create(tx, &env, vals).await?;
            fill_defaults(tx, &env, vals).await?;
            crate::invoice::fill_create_taxes(tx, &env, vals).await?;
            crate::invoice::bank::fill_create_bank(tx, &env, vals, &mut bank_defaults).await?;
            crate::invoice::fill_create_salesperson(tx, &env, vals).await?;
        }
        let records = unchecked(this.as_records());
        tx.with_monthly_point_plans(
            &["account.move", "account.move.line"],
            vals_list.len(),
            async |tx| {
                let created = sup.call(tx, &records, (vals_list,)).await?;
                crate::invoice::sync_lines(tx, &env, &created.ids()).await?;
                refresh_entry_totals(tx, &created.ids()).await?;
                if !skip {
                    check_balanced(tx, &created.ids()).await?;
                }
                Ok(created.with_env(env))
            },
        )
        .await
    }

    /// A number is never written: posting gives it. A draft that was posted before keeps its number,
    /// so it also keeps its journal, type and numbering period ([`post::keep_issued_numbers`]). A
    /// journal change of another draft clears a number that an earlier version let a caller write.
    /// Line commands
    /// (`line_ids` and `invoice_line_ids`) are checked for balance once, after all of them ran. A
    /// draft invoice whose accounting date changes has its foreign-currency balances converted
    /// again at the new date. On a posted or cancelled entry only
    /// [`post::POSTED_MOVE_WRITABLE`] may be written; a written state is refused there too, since
    /// the state changes only through Post, Reset to Draft and Cancel. The totals and the payment
    /// status ([`SYNC_OWNED_FIELDS`]) are refused on a draft as well. A draft retyped to a vendor
    /// document or a journal entry loses its salesperson.
    #[method(override)]
    async fn write(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        mut vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        refuse_state(&vals, "state")?;
        refuse_payment_link(&vals)?;
        refuse_service_owned_links(&vals)?;
        if matches!(
            vals.get("is_closing_entry"),
            Some(Cell::Bool(false) | Cell::Null)
        ) {
            this.as_records()
                .check_access(tx, erp_sdk::Operation::Write)
                .await?;
            tx.flush().await?;
            if !tx.query(
                "SELECT FROM account_move_line l JOIN account_move_line o ON o.id=l.analytic_reversal_line_id
                 JOIN account_move m ON m.id=o.move_id WHERE l.move_id=ANY($1::bigint[]) AND m.is_closing_entry LIMIT 1",
                &[&this.ids()],
            ).await?.is_empty() {
                return Err(Error::validation("A reversal must keep the closing entry classification."));
            }
        }
        if let Some(kind) = vals.get("move_type") {
            let moves = this.as_records();
            let types = moves.cells(tx, "move_type").await?;
            let controls = moves.cells(tx, "reversal_control_account_id").await?;
            let corrections = this.mapped(tx, AccountMove::PRICE_ONLY_CREDIT).await?;
            if types
                .iter()
                .zip(controls)
                .zip(corrections)
                .any(|((old, control), price)| {
                    old != kind && (price || !matches!(control, Cell::Null))
                })
            {
                return Err(Error::user(
                    "A linked credit or reversal must keep its document type.",
                ));
            }
            // no sync would look after the exchange item of a journal entry
            if !matches!(kind, Cell::Str(kind) if crate::invoice::is_invoice(kind))
                && this
                    .mapped(tx, AccountMove::OWN_TAX_RATE)
                    .await?
                    .contains(&true)
            {
                return Err(Error::user(
                    "A tax of this document has its own exchange rate. Remove that tax from the lines before you change the document to a journal entry.",
                ));
            }
        }
        let skip = skip_balance_check(this.env())?;
        let renumbered = vals.contains("journal_id") && !vals.contains("name");
        if renumbered {
            vals.insert("name".into(), Cell::Null);
        }
        // invoice lines are journal items too: on a plain entry no sync balances them
        let lines_changed =
            vals.commands("line_ids").is_some() || vals.commands("invoice_line_ids").is_some();
        let retotal = lines_changed || vals.contains("currency_id") || vals.contains("date");
        let sync = crate::invoice::prepare_write(tx, this.as_records(), &mut vals).await?;
        let undue = if sync {
            crate::invoice::outdated_due_dates(tx, this.as_records(), &vals).await?
        } else {
            Vec::new()
        };
        // a new accounting date (given, or carried by the invoice date above) is a new rate date
        let redated = vals.contains("date");
        // on the final values: the invoice date above may have added the accounting date
        let closed = post::closed_fields(&vals, &post::POSTED_MOVE_WRITABLE);
        if closed.is_empty() && vals.contains("ref") {
            crate::asset::history::protect_original_moves(tx, &this.ids()).await?;
        }
        if !closed.is_empty() {
            let what = format!("change {} of", closed.join(", "));
            // the date, the number and the items are what a lock date protects on an entry
            let scope = if closed
                .iter()
                .any(|f| ["date", "name", "line_ids", "invoice_line_ids"].contains(f))
            {
                post::LockScope::Tax
            } else {
                post::LockScope::Unprotected
            };
            let new_date = match vals.get("date") {
                Some(Cell::Date(date)) => Some(*date),
                _ => None,
            };
            post::refuse_closed_entries(
                tx,
                this.env(),
                &this.ids(),
                Operation::Write,
                &what,
                scope,
                new_date,
            )
            .await?;
        }
        // after the posted-entry guard, so a refused retype names only the fields the caller wrote
        crate::invoice::clear_salesperson_on_type_change(&mut vals);
        refuse_sync_owned(&vals)?;
        refuse_number(&vals)?;
        let kept = post::keep_issued_numbers(tx, &this.ids(), &vals, renumbered).await?;
        if kept && renumbered {
            vals.remove("name");
        }
        let records = this.as_records();
        let renumbered = vals.contains("ref");
        let changes = crate::invoice::bank::write_bank_changes(tx, records, &vals).await?;
        if records.len() == 1 {
            if let Some(bank) = changes.assign.keys().next() {
                vals.insert("partner_bank_id".into(), Cell::Id(*bank));
            } else if !changes.clear.is_empty() {
                vals.insert("partner_bank_id".into(), Cell::Null);
            }
            sup.call(tx, &unchecked(records), (vals,)).await?;
        } else if changes.clear.is_empty() && changes.assign.is_empty() {
            sup.call(tx, &unchecked(records), (vals,)).await?;
        } else {
            // Keep shared relation commands on the original batch. Clear obsolete choices before
            // changing the holder, then apply each replacement against its final holder.
            tx.savepoint(async move |tx| {
                if !changes.clear.is_empty() {
                    records
                        .browse(changes.clear)?
                        .write(tx, RawVals::new().set_cell("partner_bank_id", Cell::Null))
                        .await?;
                }
                sup.call(tx, &unchecked(records), (vals,)).await?;
                for (bank, ids) in changes.assign {
                    records
                        .browse(ids)?
                        .write(
                            tx,
                            RawVals::new().set_cell("partner_bank_id", Cell::Id(bank)),
                        )
                        .await?;
                }
                Ok(())
            })
            .await?;
        }
        if !undue.is_empty() {
            this.as_records()
                .browse(undue)?
                .write_base(tx, RawVals::new().set_cell("invoice_date_due", Cell::Null))
                .await?;
        }
        if sync && redated {
            crate::invoice::sync_lines_redated(tx, this.env(), &this.ids()).await?;
        } else if sync {
            crate::invoice::sync_lines(tx, this.env(), &this.ids()).await?;
        }
        if retotal {
            refresh_entry_totals(tx, &this.ids()).await?;
        }
        if lines_changed && !skip {
            check_balanced(tx, &this.ids()).await?;
        }
        if renumbered {
            crate::invoice::post::refuse_repeated_numbers(tx, this.as_records()).await?;
        }
        Ok(())
    }

    /// Deleting a draft deletes its lines; no balance check runs on the way.
    /// A posted or cancelled entry is refused, and a draft that was posted before.
    #[method(override)]
    async fn unlink(this: &RecordSet<AccountMove>, tx: &mut Transaction, sup: Super) -> Result<()> {
        tx.flush().await?;
        post::refuse_closed_entries(
            tx,
            this.env(),
            &this.ids(),
            Operation::Unlink,
            "delete",
            post::LockScope::Tax,
            None,
        )
        .await?;
        post::refuse_consequences(tx, &this.ids(), "delete").await?;
        post::refuse_issued_numbers(tx, &this.ids()).await?;
        if this
            .as_records()
            .cells(tx, "issued_tax_items")
            .await?
            .iter()
            .any(|v| matches!(v, Cell::Json(_)))
        {
            return Err(Error::user(
                "An issued document with verified original tax items cannot be deleted.",
            ));
        }
        sup.call(tx, &unchecked(this.as_records()), ()).await?;
        tx.invalidate_model("account.move", Some(&["reset_blocked", "reversal_id"]))
            .await
    }
}

/// The figures of an entry that only the invoice line sync writes (past this override, with the
/// base write): the totals, the amount due, the payment status and whether a tax has a rate of its
/// own and lacks something for it. A caller value for one of them
/// is refused on create and on write, drafts included: posting does not recompute them, so a
/// draft written with a paid status or another total would keep it once posted.
pub(crate) const SYNC_OWNED_FIELDS: [&str; 7] = [
    "amount_untaxed",
    "amount_tax",
    "amount_total",
    "amount_residual",
    "payment_state",
    "own_tax_rate",
    "tax_rate_note",
];

/// Refuses a caller value for one of [`SYNC_OWNED_FIELDS`], naming the field.
pub(crate) fn refuse_sync_owned(vals: &RawVals) -> Result<()> {
    match SYNC_OWNED_FIELDS.iter().find(|field| vals.contains(field)) {
        None => Ok(()),
        Some(field) => Err(Error::user(format!(
            "The field {field} of a journal entry is computed from its lines and cannot be set; \
             change the lines instead."
        ))),
    }
}

/// Refuses a context default for one of [`SYNC_OWNED_FIELDS`]: the base create would apply it
/// after [`refuse_sync_owned`] has read the values.
fn refuse_sync_owned_defaults(env: &Env) -> Result<()> {
    let named = SYNC_OWNED_FIELDS
        .iter()
        .find(|field| env.context().contains(&format!("default_{field}")));
    match named {
        None => Ok(()),
        Some(field) => Err(Error::user(format!(
            "The context key default_{field} is not accepted: the field {field} of a journal \
             entry is computed from its lines."
        ))),
    }
}

fn refuse_service_owned_links(vals: &RawVals) -> Result<()> {
    if vals.contains("undone_asset_id") {
        return Err(Error::user(
            "Only the asset can record an undone asset operation.",
        ));
    }
    if vals.contains("price_only_credit") {
        return Err(Error::user(
            "Only the credit note wizard can choose a price-only credit.",
        ));
    }
    if vals.contains("full_reversal_of_id") {
        return Err(Error::user(
            "Only the full reversal action can set the entry to reconcile.",
        ));
    }
    if vals.contains("reversal_control_account_id") {
        return Err(Error::user(
            "Only the reversal action can set the original settlement account.",
        ));
    }
    if vals.contains("issued_tax_items") {
        return Err(Error::user(
            "Only adoption of verified original tax items can set their accounts.",
        ));
    }
    if vals.contains("issued_installments") {
        return Err(Error::user(
            "Only posting with verified original installments can set the issued schedule.",
        ));
    }
    if vals.contains("issued_bank_instructions") {
        return Err(Error::user(
            "The bank instructions of an issued invoice are set only when it is posted.",
        ));
    }
    Ok(())
}

/// Refuses a number given by the caller: it could repeat a posted number or take one the journal
/// gives out later.
fn refuse_number(vals: &RawVals) -> Result<()> {
    match vals.get("name") {
        None | Some(Cell::Null | Cell::Bool(false)) => Ok(()),
        Some(_) => Err(Error::user(
            "The number (name) of a journal entry comes from its journal when the entry is posted; \
             it cannot be entered. Keep a number of your own in the reference (ref).",
        )),
    }
}

/// The entry's link to its payment, set by the payment service only.
const PAYMENT_LINK: &str = "origin_payment_id";

fn refuse_payment_link(vals: &RawVals) -> Result<()> {
    if vals.contains(PAYMENT_LINK) {
        return Err(Error::user(
            "The payment of a journal entry is set when the payment is confirmed; it cannot be \
             written.",
        ));
    }
    Ok(())
}

/// The refusal of a caller-written state.
pub(crate) fn state_refusal() -> Error {
    Error::user(
        "The status of a journal entry changes only through Post, Reset to Draft and Cancel.",
    )
}

/// Refuses a caller-supplied state other than draft (`field` is `state` on entries,
/// `parent_state` on lines).
pub(crate) fn refuse_state(vals: &RawVals, field: &str) -> Result<()> {
    match vals.get(field) {
        None => Ok(()),
        Some(Cell::Str(state)) if field == "state" && state.as_ref() == "draft" => Ok(()),
        Some(_) => Err(state_refusal()),
    }
}

/// Refuses a context default for a field this addon guards on create. The base create applies
/// `default_<field>` after the checks here have read the values, so such a key would go around them:
/// an entry born posted, an item attached to a posted entry.
pub(crate) fn refuse_context_defaults(env: &Env, fields: &[&str]) -> Result<()> {
    for field in fields {
        if env.context().contains(&format!("default_{field}")) {
            return Err(Error::user(format!(
                "The context key default_{field} is not accepted when a journal entry or a journal \
                 item is created; give the value with the record."
            )));
        }
    }
    Ok(())
}

/// True when the caller's context skips the balance check; any value but a boolean is refused.
pub(crate) fn skip_balance_check(env: &Env) -> Result<bool> {
    match env.context().get(CHECK_KEY) {
        None | Some(Value::Bool(true)) => Ok(false),
        Some(Value::Bool(false)) => Ok(true),
        Some(other) => Err(Error::programming(format!(
            "The context key {CHECK_KEY} takes true or false, not {other:?}."
        ))),
    }
}

/// The same records with the balance check skipped, so nested line commands do not check an entry
/// that is only half written; the caller checks once at the end.
pub(crate) fn unchecked(records: &Records) -> Records {
    records.with_context([(CHECK_KEY, Value::Bool(false))])
}

/// The sides of an entry's items `l`: the debit in company currency, and per side the first and
/// last currency with the sum of the amounts in currency.
const ENTRY_SIDES: &str = "COALESCE(SUM(l.balance) FILTER (WHERE l.balance > 0), 0) AS debit, \
    MIN(l.currency_id) FILTER (WHERE l.balance > 0) AS debit_first, \
    MAX(l.currency_id) FILTER (WHERE l.balance > 0) AS debit_last, \
    SUM(l.amount_currency) FILTER (WHERE l.balance > 0) AS debit_currency, \
    MIN(l.currency_id) FILTER (WHERE l.balance < 0) AS credit_first, \
    MAX(l.currency_id) FILTER (WHERE l.balance < 0) AS credit_last, \
    -SUM(l.amount_currency) FILTER (WHERE l.balance < 0) AS credit_currency";

/// The total of entry `m` of company `c` in its currency, from its [`ENTRY_SIDES`] `t`. An item may
/// have another currency than its entry, so amounts in currency count only from a side that is
/// all in the entry's currency. Null when neither side is: the debit must be converted.
const ENTRY_TOTAL: &str = "CASE WHEN m.currency_id = c.currency_id OR t.debit = 0 THEN t.debit \
    WHEN m.currency_id = t.debit_first AND m.currency_id = t.debit_last THEN t.debit_currency \
    WHEN m.currency_id = t.credit_first AND m.currency_id = t.credit_last THEN t.credit_currency \
    END";

/// The statement setting the total of plain entries (`move_type = entry`) from their sides `items`
/// (invoice totals come from the invoice line sync). Bound the UPDATE target with `target` as well
/// as the aggregate: a generic plan cannot infer the small ID list through GROUP BY and otherwise
/// hashes or scans the whole partitioned ledger.
fn entry_totals_sql(items: &str, target: &str) -> String {
    format!(
        "UPDATE account_move m SET amount_total = COALESCE({ENTRY_TOTAL}, m.amount_total) \
         FROM ({items}) t, res_company c \
         WHERE m.id = t.id{target} AND m.move_type = 'entry' AND c.id = m.company_id \
           AND (({ENTRY_TOTAL}) IS NULL OR m.amount_total IS DISTINCT FROM {ENTRY_TOTAL})"
    )
}

/// Sets the total of the plain entries among `move_ids` from their items. Called where items change
/// with the balance check on, and at posting: items written directly with the check skipped give
/// their entry its total at the next entry write or at posting.
pub(crate) async fn refresh_entry_totals(tx: &mut Transaction, move_ids: &[i64]) -> Result<()> {
    if move_ids.is_empty() {
        return Ok(());
    }
    tx.flush().await?;
    let returning = format!(
        " RETURNING m.id::int8, m.company_id::int8, m.date, c.currency_id::int8, \
         m.currency_id::int8, t.debit, ({ENTRY_TOTAL}) IS NULL"
    );
    let rows = if let [id] = move_ids {
        // One scalar aggregate also covers a draft with no items. Avoid a second
        // scan of the header partitions just to group the items by this same ID.
        let items = format!(
            "SELECT $1::int8 AS id, {ENTRY_SIDES} FROM account_move_line l WHERE l.move_id = $1"
        );
        let sql = entry_totals_sql(&items, " AND m.id = $1") + &returning;
        tx.query(&sql, &[id]).await?
    } else {
        let items = format!(
            "SELECT e.id, {ENTRY_SIDES} FROM account_move e LEFT JOIN account_move_line l \
             ON l.move_id = e.id AND l.move_id = ANY($1::int8[]) \
             WHERE e.move_type = 'entry' AND e.id = ANY($1::int8[]) GROUP BY e.id"
        );
        let sql = entry_totals_sql(&items, " AND m.id = ANY($1::int8[])") + &returning;
        tx.query(&sql, &[&move_ids]).await?
    };
    let mut converted = Vec::new();
    let mut conversions = Vec::new();
    for row in &rows {
        if row.try_get(6).map_err(db)? {
            let home = row.try_get(3).map_err(db)?;
            converted.push(row.try_get::<_, i64>(0).map_err(db)?);
            conversions.push(Conversion {
                company: row.try_get(1).map_err(db)?,
                date: row.try_get(2).map_err(db)?,
                company_currency: home,
                from: home,
                to: row.try_get(4).map_err(db)?,
                amount: row.try_get(5).map_err(db)?,
            });
        }
    }
    if !converted.is_empty() {
        let env = tx.env().clone();
        let totals = convert_amounts(&env, tx, &conversions).await?;
        tx.execute(
            "UPDATE account_move m SET amount_total = t.total \
             FROM unnest($1::int8[], $2::numeric[]) t(id, total) WHERE m.id = t.id",
            &[&converted, &totals],
        )
        .await?;
    }
    let moves = tx
        .env()
        .records("account.move")?
        .browse(move_ids.iter().copied())?;
    tx.invalidate_records(&moves, Some(&["amount_total"])).await
}

/// Sets the stored totals of all plain entries. An entry in a foreign currency without a side in
/// that currency keeps the total it has: a missing rate must not stop an upgrade.
async fn refresh_all_entry_totals(tx: &mut Transaction) -> Result<()> {
    let items = format!(
        "SELECT e.id, {ENTRY_SIDES} FROM account_move e \
         LEFT JOIN account_move_line l ON l.move_id = e.id WHERE e.move_type = 'entry' GROUP BY e.id"
    );
    tx.execute(&entry_totals_sql(&items, ""), &[]).await?;
    Ok(())
}

/// Entries posted before 1.3 kept a zero total unless they were invoices: give every plain entry
/// the total of its debit items.
#[erp_sdk::migration(addon = "account", version = "1.3", stage = post)]
pub async fn fill_entry_totals(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    refresh_all_entry_totals(tx).await
}

/// The total of a plain entry added up amounts in different currencies before 1.51 when its items
/// were not all in the entry's currency.
#[erp_sdk::migration(addon = "account", version = "1.51", stage = post)]
pub async fn restate_entry_totals(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    refresh_all_entry_totals(tx).await
}

/// Before 1.51 the items of an invoice to a contact or an address were booked on that contact, and
/// the payment on its firm. This moves the items of documents, of bank transactions and of exchange
/// differences to the firm. Entries that people wrote keep their partners, and so do documents
/// whose original items are sealed.
#[erp_sdk::migration(addon = "account", version = "1.51", stage = post)]
pub async fn book_items_on_firms(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    tx.execute(
        "WITH moved AS ( \
             UPDATE account_move_line l SET partner_id = p.commercial_partner_id \
             FROM account_move m, res_partner p \
             WHERE m.id = l.move_id AND p.id = l.partner_id AND p.commercial_partner_id <> p.id \
               AND m.issued_installments IS NULL \
               AND (m.move_type <> 'entry' \
                    OR EXISTS (SELECT 1 FROM account_bank_statement_line b \
                               WHERE b.move_id = m.id AND b.history_adoption IS NULL) \
                    OR EXISTS (SELECT 1 FROM account_partial_reconcile x \
                               WHERE x.exchange_move_id = m.id)) \
             RETURNING l.id, l.partner_id) \
         UPDATE account_open_item o SET partner_id = moved.partner_id \
         FROM moved WHERE o.line_id = moved.id",
        &[],
    )
    .await?;
    Ok(())
}

/// Invoices and bills without a total stayed "Not Paid" after posting before 1.51, although
/// nothing is due and no payment can settle them.
#[erp_sdk::migration(addon = "account", version = "1.51", stage = post)]
pub async fn settle_zero_documents(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    let types: Vec<&str> = crate::invoice::INVOICE_TYPES.to_vec();
    tx.execute(
        "UPDATE account_move SET payment_state = 'paid', amount_residual = 0 \
         WHERE state = 'posted' AND move_type = ANY($1::text[]) AND amount_total = 0 \
         AND payment_state = 'not_paid'",
        &[&types],
    )
    .await?;
    Ok(())
}

/// Refuses the entries among `move_ids` whose balances do not sum to zero. Amounts are exact on
/// the company currency increment, so the sum is compared with zero without rounding.
/// One aggregate for all the entries.
pub(crate) async fn check_balanced(tx: &mut Transaction, move_ids: &[i64]) -> Result<()> {
    if move_ids.is_empty() {
        return Ok(());
    }
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT move_id, SUM(balance)::text FROM account_move_line \
             WHERE move_id = ANY($1::int8[]) GROUP BY move_id HAVING SUM(balance) <> 0 \
             ORDER BY move_id",
            &[&move_ids],
        )
        .await?;
    let mut unbalanced = Vec::with_capacity(rows.len());
    for row in &rows {
        let id: i64 = row
            .try_get(0)
            .map_err(|e| Error::db(format!("An entry id could not be read: {e}")))?;
        let difference: String = row
            .try_get(1)
            .map_err(|e| Error::db(format!("An entry balance could not be read: {e}")))?;
        unbalanced.push((id, difference));
    }
    match unbalanced.as_slice() {
        [] => Ok(()),
        [(id, difference)] => Err(Error::user(format!(
            "Debits and credits must be equal before saving; in entry {id} they differ by {difference}."
        ))),
        many => Err(Error::user(format!(
            "Debits and credits must be equal before saving; they differ in these entries:\n{}",
            many.iter()
                .map(|(id, difference)| format!("- entry {id}: off by {difference}"))
                .collect::<Vec<_>>()
                .join("\n")
        ))),
    }
}

/// The record id in a many2one cell, `None` when empty.
pub(crate) fn id_cell(cell: Option<&Cell>, field: &str) -> Result<Option<i64>> {
    match cell {
        None | Some(Cell::Null | Cell::Bool(false)) => Ok(None),
        Some(Cell::Id(id)) => Ok(Some(*id)),
        Some(Cell::Int(id)) => Ok(Some(i64::from(*id))),
        Some(other) => Err(Error::validation(format!(
            "{field} takes a record id, not {other:?}."
        ))),
    }
}

/// Journal, company, currency, date and type of a new draft, in the order the reference derives
/// them: the journal from the company (the given one, else the active one), the company from the
/// journal, the currency from the journal then the company.
async fn fill_defaults(tx: &mut Transaction, env: &Env, vals: &mut RawVals) -> Result<()> {
    let given_company = id_cell(vals.get("company_id"), "company_id")?;
    let journal = match id_cell(vals.get("journal_id"), "journal_id")? {
        Some(journal) => journal,
        None => {
            let company = match given_company {
                Some(company) => company,
                None => env.company_id()?.ok_or_else(|| {
                    Error::user("No company is active: give the journal entry a company.")
                })?,
            };
            let currency = id_cell(vals.get("currency_id"), "currency_id")?;
            let journal = default_journal(tx, env, company, currency).await?;
            vals.insert("journal_id".into(), Cell::Id(journal));
            journal
        }
    };
    let journals = env.records("account.journal")?;
    let record = journals.browse([journal])?;
    if given_company.is_none() {
        let company = match env.company_id()? {
            // the active company when the journal belongs to it or one of its parents
            Some(active) => {
                let shared = journals
                    .search(
                        tx,
                        &Domain::and([
                            Domain::condition("id", Operator::Eq, journal)?,
                            Domain::condition("company_id", Operator::ParentOf, active)?,
                        ]),
                    )
                    .await?;
                if shared.is_empty() {
                    id_cell(Some(&record.cell(tx, "company_id").await?), "company_id")?
                } else {
                    Some(active)
                }
            }
            None => id_cell(Some(&record.cell(tx, "company_id").await?), "company_id")?,
        };
        if let Some(company) = company {
            vals.insert("company_id".into(), Cell::Id(company));
        }
    }
    if id_cell(vals.get("currency_id"), "currency_id")?.is_none() {
        let currency = match id_cell(Some(&record.cell(tx, "currency_id").await?), "currency_id")? {
            Some(currency) => Some(currency),
            None => match id_cell(vals.get("company_id"), "company_id")? {
                Some(company) => id_cell(
                    Some(
                        &env.records("res.company")?
                            .browse([company])?
                            .cell(tx, "currency_id")
                            .await?,
                    ),
                    "currency_id",
                )?,
                None => None,
            },
        };
        if let Some(currency) = currency {
            vals.insert("currency_id".into(), Cell::Id(currency));
        }
    }
    if matches!(
        vals.get("date"),
        None | Some(Cell::Null | Cell::Bool(false))
    ) {
        let company = id_cell(vals.get("company_id"), "company_id")?.ok_or_else(|| {
            Error::validation("A journal entry needs a company before its date can be set.")
        })?;
        let days = erp_addon_base::company_calendar::business_days(tx, env, &[company]).await?;
        let day = days
            .get(&company)
            .ok_or_else(|| Error::missing(format!("Company {company} is unavailable.")))?;
        vals.insert("date".into(), Cell::Date(day.date));
    }
    Ok(())
}

/// The first miscellaneous journal the caller can read in `company` or one of its parents, in the
/// journal order; one in `currency` first when a currency is given.
async fn default_journal(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    currency: Option<i64>,
) -> Result<i64> {
    let found = env
        .records("account.journal")?
        .search(
            tx,
            &Domain::and([
                Domain::condition("type", Operator::Eq, "general")?,
                Domain::condition("company_id", Operator::ParentOf, company)?,
            ]),
        )
        .await?;
    let ids = found.ids();
    if let Some(currency) = currency {
        let currencies = found.cells(tx, "currency_id").await?;
        if let Some(position) = currencies.iter().position(|c| *c == Cell::Id(currency)) {
            return Ok(ids[position]);
        }
    }
    ids.first().copied().ok_or_else(|| {
        Error::user(format!(
            "No miscellaneous journal is available for company {company}: create one in \
             Accounting, Configuration, Journals, or give the entry a journal."
        ))
    })
}
