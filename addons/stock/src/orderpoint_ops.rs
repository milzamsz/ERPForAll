// SPDX-License-Identifier: MIT OR Apache-2.0
//! Orderpoint replenishment behavior: horizon-bounded forecasted quantities (`stock.horizon_days`),
//! automatic sequence numbering, `Order Once`, and `Snooze`.

use std::collections::BTreeMap;

use erp_addon_base::ir_config_setting::read_values;
use erp_addon_uom::conversion::quantity_rounded;
use erp_addon_uom::models::load_unit;
use erp_sdk::jobs::{StepArgs, StepOutcome};
use erp_sdk::money::{Increment, RoundingMode};
use erp_sdk::sequence::draw_by_code;
use erp_sdk::settings::SettingsScope;
use erp_sdk::{CompanyId, Operation, ValueMap, prelude::*};

use crate::orderpoint::StockWarehouseOrderpoint;
use crate::trade_steps::{self, Direction, StageLine};

const HORIZON_KEY: &str = "stock.horizon_days";

fn db_err(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("A replenishment rule could not be read.").with_source(e)
}

/// A selected route must actually supply this location. Never turn a missing
/// internal supply rule into an unrelated receipt from a vendor.
async fn pull_rule(
    tx: &mut Transaction,
    env: &Env,
    route: i64,
    company: i64,
    destination: i64,
) -> Result<(i64, i64, i64, bool)> {
    crate::features::require(env, tx, crate::features::ROUTES, "Advanced routes").await?;
    let selection = env.records("stock.route")?.browse([route])?;
    let target = env.records("stock.location")?.browse([destination])?;
    selection.check_access(tx, Operation::Read).await?;
    target.check_access(tx, Operation::Read).await?;
    let rules = tx
        .query(
            "SELECT r.id, src.id, t.id, r.procure_method = 'make_to_order'
         FROM stock_rule r JOIN stock_route rt ON rt.id = r.route_id
         JOIN stock_location src ON src.id = r.location_src_id
         JOIN stock_picking_type t ON t.id = r.picking_type_id
         WHERE rt.id = $1 AND rt.active AND (rt.company_id IS NULL OR rt.company_id = $2)
           AND r.active AND (r.company_id IS NULL OR r.company_id = $2)
           AND r.location_dest_id = $3 AND r.action IN ('pull', 'pull_push')
           AND src.active AND src.id <> $3 AND src.usage = 'internal'
           AND (src.company_id IS NULL OR src.company_id = $2)
           AND t.active AND t.company_id = $2 AND t.code = 'internal'
         ORDER BY r.sequence, r.id LIMIT 1",
            &[&route, &company, &destination],
        )
        .await?;
    let Some(row) = rules.first() else {
        let (Cell::Str(name), Cell::Str(place)) = (
            selection.cell(tx, "name").await?,
            target.cell(tx, "name").await?,
        ) else {
            return Err(Error::invariant("Missing route or location name."));
        };
        return Err(Error::user(format!(
            "Route '{name}' has no active internal pull rule supplying '{place}'."
        )));
    };
    let rule = row.try_get(0).map_err(db_err)?;
    let source = row.try_get(1).map_err(db_err)?;
    let operation = row.try_get(2).map_err(db_err)?;
    for (model, id) in [
        ("stock.rule", rule),
        ("stock.location", source),
        ("stock.picking.type", operation),
    ] {
        env.records(model)?
            .browse([id])?
            .check_access(tx, Operation::Read)
            .await?;
    }
    Ok((rule, source, operation, row.try_get(3).map_err(db_err)?))
}

