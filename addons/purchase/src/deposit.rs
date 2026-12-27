// SPDX-License-Identifier: MIT OR Apache-2.0
//! Vendor advances use ordinary bills. Only goods lines have a direct purchase
//! line, so an advance never consumes a receipt or changes inventory value.

use erp_addon_account::invoice::advance;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use erp_sdk::{Command, Context, Operation};

use crate::direct_bill::{BillRequest, authorize_fields, decode, document_action, draft_or_open};
use crate::order::PurchaseOrder;

pub(super) const POLICY: advance::Policy = advance::Policy {
    customer: false,
    lines: "SELECT l.id, l.price_total, l.price_subtotal,
                   ARRAY(SELECT r.account_tax_id::bigint FROM account_tax_purchase_order_line_rel r
                         WHERE r.purchase_order_line_id=l.id ORDER BY 1)
            FROM purchase_order_line l
            WHERE l.order_id=$1 AND l.display_type IS NULL
            ORDER BY l.id",
    // An advance without a name makes the whole order a single pool. A deduction without one lost
    // its advance and cannot be posted.
    links: "SELECT d.order_id, d.bill_line_id AS item_id,
                   CASE WHEN NOT EXISTS (
                       SELECT 1 FROM purchase_deposit_item o JOIN account_move b ON b.id=o.bill_id
                       JOIN account_move_line i ON i.id=o.bill_line_id
                       WHERE o.order_id=d.order_id AND o.source_item_id IS NULL
                         AND b.state<>'cancel' AND b.move_type='in_invoice' AND i.price_total>0
                         AND i.analytic_reversal_line_id IS NULL)
                       THEN d.source_item_id END AS source_id,
                   NULL::bigint AS unit_id FROM purchase_deposit_item d",
    goods: "SELECT order_id, bill_line_id AS item_id, purchase_line_id AS line_id
            FROM purchase_direct_bill_line",
};

#[model(
    name = "purchase.deposit.item",
    description = "Vendor Advance Item",
    rec_name = "bill_id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [
        ("_item", "UNIQUE (bill_line_id)", "A deposit item belongs to one purchase order.")
    ],
)]
struct DepositItem {
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict"
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "purchase.order",
        required = true,
        index = true,
        ondelete = "restrict"
    )]
    order_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move",
        required = true,
        index = true,
        ondelete = "cascade"
    )]
    bill_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move.line",
        required = true,
        ondelete = "cascade"
    )]
    bill_line_id: Option<RecId>,
    /// The advance this item belongs to; an advance names itself. Empty in orders from before
    /// 1.22 whose deductions cannot be matched to one advance, and after a draft advance is deleted.
    #[field(
        many2one,
        comodel = "account.move.line",
        ondelete = "set null",
        index = "btree_not_null"
    )]
    source_item_id: Option<RecId>,
}

/// Name the advance of each item from before 1.22, but only in orders where every item has exactly
/// one candidate: the advance with the same account and taxes.
#[erp_sdk::migration(addon = "purchase", version = "1.22", stage = post)]
async fn name_advance_sources(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    tx.execute(
        "WITH items AS (
             SELECT d.id, d.order_id, d.bill_line_id, l.account_id, m.state<>'cancel' AS active,
                    m.move_type='in_invoice' AND l.price_total>0
                        AND l.analytic_reversal_line_id IS NULL AS original,
                    ARRAY(SELECT r.account_tax_id FROM account_move_line_account_tax_rel r
                          WHERE r.account_move_line_id=l.id ORDER BY 1) AS taxes
             FROM purchase_deposit_item d JOIN account_move_line l ON l.id=d.bill_line_id
             JOIN account_move m ON m.id=l.move_id
         ), originals AS (
             SELECT order_id, account_id, taxes, MIN(bill_line_id) AS item
             FROM items WHERE original AND active GROUP BY 1, 2, 3 HAVING COUNT(*)=1
         ), sources AS (
             SELECT i.id, i.order_id, i.active,
                    CASE WHEN i.original THEN i.bill_line_id ELSE o.item END AS item
             FROM items i LEFT JOIN originals o USING (order_id, account_id, taxes)
         )
         UPDATE purchase_deposit_item d SET source_item_id=s.item
         FROM sources s
         WHERE s.id=d.id AND s.item IS NOT NULL AND d.source_item_id IS NULL
           AND NOT EXISTS (SELECT 1 FROM sources u
                           WHERE u.order_id=s.order_id AND u.active AND u.item IS NULL)",
        &[],
    )
    .await?;
    Ok(())
}

