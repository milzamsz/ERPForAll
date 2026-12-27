// SPDX-License-Identifier: MIT OR Apache-2.0
//! Warehouse Buy replenishment (/016/080).
use erp_addon_product::{SellerInfo, SellerQuery};
use erp_addon_stock::orderpoint_ops::company_horizon_days;
use erp_addon_stock::{StockRule, StockWarehouseOrderpoint};
use erp_sdk::jobs::{StepArgs, StepOutcome};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use erp_sdk::{Context, ErrorKind, Operation};

/// Rules the hourly run handles in one transaction.
const BATCH: i64 = 20;

/// The rules that the hourly run orders: goods whose stock is counted and that may be purchased.
const DUE: &str = "SELECT p.company_id, p.id FROM stock_warehouse_orderpoint p
     JOIN res_company c ON c.id=p.company_id
     JOIN product_product pp ON pp.id=p.product_id
     JOIN product_template pt ON pt.id=pp.product_tmpl_id
     WHERE c.active AND p.active AND p.trigger='auto'
       AND pp.active AND pt.active AND pt.is_storable AND pt.purchase_ok
       AND (p.snoozed_until IS NULL
            OR p.snoozed_until < (transaction_timestamp() AT TIME ZONE c.tz)::date)
       AND (p.route_id IS NULL OR EXISTS (SELECT 1 FROM stock_rule r
            WHERE r.route_id=p.route_id AND r.action='buy' AND r.active))";

#[extend(StockRule, addon = "purchase_stock")]
struct PurchaseRule {
    #[field(selection, selection_add = [("buy", "Buy")], ondelete = [("buy","cascade")])]
    action: Option<Arc<str>>,
}

// Private workflow state. Caller-created orders and purchase lines retain ordinary model ACLs.
// The unique source prevents concurrent requests from attaching separate accepted RFQs.
#[model(
    name = "purchase.stock.replenishment.link",
    description = "Manual Replenishment Quotation Link",
    rec_name = "order_id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [("_orderpoint", "UNIQUE (orderpoint_id)", "A rule has one current replenishment quotation.")]
)]
struct ReplenishmentLink {
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict",
        index = true
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.warehouse.orderpoint",
        required = true,
        ondelete = "cascade"
    )]
    orderpoint_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "purchase.order",
        required = true,
        ondelete = "cascade"
    )]
    order_id: Option<RecId>,
}

fn db(err: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Could not read the replenishment configuration.").with_source(err)
}
async fn amount(tx: &mut Transaction, record: &Records, field: &str) -> Result<Decimal> {
    match record.cell(tx, field).await? {
        Cell::Decimal(v) => Ok(v),
        _ => Err(Error::validation(format!(
            "Replenishment needs a quantity in {field}."
        ))),
    }
}
async fn id(tx: &mut Transaction, record: &Records, field: &str) -> Result<i64> {
    match record.cell(tx, field).await? {
        Cell::Id(v) => Ok(v),
        _ => Err(Error::user(format!(
            "Select {field} on the replenishment configuration."
        ))),
    }
}

#[extend(StockWarehouseOrderpoint, addon = "purchase_stock")]
struct BuyOrderpoint {
    /// Why the last hourly run could not draft a quotation for this rule.
    #[field(text, readonly = true, copy = false, string = "Not Ordered")]
    replenish_error: Option<Arc<str>>,
}