/// Read the company's configured replenishment horizon in days (`stock.horizon_days`).
pub async fn company_horizon_days(tx: &mut Transaction, company_id: i64) -> Result<i64> {
    let env = tx.env().sudo(true).with_company(company_id)?;
    let wire_company = u64::try_from(company_id)
        .ok()
        .and_then(|id| erp_sdk::views::wire::WireId::try_from(id).ok())
        .ok_or_else(|| Error::validation("Invalid company identifier."))?;
    let read = read_values(
        &env,
        tx,
        SettingsScope::Company {
            company_id: wire_company,
        },
        vec![HORIZON_KEY.to_owned()],
    )
    .await?;
    let json = erp_sdk::serde_json::to_value(&read)
        .map_err(|e| Error::internal(format!("horizon setting read: {e}")))?;
    let entry = json["values"]
        .as_array()
        .and_then(|arr| arr.iter().find(|v| v["key"] == HORIZON_KEY))
        .ok_or_else(|| Error::internal(format!("setting '{HORIZON_KEY}' missing from response")))?;
    let days = entry["value"]
        .as_i64()
        .filter(|d| (1..=3650).contains(d))
        .ok_or_else(|| {
            Error::validation(format!(
                "setting '{HORIZON_KEY}' must be an integer between 1 and 3650"
            ))
        })?;
    Ok(days)
}

async fn next_orderpoint_name(env: &Env, tx: &mut Transaction, company_id: i64) -> Result<String> {
    let company = CompanyId::new(company_id)?;
    let today = env.context_today()?;
    draw_by_code(
        tx,
        &env.sudo(true),
        "stock.orderpoint",
        company,
        Some(today),
    )
    .await
}

/// What the rule `$1` has on hand at its location and below it, and what the open moves due within
/// `$2` days add to or take from it. A move inside that tree changes neither.
const POSITION: &str = "SELECT \
       COALESCE((SELECT sum(q.quantity) FROM stock_quant q \
         JOIN stock_location l ON l.id = q.location_id \
         WHERE q.company_id = op.company_id AND q.product_id = op.product_id \
           AND l.parent_path LIKE root.parent_path || '%'), 0), \
       COALESCE((SELECT sum(CASE WHEN d.parent_path LIKE root.parent_path || '%' \
                                 THEN m.product_qty ELSE -m.product_qty END) \
         FROM stock_move m JOIN stock_location s ON s.id = m.location_id \
         JOIN stock_location d ON d.id = m.location_dest_id \
         WHERE m.company_id = op.company_id AND m.product_id = op.product_id \
           AND (s.parent_path LIKE root.parent_path || '%') \
             <> (d.parent_path LIKE root.parent_path || '%') \
           AND m.state NOT IN ('draft', 'done', 'cancel') \
           AND m.date <= (now() AT TIME ZONE 'UTC') + ($2::int8 * INTERVAL '1 day')), 0) \
     FROM stock_warehouse_orderpoint op JOIN stock_location root ON root.id = op.location_id \
     WHERE op.id = $1";

/// Round `quantity` of the product's `unit` up to whole units of the rule's `multiple`. A rule
/// saved before the two had to be of one kind keeps its quantity.
async fn round_up(
    env: &Env,
    tx: &mut Transaction,
    quantity: Decimal,
    unit: i64,
    multiple: i64,
) -> Result<Decimal> {
    let unit = load_unit(env, tx, unit).await?;
    let multiple = load_unit(env, tx, multiple).await?;
    if unit.root() != multiple.root() {
        return Ok(quantity);
    }
    let digits = erp_addon_base::decimal_precision::precision_get(env, tx, "Product Unit").await?;
    let count = quantity_rounded(
        &unit,
        &multiple,
        quantity,
        &Increment::unit(),
        RoundingMode::AwayFromZero,
    )?;
    Ok(quantity_rounded(
        &multiple,
        &unit,
        count,
        &Increment::from_places(digits)?,
        RoundingMode::HalfAwayFromZero,
    )?)
}

/// Pure exact-decimal helper computing `qty_to_order` from `forecast`, `min_qty`, `max_qty` and
/// optional `manual_qty`.
pub fn compute_qty_to_order(
    forecast: Decimal,
    min_qty: Decimal,
    max_qty: Decimal,
    manual_qty: Decimal,
) -> Decimal {
    if manual_qty > Decimal::ZERO {
        return manual_qty;
    }
    if forecast >= min_qty {
        return Decimal::ZERO;
    }
    max_qty.max(min_qty) - forecast
}

