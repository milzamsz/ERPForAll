// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

fn quantity_delta(kind: &str, role: &str, original: Option<&str>) -> Result<(bool, i32)> {
    match (kind, role, original) {
        ("consume", "component", None) => Ok((true, 1)),
        ("produce", "primary" | "co_product" | "by_product" | "intermediate", None) => {
            Ok((false, 1))
        }
        ("scrap", _, None) => Ok((true, 0)),
        ("rework", "primary" | "co_product" | "by_product" | "intermediate", Some("produce")) => {
            Ok((true, -1))
        }
        ("unbuild", "component", Some("consume")) => Ok((false, -1)),
        ("unbuild", "primary" | "co_product" | "by_product" | "intermediate", Some("produce")) => {
            Ok((true, -1))
        }
        _ => Err(invalid(
            "Choose a transaction compatible with this material and its original posting.",
        )),
    }
}

fn proportional_backflush(
    planned: Decimal,
    produced_after: Decimal,
    target: Decimal,
    consumed: Decimal,
) -> Result<Decimal> {
    if target <= Decimal::ZERO || produced_after < Decimal::ZERO || produced_after > target {
        return Err(invalid("Production exceeds the order quantity."));
    }
    let total = planned
        .checked_mul(produced_after)
        .and_then(|n| n.checked_div(target))
        .ok_or_else(|| invalid("Backflush quantity exceeds decimal precision."))?;
    Ok(total
        .checked_sub(consumed)
        .ok_or_else(|| invalid("Backflush quantity exceeds decimal precision."))?
        .max(Decimal::ZERO))
}

async fn draft_values(env: &Env, tx: &mut Transaction, vals: &mut RawVals) -> Result<()> {
    let order = env
        .records("mrp.production")?
        .browse([need_id(vals, "production_id")?])?;
    let mat = env
        .records("mrp.material")?
        .browse([need_id(vals, "material_id")?])?;
    order.check_access(tx, Operation::Read).await?;
    mat.check_access(tx, Operation::Read).await?;
    let state = lock_order(&order, tx).await?;
    if !matches!(state.as_str(), "released" | "progress" | "produced") {
        return Err(invalid("Record transactions for an open, released order."));
    }
    if mat.related(tx, "production_id").await?.int()? != order.int()? {
        return Err(invalid("Select a material from this order."));
    }
    for key in ["picking_id", "move_id", "trigger_event_id"] {
        vals.insert(key.into(), Cell::Null);
    }
    vals.insert("state".into(), Cell::Str("draft".into()));
    vals.insert("name".into(), Cell::Str("New".into()));
    vals.insert("company_id".into(), order.cell(tx, "company_id").await?);
    vals.insert("workorder_id".into(), mat.cell(tx, "workorder_id").await?);
    if let Some(Cell::Str(key)) = vals.get("event_key")
        && (key.trim().is_empty() || key.len() > 160)
    {
        return Err(invalid("Request identity must be between 1 and 160 bytes."));
    }
    if !vals.contains("event_key") {
        vals.insert("event_key".into(), Cell::Null);
    }
    Ok(())
}