#[methods(StockWarehouseOrderpoint, addon = "purchase_stock")]
impl BuyOrderpoint {
    /// A rule without a route buys, as Request Quotation does. Goods nobody ordered are no receipt.
    #[method(override)]
    async fn action_replenish(
        this: &RecordSet<StockWarehouseOrderpoint>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<Value> {
        let point = this.as_records();
        point.check_access(tx, Operation::Write).await?;
        if point.ensure_one()?.cell(tx, "route_id").await? == Cell::Null {
            return point.call(tx, "action_replenish_buy", ()).await;
        }
        sup.call(tx, point, ()).await
    }

    /// Create the vendor's draft quotation for a short Buy rule, or reopen its pending quotation.
    #[method]
    #[rpc(effect=write)]
    async fn action_replenish_buy(
        this: &RecordSet<StockWarehouseOrderpoint>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let point = this.as_records();
        point.ensure_one()?;
        point.check_access(tx, Operation::Read).await?;
        let action = tx
            .savepoint(async |tx| replenish(tx, point, false).await)
            .await?;
        set_error(tx, point, None).await?;
        Ok(action)
    }

    /// Draft the quotations of the rules with an automatic trigger, each on its own, so that one
    /// that cannot be ordered keeps its reason and does not hold the others back. A pending
    /// quotation of a rule is left as it is, and so is a quantity entered by hand while the stock
    /// meets the minimum: that one waits for its button.
    #[method(override)]
    async fn _replenish_due(
        this: &RecordSet<StockWarehouseOrderpoint>,
        tx: &mut Transaction,
        args: StepArgs,
        sup: Super,
    ) -> Result<StepOutcome> {
        // It admits the scheduler only.
        let _: StepOutcome = sup.call(tx, this.as_records(), (args.clone(),)).await?;
        let seen = |key: &str| {
            args.progress
                .as_ref()
                .and_then(|progress| progress[key].as_i64())
                .unwrap_or(0)
        };
        let mut last = (seen("company"), seen("rule"));
        tx.flush().await?;
        if last == (0, 0) {
            // A rule that left the run has no refusal any more.
            tx.execute(
                &format!(
                    "UPDATE stock_warehouse_orderpoint o SET replenish_error=NULL
                     WHERE o.replenish_error IS NOT NULL
                       AND NOT EXISTS (SELECT 1 FROM ({DUE}) due WHERE due.id=o.id)"
                ),
                &[],
            )
            .await?;
            tx.invalidate_model("stock.warehouse.orderpoint", Some(&["replenish_error"]))
                .await?;
        }
        let rows = tx
            .query(
                &format!(
                    "{DUE} AND (p.company_id,p.id)>($1::bigint,$2::bigint)
                     ORDER BY p.company_id,p.id LIMIT $3"
                ),
                &[&last.0, &last.1, &BATCH],
            )
            .await?;
        for row in &rows {
            last = (row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?);
            let point = this
                .env()
                .with_context_replaced(Context::new())
                .without_default_overrides()
                .with_context([("allowed_company_ids", Value::list([Value::Int(last.0)]))])
                .sudo(true)
                .records("stock.warehouse.orderpoint")?
                .browse([last.1])?;
            let ordered = tx
                .savepoint(async |tx| {
                    if amount(tx, &point, "qty_forecast").await?
                        < amount(tx, &point, "product_min_qty").await?
                    {
                        replenish(tx, &point, true).await?;
                    }
                    Ok(())
                })
                .await;
            let refusal = match ordered {
                Ok(()) => None,
                Err(error) if is_refusal(&error) => Some(error.message().to_owned()),
                Err(error) => return Err(error),
            };
            set_error(tx, &point, refusal.as_deref()).await?;
        }
        let progress = json!({"company": last.0, "rule": last.1});
        let handled = rows.len() as u64;
        Ok(if rows.len() as i64 == BATCH {
            StepOutcome::more(progress, handled, None)
        } else {
            StepOutcome::done(progress, handled)
        })
    }
}

/// What concerns one rule. Transaction retries and system failures belong to the whole run.
fn is_refusal(error: &Error) -> bool {
    !error.retries_transaction()
        && matches!(
            error.kind(),
            ErrorKind::UserError
                | ErrorKind::Validation
                | ErrorKind::Access
                | ErrorKind::AccessDenied
                | ErrorKind::Missing
        )
}

/// Keep or clear why the hourly run could not order the rule.
async fn set_error(tx: &mut Transaction, point: &Records, reason: Option<&str>) -> Result<()> {
    tx.execute(
        "UPDATE stock_warehouse_orderpoint SET replenish_error=$2
         WHERE id=ANY($1) AND replenish_error IS DISTINCT FROM $2",
        &[&point.ids(), &reason],
    )
    .await?;
    tx.invalidate_records(point, Some(&["replenish_error"]))
        .await
}

/// Whether goods of the confirmed `order` for the rule `point` are still on their way and due after
/// the days its forecast looks ahead. A quantity entered by hand is wanted on top of them.
async fn arrives_later(tx: &mut Transaction, point: i64, order: i64, company: i64) -> Result<bool> {
    let horizon = company_horizon_days(tx, company).await?;
    // The receipts, their backorders and the warehouse steps behind them.
    Ok(!tx
        .query(
            "WITH RECURSIVE incoming(id) AS (
                 SELECT m.id FROM purchase_order_line l
                 JOIN purchase_stock_receipt_move_link ml ON ml.purchase_line_id=l.id
                 JOIN stock_move m ON m.id=ml.move_id OR m.backorder_root_move_id=ml.move_id
                 WHERE l.order_id=$2
                 UNION
                 SELECT r.move_dest_id FROM incoming i
                 JOIN stock_move_move_rel r ON r.move_orig_id=i.id
             )
             SELECT 1 FROM incoming JOIN stock_move m ON m.id=incoming.id
             JOIN stock_warehouse_orderpoint p ON p.product_id=m.product_id
             WHERE p.id=$1 AND COALESCE(p.qty_to_order_manual,0)<=0
               AND m.state NOT IN ('draft','done','cancel')
               AND m.date > (now() AT TIME ZONE 'UTC') + ($3::int8 * INTERVAL '1 day')
             LIMIT 1",
            &[&point, &order, &horizon],
        )
        .await?
        .is_empty())
}