#[methods(PurchaseOrder, addon = "purchase")]
impl PurchaseOrder {
    #[compute(
        depends = ["deposit_item_ids", "state", "deposit_item_ids.bill_line_id.price_total", "deposit_item_ids.bill_id.state", "deposit_item_ids.bill_id.amount_residual"],
        depends_context = ["uid", "allowed_company_ids"]
    )]
    async fn _compute_advance_amounts(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PurchaseOrder>,
    ) -> Result<()> {
        for (index, id) in this.as_records().rec_ids().iter().enumerate() {
            let balance = match id.as_real().or(id.origin()) {
                Some(order) => POLICY.balance(tx, this.env(), order.get(), false).await?,
                None => advance::Balance::default(),
            };
            out.set(index, PurchaseOrder::ADVANCE_INVOICED, balance.invoiced)?;
            out.set(index, PurchaseOrder::ADVANCE_PAID, balance.paid)?;
            out.set(index, PurchaseOrder::ADVANCE_DEDUCTED, balance.deducted)?;
            out.set(index, PurchaseOrder::ADVANCE_OPEN, balance.open())?;
        }
        Ok(())
    }
}

#[model(
    name = "purchase.deposit",
    description = "Register Vendor Deposit",
    kind = "transient",
    transient_max_age_seconds = 3600,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
struct PurchaseDeposit {
    #[field(
        many2one,
        comodel = "purchase.order",
        required = true,
        ondelete = "cascade",
        string = "Purchase Order"
    )]
    order_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "order_id.company_id",
        store = true,
        string = "Company"
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "order_id.currency_id",
        store = true,
        string = "Currency"
    )]
    currency_id: Option<RecId>,
    #[field(
        selection,
        selection = [
            ("percentage", "Deposit (percentage)"),
            ("fixed", "Deposit (fixed amount)"),
            ("regular", "Bill goods with deduction"),
        ],
        required = true,
        default = "percentage",
        string = "Method"
    )]
    method: Option<Arc<str>>,
    #[field(float, digits = (16, 2), default = 0, string = "Deposit (%)")]
    amount: Decimal,
    #[field(
        monetary,
        currency_field = "currency_id",
        default = 0,
        string = "Deposit (including tax)"
    )]
    fixed_amount: Decimal,
    /// Explicit confirmation applies only to this request.
    #[field(
        boolean,
        default = false,
        string = "Allow total advances above the order total"
    )]
    pub confirm_excess: bool,
    /// Optional, including an explicit zero to leave the whole advance open.
    #[field(boolean, default = false, string = "Change proportional deduction")]
    pub override_deduction: bool,
    /// Gross amount to use on the regular document.
    #[field(
        monetary,
        currency_field = "currency_id",
        default = 0,
        string = "Deduct (including tax)"
    )]
    pub deduction: Decimal,
}

#[methods(PurchaseOrder, addon = "purchase")]
impl PurchaseOrder {
    #[method]
    #[rpc(effect = read)]
    async fn action_register_deposit(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let order = this.as_records().ensure_one()?;
        crate::direct_bill::authorize_billing(tx, order).await?;
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window",
            "name": "Register Deposit",
            "res_model": "purchase.deposit",
            "target": "new",
            "views": [[false, "form"]],
            "context": {"default_order_id": order.int()?},
        }))))
    }
}

#[methods(PurchaseDeposit, addon = "purchase")]
impl PurchaseDeposit {
    #[method]
    #[rpc(effect = write)]
    async fn action_create_bill(
        this: &RecordSet<PurchaseDeposit>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let wizard = this.ensure_one()?;
        let request = wizard.as_records();
        request.check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        request.lock_for_update(tx, true).await?;
        if request.exists(tx).await?.is_empty() {
            return Err(Error::user("This deposit request has already been used."));
        }
        let order_id = wizard
            .get(tx, PurchaseDeposit::ORDER_ID)
            .await?
            .ok_or_else(|| Error::user("Select a purchase order."))?
            .get();
        let method = wizard
            .get(tx, PurchaseDeposit::METHOD)
            .await?
            .ok_or_else(|| Error::user("Select a deposit method."))?;
        let percentage = wizard.get(tx, PurchaseDeposit::AMOUNT).await?;
        let fixed = wizard.get(tx, PurchaseDeposit::FIXED_AMOUNT).await?;
        let confirmed = wizard.get(tx, PurchaseDeposit::CONFIRM_EXCESS).await?;
        let requested = if wizard.get(tx, PurchaseDeposit::OVERRIDE_DEDUCTION).await? {
            Some(wizard.get(tx, PurchaseDeposit::DEDUCTION).await?)
        } else {
            None
        };
        let order = this.env().records("purchase.order")?.browse([order_id])?;
        crate::direct_bill::authorize_billing(tx, &order).await?;
        authorize_fields(
            tx,
            &order,
            &[
                "state",
                "company_id",
                "currency_id",
                "partner_id",
                "amount_total",
                "name",
                "payment_term_id",
            ],
        )
        .await?;
        tx.savepoint(async |tx| {
            order.lock_for_update(tx, true).await?;
            if order.cell(tx, "state").await? != Cell::Str("purchase".into()) {
                return Err(Error::user("Confirm and approve the purchase order first."));
            }
            let Cell::Id(company) = order.cell(tx, "company_id").await? else {
                return Err(Error::validation("A purchase order requires a company."));
            };
            if !this.env().su()
                && !tx
                    .companies(this.env())
                    .await?
                    .iter()
                    .any(|c| c.get() == company)
            {
                return Err(Error::access("Select the purchase order company first."));
            }
            let env = this
                .env()
                .with_context_replaced(Context::new().with_company_id(company));
            let order = env.records("purchase.order")?.browse([order_id])?;
            request.unlink(tx).await?;
            if method.as_ref() == "regular" {
                return draft_or_open(tx, &order, BillRequest::Remaining, requested).await;
            }
            tx.execute(
                "UPDATE purchase_order SET write_date=write_date WHERE id=$1",
                &[&order_id],
            )
            .await?;
            let inc = advance::rounding(tx, &order).await?;
            let account = POLICY.account(tx, &env, company).await?;
            let balance = POLICY.balance(tx, &env, order_id, false).await?;
            let gross = balance.request(
                &inc,
                advance::total(tx, &order).await?,
                (method.as_ref() == "percentage").then_some(percentage),
                fixed,
                confirmed,
            )?;
            let portions = POLICY
                .deposit(tx, &env, order_id, account, &inc, gross)
                .await?;
            let items = portions
                .into_iter()
                .map(|part| Command::create(part.item("Vendor advance", false)))
                .collect::<Vec<_>>();
            let count = items.len();
            let bill = advance::document(tx, &order, "in_invoice", items, gross).await?;
            POLICY.reserve(tx, &order, bill, gross).await?;
            link(tx, company, order_id, bill, count, None).await?;
            document_action(tx, bill).await
        })
        .await
    }
}