#[methods(StockWarehouseOrderpoint, addon = "stock")]
impl StockWarehouseOrderpoint {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<StockWarehouseOrderpoint>,
        tx: &mut Transaction,
        fields: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let mut out: ValueMap = sup.call(tx, this.as_records(), (fields.clone(),)).await?;
        let company_id = match out.get("company_id") {
            Some(Value::Int(id)) => Some(*id),
            _ => this.env().company_id()?,
        };
        if let Some(cid) = company_id {
            if fields.iter().any(|f| f == "company_id") && !out.contains_key("company_id") {
                out.insert("company_id".into(), Value::Int(cid));
            }
            if fields.iter().any(|f| f == "name") && !out.contains_key("name") {
                out.insert("name".into(), Value::str("New"));
            }
            let wh_rows = tx
                .query(
                    "SELECT id::int8, lot_stock_id::int8 FROM stock_warehouse \
                     WHERE company_id = $1 AND active IS TRUE ORDER BY sequence, id LIMIT 1",
                    &[&cid],
                )
                .await?;
            if let Some(row) = wh_rows.first() {
                let wh_id: i64 = row.try_get(0).map_err(db_err)?;
                let loc_id: i64 = row.try_get(1).map_err(db_err)?;
                if fields.iter().any(|f| f == "warehouse_id") && !out.contains_key("warehouse_id") {
                    out.insert("warehouse_id".into(), Value::Int(wh_id));
                }
                if fields.iter().any(|f| f == "location_id") && !out.contains_key("location_id") {
                    out.insert("location_id".into(), Value::Int(loc_id));
                }
            }
        }
        Ok(out)
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<StockWarehouseOrderpoint>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        this.as_records()
            .check_access(tx, Operation::Create)
            .await?;
        let env = this.env();
        let active_company = env.company_id()?;
        for vals in &mut vals_list {
            let company_id = match vals.get("company_id") {
                Some(Cell::Id(id)) => *id,
                Some(Cell::Int(id)) => i64::from(*id),
                _ => {
                    let cid = active_company.ok_or_else(|| {
                        Error::validation("A company is required to create a replenishment rule.")
                    })?;
                    vals.insert("company_id".into(), Cell::Id(cid));
                    cid
                }
            };
            let needs_name = match vals.get("name") {
                None | Some(Cell::Null) => true,
                Some(Cell::Str(s)) => s.trim().is_empty() || s.as_ref() == "New",
                _ => false,
            };
            if needs_name {
                let name = next_orderpoint_name(env, tx, company_id).await?;
                vals.insert("name".into(), Cell::Str(name.into()));
            }
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    /// Compute on-hand, horizon-bounded forecasted quantity, and suggested quantity to order.
    #[compute(
        depends = [
            "product_id",
            "location_id",
            "company_id",
            "product_min_qty",
            "product_max_qty",
            "qty_to_order_manual",
            "replenishment_uom_id"
        ],
        depends_context = ["allowed_company_ids"]
    )]
    async fn _compute_quantities(
        this: &RecordSet<StockWarehouseOrderpoint>,
        tx: &mut Transaction,
        out: &mut Assign<'_, StockWarehouseOrderpoint>,
    ) -> Result<()> {
        let records = this.as_records();
        let ids = records.ids();
        let mut computed: BTreeMap<i64, (Decimal, Decimal, Decimal)> = BTreeMap::new();
        if !ids.is_empty() {
            tx.flush().await?;
            let rows = tx
                .query(
                    "SELECT op.id::int8, op.company_id::int8, pt.uom_id::int8, \
                            op.replenishment_uom_id::int8, op.product_min_qty, op.product_max_qty, \
                            COALESCE(op.qty_to_order_manual, 0) \
                     FROM stock_warehouse_orderpoint op \
                     JOIN product_product pp ON pp.id = op.product_id \
                     JOIN product_template pt ON pt.id = pp.product_tmpl_id \
                     WHERE op.id = ANY($1) ORDER BY op.id",
                    &[&ids],
                )
                .await?;
            let mut horizons: BTreeMap<i64, i64> = BTreeMap::new();
            for row in rows {
                let id: i64 = row.try_get(0).map_err(db_err)?;
                let company_id: i64 = row.try_get(1).map_err(db_err)?;
                let unit: i64 = row.try_get(2).map_err(db_err)?;
                let multiple: Option<i64> = row.try_get(3).map_err(db_err)?;
                let min_qty: Decimal = row.try_get(4).map_err(db_err)?;
                let max_qty: Decimal = row.try_get(5).map_err(db_err)?;
                let manual_qty: Decimal = row.try_get(6).map_err(db_err)?;

                let horizon = match horizons.get(&company_id) {
                    Some(&h) => h,
                    None => {
                        let h = company_horizon_days(tx, company_id).await?;
                        horizons.insert(company_id, h);
                        h
                    }
                };
                let position = &tx.query(POSITION, &[&id, &horizon]).await?[0];
                let on_hand: Decimal = position.try_get(0).map_err(db_err)?;
                let planned: Decimal = position.try_get(1).map_err(db_err)?;
                let forecast = on_hand + planned;
                let mut to_order = compute_qty_to_order(forecast, min_qty, max_qty, manual_qty);
                if let Some(multiple) = multiple
                    && manual_qty <= Decimal::ZERO
                {
                    to_order = round_up(this.env(), tx, to_order, unit, multiple).await?;
                }
                computed.insert(id, (on_hand, forecast, to_order));
            }
        }
        for (index, rec_id) in records.rec_ids().iter().enumerate() {
            let (on_hand, forecast, to_order) = rec_id
                .as_real()
                .and_then(|id| computed.get(&id.get()).copied())
                .unwrap_or((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
            out.set(index, StockWarehouseOrderpoint::QTY_ON_HAND, on_hand)?;
            out.set(index, StockWarehouseOrderpoint::QTY_FORECAST, forecast)?;
            out.set(index, StockWarehouseOrderpoint::QTY_TO_ORDER, to_order)?;
        }
        Ok(())
    }

    /// The scheduler works in every company with a rule that orders by itself.
    #[constrains("trigger", "active", "company_id")]
    async fn _cover_by_scheduler(
        this: &RecordSet<StockWarehouseOrderpoint>,
        tx: &mut Transaction,
    ) -> Result<()> {
        crate::reservation_scheduler::cover(tx, this.env(), &this.ids()).await
    }

    /// The hourly run over the rules with an automatic trigger. Inventory alone has nobody to
    /// order from; the purchasing bridge drafts the quotations here.
    #[method]
    async fn _replenish_due(
        this: &RecordSet<StockWarehouseOrderpoint>,
        tx: &mut Transaction,
        _args: StepArgs,
    ) -> Result<StepOutcome> {
        crate::reservation_scheduler::check_scheduler(tx, this.env()).await?;
        Ok(StepOutcome::done(erp_sdk::serde_json::json!({}), 0))
    }

    /// The multiple counts the same goods as the product's unit.
    #[constrains("replenishment_uom_id", "product_id")]
    async fn _check_multiple_unit(
        this: &RecordSet<StockWarehouseOrderpoint>,
        tx: &mut Transaction,
    ) -> Result<()> {
        tx.flush().await?;
        let rows = tx
            .query(
                "SELECT op.replenishment_uom_id::int8, pt.uom_id::int8 \
                 FROM stock_warehouse_orderpoint op \
                 JOIN product_product pp ON pp.id = op.product_id \
                 JOIN product_template pt ON pt.id = pp.product_tmpl_id \
                 WHERE op.id = ANY($1) AND op.replenishment_uom_id <> pt.uom_id",
                &[&this.ids()],
            )
            .await?;
        for row in rows {
            let multiple = load_unit(this.env(), tx, row.try_get(0).map_err(db_err)?).await?;
            let unit = load_unit(this.env(), tx, row.try_get(1).map_err(db_err)?).await?;
            if multiple.root() != unit.root() {
                return Err(Error::validation(
                    "The multiple of a replenishment rule must measure the same as the product's unit, for example dozens for a product kept in units.",
                ));
            }
        }
        Ok(())
    }

    /// Order Once follows the selected Buy or internal pull route. Only a rule without
    /// a route uses the warehouse's default receiving steps.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_replenish(
        this: &RecordSet<StockWarehouseOrderpoint>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let records = this.as_records().clone();
        records.check_access(tx, Operation::Write).await?;
        let id = records.ensure_one()?.int()?;
        records.lock_for_update(tx, true).await?;
        tx.invalidate_records(&records, Some(&["qty_to_order"]))
            .await?;
        let to_order = match records.cell(tx, "qty_to_order").await? {
            Cell::Decimal(v) => v,
            _ => Decimal::ZERO,
        };
        if to_order <= Decimal::ZERO {
            return Err(Error::user(
                "Nothing to replenish: forecasted quantity already meets the minimum.",
            ));
        }
        let row = tx
            .query(
                "SELECT op.name, op.company_id::int8, op.product_id::int8, op.location_id::int8, \
                        op.warehouse_id::int8, op.route_id::int8, pt.uom_id::int8, \
                        w.in_type_id::int8, w.reception_steps, \
                        CASE WHEN w.lot_stock_id = op.location_id AND w.reception_steps <> 'one_step' \
                             THEN w.wh_input_stock_loc_id ELSE op.location_id END::int8 \
                 FROM stock_warehouse_orderpoint op \
                 JOIN product_product pp ON pp.id = op.product_id \
                 JOIN product_template pt ON pt.id = pp.product_tmpl_id \
                 JOIN stock_warehouse w ON w.id = op.warehouse_id \
                 WHERE op.id = $1",
                &[&id],
            )
            .await?;
        let Some(r) = row.first() else {
            return Err(Error::missing("Replenishment rule not found."));
        };
        let op_name: String = r.try_get(0).map_err(db_err)?;
        let company_id: i64 = r.try_get(1).map_err(db_err)?;
        let product_id: i64 = r.try_get(2).map_err(db_err)?;
        let location_id: i64 = r.try_get(3).map_err(db_err)?;
        let warehouse_id: i64 = r.try_get(4).map_err(db_err)?;
        let route_id: Option<i64> = r.try_get(5).map_err(db_err)?;
        let uom_id: i64 = r.try_get(6).map_err(db_err)?;
        let in_type_id: Option<i64> = r.try_get(7).map_err(db_err)?;
        let policy: String = r.try_get(8).map_err(db_err)?;
        let dock: Option<i64> = r.try_get(9).map_err(db_err)?;

        let env = records.env();
        let (source, dock, picking_type_id, pull) = if let Some(rid) = route_id {
            let buy = tx
                .query(
                    "SELECT 1 FROM stock_rule WHERE route_id = $1 AND action = 'buy' AND active
                 AND (company_id IS NULL OR company_id = $2) AND location_dest_id = $3 LIMIT 1",
                    &[&rid, &company_id, &location_id],
                )
                .await?;
            if !buy.is_empty() {
                return records
                    .call::<(), Value>(tx, "action_replenish_buy", ())
                    .await;
            }
            let (rule, source, operation, mto) =
                pull_rule(tx, env, rid, company_id, location_id).await?;
            (source, location_id, operation, Some((rule, mto)))
        } else {
            let dock =
                dock.ok_or_else(|| Error::user("Set the input location on the warehouse."))?;
            let vendor: i64 = tx
                .query(
                    "SELECT id::int8 FROM stock_location WHERE usage = 'supplier' AND active
                     AND (company_id IS NULL OR company_id = $1) ORDER BY id LIMIT 1",
                    &[&company_id],
                )
                .await?
                .first()
                .ok_or_else(|| Error::user("No active Vendors location found for replenishment."))?
                .try_get(0)
                .map_err(db_err)?;
            let operation = in_type_id.ok_or_else(|| {
                Error::user("Warehouse has no incoming operation type for replenishment.")
            })?;
            (vendor, dock, operation, None)
        };
        let steps = if dock == location_id {
            Vec::new()
        } else {
            trade_steps::resolve(
                tx,
                warehouse_id,
                company_id,
                Direction::Incoming,
                &policy,
                location_id,
                dock,
            )
            .await?
        };
        let mut pick_vals = RawVals::new();
        pick_vals.insert("company_id".into(), Cell::Id(company_id));
        pick_vals.insert("picking_type_id".into(), Cell::Id(picking_type_id));
        pick_vals.insert("location_id".into(), Cell::Id(source));
        pick_vals.insert("location_dest_id".into(), Cell::Id(dock));
        pick_vals.insert("origin".into(), Cell::Str(op_name.clone().into()));
        let created_pick = env
            .records("stock.picking")?
            .create(tx, vec![pick_vals])
            .await?;
        tx.flush().await?;
        let pick_id =
            created_pick.ids().into_iter().next().ok_or_else(|| {
                Error::invariant("Created replenishment transfer returned no id.")
            })?;

        let mut mv_vals = RawVals::new();
        mv_vals.insert("company_id".into(), Cell::Id(company_id));
        mv_vals.insert("picking_id".into(), Cell::Id(pick_id));
        mv_vals.insert("picking_type_id".into(), Cell::Id(picking_type_id));
        mv_vals.insert("product_id".into(), Cell::Id(product_id));
        mv_vals.insert("product_uom_qty".into(), Cell::Decimal(to_order));
        mv_vals.insert("uom_id".into(), Cell::Id(uom_id));
        mv_vals.insert("location_id".into(), Cell::Id(source));
        mv_vals.insert("location_dest_id".into(), Cell::Id(dock));
        mv_vals.insert("origin".into(), Cell::Str(op_name.clone().into()));
        if let Some((rule, mto)) = pull {
            mv_vals.insert("rule_id".into(), Cell::Id(rule));
            if mto {
                mv_vals.insert("procure_method".into(), Cell::Str("make_to_order".into()));
            }
        }
        let created_move = env.records("stock.move")?.create(tx, vec![mv_vals]).await?;
        tx.flush().await?;
        let scheduled = DateTime::now();
        trade_steps::confirm(
            tx,
            &created_pick,
            &created_move.ids(),
            company_id,
            warehouse_id,
            Direction::Incoming,
            &steps,
            &[StageLine {
                product: product_id,
                unit: Some(uom_id),
                quantity: to_order,
                scheduled,
                root: None,
            }],
            None,
            &op_name,
            scheduled,
        )
        .await?;

        // Reset manual override once ordered
        records
            .write(
                tx,
                RawVals::new().set_cell("qty_to_order_manual", Cell::Decimal(Decimal::ZERO)),
            )
            .await?;

        Ok(Value::Map(
            ValueMap::from([
                ("type".into(), Value::str("ir.actions.act_window")),
                ("name".into(), Value::str("Replenishment Transfer")),
                ("res_model".into(), Value::str("stock.picking")),
                ("target".into(), Value::str("current")),
                ("res_id".into(), Value::Int(pick_id)),
                (
                    "views".into(),
                    Value::list([Value::list([Value::False, Value::str("form")])]),
                ),
            ])
            .into(),
        ))
    }

    /// Snooze this replenishment rule for 7 days.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_snooze(
        this: &RecordSet<StockWarehouseOrderpoint>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let records = this.as_records();
        records.check_access(tx, Operation::Write).await?;
        let ids = records.ids();
        if ids.is_empty() {
            return Ok(());
        }
        let companies = this
            .mapped(tx, StockWarehouseOrderpoint::COMPANY_ID)
            .await?;
        let mut date_by_company: BTreeMap<i64, Date> = BTreeMap::new();
        for (id, comp) in ids.into_iter().zip(companies) {
            let cid = comp
                .ok_or_else(|| Error::invariant("Replenishment rule has no company."))?
                .get();
            let target_date = if let Some(&d) = date_by_company.get(&cid) {
                d
            } else {
                let today = erp_addon_base::company_calendar::business_date(tx, cid).await?;
                let d = Date::from_days(today.days() + 7);
                date_by_company.insert(cid, d);
                d
            };
            records
                .browse([id])?
                .write(
                    tx,
                    RawVals::new().set_cell("snoozed_until", Cell::Date(target_date)),
                )
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).expect("decimal")
    }

    #[test]
    fn orderpoint_qty_to_order_respects_min_and_max() {
        assert_eq!(
            compute_qty_to_order(dec("12"), dec("10"), dec("30"), dec("0")),
            dec("0")
        );
        assert_eq!(
            compute_qty_to_order(dec("4"), dec("10"), dec("25"), dec("0")),
            dec("21")
        );
        // A maximum below the minimum fills up to the minimum
        assert_eq!(
            compute_qty_to_order(dec("4"), dec("10"), dec("0"), dec("0")),
            dec("6")
        );
        // Manual override takes priority
        assert_eq!(
            compute_qty_to_order(dec("50"), dec("10"), dec("25"), dec("7.5")),
            dec("7.5")
        );
    }
}