/// Draft the quotation of `point`, or open its pending one. An order that arrives after the
/// horizon is pending too: the forecast does not count it yet. A `scheduled` quotation has no buyer
/// yet: the account of the hourly run is nobody's colleague.
async fn replenish(tx: &mut Transaction, point: &Records, scheduled: bool) -> Result<Value> {
    tx.flush().await?;
    let point_id = point.ensure_one()?.int()?;
    // An explicit duplicate click waits for the first decision. Under repeatable read,
    // a conflicting private-link write retries through the normal transaction runner.
    if tx
        .query(
            "SELECT id FROM stock_warehouse_orderpoint WHERE id=$1 FOR NO KEY UPDATE",
            &[&point_id],
        )
        .await?
        .is_empty()
    {
        return Err(Error::user("The reordering rule is no longer available."));
    }
    let company = id(tx, point, "company_id").await?;
    let caller = point.env();
    if !caller.su()
        && !tx
            .companies(caller)
            .await?
            .iter()
            .any(|c| c.get() == company)
    {
        return Err(Error::access("Select the reordering rule's company."));
    }
    let env = caller.with_company(company)?;
    let orders = env.records("purchase.order")?;
    orders.check_access(tx, Operation::Create).await?;
    env.records("purchase.order.line")?
        .check_access(tx, Operation::Create)
        .await?;
    if point.cell(tx, "active").await? != Cell::Bool(true) {
        return Err(Error::user("Choose an active reordering rule."));
    }
    let links=tx.query("SELECT order_id FROM purchase_stock_replenishment_link WHERE orderpoint_id=$1 AND company_id=$2",&[&point_id,&company]).await?;
    if let Some(link) = links.first() {
        let order: i64 = link.try_get(0).map_err(db)?;
        let old = orders.browse([order])?;
        if matches!(old.cell(tx,"state").await?,Cell::Str(ref state) if matches!(state.as_ref(),"draft"|"sent"|"to approve"))
            || arrives_later(tx, point_id, order, company).await?
        {
            return open_rfq(tx, &old).await;
        }
    }
    let stock = id(tx, point, "location_id").await?;
    let wh = id(tx, point, "warehouse_id").await?;
    let default_route = crate::buy_route::canonical(tx)
        .await?
        .ok_or_else(|| Error::invariant("The installed Buy route is missing."))?;
    let route = match point.cell(tx, "route_id").await? {
        Cell::Null => default_route.id,
        Cell::Id(route) => route,
        _ => return Err(Error::invariant("Invalid route on the reordering rule.")),
    };
    const ADVANCED_ROUTES: &str = "stock.group_adv_location";
    if route != default_route.id
        && (!erp_addon_base::feature_gate::group_enabled(tx, ADVANCED_ROUTES).await?
            || (!env.su() && !tx.has_group(&env, ADVANCED_ROUTES).await?))
    {
        return Err(Error::access(
            "Enable Advanced Routes in Inventory settings to replenish using a custom Buy route.",
        ));
    }
    warehouse_buy_route(tx, &env, company, wh, stock, route).await?;
    let product = id(tx, point, "product_id").await?;
    let unit = id(
        tx,
        &env.records("product.product")?.browse([product])?,
        "uom_id",
    )
    .await?;
    // The quantity the rule shows, read again under its lock.
    tx.invalidate_records(point, Some(&["qty_to_order"]))
        .await?;
    let qty = amount(tx, point, "qty_to_order").await?;
    if qty <= Decimal::ZERO {
        return Err(Error::user(
            "Stock already meets this rule's minimum. No request for quotation is needed.",
        ));
    }
    let product_record = env.records("product.product")?.browse([product])?;
    if product_record.cell(tx, "type").await? != Cell::Str("consu".into()) {
        return Err(Error::user(
            "Only stockable goods can be replenished through a direct Buy rule.",
        ));
    }
    let query = SellerQuery::default()
        .with_quantity(Some(qty))
        .with_unit(unit)?;
    let vendor: Option<SellerInfo> = product_record
        .call(tx, "_select_seller_exact", (query,))
        .await?;
    let vendor = vendor.ok_or_else(|| {
        Error::user("No eligible vendor price covers this product, quantity and company.")
    })?;
    let Some(Value::Int(partner)) = vendor.values().get("partner_id") else {
        return Err(Error::invariant(
            "The selected vendor price is missing its supplier.",
        ));
    };
    let line = RawVals::new()
        .set_cell("product_id", Cell::Id(product))
        .set_cell("uom_id", Cell::Id(unit))
        .set_cell("product_qty", Cell::Decimal(qty));
    let mut vals = RawVals::new()
        .set_cell("partner_id", Cell::Id(*partner))
        .set_cell("company_id", Cell::Id(company))
        .set_cell("warehouse_id", Cell::Id(wh))
        .set_cell("origin", point.cell(tx, "name").await?)
        .set_commands("order_line", [Command::Create(line)]);
    if scheduled {
        vals.insert("user_id".into(), Cell::Null);
    }
    let order = orders.create(tx, vec![vals]).await?;
    let order_id = order.ensure_one()?.int()?;
    tx.execute("INSERT INTO purchase_stock_replenishment_link (company_id,orderpoint_id,order_id) VALUES ($1,$2,$3) ON CONFLICT (orderpoint_id) DO UPDATE SET order_id=EXCLUDED.order_id,company_id=EXCLUDED.company_id",&[&company,&point_id,&order_id]).await?;
    // Only consume the one-shot quantity after the caller created the RFQ. Buyers
    // need read access to the rule, but must not be able to change its limits.
    point
        .with_env(point.env().sudo(true))
        .write(
            tx,
            RawVals::new().set_cell("qty_to_order_manual", Cell::Decimal(Decimal::ZERO)),
        )
        .await?;
    open_rfq(tx, &order).await
}