fn deposit_item(company: i64, order: i64, bill: i64, item: i64, source: Option<i64>) -> RawVals {
    RawVals::new()
        .set_cell("source_item_id", source.map_or(Cell::Null, Cell::Id))
        .set_cell("company_id", Cell::Id(company))
        .set_cell("order_id", Cell::Id(order))
        .set_cell("bill_id", Cell::Id(bill))
        .set_cell("bill_line_id", Cell::Id(item))
}

/// Goods have already been matched by direct_bill::link_items. The remainder
/// must be exactly the newly generated product-less deposit items. Without `sources`
/// they are advances, each its own source.
pub(super) async fn link(
    tx: &mut Transaction,
    company: i64,
    order: i64,
    bill: i64,
    count: usize,
    sources: Option<advance::Sources>,
) -> Result<()> {
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT i.id FROM account_move_line i
         WHERE i.move_id=$1 AND i.display_type='product' AND i.product_id IS NULL
           AND NOT EXISTS (SELECT 1 FROM purchase_direct_bill_line k WHERE k.bill_line_id=i.id)
         ORDER BY i.id",
            &[&bill],
        )
        .await?;
    if rows.len() != count
        || count == 0
        || sources
            .as_ref()
            .is_some_and(|sources| sources.len() != count)
    {
        return Err(Error::invariant("The vendor bill lost its deposit items."));
    }
    let links = rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let item = row.try_get(0).map_err(decode)?;
            let source = sources.as_ref().map_or(Some(item), |sources| sources[i]);
            Ok(deposit_item(company, order, bill, item, source))
        })
        .collect::<Result<Vec<_>>>()?;
    save_links(tx, links, bill).await
}

async fn save_links(tx: &mut Transaction, links: Vec<RawVals>, bill: i64) -> Result<()> {
    // Only private source metadata is privileged. The bill is created as the caller.
    tx.env()
        .sudo(true)
        .without_default_overrides()
        .records("purchase.deposit.item")?
        .create(tx, links)
        .await?;
    tx.flush().await?;
    let linked = tx.env().records("account.move")?.browse([bill])?;
    tx.invalidate_records(&linked, Some(&["purchase_order_count"]))
        .await?;
    crate::line::invalidate_bill_comparisons(tx).await
}

pub(super) async fn reverse(
    tx: &mut Transaction,
    original: i64,
    refund: i64,
    pairs: &[(i64, i64)],
) -> Result<()> {
    let mut links = Vec::new();
    for row in tx
        .query(
            "SELECT company_id, order_id, bill_line_id, source_item_id
             FROM purchase_deposit_item WHERE bill_id=$1",
            &[&original],
        )
        .await?
    {
        let item: i64 = row.try_get(2).map_err(decode)?;
        if let Some((_, target)) = pairs.iter().find(|(id, _)| *id == item) {
            links.push(deposit_item(
                row.try_get(0).map_err(decode)?,
                row.try_get(1).map_err(decode)?,
                refund,
                *target,
                row.try_get(3).map_err(decode)?,
            ));
        }
    }
    if !links.is_empty() {
        save_links(tx, links, refund).await?;
    }
    Ok(())
}
