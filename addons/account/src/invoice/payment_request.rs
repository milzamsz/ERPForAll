// SPDX-License-Identifier: MIT OR Apache-2.0
//! Payment requests: an order advance that takes effect when it is paid. The request books nothing.
//! For each payment it makes one draft invoice or bill, dated on the day the money moves; confirming
//! that draft posts it, books the payment and matches both. So the advance and its taxes take the
//! exchange rate and the month of the payment (IFRIC 22).
//!
//! The order addon owns the lines of the order: it overrides `_make_document` and calls
//! [`Policy::check_room`](super::advance::Policy::check_room) for what an order can still take.

mod confirm;
mod prepare;
mod source;
mod undo;

use std::collections::BTreeMap;

use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use erp_sdk::{BigInt, Command, CompanyId, Operation};

use crate::moves::AccountMove;

pub(crate) use confirm::{check_posting, confirm, refuse_unmatching, undo_dates, undone};

erp_sdk::sequence_documents!(
    "account",
    ("account.payment.request", "account.payment.request", "name"),
);

const SEQUENCE_CODE: &str = "account.payment.request";

fn db(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Reading a payment request failed.").with_source(error)
}

fn range() -> Error {
    Error::validation("The amount of the payment request exceeds the supported range.")
}

/// `account.payment.request`: a demand for an order advance that nobody has to pay yet. It is no
/// invoice and no tax invoice.
#[model(
    name = "account.payment.request",
    description = "Payment Request",
    rec_name = "name",
    order = "date desc, id desc",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct PaymentRequest {
    /// Its own number: no invoice number is used for it.
    #[field(char, readonly = true, copy = false, index = true, string = "Number")]
    pub name: Option<Arc<str>>,
    /// The company of the order.
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        readonly = true,
        ondelete = "restrict",
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// The currency of the order.
    #[field(
        many2one,
        comodel = "res.currency",
        required = true,
        readonly = true,
        ondelete = "restrict",
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Who pays or is paid.
    #[field(
        many2one,
        comodel = "res.partner",
        required = true,
        readonly = true,
        index = true,
        ondelete = "restrict",
        string = "Partner"
    )]
    pub partner_id: Option<RecId>,
    /// Asked from a customer, or by a vendor.
    #[field(boolean, default = false, readonly = true, string = "Customer")]
    pub customer: bool,
    /// The sales or purchase order. Accounting does not know its model.
    #[field(
        bigint,
        required = true,
        readonly = true,
        index = true,
        string = "Order"
    )]
    pub source_order: Option<BigInt>,
    /// The number of the order.
    #[field(char, readonly = true, string = "Source Document")]
    pub origin: Option<Arc<str>>,
    /// What the documents of this request say on their lines.
    #[field(char, readonly = true, string = "Description")]
    pub description: Option<Arc<str>>,
    /// The day of the request.
    #[field(date, required = true, readonly = true, string = "Request Date")]
    pub date: Option<Date>,
    /// The day until which the payment is asked for.
    #[field(date, string = "Due Date")]
    pub due_date: Option<Date>,
    /// Whether the seller can demand the payment on the due date whatever happens.
    #[field(
        selection,
        selection = [
            ("conditional", "The customer can still cancel"),
            ("unconditional", "Due without condition"),
        ],
        copy = false,
        string = "Claim on the Due Date",
        help = "Due without condition: only the passage of time is needed for the claim. A contract that cannot be cancelled is not enough by itself. The accountant judges it."
    )]
    pub claim: Option<Arc<str>>,
    /// Why the claim has no condition.
    #[field(char, copy = false, string = "Reason")]
    pub claim_reason: Option<Arc<str>>,
    /// Open while something can still be paid or a draft waits.
    #[field(
        selection,
        selection = [("open", "Open"), ("done", "Paid"), ("cancel", "Cancelled")],
        default = "open",
        required = true,
        readonly = true,
        index = true,
        copy = false,
        string = "Status"
    )]
    pub state: Option<Arc<str>>,
    /// The amounts, one line per combination of taxes.
    #[field(
        one2many,
        comodel = "account.payment.request.line",
        inverse_name = "request_id",
        readonly = true,
        string = "Amounts"
    )]
    pub line_ids: Vec<RecId>,
    /// The invoices or bills made for its payments, and those of an undo.
    #[field(
        one2many,
        comodel = "account.move",
        inverse_name = "payment_request_id",
        readonly = true,
        string = "Documents"
    )]
    pub document_ids: Vec<RecId>,
    /// Asked for, including taxes, without what was cancelled.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_amounts",
        readonly = true,
        string = "Requested"
    )]
    pub amount_total: Decimal,
    /// The same before taxes.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_amounts",
        readonly = true,
        string = "Untaxed Amount"
    )]
    pub amount_untaxed: Decimal,
    /// On draft documents.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_amounts",
        readonly = true,
        string = "Prepared"
    )]
    pub amount_prepared: Decimal,
    /// On posted documents that were not undone.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_amounts",
        readonly = true,
        string = "Booked"
    )]
    pub amount_booked: Decimal,
    /// What can still be prepared.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_amounts",
        readonly = true,
        string = "Left"
    )]
    pub amount_left: Decimal,
}