async fn warehouse_buy_route(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    warehouse: i64,
    stock: i64,
    route: i64,
) -> Result<()> {
    let wh = env.records("stock.warehouse")?.browse([warehouse])?;
    wh.check_access(tx, Operation::Read).await?;
    let operation = id(tx, &wh, "in_type_id").await?;
    if wh.cell(tx, "active").await? != Cell::Bool(true)
        || id(tx, &wh, "lot_stock_id").await? != stock
        || id(tx, &wh, "company_id").await? != company
    {
        return Err(Error::user(
            "Choose the stock location of an active receiving warehouse.",
        ));
    }
    let Cell::Str(policy) = wh.cell(tx, "reception_steps").await? else {
        return Err(Error::user("Set the receiving steps on the warehouse."));
    };
    let dock = if policy.as_ref() == "one_step" {
        stock
    } else {
        id(tx, &wh, "wh_input_stock_loc_id").await?
    };
    erp_addon_stock::trade_steps::resolve(
        tx,
        warehouse,
        company,
        erp_addon_stock::trade_steps::Direction::Incoming,
        &policy,
        stock,
        dock,
    )
    .await?;
    let incoming = env.records("stock.picking.type")?.browse([operation])?;
    if incoming.cell(tx, "active").await? != Cell::Bool(true)
        || incoming.cell(tx, "code").await? != Cell::Str("incoming".into())
        || id(tx, &incoming, "default_location_dest_id").await? != dock
    {
        return Err(Error::user(
            "Configure this warehouse's incoming operation for its receiving steps.",
        ));
    }
    let supplier = id(tx, &incoming, "default_location_src_id").await?;
    let source = env.records("stock.location")?.browse([supplier])?;
    if id(tx, &incoming, "company_id").await? != company
        || source.cell(tx, "usage").await? != Cell::Str("supplier".into())
    {
        return Err(Error::user(
            "Configure a supplier source on this company's receiving operation.",
        ));
    }
    let route_record = env.records("stock.route")?.browse([route])?;
    if matches!(route_record.cell(tx,"company_id").await?,Cell::Id(c) if c != company) {
        return Err(Error::access("The Buy route belongs to another company."));
    }
    let active = route_record.cell(tx, "active").await?;
    let rules = env.records("stock.rule")?;
    let owner = Domain::field("company_id")?;
    let d = Domain::field("route_id")?.eq(route)
        & Domain::field("active")?.eq(true)
        & Domain::field("location_dest_id")?.eq(stock)
        & (owner.eq(company) | owner.eq(false));
    let all = env
        .sudo(true)
        .records("stock.rule")?
        .search_count(tx, &d, Some(2))
        .await?;
    let visible = rules.search_count(tx, &d, Some(2)).await?;
    if visible != all {
        return Err(Error::access(
            "Complete access to this route's receiving rules is required.",
        ));
    }
    if all != 1 {
        return Err(Error::user(
            "The selected route needs one active rule for this stock location.",
        ));
    }
    let matched = rules.search(tx, &d).await?;
    if active != Cell::Bool(true)
        || matched.len() != 1
        || matched.cell(tx, "action").await? != Cell::Str("buy".into())
        || id(tx, &matched, "picking_type_id").await? != operation
        || matches!(matched.cell(tx,"location_src_id").await?,Cell::Id(loc) if loc != supplier)
        || matches!(matched.cell(tx,"warehouse_id").await?,Cell::Id(wh) if wh != warehouse)
        || matched.cell(tx, "partner_address_id").await? != Cell::Null
    {
        return Err(Error::user(
            "Configure one active Buy rule on the selected route for this warehouse's receiving operation and stock location.",
        ));
    }
    if let Cell::Id(owner) = matched.cell(tx, "company_id").await?
        && owner != company
    {
        return Err(Error::access("The Buy rule belongs to another company."));
    }
    Ok(())
}

async fn open_rfq(tx: &mut Transaction, order: &Records) -> Result<Value> {
    order.check_access(tx, Operation::Read).await?;
    let rows=tx.query("SELECT res_id FROM ir_model_data WHERE module='purchase' AND name='purchase_order_form' AND model='ir.ui.view'",&[]).await?;
    let [row] = rows.as_slice() else {
        return Err(Error::invariant("The purchase order form is missing."));
    };
    let view: i64 = row.try_get(0).map_err(db)?;
    Ok(Value::Json(Arc::new(
        json!({"type":"ir.actions.act_window","name":"Request for Quotation","res_model":"purchase.order","res_id":order.ensure_one()?.int()?,"views":[[view,"form"]],"target":"new"}),
    )))
}