#[methods(Event, addon = "mrp")]
impl Event {
    #[method(override)]
    async fn create(
        this: &RecordSet<Event>,
        tx: &mut Transaction,
        mut rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for v in &mut rows {
            draft_values(this.env(), tx, v).await?;
        }
        let rec: Records = sup.call(tx, this.as_records(), (rows,)).await?;
        tx.flush().await?;
        tx.execute(
            "UPDATE mrp_event SET name='TX/'||id WHERE id=ANY($1)",
            &[&rec.ids()],
        )
        .await?;
        rec.modified_external(tx, &["name"]).await?;
        Ok(rec)
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Event>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let rec = this.as_records();
        rec.check_access(tx, Operation::Write).await?;
        if vals
            .iter()
            .any(|(k, _)| !matches!(k, "quantity" | "lot_id" | "reason" | "kind" | "original_id"))
            || vals.iter_commands().next().is_some()
        {
            return Err(invalid(
                "Only quantity, lot, kind, original posting and reason may change on a draft event.",
            ));
        }
        for event in rec.iter() {
            let order = event.related(tx, "production_id").await?;
            lock_order(&order, tx).await?;
            if event.cell(tx, "state").await? != Cell::Str("draft".into()) {
                return Err(invalid(
                    "Posted manufacturing events are immutable. Use a reversing event.",
                ));
            }
        }
        sup.call(tx, rec, (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Event>, tx: &mut Transaction, sup: Super) -> Result<()> {
        let rec = this.as_records();
        rec.check_access(tx, Operation::Unlink).await?;
        for e in rec.iter() {
            let order = e.related(tx, "production_id").await?;
            lock_order(&order, tx).await?;
            if e.cell(tx, "state").await? != Cell::Str("draft".into()) {
                return Err(invalid("Posted events are retained for traceability."));
            }
        }
        sup.call(tx, rec, ()).await
    }
    #[method]
    async fn _mrp_stock_bin(
        _this: &RecordSet<Event>,
        _tx: &mut Transaction,
        default_bin: i64,
    ) -> Result<i64> {
        Ok(default_bin)
    }
    #[method]
    async fn _mrp_before_post(_this: &RecordSet<Event>, _tx: &mut Transaction) -> Result<()> {
        Ok(())
    }
    #[method]
    async fn _mrp_after_post(_this: &RecordSet<Event>, _tx: &mut Transaction) -> Result<()> {
        Ok(())
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_post(this: &RecordSet<Event>, tx: &mut Transaction) -> Result<()> {
        tx.savepoint(async |tx| post(this.as_records(), tx).await)
            .await
    }
}
#[methods(Production, addon = "mrp")]
impl Production {
    /// Scanner/API entry point. A retry with the same payload always returns the same event.
    #[method]
    #[rpc(effect=write)]
    async fn record_event(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
        event_key: String,
        kind: String,
        material_id: i64,
        quantity: String,
        lot_id: Option<i64>,
    ) -> Result<i64> {
        tx.savepoint(async move |tx| {
        let quantity = quantity
            .parse::<Decimal>()
            .map_err(|_| invalid("Enter a decimal quantity."))?;
        require_group(tx, this.env(), "mrp.group_mrp_operator").await?;
        if event_key.trim().is_empty()
            || event_key.len() > 128
            || event_key.starts_with("backflush/")
        {
            return Err(invalid(
                "Supply a distinct request identity of 1 to 128 bytes.",
            ));
        }
        let order = this.as_records();
        lock_order(order, tx).await?;
        let old=tx.query("SELECT id,kind,material_id,quantity,lot_id FROM mrp_event WHERE production_id=$1 AND event_key=$2",&[&order.int()?,&event_key]).await?;
        let events = this.env().records("mrp.event")?;
        let event = if let Some(row) = old.first() {
            if row.try_get::<_, String>(1).map_err(db)? != kind
                || row.try_get::<_, i64>(2).map_err(db)? != material_id
                || row.try_get::<_, Decimal>(3).map_err(db)? != quantity
                || row.try_get::<_, Option<i64>>(4).map_err(db)? != lot_id
            {
                return Err(invalid(
                    "This request identity already identifies a different transaction.",
                ));
            }
            events.browse([row.try_get::<_, i64>(0).map_err(db)?])?
        } else {
            let vals = RawVals::new()
                .set_cell("production_id", Cell::Id(order.int()?))
                .set_cell("event_key", Cell::Str(event_key.into()))
                .set_cell("kind", Cell::Str(kind.into()))
                .set_cell("material_id", Cell::Id(material_id))
                .set_cell("quantity", Cell::Decimal(quantity))
                .set_cell("lot_id", lot_id.map_or(Cell::Null, Cell::Id));
            events.create(tx, vec![vals]).await?
        };
        post(&event, tx).await?;
        event.int()
        }).await
    }
}
async fn backflush(
    env: &Env,
    tx: &mut Transaction,
    order: i64,
    event: i64,
    after: Decimal,
    target: Decimal,
) -> Result<()> {
    let units = env.records("uom.uom")?;
    let rows=tx.query("SELECT m.id,m.planned_qty,m.done_qty,t.tracking FROM mrp_material m JOIN product_product p ON p.id=m.product_id JOIN product_template t ON t.id=p.product_tmpl_id WHERE m.production_id=$1 AND role='component' AND issue_method='backflush' ORDER BY m.id",&[&order]).await?;
    for row in rows {
        let id: i64 = row.try_get(0).map_err(db)?;
        let qty = proportional_backflush(
            row.try_get(1).map_err(db)?,
            after,
            target,
            row.try_get(2).map_err(db)?,
        )?;
        let qty: Decimal = units.call(tx, "round", (qty,)).await?;
        if qty.is_zero() {
            continue;
        }
        if row.try_get::<_, String>(3).map_err(db)? != "none" {
            return Err(invalid(
                "Scan the required input lots or serials before producing the output.",
            ));
        }
        let v = RawVals::new()
            .set_cell("production_id", Cell::Id(order))
            .set_cell("material_id", Cell::Id(id))
            .set_cell("kind", Cell::Str("consume".into()))
            .set_cell("quantity", Cell::Decimal(qty));
        let consumption = env.records("mrp.event")?.create(tx, vec![v]).await?;
        tx.execute(
            "UPDATE mrp_event SET trigger_event_id=$2 WHERE id=$1",
            &[&consumption.int()?, &event],
        )
        .await?;
        tx.invalidate_records(&consumption, Some(&["trigger_event_id"]))
            .await?;
        consumption.call::<(), ()>(tx, "action_post", ()).await?;
    }
    Ok(())
}
erp_sdk::model_ref!(Picking = "stock.picking");
#[extend(Picking, addon = "mrp")]
struct ProductionTransfer {}
#[methods(Picking, addon = "mrp")]
impl ProductionTransfer {
    /// A return would change the stock and leave the quantities of the order as they are.
    #[method(override)]
    async fn _guard_return(
        this: &RecordSet<Picking>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let r = this.as_records();
        let (): () = sup.call(tx, r, ()).await?;
        let rows = tx
            .query(
                "SELECT o.name FROM mrp_event e JOIN mrp_production o ON o.id=e.production_id
            WHERE e.picking_id=ANY($1) AND e.kind<>'scrap' ORDER BY e.id LIMIT 1",
                &[&r.ids()],
            )
            .await?;
        if let Some(row) = rows.first() {
            return Err(Error::validation(format!(
                "This transfer was posted by manufacturing order {}. Record an Unbuild or Rework transaction on the order to reverse it.",
                row.try_get::<_, &str>(0).map_err(db)?
            )));
        }
        Ok(())
    }
}
struct Movement {
    /// The order itself reverses this transfer.
    reversible: bool,
    warehouse: i64,
    src: i64,
    dst: i64,
    product: i64,
    unit: i64,
    lot: Option<i64>,
    quantity: Decimal,
    company: i64,
}
async fn stock(event: &Records, tx: &mut Transaction, m: &Movement) -> Result<()> {
    // Do not inherit user default_* values for documents created as part of another action.
    let mut ctx = event.env().context().clone();
    for k in ctx
        .extra()
        .keys()
        .filter(|s| s.starts_with("default_"))
        .cloned()
        .collect::<Vec<_>>()
    {
        ctx.remove(&k);
    }
    let env = event.env().with_context_replaced(ctx);
    let pickings = env.records("stock.picking")?;
    let reference = format!("MO transaction {}", event.int()?);
    let pid: i64 = pickings
        .call(
            tx,
            "_create_production_picking",
            (m.warehouse, m.src, m.dst, reference.clone()),
        )
        .await?;
    let picking = pickings.browse([pid])?;
    let kind = picking.related(tx, "picking_type_id").await?.int()?;
    let qty = Cell::Decimal(m.quantity);
    let movement = env
        .records("stock.move")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("picking_id", Cell::Id(pid))
                    .set_cell("company_id", Cell::Id(m.company))
                    .set_cell("origin", Cell::Str(reference.into()))
                    .set_cell("picking_type_id", Cell::Id(kind))
                    .set_cell("product_id", Cell::Id(m.product))
                    .set_cell("uom_id", Cell::Id(m.unit))
                    .set_cell("product_uom_qty", qty.clone())
                    .set_cell("location_id", Cell::Id(m.src))
                    .set_cell("location_dest_id", Cell::Id(m.dst)),
            ],
        )
        .await?;
    let mid = movement.int()?;
    tx.flush().await?;
    tx.execute(
        "UPDATE mrp_event SET picking_id=$2,move_id=$3 WHERE id=$1",
        &[&event.int()?, &pid, &mid],
    )
    .await?;
    tx.invalidate_records(event, Some(&["picking_id", "move_id"]))
        .await?;
    if m.reversible {
        picking
            .write(
                tx,
                RawVals::new().set_cell("show_return", Cell::Bool(false)),
            )
            .await?;
    }
    env.records("stock.move.line")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_id", Cell::Id(mid))
                    .set_cell("location_id", Cell::Id(m.src))
                    .set_cell("location_dest_id", Cell::Id(m.dst))
                    .set_cell("quantity", qty)
                    .set_cell("lot_id", m.lot.map_or(Cell::Null, Cell::Id)),
            ],
        )
        .await?;
    picking
        .call::<(), ()>(tx, "_validate_automatic_transfer", ())
        .await?;
    if picking.cell(tx, "state").await? != Cell::Str("done".into()) {
        return Err(invalid(
            "The warehouse did not complete the production transfer.",
        ));
    }
    let deficits=tx.query("SELECT 1 FROM stock_quant q JOIN stock_location l ON l.id=q.location_id WHERE q.company_id=$1 AND q.product_id=$2 AND q.location_id=$3 AND q.lot_id IS NOT DISTINCT FROM $4 AND q.owner_id IS NULL AND q.package_id IS NULL AND l.usage='internal' AND q.quantity<q.reserved_quantity LIMIT 1",&[&m.company,&m.product,&m.src,&m.lot]).await?;
    if !deficits.is_empty() {
        return Err(invalid(
            "Insufficient free stock for this product and lot at the selected bin.",
        ));
    }
    Ok(())
}