/// `account.payment.request.line`: the share of one combination of taxes.
#[model(
    name = "account.payment.request.line",
    description = "Payment Request Amount",
    order = "id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct PaymentRequestLine {
    /// Its request.
    #[field(
        many2one,
        comodel = "account.payment.request",
        required = true,
        readonly = true,
        index = true,
        ondelete = "cascade",
        string = "Payment Request"
    )]
    pub request_id: Option<RecId>,
    /// The company of the request.
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        readonly = true,
        ondelete = "restrict",
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// The currency of the request.
    #[field(
        many2one,
        comodel = "res.currency",
        required = true,
        readonly = true,
        ondelete = "restrict",
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// The combination of taxes.
    #[field(
        many2many,
        comodel = "account.tax",
        relation = "account_payment_request_line_tax_rel",
        column1 = "line_id",
        column2 = "tax_id",
        readonly = true,
        string = "Taxes"
    )]
    pub tax_ids: Vec<RecId>,
    /// Asked for at first, including taxes.
    #[field(
        monetary,
        currency_field = "currency_id",
        required = true,
        readonly = true,
        string = "Requested"
    )]
    pub amount_total: Decimal,
    /// The same before taxes.
    #[field(
        monetary,
        currency_field = "currency_id",
        required = true,
        readonly = true,
        string = "Untaxed Amount"
    )]
    pub amount_untaxed: Decimal,
    /// No longer asked for, including taxes.
    #[field(
        monetary,
        currency_field = "currency_id",
        default = 0,
        readonly = true,
        string = "Cancelled"
    )]
    pub cancelled_total: Decimal,
    /// The same before taxes.
    #[field(
        monetary,
        currency_field = "currency_id",
        default = 0,
        readonly = true,
        string = "Cancelled Untaxed Amount"
    )]
    pub cancelled_untaxed: Decimal,
}

/// An amount including and before taxes.
type Pair = [Decimal; 2];

fn plus(a: Pair, b: Pair) -> Result<Pair> {
    Ok([
        a[0].checked_add(b[0]).ok_or_else(range)?,
        a[1].checked_add(b[1]).ok_or_else(range)?,
    ])
}

fn minus(a: Pair, b: Pair) -> Result<Pair> {
    plus(a, [-b[0], -b[1]])
}

/// What one combination of taxes of a request stands at.
#[derive(Clone, Debug, Default)]
pub(crate) struct Share {
    pub line: i64,
    pub taxes: Vec<i64>,
    /// Without what was cancelled.
    pub requested: Pair,
    pub prepared: Pair,
    pub booked: Pair,
}

impl Share {
    pub(crate) fn left(&self) -> Result<Pair> {
        minus(minus(self.requested, self.prepared)?, self.booked)
    }
}

fn unreadable() -> Error {
    Error::invariant("The amounts of a payment request do not fit its documents.")
}

