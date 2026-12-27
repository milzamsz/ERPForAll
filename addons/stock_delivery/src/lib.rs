// SPDX-License-Identifier: MIT OR Apache-2.0
//! Addon `stock_delivery` for ERPForAll: carrier selection, shipping weight,
//! rate computation and dispatch tracking on stock transfers and sales orders.

use std::collections::BTreeMap;

use erp_addon_base::money;
use erp_addon_delivery::{ShipmentMetrics, load_carrier_pricing, rate_shipment};
use erp_addon_sale::SaleOrder;
use erp_addon_stock::picking::StockPicking;
use erp_sdk::{Operation, prelude::*};

erp_sdk::addon!(
    name = "stock_delivery",
    exact_only = true,
    depends = ["base", "stock", "sale", "sale_stock", "delivery"]
);

fn db_err(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Shipping delivery data could not be read.").with_source(e)
}

fn rec(id: i64) -> Result<RecId> {
    RecId::from_real(id).ok_or_else(|| Error::invariant(format!("record id {id}")))
}

/// The company's currency, in which shipping methods are priced, and its decimal places.
async fn company_currency(tx: &mut Transaction, company_id: i64) -> Result<(i64, u32)> {
    let rows = tx
        .query(
            "SELECT cur.id::int8, cur.decimal_places::int4 FROM res_company c \
             JOIN res_currency cur ON cur.id = c.currency_id WHERE c.id = $1",
            &[&company_id],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::user("Company has no currency configured."))?;
    let places: i32 = row.try_get(1).map_err(db_err)?;
    let scale = u32::try_from(places)
        .ok()
        .filter(|scale| *scale <= 6)
        .ok_or_else(|| {
            Error::validation(format!("Unsupported currency decimal places '{places}'."))
        })?;
    Ok((row.try_get(0).map_err(db_err)?, scale))
}

/// `amount` in the second currency of `currencies`, at the company's rate of the order day.
async fn exchanged(
    tx: &mut Transaction,
    env: &Env,
    amount: Decimal,
    currencies: (i64, i64),
    company: i64,
    day: Date,
) -> Result<Decimal> {
    let (from, to) = currencies;
    if from == to {
        return Ok(amount);
    }
    let env = env.with_company(company)?;
    money::convert(&env, tx, amount, rec(from)?, rec(to)?, rec(company)?, day).await
}

#[extend(StockPicking, addon = "stock_delivery")]
pub struct StockPickingDelivery {
    /// Shipping carrier selected for this transfer.
    #[field(
        many2one,
        comodel = "delivery.carrier",
        check_company = true,
        string = "Carrier"
    )]
    pub carrier_id: Option<RecId>,
    /// The tracking number that the carrier gave, entered at dispatch.
    #[field(char, copy = false, string = "Tracking Reference")]
    pub carrier_tracking_ref: Option<Arc<str>>,
    /// Calculated shipping cost for this transfer.
    #[field(float, digits = "Product Price", default = 0, string = "Shipping Cost")]
    pub carrier_price: Decimal,
    /// Total weight of the moves on this transfer.
    #[field(
        float,
        digits = "Stock Weight",
        compute = "_compute_shipping_weight",
        store = true,
        string = "Weight for Shipping"
    )]
    pub shipping_weight: Decimal,
}

#[methods(StockPicking, addon = "stock_delivery")]
impl StockPickingDelivery {
    #[compute(depends = ["move_ids", "move_ids.product_uom_qty", "move_ids.quantity"])]
    async fn _compute_shipping_weight(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
        out: &mut Assign<'_, StockPicking>,
    ) -> Result<()> {
        let rec_ids = this.as_records().rec_ids();
        let real_ids: Vec<i64> = rec_ids
            .iter()
            .filter_map(|id| id.as_real().map(|r| r.get()))
            .collect();
        let mut weights: BTreeMap<i64, Decimal> = BTreeMap::new();
        if !real_ids.is_empty() {
            tx.flush().await?;
            let rows = tx
                .query(
                    "SELECT m.picking_id::int8, \
                            COALESCE(sum((CASE WHEN m.quantity_product_uom > 0 THEN m.quantity_product_uom ELSE m.product_qty END) * COALESCE(pt.weight, 0)), 0) \
                     FROM stock_move m \
                     JOIN product_product pp ON pp.id = m.product_id \
                     JOIN product_template pt ON pt.id = pp.product_tmpl_id \
                     WHERE m.picking_id = ANY($1) AND m.state <> 'cancel' \
                     GROUP BY m.picking_id",
                    &[&real_ids],
                )
                .await?;
            for row in rows {
                let pid: i64 = row.try_get(0).map_err(db_err)?;
                let w: Decimal = row.try_get(1).map_err(db_err)?;
                weights.insert(pid, w);
            }
        }
        for (idx, rec_id) in rec_ids.iter().enumerate() {
            let w = rec_id
                .as_real()
                .and_then(|id| weights.get(&id.get()).copied())
                .unwrap_or(Decimal::ZERO);
            out.set(idx, StockPickingDelivery::SHIPPING_WEIGHT, w)?;
        }
        Ok(())
    }

