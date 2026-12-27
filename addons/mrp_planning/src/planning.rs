// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{decode, engine::*, models::*, planner, scoped};
use erp_sdk::{Command, Operation, prelude::*, serde_json::json};
use std::collections::{BTreeMap, BTreeSet};

const SUPPLY_RULES: &str = "SELECT id,product_id,sourcing,vendor_id,lead_days,lot_multiple,safety_stock FROM mrp_supply_rule WHERE warehouse_id=$1 AND company_id=$2";

const PUBLISHED_REVISIONS: &str = "SELECT id,product_id,quantity,effective_from,effective_to FROM mrp_bom WHERE company_id=$1 AND state='published'";

const BILL_LINES: &str = "SELECT l.id,l.bom_id,l.product_id,l.quantity,l.basis,l.phantom_bom_id,l.role
        FROM mrp_bom_line l JOIN mrp_bom b ON b.id=l.bom_id
        WHERE b.company_id=$1 AND b.state='published' AND l.role IN ('component','by_product','co_product') ORDER BY l.id";

// The forecast of a finished week is no demand any more: what was sold has left the stock.
const WEEKLY_FORECAST: &str = "SELECT id,product_id,period_start,quantity FROM mrp_forecast WHERE warehouse_id=$1 AND company_id=$2 AND period_start<=$4 AND period_start + 6 >= greatest($3,$6::date) AND ($5::bigint[] IS NULL OR product_id=ANY($5))";

const OPENING_STOCK: &str = "SELECT q.id,q.product_id,q.quantity FROM stock_quant q JOIN stock_location l ON l.id=q.location_id WHERE q.company_id=$1 AND l.warehouse_id=$2 AND l.usage='internal' AND q.owner_id IS NULL AND q.product_id=ANY($3) AND q.quantity<>0";

const FIRM_PRODUCTION: &str = "SELECT m.id,m.product_id,m.role,m.planned_qty-m.done_qty,p.id,p.name,
        CASE WHEN m.role='component' THEN coalesce((w.planned_start AT TIME ZONE 'UTC' AT TIME ZONE c.tz)::date,(p.scheduled_date AT TIME ZONE 'UTC' AT TIME ZONE c.tz)::date,$3)
             ELSE coalesce((w.planned_end AT TIME ZONE 'UTC' AT TIME ZONE c.tz)::date,pr.need_date,(p.scheduled_date AT TIME ZONE 'UTC' AT TIME ZONE c.tz)::date,$3) END
        FROM mrp_material m JOIN mrp_production p ON p.id=m.production_id JOIN res_company c ON c.id=p.company_id
        LEFT JOIN mrp_workorder w ON w.id=m.workorder_id LEFT JOIN mrp_supply_proposal pr ON pr.production_id=p.id
        WHERE p.company_id=$1 AND p.warehouse_id=$2 AND p.state IN ('released','progress') AND m.planned_qty>m.done_qty AND m.role<>'intermediate' AND m.product_id=ANY($4)";

const APPROVED_DRAFT_ORDERS: &str =
    "SELECT p.id,p.product_id,p.quantity,p.bom_id,pr.source,schedule.start_day+(pr.need_date-pr.start_date),
            schedule.start_day,pr.source_model,pr.source_record,pr.id
     FROM mrp_supply_proposal pr JOIN mrp_production p ON p.id=pr.production_id JOIN res_company c ON c.id=p.company_id
     CROSS JOIN LATERAL (SELECT coalesce((p.scheduled_date AT TIME ZONE 'UTC' AT TIME ZONE c.tz)::date,pr.start_date) AS start_day) schedule
     WHERE pr.plan_id=$1 AND p.state='draft' AND schedule.start_day <= $2
       AND EXISTS(SELECT FROM mrp_plan plan WHERE plan.id=pr.plan_id AND plan.warehouse_id=p.warehouse_id AND plan.company_id=p.company_id)";

const APPROVED_QUOTATIONS: &str =
    "SELECT l.product_id,l.product_uom_qty,promise.day,pr.id
     FROM mrp_supply_proposal pr JOIN purchase_order o ON o.id=pr.purchase_id
     JOIN res_company c ON c.id=o.company_id JOIN purchase_order_line l ON l.order_id=o.id AND l.product_id=pr.product_id
     CROSS JOIN LATERAL (SELECT coalesce((l.date_planned AT TIME ZONE 'UTC' AT TIME ZONE c.tz)::date,pr.need_date) AS day) promise
     WHERE pr.plan_id=$1 AND o.company_id=pr.company_id AND o.state IN ('draft','sent','to approve') AND promise.day<=$2
       AND (o.warehouse_id IS NULL OR o.warehouse_id=(SELECT warehouse_id FROM mrp_plan WHERE id=pr.plan_id))
       AND ($3::bigint[] IS NULL OR l.product_id=ANY($3))";