async fn post(event: &Records, tx: &mut Transaction) -> Result<()> {
    event.check_access(tx, Operation::Write).await?;
    require_group(tx, event.env(), "mrp.group_mrp_operator").await?;
    let order = event.related(tx, "production_id").await?;
    let oid = order.int()?;
    let id = event.int()?;
    let state = lock_order(&order, tx).await?;
    let rows=tx.query("SELECT e.kind,e.quantity,e.lot_id,e.original_id,e.state,m.id,m.product_id,m.role,m.done_qty,m.planned_qty,o.warehouse_id,o.stock_location_id,o.production_location_id,o.company_id,o.quantity,o.produced_qty,
        m.uom_id,t.tracking,e.reason,e.workorder_id,t.is_storable,t.uom_id
        FROM mrp_event e JOIN mrp_material m ON m.id=e.material_id AND m.production_id=e.production_id
        JOIN mrp_production o ON o.id=m.production_id JOIN product_product p ON p.id=m.product_id JOIN product_template t ON t.id=p.product_tmpl_id WHERE e.id=$1 FOR UPDATE OF e,m",&[&id]).await?;
    let row = rows
        .first()
        .ok_or_else(|| invalid("The event does not belong to this order and material."))?;
    if row.try_get::<_, String>(4).map_err(db)? == "posted" {
        return Ok(());
    }
    if !matches!(state.as_str(), "released" | "progress" | "produced") {
        return Err(invalid("The manufacturing order is not open for posting."));
    }
    let kind: String = row.try_get(0).map_err(db)?;
    let qty: Decimal = row.try_get(1).map_err(db)?;
    let lot: Option<i64> = row.try_get(2).map_err(db)?;
    let original: Option<i64> = row.try_get(3).map_err(db)?;
    let material: i64 = row.try_get(5).map_err(db)?;
    let product: i64 = row.try_get(6).map_err(db)?;
    let role: String = row.try_get(7).map_err(db)?;
    let done: Decimal = row.try_get(8).map_err(db)?;
    let planned: Decimal = row.try_get(9).map_err(db)?;
    let stock_bin: i64 = row.try_get(11).map_err(db)?;
    let bin: i64 = event.call(tx, "_mrp_stock_bin", (stock_bin,)).await?;
    let wip: i64 = row.try_get(12).map_err(db)?;
    let company: i64 = row.try_get(13).map_err(db)?;
    let target: Decimal = row.try_get(14).map_err(db)?;
    let produced: Decimal = row.try_get(15).map_err(db)?;
    let tracking: String = row.try_get(17).map_err(db)?;
    let reason: String = row
        .try_get::<_, Option<String>>(18)
        .map_err(db)?
        .unwrap_or_default();
    let wo: Option<i64> = row.try_get(19).map_err(db)?;
    if row.try_get::<_, i64>(16).map_err(db)? != row.try_get::<_, i64>(21).map_err(db)? {
        return Err(invalid(
            "The inventory unit has changed since release. Restore the released unit before recording this posting.",
        ));
    }
    if !row.try_get::<_, bool>(20).map_err(db)? {
        return Err(invalid("The material must be inventory-tracked."));
    }
    if (tracking == "none") != lot.is_none() || (tracking == "serial" && qty != Decimal::ONE) {
        return Err(invalid(
            "Choose the registered lot, or exactly one unit and serial for serial-tracked items.",
        ));
    }
    if let Some(lot) = lot {
        let rec = event.env().records("stock.lot")?.browse([lot])?;
        rec.check_access(tx, Operation::Read).await?;
        if tx.query("SELECT id FROM stock_lot WHERE id=$1 AND product_id=$2 AND (company_id IS NULL OR company_id=$3)",&[&lot,&product,&company]).await?.is_empty(){return Err(invalid("This lot belongs to a different product or company."));}
        if matches!(kind.as_str(), "consume" | "produce")
            && event
                .env()
                .registry()
                .model("stock.lot")
                .is_some_and(|m| m.field("expiration_date").is_some())
            && let Cell::DateTime(expiry) = rec.cell(tx, "expiration_date").await?
            && expiry <= tx.now().unwrap_or_else(DateTime::now)
        {
            return Err(invalid(
                "This lot has expired. Select an eligible lot to consume or receive.",
            ));
        }
    }
    let units = event.env().records("uom.uom")?;
    let rounded: Decimal = units.call(tx, "round", (qty,)).await?;
    if qty != rounded {
        return Err(invalid(
            "Enter a quantity within the configured Product Unit precision.",
        ));
    }
    let source = if let Some(original) = original {
        let rows=tx.query("SELECT e.kind FROM mrp_event e WHERE e.id=$1 AND e.state='posted' AND e.production_id=$2 AND e.material_id=$3 AND e.lot_id IS NOT DISTINCT FROM $4 AND e.quantity-COALESCE((SELECT sum(a.quantity) FROM mrp_event a WHERE a.original_id=e.id AND a.state='posted'),0)>=$5",&[&original,&oid,&material,&lot,&qty]).await?;
        Some(rows.first().ok_or_else(||invalid("The reversal exceeds its original posting or changes its order, material or lot."))?.try_get::<_,String>(0).map_err(db)?)
    } else {
        None
    };
    let (take, delta) = quantity_delta(&kind, &role, source.as_deref())?;
    let actual = match delta {
        1 => done.checked_add(qty),
        -1 => done.checked_sub(qty),
        _ => Some(done),
    }
    .ok_or_else(|| invalid("Posted quantity exceeds numeric precision."))?;
    if actual < Decimal::ZERO {
        return Err(invalid(
            "This transaction would take back more than was posted.",
        ));
    }
    let extra_yield = role == "primary" && kind == "produce" && actual > target;
    if matches!(kind.as_str(), "scrap" | "rework" | "unbuild")
        || (kind == "consume" && actual > planned)
        || extra_yield
    {
        if extra_yield && reason.trim().is_empty() {
            return Err(invalid(
                "This output exceeds the order quantity. A manufacturing manager can post it with a reason on a production transaction.",
            ));
        }
        if reason.trim().is_empty() {
            return Err(invalid("Record the reason for this production exception."));
        }
        if kind == "unbuild" || actual > planned || extra_yield {
            require_group(tx, event.env(), "mrp.group_mrp_manager").await?;
        }
    }
    if kind == "unbuild" && role == "component" && produced > Decimal::ZERO {
        // Preserve enough consumed material to support units that still exist in stock.
        let needed = proportional_backflush(planned, produced.min(target), target, Decimal::ZERO)?;
        let needed: Decimal = units.call(tx, "round", (needed,)).await?;
        if actual < needed {
            return Err(invalid(
                "Reverse the corresponding finished output before restoring its components.",
            ));
        }
    }
    if kind == "produce"
        && let Some(workorder) = wo
        && !tx
            .query(
                "SELECT id FROM mrp_workorder WHERE id=$1 AND state='ready'",
                &[&workorder],
            )
            .await?
            .is_empty()
    {
        return Err(invalid("Start the operation before posting its outputs."));
    }
    event.call::<(), ()>(tx, "_mrp_before_post", ()).await?;
    if role == "primary" && kind == "produce" {
        // The plan covers the order quantity. Extra yield came out of the same material.
        backflush(event.env(), tx, oid, id, actual.min(target), target).await?;
        if !tx.query("SELECT id FROM mrp_material WHERE production_id=$1 AND role='component' AND issue_method='manual' AND done_qty=0 LIMIT 1",&[&oid]).await?.is_empty(){return Err(invalid("Record material usage before receiving primary output."));}
    }
    let (src, dst) = if kind == "scrap" {
        (
            bin,
            xml_id(event.env(), tx, "stock.stock_location_scrap").await?,
        )
    } else if take {
        (bin, wip)
    } else {
        (wip, bin)
    };
    stock(
        event,
        tx,
        &Movement {
            reversible: kind != "scrap",
            warehouse: row.try_get(10).map_err(db)?,
            src,
            dst,
            product,
            unit: row.try_get(16).map_err(db)?,
            lot,
            quantity: qty,
            company,
        },
    )
    .await?;
    let uid = event.env().uid();
    tx.execute(
        "UPDATE mrp_material SET done_qty=$2,write_uid=$3,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",
        &[&material, &actual, &uid],
    )
    .await?;
    let new_produced = if role == "primary" { actual } else { produced };
    let new_state = if new_produced >= target || (state == "produced" && new_produced == produced) {
        "produced"
    } else {
        "progress"
    };
    tx.execute("UPDATE mrp_production SET short_close_reason=CASE WHEN produced_qty<>$2 THEN NULL ELSE short_close_reason END,produced_qty=$2,state=$3,write_uid=$4,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",&[&oid,&new_produced,&new_state,&uid]).await?;
    tx.execute(
        "UPDATE mrp_event SET state='posted',write_uid=$2,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",
        &[&id, &uid],
    )
    .await?;
    order
        .modified_external(tx, &["state", "produced_qty", "short_close_reason"])
        .await?;
    event
        .env()
        .records("mrp.material")?
        .browse([material])?
        .modified_external(tx, &["done_qty"])
        .await?;
    event.modified_external(tx, &["state"]).await?;
    event.call::<(), ()>(tx, "_mrp_after_post", ()).await
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reversal_restores_only_the_original_material_direction() {
        assert_eq!(
            quantity_delta("unbuild", "component", Some("consume")).unwrap(),
            (false, -1)
        );
        assert_eq!(
            quantity_delta("rework", "primary", Some("produce")).unwrap(),
            (true, -1)
        );
        assert!(quantity_delta("unbuild", "primary", Some("consume")).is_err());
        assert!(quantity_delta("consume", "co_product", None).is_err());
    }
    #[test]
    fn partial_confirmations_consume_cumulative_demand() {
        assert_eq!(
            proportional_backflush(10.into(), 3.into(), 5.into(), 2.into()).unwrap(),
            Decimal::from(4)
        );
        assert_eq!(
            proportional_backflush(10.into(), 5.into(), 5.into(), 6.into()).unwrap(),
            Decimal::from(4)
        );
        assert_eq!(
            proportional_backflush(10.into(), 1.into(), 5.into(), 4.into()).unwrap(),
            Decimal::ZERO
        );
        assert!(proportional_backflush(10.into(), 6.into(), 5.into(), 0.into()).is_err());
    }
}