    /// Compute the carrier's exact shipping cost from the transfer's moves.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_compute_shipping_cost(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let records = this.as_records().clone();
        records.check_access(tx, Operation::Write).await?;
        let picking_id = records.ensure_one()?.int()?;
        let uid = records.env().uid();
        tx.flush().await?;
        let p_rows = tx
            .query(
                "SELECT carrier_id::int8, state, company_id::int8 \
                 FROM stock_picking WHERE id = $1 FOR UPDATE",
                &[&picking_id],
            )
            .await?;
        let prow = p_rows
            .first()
            .ok_or_else(|| Error::missing("Transfer not found."))?;
        let carrier_id: Option<i64> = prow.try_get(0).map_err(db_err)?;
        let state: String = prow.try_get(1).map_err(db_err)?;
        let company_id: i64 = prow.try_get(2).map_err(db_err)?;
        if state == "cancel" {
            return Err(Error::user(
                "Cannot compute shipping cost on a cancelled transfer.",
            ));
        }
        let Some(carrier_id) = carrier_id else {
            return Err(Error::user(
                "Select a carrier before computing shipping cost.",
            ));
        };
        let carrier = load_carrier_pricing(tx, carrier_id).await?;
        let (_, scale) = company_currency(tx, company_id).await?;
        let m_rows = tx
            .query(
                "SELECT COALESCE(sum(qty * COALESCE(pt.weight, 0)), 0), \
                        COALESCE(sum(qty * COALESCE(pt.volume, 0)), 0), \
                        COALESCE(sum(qty * COALESCE(pt.list_price, 0)), 0), \
                        COALESCE(sum(qty), 0) \
                 FROM ( \
                   SELECT product_id, \
                          CASE WHEN quantity_product_uom > 0 THEN quantity_product_uom ELSE product_qty END AS qty \
                   FROM stock_move \
                   WHERE picking_id = $1 AND state <> 'cancel' \
                 ) m \
                 JOIN product_product pp ON pp.id = m.product_id \
                 JOIN product_template pt ON pt.id = pp.product_tmpl_id",
                &[&picking_id],
            )
            .await?;
        let row = m_rows
            .first()
            .ok_or_else(|| Error::internal("Transfer shipment metrics returned no row."))?;
        let metrics = ShipmentMetrics {
            weight: row.try_get(0).map_err(db_err)?,
            volume: row.try_get(1).map_err(db_err)?,
            order_price: row.try_get(2).map_err(db_err)?,
            quantity: row.try_get(3).map_err(db_err)?,
        };
        let price = rate_shipment(&carrier, &metrics, scale)?;
        tx.execute(
            "UPDATE stock_picking \
             SET carrier_price = $2, shipping_weight = $3, \
                 write_uid = $4, write_date = (now() AT TIME ZONE 'UTC') \
             WHERE id = $1",
            &[&picking_id, &price, &metrics.weight, &uid],
        )
        .await?;
        records
            .modified_external(tx, &["carrier_price", "shipping_weight"])
            .await?;
        Ok(())
    }

    /// Dispatch the transfer: compute the shipping cost and record the tracking number that the
    /// carrier gave, usually after validation. Calling it again corrects the number.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_send_to_shipper(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
        prompt_value: String,
    ) -> Result<()> {
        let tracking = prompt_value.trim();
        if tracking.is_empty() {
            return Err(Error::user(
                "Enter the tracking reference that the carrier gave you.",
            ));
        }
        Self::action_compute_shipping_cost(this, tx).await?;
        let records = this.as_records().clone();
        let picking_id = records.ensure_one()?.int()?;
        let uid = records.env().uid();
        tx.execute(
            "UPDATE stock_picking \
             SET carrier_tracking_ref = $2, write_uid = $3, write_date = (now() AT TIME ZONE 'UTC') \
             WHERE id = $1",
            &[&picking_id, &tracking, &uid],
        )
        .await?;
        records
            .modified_external(tx, &["carrier_tracking_ref"])
            .await
    }

    /// The transfer that ships an order starts with the order's delivery method, a backorder with
    /// the method of the transfer it was split from.
    #[method(override)]
    async fn _after_stock_confirmation(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        sup.call(tx, records, ()).await?;
        tx.flush().await?;
        let changed = tx
            .query(
                "UPDATE stock_picking p SET carrier_id = chosen.carrier_id \
                 FROM (SELECT t.id, COALESCE(parent.carrier_id, o.carrier_id) AS carrier_id \
                       FROM stock_picking t \
                       LEFT JOIN stock_picking parent ON parent.id = t.backorder_id \
                       LEFT JOIN sale_stock_delivery_link l ON l.picking_id = t.id \
                       LEFT JOIN sale_order o ON o.id = l.order_id \
                       WHERE t.id = ANY($1) AND t.carrier_id IS NULL) chosen \
                 WHERE p.id = chosen.id AND chosen.carrier_id IS NOT NULL RETURNING p.id::int8",
                &[&records.ids()],
            )
            .await?
            .iter()
            .map(|row| row.try_get(0).map_err(db_err))
            .collect::<Result<Vec<i64>>>()?;
        tx.invalidate_records(&records.browse(changed)?, Some(&["carrier_id"]))
            .await
    }
}