const MISSING_WEEKS: &str = "SELECT r.product_id,w.day::date AS day FROM mrp_supply_rule r
            CROSS JOIN generate_series(date_trunc('week',$3::date)::timestamp,$4::date::timestamp,interval '1 week') w(day)
            WHERE r.warehouse_id=$1 AND r.company_id=$2 AND NOT EXISTS
             (SELECT FROM mrp_forecast f WHERE f.warehouse_id=r.warehouse_id AND f.product_id=r.product_id AND f.period_start=w.day::date)
            ORDER BY r.product_id,w.day";

const INSERT_PROPOSAL: &str = "INSERT INTO mrp_supply_proposal(plan_id,company_id,product_id,need_date,start_date,quantity,sourcing,source,source_model,source_record,bom_id,vendor_id,state,create_uid,write_uid,create_date,write_date)
                VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,'proposed',$13,$13,now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC') RETURNING id";

// A proposal that waited beyond its start is approved with today's dates.
const CURRENT_PROPOSAL: &str =
    "SELECT pr.product_id,greatest(pr.need_date,$4::date),greatest(pr.start_date,$4::date),pr.quantity,pr.bom_id,pr.vendor_id,pr.state,
                pr.production_id,pr.purchase_id,pr.source_model,pr.source_record,pr.source,
                (greatest(pr.start_date,$4::date)::timestamp AT TIME ZONE c.tz) AT TIME ZONE 'UTC',
                (greatest(pr.need_date,$4::date)::timestamp AT TIME ZONE c.tz) AT TIME ZONE 'UTC'
            FROM mrp_supply_proposal pr JOIN res_company c ON c.id=pr.company_id
            WHERE pr.id=$1 AND pr.plan_id=$2 AND pr.company_id=$3 FOR UPDATE OF pr";

const LINK_SUPPLY: &str = "UPDATE mrp_supply_proposal SET state='approved',production_id=$2,purchase_id=$3,need_date=$5,start_date=$6,write_uid=$4,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1";

pub(super) struct Scope {
    pub plan: i64,
    pub company: i64,
    pub warehouse: i64,
    pub start: Date,
    pub end: Date,
    pub today: Date,
}
async fn scope(env: &Env, tx: &mut Transaction, id: i64) -> Result<Scope> {
    env.records("mrp.plan")?
        .browse([id])?
        .check_access(tx, Operation::Write)
        .await?;
    let rows = tx
        .query(
            "UPDATE mrp_plan p SET name=p.name FROM res_company c WHERE p.id=$1 AND c.id=p.company_id
             RETURNING p.company_id,p.warehouse_id,p.date_from,p.date_to,(CURRENT_TIMESTAMP AT TIME ZONE coalesce(nullif(c.tz,''),'UTC'))::date",
            &[&id],
        )
        .await?;
    let r = rows
        .first()
        .ok_or_else(|| Error::missing("Warehouse plan no longer exists."))?;
    Ok(Scope {
        plan: id,
        company: r.try_get(0).map_err(decode)?,
        warehouse: r.try_get(1).map_err(decode)?,
        start: r.try_get(2).map_err(decode)?,
        end: r.try_get(3).map_err(decode)?,
        today: r.try_get(4).map_err(decode)?,
    })
}

pub(super) type Visibility = BTreeMap<&'static str, BTreeSet<i64>>;
pub(super) async fn check_visibility(
    env: &Env,
    tx: &mut Transaction,
    models: Visibility,
) -> Result<()> {
    for (model, ids) in models {
        let ids: Vec<_> = ids.into_iter().collect();
        for chunk in ids.chunks(512) {
            env.records(model)?
                .browse(chunk.iter().copied())?
                .check_access(tx, Operation::Read)
                .await?;
        }
    }
    Ok(())
}