/// Reads back what [`split`] stored: the taxes, and the amounts including and before them.
fn prepared(stored: Option<erp_sdk::serde_json::Value>) -> Result<Vec<(Vec<i64>, Pair)>> {
    let stored = stored.ok_or_else(unreadable)?;
    stored
        .as_array()
        .ok_or_else(unreadable)?
        .iter()
        .map(|part| {
            let taxes = part[0]
                .as_array()
                .ok_or_else(unreadable)?
                .iter()
                .map(|tax| tax.as_i64().ok_or_else(unreadable))
                .collect::<Result<_>>()?;
            let amount = |index: usize| {
                part[index]
                    .as_str()
                    .and_then(|amount| amount.parse::<Decimal>().ok())
                    .ok_or_else(unreadable)
            };
            Ok((taxes, [amount(1)?, amount(2)?]))
        })
        .collect()
}

/// The amounts of `requests`, read from their documents: a cancelled draft gives its amount back by
/// itself, and so does the credit note of an undo.
pub(crate) async fn shares(
    tx: &mut Transaction,
    requests: &[i64],
) -> Result<BTreeMap<i64, Vec<Share>>> {
    tx.flush().await?;
    let mut found = BTreeMap::<i64, Vec<Share>>::new();
    for row in tx
        .query(
            "SELECT l.request_id, l.id,
                    ARRAY(SELECT r.tax_id::bigint FROM account_payment_request_line_tax_rel r
                          WHERE r.line_id=l.id ORDER BY 1),
                    l.amount_total-COALESCE(l.cancelled_total,0),
                    l.amount_untaxed-COALESCE(l.cancelled_untaxed,0)
             FROM account_payment_request_line l WHERE l.request_id=ANY($1::bigint[]) ORDER BY l.id",
            &[&requests],
        )
        .await?
    {
        found
            .entry(row.try_get(0).map_err(db)?)
            .or_default()
            .push(Share {
                line: row.try_get(1).map_err(db)?,
                taxes: row.try_get(2).map_err(db)?,
                requested: [row.try_get(3).map_err(db)?, row.try_get(4).map_err(db)?],
                ..Share::default()
            });
    }
    // a draft counts for what was prepared, whatever its lines say now
    for row in tx
        .query(
            "SELECT payment_request_id, request_split FROM account_move
             WHERE payment_request_id=ANY($1::bigint[]) AND state='draft'
               AND request_undo_date IS NULL ORDER BY id",
            &[&requests],
        )
        .await?
    {
        let shares = found.entry(row.try_get(0).map_err(db)?).or_default();
        for (taxes, part) in prepared(row.try_get(1).map_err(db)?)? {
            let share = shares
                .iter_mut()
                .find(|share| share.taxes == taxes)
                .ok_or_else(unreadable)?;
            share.prepared = plus(share.prepared, part)?;
        }
    }
    // an undo counts once it is posted: until then the advance stands
    for row in tx
        .query(
            "SELECT i.request, i.taxes, SUM(i.total), SUM(i.untaxed) FROM (
                SELECT m.payment_request_id AS request,
                       ARRAY(SELECT r.account_tax_id::bigint FROM account_move_line_account_tax_rel r
                             WHERE r.account_move_line_id=l.id ORDER BY 1) AS taxes,
                       CASE WHEN m.request_undo_date IS NULL THEN l.price_total
                            ELSE -l.price_total END AS total,
                       CASE WHEN m.request_undo_date IS NULL THEN l.price_subtotal
                            ELSE -l.price_subtotal END AS untaxed
                FROM account_move m JOIN account_move_line l ON l.move_id=m.id
                WHERE m.payment_request_id=ANY($1::bigint[]) AND l.display_type='product'
                  AND m.state='posted'
             ) i GROUP BY 1,2",
            &[&requests],
        )
        .await?
    {
        let request: i64 = row.try_get(0).map_err(db)?;
        let taxes: Vec<i64> = row.try_get(1).map_err(db)?;
        let used = [row.try_get(2).map_err(db)?, row.try_get(3).map_err(db)?];
        let share = found
            .get_mut(&request)
            .and_then(|shares| shares.iter_mut().find(|share| share.taxes == taxes))
            .ok_or_else(unreadable)?;
        share.booked = plus(share.booked, used)?;
    }
    Ok(found)
}