#[extend(SaleOrder, addon = "stock_delivery")]
pub struct SaleOrderDelivery {
    /// Selected shipping carrier for this quotation / sales order.
    #[field(
        many2one,
        comodel = "delivery.carrier",
        check_company = true,
        string = "Delivery Method"
    )]
    pub carrier_id: Option<RecId>,
    /// Last computed shipping cost for the selected carrier.
    #[field(float, digits = "Product Price", default = 0, string = "Shipping Cost")]
    pub delivery_price: Decimal,
}

#[methods(SaleOrder, addon = "stock_delivery")]
impl SaleOrderDelivery {
    /// Compute the shipping charge of the selected method from the goods lines and put it on the
    /// one shipping line of the order; the charge of a method chosen before is replaced.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_add_shipping(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let records = this.as_records().clone();
        records.check_access(tx, Operation::Write).await?;
        let order_id = records.ensure_one()?.int()?;
        let env = records.env().clone();
        let uid = env.uid();
        tx.savepoint(async move |tx| {
            tx.flush().await?;
            let order_rows = tx
                .query(
                    "SELECT state, locked, carrier_id::int8, currency_id::int8, company_id::int8, date_order \
                     FROM sale_order WHERE id = $1 FOR UPDATE",
                    &[&order_id],
                )
                .await?;
            let Some(orow) = order_rows.first() else {
                return Err(Error::missing("Sales order not found."));
            };
            let state: String = orow.try_get(0).map_err(db_err)?;
            let locked: bool = orow.try_get(1).map_err(db_err)?;
            if !matches!(state.as_str(), "draft" | "sent") || locked {
                return Err(Error::user(
                    "Shipping lines can only be added to unlocked draft or sent quotations.",
                ));
            }
            let carrier_id: Option<i64> = orow.try_get(2).map_err(db_err)?;
            let currency_id: i64 = orow.try_get(3).map_err(db_err)?;
            let company_id: i64 = orow.try_get(4).map_err(db_err)?;
            let day = erp_addon_sale::order_day(&env, orow.try_get(5).map_err(db_err)?)?;
            let Some(carrier_id) = carrier_id else {
                return Err(Error::user("Select a delivery method first."));
            };
            let carrier = load_carrier_pricing(tx, carrier_id).await?;
            let (home, scale) = company_currency(tx, company_id).await?;
            let carrier_prod_rows = tx
                .query(
                    "SELECT product_id::int8, name FROM delivery_carrier WHERE id = $1",
                    &[&carrier_id],
                )
                .await?;
            let cprow = carrier_prod_rows
                .first()
                .ok_or_else(|| Error::missing("Delivery carrier not found."))?;
            let delivery_product_id: i64 = cprow.try_get(0).map_err(db_err)?;
            let carrier_name: String = cprow.try_get(1).map_err(db_err)?;

            // shortcut: a line typed by hand with the product of a shipping method counts as its
            // charge; mark the lines when users need such a line next to the charge
            let charges: Vec<(i64, i64)> = tx
                .query(
                    "SELECT l.id::int8, l.product_id::int8 FROM sale_order_line l \
                     WHERE l.order_id = $1 AND l.display_type IS NULL \
                       AND EXISTS (SELECT 1 FROM delivery_carrier c WHERE c.product_id = l.product_id \
                                   AND (c.company_id IS NULL OR c.company_id = $2)) \
                     ORDER BY l.id",
                    &[&order_id, &company_id],
                )
                .await?
                .iter()
                .map(|row| {
                    Ok((
                        row.try_get(0).map_err(db_err)?,
                        row.try_get(1).map_err(db_err)?,
                    ))
                })
                .collect::<Result<_>>()?;
            let charge_ids: Vec<i64> = charges.iter().map(|(line, _)| *line).collect();

            let m_rows = tx
                .query(
                    "SELECT COALESCE(sum(base_qty * COALESCE(pt.weight, 0)), 0), \
                            COALESCE(sum(base_qty * COALESCE(pt.volume, 0)), 0), \
                            COALESCE(sum(price_subtotal), 0), \
                            COALESCE(sum(base_qty), 0) \
                     FROM ( \
                       SELECT l.product_id, \
                              l.price_subtotal, \
                              CASE WHEN lu.factor IS NOT NULL AND pu.factor IS NOT NULL AND pu.factor <> 0 \
                                   THEN l.product_uom_qty * lu.factor / pu.factor \
                                   ELSE l.product_uom_qty END AS base_qty \
                       FROM sale_order_line l \
                       JOIN product_product pp ON pp.id = l.product_id \
                       JOIN product_template pt ON pt.id = pp.product_tmpl_id \
                       LEFT JOIN uom_uom lu ON lu.id = l.product_uom_id \
                       LEFT JOIN uom_uom pu ON pu.id = pt.uom_id \
                       WHERE l.order_id = $1 AND l.id <> ALL($2) AND l.display_type IS NULL \
                     ) lines \
                     JOIN product_product pp ON pp.id = lines.product_id \
                     JOIN product_template pt ON pt.id = pp.product_tmpl_id",
                    &[&order_id, &charge_ids],
                )
                .await?;
            let mrow = m_rows
                .first()
                .ok_or_else(|| Error::internal("Sales order shipment metrics returned no row."))?;
            let metrics = ShipmentMetrics {
                weight: mrow.try_get(0).map_err(db_err)?,
                volume: mrow.try_get(1).map_err(db_err)?,
                order_price: exchanged(
                    tx,
                    &env,
                    mrow.try_get(2).map_err(db_err)?,
                    (currency_id, home),
                    company_id,
                    day,
                )
                .await?,
                quantity: mrow.try_get(3).map_err(db_err)?,
            };
            let price = rate_shipment(&carrier, &metrics, scale)?;
            let price =
                exchanged(tx, &env, price, (home, currency_id), company_id, day).await?;

            let kept = charges
                .iter()
                .find(|(_, product)| *product == delivery_product_id)
                .map(|(line, _)| *line);
            let lines = env.records("sale.order.line")?;
            lines
                .browse(charge_ids.into_iter().filter(|line| Some(*line) != kept))?
                .unlink(tx)
                .await?;
            // two methods can share a product: the line takes the name of the selected one
            let vals = RawVals::new()
                .set_cell("name", Cell::Str(carrier_name.into()))
                .set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE))
                .set_cell("price_unit", Cell::Decimal(price));
            if let Some(line) = kept {
                lines.browse([line])?.write(tx, vals).await?;
            } else {
                let vals = vals
                    .set_cell("order_id", Cell::Id(order_id))
                    .set_cell("product_id", Cell::Id(delivery_product_id));
                lines.create(tx, vec![vals]).await?;
            }

            tx.execute(
                "UPDATE sale_order \
                 SET delivery_price = $2, write_uid = $3, write_date = (now() AT TIME ZONE 'UTC') \
                 WHERE id = $1",
                &[&order_id, &price, &uid],
            )
            .await?;
            records.modified_external(tx, &["delivery_price"]).await?;
            Ok(())
        })
        .await
    }
}