const MOVEMENTS: &str =
    "SELECT m.id,m.product_id,m.product_qty,m.quantity_product_uom,m.state,src.warehouse_id,dst.warehouse_id,
            schedule.day,(s.id IS NOT NULL AND dst.usage='customer') AS sale,src.usage,dst.usage
     FROM stock_move m JOIN stock_location src ON src.id=m.location_id JOIN stock_location dst ON dst.id=m.location_dest_id
     JOIN res_company c ON c.id=m.company_id
     LEFT JOIN sale_stock_delivery_move_link s ON s.move_id=coalesce(m.backorder_root_move_id,m.id) AND s.company_id=m.company_id
     CROSS JOIN LATERAL (SELECT ((CASE WHEN dst.warehouse_id=$2 AND dst.usage='internal' THEN m.date
                                      ELSE coalesce(m.date_deadline,m.date) END) AT TIME ZONE 'UTC' AT TIME ZONE c.tz)::date AS day) schedule
     WHERE m.company_id=$1 AND (src.warehouse_id=$2 OR dst.warehouse_id=$2) AND m.product_id=ANY($5) AND m.state NOT IN ('draft','cancel')
       AND schedule.day <= $4 AND (m.state<>'done' OR (s.id IS NOT NULL AND schedule.day >= date_trunc('week',$3::date)::date))";

fn add(
    map: &mut BTreeMap<(Product, Day), Decimal>,
    key: (Product, Day),
    amount: Decimal,
) -> Result<()> {
    let v = map.entry(key).or_default();
    *v = v
        .checked_add(amount)
        .ok_or_else(|| Error::validation("Forecast quantity overflow."))?;
    Ok(())
}

fn source_model(name: &str) -> Result<&'static str> {
    match name {
        "stock.move" => Ok("stock.move"),
        "mrp.forecast" => Ok("mrp.forecast"),
        "mrp.production" => Ok("mrp.production"),
        _ => Err(Error::validation("Unsupported planning source.")),
    }
}

fn need(
    input: &mut Inputs,
    p: Product,
    d: Date,
    qty: Decimal,
    model: &'static str,
    id: i64,
    label: String,
) {
    if qty > Decimal::ZERO {
        input.needs.entry(p).or_default().push(Demand {
            day: d.days(),
            qty,
            origin: Origin {
                model,
                record: id,
                path: label,
            },
        });
    }
}