/// Stores the status of `requests` after one of their documents or amounts changed.
pub(crate) async fn refresh(tx: &mut Transaction, requests: &[i64]) -> Result<()> {
    if requests.is_empty() {
        return Ok(());
    }
    let mut states = Vec::new();
    let mut ids = Vec::new();
    for (request, shares) in shares(tx, requests).await? {
        let (mut open, mut booked) = (false, false);
        for share in &shares {
            open |= !share.left()?[0].is_zero() || !share.prepared[0].is_zero();
            booked |= !share.booked[0].is_zero();
        }
        ids.push(request);
        states.push(if open {
            "open"
        } else if booked {
            "done"
        } else {
            "cancel"
        });
    }
    tx.execute(
        "UPDATE account_payment_request r SET state=v.state
         FROM unnest($1::bigint[],$2::text[]) v(id,state) WHERE r.id=v.id",
        &[&ids, &states],
    )
    .await?;
    tx.invalidate_model("account.payment.request", None).await?;
    tx.invalidate_model("account.payment.request.line", None)
        .await
}

/// [`refresh`] for the requests that made one of the documents `moves`.
pub(crate) async fn refresh_moves(tx: &mut Transaction, moves: &[i64]) -> Result<()> {
    let requests = of_moves(tx, moves).await?;
    refresh(tx, &requests).await
}

/// The requests that made one of the documents `moves`.
pub(crate) async fn of_moves(tx: &mut Transaction, moves: &[i64]) -> Result<Vec<i64>> {
    tx.query(
        "SELECT DISTINCT payment_request_id FROM account_move
         WHERE id=ANY($1::bigint[]) AND payment_request_id IS NOT NULL ORDER BY 1",
        &[&moves],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0).map_err(db))
    .collect()
}

/// What the requests of an order ask for and have prepared, per combination of taxes. `None` without a request
/// that is or was in use: such an order keeps the rules of ordinary advances.
pub(crate) async fn asked(
    tx: &mut Transaction,
    customer: bool,
    order: i64,
) -> Result<Option<Vec<(Vec<i64>, Decimal)>>> {
    tx.flush().await?;
    let ids = tx
        .query(
            "SELECT id FROM account_payment_request
             WHERE customer=$1 AND source_order=$2 AND state<>'cancel' ORDER BY id",
            &[&customer, &order],
        )
        .await?
        .iter()
        .map(|row| row.try_get::<_, i64>(0).map_err(db))
        .collect::<Result<Vec<_>>>()?;
    if ids.is_empty() {
        return Ok(None);
    }
    let mut asked = Vec::new();
    for share in shares(tx, &ids).await?.into_values().flatten() {
        let [open, _] = plus(share.left()?, share.prepared)?;
        asked.push((share.taxes, open));
    }
    Ok(Some(asked))
}

/// What a new request asks for one combination of taxes.
pub(crate) struct Ask {
    pub taxes: Vec<i64>,
    pub total: Decimal,
    pub untaxed: Decimal,
}

/// The judgement about a claim decided at which rate its advances were booked, so it has to fit the
/// ones that stand: a payment after the due date needs a claim with a condition, and a claim that was
/// posted needs one without. With `any`, every such advance counts, also one that fits.
async fn check_judgement(tx: &mut Transaction, requests: &[i64], any: bool) -> Result<()> {
    tx.flush().await?;
    let booked = tx
        .query(
            "SELECT 1 FROM account_payment_request r JOIN account_move m ON m.payment_request_id=r.id
             WHERE r.id=ANY($1::bigint[]) AND m.state='posted' AND m.request_undo_date IS NULL
               AND m.request_undone IS NOT TRUE AND r.customer
               AND CASE WHEN m.request_payment_date IS NULL
                        THEN $2 OR r.claim IS DISTINCT FROM 'unconditional'
                             OR r.due_date IS DISTINCT FROM m.invoice_date
                        ELSE ($2 OR r.claim IS DISTINCT FROM 'conditional')
                             AND m.request_payment_date>r.due_date END
             LIMIT 1",
            &[&requests, &any],
        )
        .await?;
    if booked.is_empty() {
        return Ok(());
    }
    Err(Error::user(
        "An advance of this request is already booked under the present judgement about its claim and due date. Undo it first.",
    ))
}

fn due_date_missing() -> Error {
    Error::user("Enter the day until which the customer is asked to pay.")
}

/// Stores a request for `order`, which the caller has locked and may change.
pub(crate) async fn create(
    tx: &mut Transaction,
    order: &Records,
    customer: bool,
    asks: Vec<Ask>,
    description: &str,
    due: Option<Date>,
) -> Result<i64> {
    let Cell::Id(company) = order.cell(tx, "company_id").await? else {
        return Err(Error::validation("The order requires a company."));
    };
    if customer && due.is_none() {
        return Err(due_date_missing());
    }
    let currency = order.cell(tx, "currency_id").await?;
    let partner = order
        .cell(
            tx,
            if customer {
                "partner_invoice_id"
            } else {
                "partner_id"
            },
        )
        .await?;
    let env = order
        .env()
        .with_context_replaced(erp_sdk::Context::new().with_company_id(company));
    env.records("account.move")?
        .check_access(tx, Operation::Create)
        .await?;
    let today = erp_addon_base::company_calendar::business_date(tx, company).await?;
    let name = erp_sdk::sequence::draw_by_code(
        tx,
        &env,
        SEQUENCE_CODE,
        CompanyId::new(company)?,
        Some(today),
    )
    .await?;
    let lines = asks
        .into_iter()
        .map(|ask| {
            Command::create(
                RawVals::new()
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("currency_id", currency.clone())
                    .set_cell("amount_total", Cell::Decimal(ask.total))
                    .set_cell("amount_untaxed", Cell::Decimal(ask.untaxed))
                    .set_commands(
                        "tax_ids",
                        [Command::set(
                            ask.taxes.into_iter().filter_map(RecId::from_real),
                        )],
                    ),
            )
        })
        .collect::<Vec<_>>();
    let vals = RawVals::new()
        .set_cell("name", Cell::Str(name.into()))
        .set_cell("company_id", Cell::Id(company))
        .set_cell("currency_id", currency)
        .set_cell("partner_id", partner)
        .set_cell("customer", Cell::Bool(customer))
        .set_cell(
            "source_order",
            Cell::BigInt(BigInt::from_i64(order.ensure_one()?.int()?)),
        )
        .set_cell("origin", order.cell(tx, "name").await?)
        .set_cell("description", Cell::Str(description.into()))
        .set_cell("date", Cell::Date(today))
        .set_cell("due_date", due.map_or(Cell::Null, Cell::Date))
        .set_commands("line_ids", lines);
    // users have no right to create requests: the amounts come from the order, checked above
    let created = env
        .sudo(true)
        .without_default_overrides()
        .records("account.payment.request")?
        .create(tx, vec![vals])
        .await?;
    tx.flush().await?;
    created.ensure_one()?.int()
}

fn refuse_hand() -> Error {
    Error::user("Create a payment request from its order, and change its amounts with its buttons.")
}

/// The order of `request` in `model`, and its company, for a caller who may change the order.
pub async fn order(tx: &mut Transaction, request: &Records, model: &str) -> Result<(Records, i64)> {
    let company = company_of(tx, request).await?;
    let env = request.env();
    if !env.su()
        && !tx
            .companies(env)
            .await?
            .iter()
            .any(|allowed| allowed.get() == company)
    {
        return Err(Error::access("Select the company of the order first."));
    }
    let id = tx
        .query(
            "SELECT source_order FROM account_payment_request WHERE id=$1",
            &[&request.int()?],
        )
        .await?
        .first()
        .ok_or_else(|| Error::missing("This payment request no longer exists."))?
        .try_get::<_, i64>(0)
        .map_err(db)?;
    let env = env.with_context_replaced(erp_sdk::Context::new().with_company_id(company));
    env.records("account.move")?
        .check_access(tx, Operation::Create)
        .await?;
    let order = env.records(model)?.browse([id])?;
    order.check_access(tx, Operation::Write).await?;
    if order.exists(tx).await?.is_empty() {
        return Err(Error::missing(
            "The order of this payment request was deleted.",
        ));
    }
    Ok((order, company))
}

/// Opens the form of `id`.
pub fn open_request(id: i64) -> Value {
    Value::Json(Arc::new(json!({
        "type": "ir.actions.act_window",
        "name": "Payment Request",
        "res_model": "account.payment.request",
        "res_id": id,
        "views": [[false, "form"]],
        "target": "current",
    })))
}