// Use finished, owned stock as the opening balance: outstanding moves below account for their
// full demand including reserved units. Subtracting reservations here would double-count them.
pub(super) async fn inputs(
    env: &Env,
    tx: &mut Transaction,
    s: &Scope,
    selected: Option<&[Product]>,
) -> Result<Inputs> {
    tx.flush().await?;
    let digits = env
        .records("decimal.precision")?
        .call(tx, "_precision_get", ("Product Unit".to_owned(),))
        .await?;
    let mut x = Inputs {
        today: s.today.days(),
        digits,
        ..Inputs::default()
    };
    let mut access = Visibility::new();
    // A grid read does not generate suggestions or require sourcing parameters.
    let rules = if selected.is_some() {
        Vec::new()
    } else {
        tx.query(SUPPLY_RULES, &[&s.warehouse, &s.company]).await?
    };
    for r in rules {
        access
            .entry("mrp.supply.rule")
            .or_default()
            .insert(r.try_get(0).map_err(decode)?);
        let vendor = if r.try_get::<_, &str>(2).map_err(decode)? == "buy" {
            Some(r.try_get(3).map_err(decode)?)
        } else {
            None
        };
        x.rules.insert(
            r.try_get(1).map_err(decode)?,
            Rule {
                lead: r.try_get(4).map_err(decode)?,
                lot: r.try_get(5).map_err(decode)?,
                safety: r.try_get(6).map_err(decode)?,
                vendor,
            },
        );
    }
    let approved_orders = tx.query(APPROVED_DRAFT_ORDERS, &[&s.plan, &s.end]).await?;
    // Only committed draft manufacturing orders need their recipes exploded in the grid.
    let need_recipes = selected.is_none() || !approved_orders.is_empty();
    let revisions = if need_recipes {
        tx.query(PUBLISHED_REVISIONS, &[&s.company]).await?
    } else {
        Vec::new()
    };
    for r in revisions {
        let id = r.try_get(0).map_err(decode)?;
        access.entry("mrp.bom").or_default().insert(id);
        x.revisions.insert(
            id,
            Revision {
                product: r.try_get(1).map_err(decode)?,
                batch: r.try_get(2).map_err(decode)?,
                from: r
                    .try_get::<_, Option<Date>>(3)
                    .map_err(decode)?
                    .map(Date::days),
                through: r
                    .try_get::<_, Option<Date>>(4)
                    .map_err(decode)?
                    .map(Date::days),
                lines: Vec::new(),
                secondary: Vec::new(),
            },
        );
    }
    let lines = if need_recipes {
        tx.query(BILL_LINES, &[&s.company]).await?
    } else {
        Vec::new()
    };
    for r in lines {
        access
            .entry("mrp.bom.line")
            .or_default()
            .insert(r.try_get(0).map_err(decode)?);
        let id: i64 = r.try_get(1).map_err(decode)?;
        let rev = x
            .revisions
            .get_mut(&id)
            .ok_or_else(|| Error::invariant("Missing bill of materials."))?;
        let line = Ingredient {
            product: r.try_get(2).map_err(decode)?,
            qty: r.try_get(3).map_err(decode)?,
            fixed: r.try_get::<_, &str>(4).map_err(decode)? == "fixed",
            phantom: r.try_get(5).map_err(decode)?,
        };
        if r.try_get::<_, &str>(6).map_err(decode)? == "component" {
            rev.lines.push(line);
        } else {
            rev.secondary.push(line);
        }
    }
    let mut planned_products: BTreeSet<i64> = x.rules.keys().copied().collect();
    for bom in x.revisions.values() {
        planned_products.extend(bom.lines.iter().chain(&bom.secondary).map(|l| l.product));
    }
    let forecasts = tx
        .query(
            WEEKLY_FORECAST,
            &[
                &s.warehouse,
                &s.company,
                &s.start,
                &s.end,
                &selected,
                &s.today,
            ],
        )
        .await?;
    for f in &forecasts {
        planned_products.insert(f.try_get(1).map_err(decode)?);
    }
    let skus: Vec<_> = selected.map_or_else(
        || planned_products.into_iter().collect(),
        <[Product]>::to_vec,
    );
    for r in tx
        .query(OPENING_STOCK, &[&s.company, &s.warehouse, &skus])
        .await?
    {
        access
            .entry("stock.quant")
            .or_default()
            .insert(r.try_get(0).map_err(decode)?);
        let bal = x.balances.entry(r.try_get(1).map_err(decode)?).or_default();
        *bal = bal
            .checked_add(r.try_get(2).map_err(decode)?)
            .ok_or_else(|| Error::validation("Stock quantity overflow."))?;
    }
    let mut sales = BTreeMap::new();
    for r in tx
        .query(
            MOVEMENTS,
            &[&s.company, &s.warehouse, &s.start, &s.end, &skus],
        )
        .await?
    {
        let product = r.try_get(1).map_err(decode)?;
        let id = r.try_get(0).map_err(decode)?;
        let state = r.try_get::<_, &str>(4).map_err(decode)?;
        let qty: Decimal = if state == "done" {
            r.try_get(3)
        } else {
            r.try_get(2)
        }
        .map_err(decode)?;
        let original_day: Date = r.try_get(7).map_err(decode)?;
        let day = original_day.max(s.start);
        let source = r.try_get::<_, Option<i64>>(5).map_err(decode)? == Some(s.warehouse)
            && r.try_get::<_, &str>(9).map_err(decode)? == "internal";
        let destination = r.try_get::<_, Option<i64>>(6).map_err(decode)? == Some(s.warehouse)
            && r.try_get::<_, &str>(10).map_err(decode)? == "internal";
        if source == destination {
            continue;
        }
        access.entry("stock.move").or_default().insert(id);
        if source && r.try_get::<_, bool>(8).map_err(decode)? {
            let monday = week_start(original_day.days());
            add(&mut sales, (product, monday), qty)?;
        }
        if state != "done" {
            if destination {
                x.receipts
                    .entry(product)
                    .or_default()
                    .push((day.days(), qty));
            } else {
                need(
                    &mut x,
                    product,
                    day,
                    qty,
                    "stock.move",
                    id,
                    format!("Stock move #{id}"),
                );
            }
        }
    }
    for f in forecasts {
        let id = f.try_get(0).map_err(decode)?;
        let product = f.try_get(1).map_err(decode)?;
        access.entry("mrp.forecast").or_default().insert(id);
        let day: Date = f.try_get(2).map_err(decode)?;
        let residual = forecast_remaining(
            f.try_get(3).map_err(decode)?,
            sales
                .get(&(product, day.days()))
                .copied()
                .unwrap_or_default(),
        )?;
        need(
            &mut x,
            product,
            day.max(s.start),
            residual,
            "mrp.forecast",
            id,
            format!("Forecast week {day}"),
        );
    }
    // A released MO has material snapshots, but stock moves are posted only when the operator
    // transacts. Its remaining material and expected outputs therefore enter independently.
    for r in tx
        .query(
            FIRM_PRODUCTION,
            &[&s.company, &s.warehouse, &s.start, &skus],
        )
        .await?
    {
        let p = r.try_get(1).map_err(decode)?;
        let day = r.try_get::<_, Date>(6).map_err(decode)?.max(s.start);
        if day > s.end {
            continue;
        }
        access
            .entry("mrp.material")
            .or_default()
            .insert(r.try_get(0).map_err(decode)?);
        let production = r.try_get(4).map_err(decode)?;
        access
            .entry("mrp.production")
            .or_default()
            .insert(production);
        let quantity = r.try_get(3).map_err(decode)?;
        if r.try_get::<_, &str>(2).map_err(decode)? == "component" {
            need(
                &mut x,
                p,
                day,
                quantity,
                "mrp.production",
                production,
                r.try_get(5).map_err(decode)?,
            );
        } else {
            x.receipts
                .entry(p)
                .or_default()
                .push((day.days(), quantity));
        }
    }
    // An approved draft MO or RFQ is already a planner commitment. Once released or received,
    // the quantities above take over; counting both would hide shortages on the next run.
    for r in approved_orders {
        access
            .entry("mrp.supply.proposal")
            .or_default()
            .insert(r.try_get(9).map_err(decode)?);
        let order = r.try_get(0).map_err(decode)?;
        access.entry("mrp.production").or_default().insert(order);
        let product = r.try_get(1).map_err(decode)?;
        let qty = r.try_get(2).map_err(decode)?;
        let due = r.try_get::<_, Date>(5).map_err(decode)?.max(s.start);
        x.receipts
            .entry(product)
            .or_default()
            .push((due.days(), qty));
        let start = r.try_get::<_, Date>(6).map_err(decode)?;
        let source = source_model(r.try_get(7).map_err(decode)?)?;
        let source_record: i64 = r.try_get(8).map_err(decode)?;
        let parent_path: &str = r.try_get(4).map_err(decode)?;
        let revision = r.try_get(3).map_err(decode)?;
        for (output, amount) in x.secondary_outputs(revision, qty)? {
            x.receipts
                .entry(output)
                .or_default()
                .push((due.days(), amount));
        }
        for (component, amount) in x.ingredients(revision, qty, start.days())? {
            // Approving a parent MO preserves the children's existing demand trace. A planner
            // can approve those proposals from the same run while their quantities and dates hold.
            need(
                &mut x,
                component,
                start,
                amount,
                source,
                source_record,
                format!("{parent_path} → make #{product}"),
            );
        }
    }
    // Planners need no purchase rights for this: only the quantity and date of supply that came
    // from their own proposals enter the plan.
    for r in tx
        .query(APPROVED_QUOTATIONS, &[&s.plan, &s.end, &selected])
        .await?
    {
        access
            .entry("mrp.supply.proposal")
            .or_default()
            .insert(r.try_get(3).map_err(decode)?);
        x.receipts
            .entry(r.try_get(0).map_err(decode)?)
            .or_default()
            .push((
                r.try_get::<_, Date>(2).map_err(decode)?.days(),
                r.try_get(1).map_err(decode)?,
            ));
    }
    check_visibility(env, tx, access).await?;
    Ok(x)
}