/// How many requests `order` has, cancelled ones too.
pub async fn count(tx: &mut Transaction, customer: bool, order: i64) -> Result<i32> {
    tx.query(
        "SELECT count(*)::int4 FROM account_payment_request WHERE customer=$1 AND source_order=$2",
        &[&customer, &order],
    )
    .await?
    .first()
    .map_or(Ok(0), |row| row.try_get(0).map_err(db))
}

/// Opens the requests of `order`.
pub fn open_requests(customer: bool, order: i64) -> Value {
    Value::Json(Arc::new(json!({
        "type": "ir.actions.act_window",
        "name": "Payment Requests",
        "res_model": "account.payment.request",
        "views": [[false, "list"], [false, "form"]],
        "domain": [["customer", "=", customer], ["source_order", "=", order]],
        "target": "current",
    })))
}

/// Closes what the requests of a cancelled order still ask for. The caller may cancel the order and
/// has cancelled its drafts, so an accounting right is not asked for again.
pub(crate) async fn close_order(tx: &mut Transaction, customer: bool, order: i64) -> Result<()> {
    let ids = tx
        .query(
            "SELECT id FROM account_payment_request
             WHERE customer=$1 AND source_order=$2 AND state='open' ORDER BY id FOR UPDATE",
            &[&customer, &order],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(db))
        .collect::<Result<Vec<i64>>>()?;
    for id in ids {
        close(tx, id).await?;
    }
    Ok(())
}

/// Cancels everything that is left on `request`.
async fn close(tx: &mut Transaction, request: i64) -> Result<()> {
    let mut parts = Vec::new();
    for share in shares(tx, &[request]).await?.into_values().flatten() {
        parts.push((share.line, share.left()?));
    }
    cancel_parts(tx, request, &parts).await
}

/// Records that `parts` of the lines of `request` are no longer asked for.
async fn cancel_parts(tx: &mut Transaction, request: i64, parts: &[(i64, Pair)]) -> Result<()> {
    let ids: Vec<i64> = parts.iter().map(|(id, _)| *id).collect();
    let totals: Vec<Decimal> = parts.iter().map(|(_, part)| part[0]).collect();
    let untaxed: Vec<Decimal> = parts.iter().map(|(_, part)| part[1]).collect();
    tx.execute(
        "UPDATE account_payment_request_line l
         SET cancelled_total=COALESCE(l.cancelled_total,0)+v.total,
             cancelled_untaxed=COALESCE(l.cancelled_untaxed,0)+v.untaxed
         FROM unnest($1::bigint[],$2::numeric[],$3::numeric[]) v(id,total,untaxed)
         WHERE l.id=v.id",
        &[&ids, &totals, &untaxed],
    )
    .await?;
    refresh(tx, &[request]).await
}

/// Locks `request` against another user who prepares, confirms or cancels at the same time.
async fn lock(tx: &mut Transaction, request: &Records) -> Result<i64> {
    let request = request.ensure_one()?;
    request.check_access(tx, Operation::Write).await?;
    tx.flush().await?;
    let id = request.int()?;
    // a new version of the row: a transaction that read the old amounts has to start again
    let held = tx
        .execute(
            "UPDATE account_payment_request SET write_date=write_date WHERE id=$1",
            &[&id],
        )
        .await?;
    if held != 1 {
        return Err(Error::missing("This payment request no longer exists."));
    }
    Ok(id)
}

#[methods(PaymentRequest, addon = "account")]
impl PaymentRequest {
    /// The due date and the judgement about the claim can change; nothing else.
    #[method(override)]
    async fn write(
        this: &RecordSet<PaymentRequest>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let own = ["due_date", "claim", "claim_reason"];
        if !this.env().su()
            && (vals.iter().any(|(name, _)| !own.contains(&name))
                || vals.iter_commands().next().is_some())
        {
            return Err(refuse_hand());
        }
        // without it nobody would have to judge the claim when a payment comes late
        if matches!(vals.get("due_date"), Some(Cell::Null | Cell::Bool(false)))
            && this
                .mapped(tx, PaymentRequest::CUSTOMER)
                .await?
                .contains(&true)
        {
            return Err(due_date_missing());
        }
        let mut changed = std::collections::BTreeSet::new();
        for field in ["due_date", "claim"] {
            if let Some(new) = vals.get(field) {
                let held = this.as_records().cells(tx, field).await?;
                let differ = this.ids().into_iter().zip(held);
                changed.extend(differ.filter(|(_, held)| held != new).map(|(id, _)| id));
            }
        }
        if changed.is_empty() {
            return sup.call(tx, this.as_records(), (vals,)).await;
        }
        // before: what an advance was booked under stays; after: the new values fit the others
        let changed: Vec<i64> = changed.into_iter().collect();
        check_judgement(tx, &changed, true).await?;
        tx.savepoint(async |tx| {
            sup.call(tx, this.as_records(), (vals,)).await?;
            check_judgement(tx, &changed, false).await
        })
        .await
    }

    #[compute(depends = [
        "line_ids.amount_total",
        "line_ids.cancelled_total",
        "document_ids.state",
        "document_ids.amount_total",
    ])]
    async fn _compute_amounts(
        this: &RecordSet<PaymentRequest>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PaymentRequest>,
    ) -> Result<()> {
        let records = this.as_records();
        let ids: Vec<i64> = records
            .rec_ids()
            .iter()
            .filter_map(|id| id.as_real().or(id.origin()))
            .map(|id| id.get())
            .collect();
        let shares = shares(tx, &ids).await?;
        for (index, id) in records.rec_ids().iter().enumerate() {
            let mut sums = [[Decimal::ZERO; 2]; 4];
            let own = id
                .as_real()
                .or(id.origin())
                .and_then(|id| shares.get(&id.get()));
            for share in own.into_iter().flatten() {
                let parts = [share.requested, share.prepared, share.booked, share.left()?];
                for (sum, part) in sums.iter_mut().zip(parts) {
                    *sum = plus(*sum, part)?;
                }
            }
            let [requested, prepared, booked, left] = sums;
            out.set(index, PaymentRequest::AMOUNT_TOTAL, requested[0])?;
            out.set(index, PaymentRequest::AMOUNT_UNTAXED, requested[1])?;
            out.set(index, PaymentRequest::AMOUNT_PREPARED, prepared[0])?;
            out.set(index, PaymentRequest::AMOUNT_BOOKED, booked[0])?;
            out.set(index, PaymentRequest::AMOUNT_LEFT, left[0])?;
        }
        Ok(())
    }

    /// Makes the draft invoice or bill for `gross` of this request, dated `date`. The order addon
    /// that owns the order overrides it.
    ///
    /// # Errors
    ///
    /// `UserError` when no installed addon knows the order.
    #[method]
    pub async fn _make_document(
        _this: &RecordSet<PaymentRequest>,
        _tx: &mut Transaction,
        _date: Date,
        _gross: Decimal,
    ) -> Result<i64> {
        Err(Error::user(
            "The app of the order of this payment request is not installed.",
        ))
    }

    /// Stops asking for what is left.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_cancel_rest(
        this: &RecordSet<PaymentRequest>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let request = this.as_records().clone();
        tx.savepoint(async |tx| {
            let id = lock(tx, &request).await?;
            close(tx, id).await
        })
        .await
    }

    /// Opens the invoices, bills and credit notes of this request.
    #[method]
    #[rpc(effect = read)]
    pub async fn action_view_documents(
        this: &RecordSet<PaymentRequest>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let request = this.as_records().ensure_one()?;
        request.check_access(tx, Operation::Read).await?;
        let [list, form] = invoice_views(tx).await?;
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window",
            "name": "Documents",
            "res_model": "account.move",
            "views": [[list, "list"], [form, "form"]],
            "domain": [["payment_request_id", "=", request.int()?]],
            "target": "current",
        }))))
    }
}

/// The fields of a document that only this module writes.
pub(crate) const DOCUMENT_FIELDS: [&str; 8] = [
    "payment_request_id",
    "request_payment_date",
    "request_journal_id",
    "request_method_line_id",
    "request_item_id",
    "request_split",
    "request_undo_date",
    "request_undone",
];

/// Marks a draft that this module made, and keeps its amounts per tax combination.
async fn stamp(tx: &mut Transaction, document: &Records, vals: RawVals) -> Result<()> {
    let split = split(tx, document.int()?).await?;
    let vals = vals.set_cell("request_split", Cell::Json(Arc::new(split)));
    document.write_base(tx, vals).await?;
    tx.flush().await
}