pub(super) fn list_action(
    name: &str,
    model: &str,
    modes: &[&str],
    domain: erp_sdk::serde_json::Value,
    context: erp_sdk::serde_json::Value,
) -> Value {
    let views: Vec<_> = modes.iter().map(|m| json!([false, m])).collect();
    Value::Json(Arc::new(
        json!({"type":"ir.actions.act_window","name":name,"target":"current","res_model":model,"views":views,"domain":domain,"context":context}),
    ))
}
fn open_form(name: &str, model: &str, id: i64) -> Value {
    Value::Json(Arc::new(
        json!({"type":"ir.actions.act_window","name":name,"res_model":model,"target":"current","views":[[false,"form"]],"res_id":id}),
    ))
}

#[methods(MrpPlan, addon = "mrp_planning")]
impl MrpPlan {
    #[method(override)]
    async fn write(
        this: &RecordSet<MrpPlan>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("warehouse_id") {
            return Err(Error::validation(
                "A saved plan belongs to its original warehouse.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_supply_rules(this: &RecordSet<MrpPlan>, tx: &mut Transaction) -> Result<Value> {
        planner(this.as_records(), tx).await?;
        let Cell::Id(warehouse) = this.as_records().cell(tx, "warehouse_id").await? else {
            return Err(Error::validation(
                "Choose a warehouse before configuring supply.",
            ));
        };
        Ok(list_action(
            "Forecast Products and Supply Rules",
            "mrp.supply.rule",
            &["list", "form"],
            json!([["warehouse_id", "=", warehouse]]),
            json!({"default_warehouse_id":warehouse}),
        ))
    }

    #[method]
    #[rpc(effect=write)]
    async fn action_prepare_forecast(
        this: &RecordSet<MrpPlan>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        tx.savepoint(async move |tx| {
        let id = planner(this.as_records(), tx).await?;
        let s = scope(this.env(), tx, id).await?;
        let env = scoped(this.env(), s.company)?;
        let records = env.records("mrp.forecast")?;
        records.check_access(tx, Operation::Create).await?;
        let rules = tx
            .query(
                "SELECT id FROM mrp_supply_rule WHERE warehouse_id=$1 AND company_id=$2",
                &[&s.warehouse, &s.company],
            )
            .await?;
        if rules.is_empty() {
            return Err(Error::user(
                "Open Forecast Products and add a supply rule at this warehouse, then prepare the weekly forecast.",
            ));
        }
        let mut visible = Visibility::new();
        for rule in rules {
            visible
                .entry("mrp.supply.rule")
                .or_default()
                .insert(rule.try_get(0).map_err(decode)?);
        }
        check_visibility(&env, tx, visible).await?;
        let rows=tx.query(MISSING_WEEKS,&[&s.warehouse,&s.company,&s.start,&s.end]).await?;
        for chunk in rows.chunks(128) {
            let vals = chunk
                .iter()
                .map(|r| {
                    Ok(RawVals::new()
                        .set_cell("warehouse_id", Cell::Id(s.warehouse))
                        .set_cell("product_id", Cell::Id(r.try_get(0).map_err(decode)?))
                        .set_cell("period_start", Cell::Date(r.try_get(1).map_err(decode)?)))
                })
                .collect::<Result<Vec<_>>>()?;
            records.create(tx, vals).await?;
        }
        let monday = week_start(s.start.days());
        Ok(list_action(
            "Master Production Schedule",
            "mrp.forecast",
            &["grid", "list", "form"],
            json!([
                ["warehouse_id", "=", s.warehouse],
                ["period_start", ">=", Date::from_days(monday).to_string()],
                ["period_start", "<=", s.end.to_string()]
            ]),
            json!({"default_warehouse_id":s.warehouse}),
        ))
        }).await
    }

    #[method]
    #[rpc(effect=write)]
    async fn action_plan(this: &RecordSet<MrpPlan>, tx: &mut Transaction) -> Result<Value> {
        tx.savepoint(async move |tx| {
        let id = planner(this.as_records(), tx).await?;
        let s = scope(this.env(), tx, id).await?;
        let env = scoped(this.env(), s.company)?;
        let suggestions = inputs(&env, tx, &s, None).await?.proposals()?;
        let reviews=inbox(&env)?;
        if let Some(inbox)=&reviews {
            let pending=tx.query("SELECT p.id FROM mrp_supply_proposal p JOIN ir_approval_request r
                ON r.target_model='mrp.supply.proposal' AND r.document_id=p.id
                WHERE p.plan_id=$1 AND p.state='proposed' AND r.state='pending' ORDER BY p.id FOR UPDATE OF p",&[&id]).await?;
            for row in pending {
                let old:i64=row.try_get(0).map_err(decode)?;
                inbox.call::<_,bool>(tx,"_native_cancel",("mrp.supply.proposal".to_owned(),old,"Plan recalculated".to_owned())).await?;
            }
        }
        let old=tx.query("DELETE FROM mrp_supply_proposal WHERE plan_id=$1 AND state='proposed' RETURNING id",&[&id]).await?;
        if !old.is_empty() {
            tx.invalidate_model("mrp.supply.proposal", None).await?;
        }
        // Proposals are derived records with read-only ACLs. Scope and input access were checked
        // above. Only this solver creates them; the actual PO/MO uses the planner's normal ACL.
        for pr in suggestions {
            let typ = if pr.bom.is_some() { "make" } else { "buy" };
            let proposal=tx.query(INSERT_PROPOSAL,
                &[&id,&s.company,&pr.product,&Date::from_days(pr.day),&Date::from_days(pr.start),&pr.qty,&typ,&pr.origin.path,&pr.origin.model,&pr.origin.record,&pr.bom,&pr.vendor,&env.uid()]).await?;
            if let Some(inbox)=&reviews {
                let proposal_id:i64=proposal[0].try_get(0).map_err(decode)?;
                let title=format!("Supply proposal #{proposal_id} · {typ} {} of product #{}",pr.qty,pr.product);
                inbox.call::<_,bool>(tx,"_native_submit",("mrp.supply.proposal".to_owned(),proposal_id,title,"mrp.group_mrp_planner".to_owned(),0_i64)).await?;
            }
        }
        tx.invalidate_model("mrp.supply.proposal", None).await?;
        crate::projection::invalidate(tx).await?;
        Ok(list_action(
            "Material Requirements",
            "mrp.supply.proposal",
            &["list", "form"],
            json!([["plan_id", "=", id], ["state", "=", "proposed"]]),
            json!({}),
        ))
        }).await
    }
}

#[methods(MrpSupplyProposal, addon = "mrp_planning")]
impl MrpSupplyProposal {
    #[method]
    #[rpc(effect=read)]
    async fn action_source(
        this: &RecordSet<MrpSupplyProposal>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let records = this.as_records();
        records.check_access(tx, Operation::Read).await?;
        let model = match records.cell(tx, "source_model").await? {
            Cell::Str(s) => s,
            _ => return Err(Error::invariant("Missing source model.")),
        };
        let model = source_model(&model)?;
        let id = match records.cell(tx, "source_record").await? {
            Cell::BigInt(id) => id.get(),
            _ => return Err(Error::invariant("Missing source record.")),
        };
        this.env()
            .records(model)?
            .browse([id])?
            .check_access(tx, Operation::Read)
            .await?;
        Ok(open_form("Demand Source", model, id))
    }

    #[method]
    #[rpc(effect=write)]
    async fn action_approve(
        this: &RecordSet<MrpSupplyProposal>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let id = planner(this.as_records(), tx).await?;
        if let Some(inbox) = inbox(this.env())? {
            inbox
                .call::<_, bool>(
                    tx,
                    "_native_decide",
                    ("mrp.supply.proposal".to_owned(), id, true, String::new()),
                )
                .await?;
            // A successful callback already linked the supply. The native retry path
            // returns that exact document and never runs a second procurement.
        }
        accept_proposal(this, tx).await
    }

    #[method]
    async fn _approval_apply(
        this: &RecordSet<MrpSupplyProposal>,
        tx: &mut Transaction,
        stage: i64,
        approve: bool,
        _reason: String,
    ) -> Result<()> {
        planner(this.as_records(), tx).await?;
        if stage != 1 {
            return Err(Error::validation("Invalid supply review stage."));
        }
        if approve {
            accept_proposal(this, tx).await?;
        }
        Ok(())
    }

    #[method]
    #[rpc(effect=read)]
    async fn action_open_review(
        this: &RecordSet<MrpSupplyProposal>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let id = planner(this.as_records(), tx).await?;
        inbox(this.env())?
            .ok_or_else(|| Error::validation("Enable document approvals first."))?
            .call(tx, "_native_open", ("mrp.supply.proposal".to_owned(), id))
            .await
    }

    #[compute(depends=["state"],depends_context=["uid","allowed_company_ids"])]
    async fn _approval_visible(
        this: &RecordSet<MrpSupplyProposal>,
        tx: &mut Transaction,
        out: &mut Assign<'_, MrpSupplyProposal>,
    ) -> Result<()> {
        let ids: Vec<i64> = match inbox(this.env())? {
            Some(review) => {
                review
                    .call(
                        tx,
                        "_native_visible",
                        ("mrp.supply.proposal".to_owned(), this.as_records().ids()),
                    )
                    .await?
            }
            None => Vec::new(),
        };
        for (i, id) in this.as_records().rec_ids().iter().enumerate() {
            out.set(
                i,
                MrpSupplyProposal::APPROVAL_VISIBLE,
                ids.contains(&id.get()),
            )?;
        }
        Ok(())
    }
}

fn inbox(env: &Env) -> Result<Option<Records>> {
    env.registry()
        .model("approval.workflow")
        .map(|_| env.records("approval.request.view"))
        .transpose()
}

async fn accept_proposal(
    this: &RecordSet<MrpSupplyProposal>,
    tx: &mut Transaction,
) -> Result<Value> {
    tx.savepoint(async move |tx| {
        let id = planner(this.as_records(), tx).await?;
        let plan_id = match this.as_records().cell(tx, "plan_id").await? {
            Cell::Id(v) => v,
            _ => return Err(Error::missing("The planning run has been replaced.")),
        };
        let s = scope(this.env(), tx, plan_id).await?;
        let env = scoped(this.env(), s.company)?;
        let rows=tx.query(CURRENT_PROPOSAL,&[&id,&s.plan,&s.company,&s.today]).await?;
        let r = rows.first().ok_or_else(|| {
            Error::missing("This suggestion has been recalculated. Open the latest plan.")
        })?;
        if r.try_get::<_, &str>(6).map_err(decode)? == "approved" {
            let (model, target) = if let Some(v) = r.try_get::<_, Option<i64>>(7).map_err(decode)? {
                ("mrp.production", v)
            } else {
                ("purchase.order", r.try_get(8).map_err(decode)?)
            };
            env.records(model)?
                .browse([target])?
                .check_access(tx, Operation::Read)
                .await?;
            return Ok(open_form("Approved Supply", model, target));
        }
        let product: i64 = r.try_get(0).map_err(decode)?;
        let day: Date = r.try_get(1).map_err(decode)?;
        let start: Date = r.try_get(2).map_err(decode)?;
        let quantity: Decimal = r.try_get(3).map_err(decode)?;
        let bom: Option<i64> = r.try_get(4).map_err(decode)?;
        let vendor: Option<i64> = r.try_get(5).map_err(decode)?;
        let source_model: &str = r.try_get(9).map_err(decode)?;
        let source_id: i64 = r.try_get(10).map_err(decode)?;
        let source: &str = r.try_get(11).map_err(decode)?;
        let current = inputs(&env, tx, &s, None).await?.proposals()?;
        if !current.iter().any(|p| {
            p.product == product
                && p.qty == quantity
                && p.start == start.days()
                && p.day == day.days()
                && p.bom == bom
                && p.vendor == vendor
                && p.origin.model == source_model
                && p.origin.record == source_id
                && p.origin.path == source
        }) {
            return Err(Error::user(
                "Material requirements have changed. Run the plan again before approving this proposal.",
            ));
        }
        let (model, document) = if let Some(bom) = bom {
            let request = RawVals::new()
                .set_cell("bom_id", Cell::Id(bom))
                .set_cell("company_id", Cell::Id(s.company))
                .set_cell("warehouse_id", Cell::Id(s.warehouse))
                .set_cell("quantity", Cell::Decimal(quantity))
                .set_cell(
                    "scheduled_date",
                    Cell::DateTime(r.try_get(12).map_err(decode)?),
                );
            (
                "mrp.production",
                env.records("mrp.production")?
                    .create(tx, vec![request])
                    .await?
                    .int()?,
            )
        } else {
            let vendor = vendor
                .ok_or_else(|| Error::validation("Select a vendor on the Buy supply rule."))?;
            let unit = env
                .records("product.product")?
                .browse([product])?
                .cell(tx, "uom_id")
                .await?;
            let line = RawVals::new()
                .set_cell("product_id", Cell::Id(product))
                .set_cell("product_qty", Cell::Decimal(quantity))
                .set_cell("uom_id", unit)
                .set_cell(
                    "date_planned",
                    Cell::DateTime(r.try_get(13).map_err(decode)?),
                );
            let po = RawVals::new()
                .set_cell("partner_id", Cell::Id(vendor))
                .set_cell("company_id", Cell::Id(s.company))
                .set_cell("warehouse_id", Cell::Id(s.warehouse))
                .set_cell("origin", Cell::Str(format!("MRP proposal #{id}").into()))
                .set_commands("order_line", [Command::Create(line)]);
            (
                "purchase.order",
                env.records("purchase.order")?
                    .create(tx, vec![po])
                    .await?
                    .int()?,
            )
        };
        let production = (model == "mrp.production").then_some(document);
        let purchase = (model == "purchase.order").then_some(document);
        tx.execute(LINK_SUPPLY,&[&id,&production,&purchase,&env.uid(),&day,&start]).await?;
        tx.invalidate_records(this.as_records(), Some(&["production_id", "purchase_id", "need_date", "start_date"])).await?;
        this.as_records().modified_external(tx, &["state"]).await?;
        crate::projection::invalidate(tx).await?;
        Ok(open_form("Approved Supply", model, document))
        }).await
}

#[methods(MrpSupplyProposal, addon = "mrp_planning")]
impl MrpSupplyProposal {
    #[method(override)]
    async fn create(
        _this: &RecordSet<MrpSupplyProposal>,
        _tx: &mut Transaction,
        _vals: Vec<RawVals>,
        _sup: Super,
    ) -> Result<Records> {
        Err(Error::validation(
            "Supply proposals are generated by a material requirements run.",
        ))
    }
    #[method(override)]
    async fn write(
        _this: &RecordSet<MrpSupplyProposal>,
        _tx: &mut Transaction,
        _vals: RawVals,
        _sup: Super,
    ) -> Result<()> {
        Err(Error::validation(
            "Use Approve Supply to convert a planning proposal.",
        ))
    }
    #[method(override)]
    async fn unlink(
        _this: &RecordSet<MrpSupplyProposal>,
        _tx: &mut Transaction,
        _sup: Super,
    ) -> Result<()> {
        Err(Error::validation(
            "Rerun the plan to replace its open suggestions.",
        ))
    }
}