/// The amounts of `document` per tax combination, including and before taxes, as stored text.
async fn split(tx: &mut Transaction, document: i64) -> Result<erp_sdk::serde_json::Value> {
    tx.flush().await?;
    let mut parts = Vec::new();
    for row in tx
        .query(
            "SELECT i.taxes, SUM(i.price_total), SUM(i.price_subtotal) FROM (
                SELECT l.price_total, l.price_subtotal,
                       ARRAY(SELECT r.account_tax_id::bigint FROM account_move_line_account_tax_rel r
                             WHERE r.account_move_line_id=l.id ORDER BY 1) AS taxes
                FROM account_move_line l WHERE l.move_id=$1 AND l.display_type='product'
             ) i GROUP BY 1 ORDER BY 1",
            &[&document],
        )
        .await?
    {
        let taxes: Vec<i64> = row.try_get(0).map_err(db)?;
        let total: Decimal = row.try_get(1).map_err(db)?;
        let untaxed: Decimal = row.try_get(2).map_err(db)?;
        parts.push(json!([
            taxes,
            total.normalize().to_string(),
            untaxed.normalize().to_string()
        ]));
    }
    Ok(erp_sdk::serde_json::Value::Array(parts))
}

/// The record that a dialog works on, without the default values of the dialog itself: the web
/// client sends them along, and they mean nothing for the entries that are made.
async fn of_dialog(tx: &mut Transaction, dialog: &Records, field: &str) -> Result<Records> {
    let record = dialog.related(tx, field).await?;
    let env = crate::moves::post::strip_default_context(record.env());
    Ok(record.with_env(env))
}

/// The company of a document or request.
async fn company_of(tx: &mut Transaction, record: &Records) -> Result<i64> {
    match record.cell(tx, "company_id").await? {
        Cell::Id(company) => Ok(company),
        _ => Err(Error::invariant("The document has no company.")),
    }
}

/// The business day of the company of a document or request.
async fn today(tx: &mut Transaction, record: &Records) -> Result<Date> {
    let company = company_of(tx, record).await?;
    erp_addon_base::company_calendar::business_date(tx, company).await
}

/// The list and form of invoices: the default ones of the model show a plain journal entry.
async fn invoice_views(tx: &mut Transaction) -> Result<[i64; 2]> {
    let mut views = [0; 2];
    for row in tx
        .query(
            "SELECT name, res_id::int8 FROM ir_model_data WHERE module='account'
             AND model='ir.ui.view' AND name IN ('view_invoice_list','view_invoice_form')",
            &[],
        )
        .await?
    {
        let form = row.try_get::<_, String>(0).map_err(db)? == "view_invoice_form";
        views[usize::from(form)] = row.try_get(1).map_err(db)?;
    }
    if views.contains(&0) {
        return Err(Error::invariant("The views of invoices are missing."));
    }
    Ok(views)
}

/// Opens the draft or posted document `id`.
async fn open_document(tx: &mut Transaction, id: i64) -> Result<Value> {
    let [_, form] = invoice_views(tx).await?;
    Ok(Value::Json(Arc::new(json!({
        "type": "ir.actions.act_window",
        "name": "Advance",
        "res_model": "account.move",
        "res_id": id,
        "views": [[form, "form"]],
        "target": "current",
    }))))
}

/// Whether the company books its new order advances when they are paid.
pub async fn on_payment(tx: &mut Transaction, env: &Env, company: i64) -> Result<bool> {
    Ok(env
        .records("res.company")?
        .browse([company])?
        .cell(tx, "advance_recognition")
        .await?
        == Cell::Str("payment".into()))
}

#[methods(AccountMove, addon = "account")]
impl AccountMove {
    /// Whether an approval rule of the company covers the entries of payments. The approval addon
    /// overrides it: such an entry cannot be posted together with its advance.
    #[method]
    pub async fn _payment_entries_reviewed(
        _this: &RecordSet<AccountMove>,
        _tx: &mut Transaction,
        _company: i64,
    ) -> Result<bool> {
        Ok(false)
    }
}
