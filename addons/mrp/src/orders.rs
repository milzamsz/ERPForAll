// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

async fn default_order(env: &Env, tx: &mut Transaction, v: &mut RawVals) -> Result<()> {
    let bom = env.records("mrp.bom")?.browse([need_id(v, "bom_id")?])?;
    let warehouse = env
        .records("stock.warehouse")?
        .browse([need_id(v, "warehouse_id")?])?;
    bom.check_access(tx, Operation::Read).await?;
    warehouse.check_access(tx, Operation::Read).await?;
    let company = bom.related(tx, "company_id").await?.int()?;
    if warehouse.related(tx, "company_id").await?.int()? != company
        || matches!(v.get("company_id"), Some(Cell::Id(id)) if *id!=company)
    {
        return Err(invalid(
            "Select a production definition and warehouse of the same company.",
        ));
    }
    for (field, value) in [
        ("company_id", Cell::Id(company)),
        ("product_id", bom.cell(tx, "product_id").await?),
        ("state", Cell::Str("draft".into())),
        ("short_close_reason", Cell::Null),
        ("cancel_reason", Cell::Null),
        ("name", Cell::Str("New".into())),
        ("produced_qty", Cell::Decimal(Decimal::ZERO)),
    ] {
        v.insert(field.into(), value);
    }
    if !matches!(v.get("stock_location_id"), Some(Cell::Id(_) | Cell::Int(_))) {
        v.insert(
            "stock_location_id".into(),
            warehouse.cell(tx, "lot_stock_id").await?,
        );
    }
    if !matches!(
        v.get("production_location_id"),
        Some(Cell::Id(_) | Cell::Int(_))
    ) {
        v.insert(
            "production_location_id".into(),
            Cell::Id(xml_id(env, tx, "mrp.location_production").await?),
        );
    }
    Ok(())
}

// Postings have the decimals of Product Unit. A finer plan could never be posted in full.
const RELEASE_MATERIALS:&str="WITH RECURSIVE expansion AS (
    SELECT b.id AS revision,o.quantity/b.quantity AS scale,NULL::bigint AS root_operation,0 AS depth
      FROM mrp_production o JOIN mrp_bom b ON b.id=o.bom_id WHERE o.id=$1
    UNION ALL SELECT b.id,(CASE WHEN l.basis='fixed' THEN l.quantity ELSE l.quantity*x.scale END)/b.quantity,
        COALESCE(x.root_operation,l.operation_id), x.depth+1
      FROM expansion x JOIN mrp_bom_line l ON l.bom_id=x.revision JOIN mrp_bom b ON b.id=l.phantom_bom_id
      WHERE x.depth<64)
  INSERT INTO mrp_material (company_id,production_id,bom_line_id,product_id,uom_id,workorder_id,role,planned_qty,done_qty,allocation_percent,fixed_cost,issue_method,create_uid,write_uid,create_date,write_date)
   SELECT o.company_id,o.id,l.id,l.product_id,t.uom_id,w.id,l.role,
          GREATEST(round(CASE WHEN l.basis='fixed' THEN l.quantity ELSE l.quantity*x.scale END,unit.digits),round(power(10::numeric,-unit.digits),unit.digits)),0,l.allocation_percent,l.fixed_cost,l.issue_method,$2,$2,now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC'
     FROM expansion x JOIN mrp_bom_line l ON l.bom_id=x.revision JOIN mrp_production o ON o.id=$1
     JOIN product_product p ON p.id=l.product_id JOIN product_template t ON t.id=p.product_tmpl_id
     LEFT JOIN mrp_workorder w ON w.production_id=o.id AND w.operation_id=COALESCE(x.root_operation,l.operation_id)
     CROSS JOIN (SELECT COALESCE((SELECT digits FROM decimal_precision WHERE name='Product Unit'),2) AS digits) unit
     WHERE l.phantom_bom_id IS NULL AND (x.depth=0 OR l.role='component') ORDER BY x.depth,l.id";

#[methods(Production, addon = "mrp")]
impl Production {
    #[compute(depends=["state","material_ids.done_qty","material_ids.planned_qty","stock_location_id"],depends_context=["uid","allowed_company_ids"])]
    async fn _compute_availability(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Production>,
    ) -> Result<()> {
        use std::collections::HashMap;
        let ids = this.ids();
        let rows = tx.query("WITH demand AS (
            SELECT o.id,o.company_id,o.stock_location_id,m.product_id,
                   sum(greatest(m.planned_qty-m.done_qty,0)) AS needed
            FROM mrp_production o JOIN mrp_material m ON m.production_id=o.id AND m.role='component'
            WHERE o.id=ANY($1) GROUP BY o.id,m.product_id
        ), positions AS (
            SELECT d.id,d.needed,coalesce(sum(q.quantity-q.reserved_quantity),0) AS available
            FROM demand d LEFT JOIN stock_quant q ON q.company_id=d.company_id AND q.location_id=d.stock_location_id
                AND q.product_id=d.product_id AND q.owner_id IS NULL AND q.package_id IS NULL GROUP BY d.id,d.product_id,d.needed
        ) SELECT o.id, CASE WHEN o.state='draft' THEN 'Check on release' WHEN o.state='cancel' THEN 'Cancelled'
            WHEN o.state IN ('produced','closed') OR coalesce(max(p.needed),0)=0 THEN 'Complete'
            WHEN bool_or(p.needed>p.available) THEN 'Shortage' ELSE 'Available' END
            FROM mrp_production o LEFT JOIN positions p ON p.id=o.id WHERE o.id=ANY($1) GROUP BY o.id", &[&ids]).await?;
        let mut status = HashMap::<i64, String>::new();
        for row in rows {
            status.insert(row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?);
        }
        for (i, rec) in this.rec_ids().iter().enumerate() {
            let label = match rec.as_real().or(rec.origin()) {
                Some(id) => status
                    .get(&id.get())
                    .ok_or_else(|| invalid("The order no longer exists."))?
                    .as_str(),
                None => "Check on release",
            };
            out.set(i, Production::AVAILABILITY, label.to_owned())?;
        }
        Ok(())
    }
    #[method(override)]
    async fn default_get(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
        fields: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut v: erp_sdk::ValueMap = sup.call(tx, this.as_records(), (fields.clone(),)).await?;
        if fields.iter().any(|f| f == "production_location_id") {
            v.insert(
                "production_location_id".into(),
                Value::Int(xml_id(this.env(), tx, "mrp.location_production").await?),
            );
        }
        if fields.iter().any(|f| f == "company_id")
            && let Some(company) = this.env().company_id()?
        {
            v.insert("company_id".into(), Value::Int(company));
        }
        Ok(v)
    }
    #[onchange("bom_id")]
    async fn _onchange_definition(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        for r in this.as_records().iter() {
            let b = r.related(tx, "bom_id").await?;
            if !b.is_empty() {
                let vals = RawVals::new()
                    .set_cell("product_id", b.cell(tx, "product_id").await?)
                    .set_cell("company_id", b.cell(tx, "company_id").await?);
                r.write_base(tx, vals).await?;
            }
        }
        Ok(OnchangeResult::none())
    }
    #[onchange("warehouse_id")]
    async fn _onchange_stock_bin(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        for r in this.as_records().iter() {
            let warehouse = r.related(tx, "warehouse_id").await?;
            if !warehouse.is_empty() {
                let value = warehouse.cell(tx, "lot_stock_id").await?;
                r.write_base(tx, RawVals::new().set_cell("stock_location_id", value))
                    .await?;
            }
        }
        Ok(OnchangeResult::none())
    }
    #[method(override)]
    async fn create(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
        mut rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for v in &mut rows {
            default_order(this.env(), tx, v).await?;
        }
        let rec: Records = sup.call(tx, this.as_records(), (rows,)).await?;
        tx.flush().await?;
        tx.execute(
            "UPDATE mrp_production SET name='MO/'||id WHERE id=ANY($1)",
            &[&rec.ids()],
        )
        .await?;
        rec.modified_external(tx, &["name"]).await?;
        Ok(rec)
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let rec = this.as_records();
        rec.check_access(tx, Operation::Write).await?;
        if [
            "name",
            "state",
            "company_id",
            "product_id",
            "produced_qty",
            "short_close_reason",
            "cancel_reason",
            "material_ids",
            "workorder_ids",
            "bom_id",
            "warehouse_id",
        ]
        .iter()
        .any(|f| vals.contains(f) || vals.commands(f).is_some())
        {
            return Err(invalid(
                "The order identity, definition, warehouse and posted quantities are managed by the production workflow.",
            ));
        }
        for id in rec.ids() {
            let row = this.env().records("mrp.production")?.browse([id])?;
            if lock_order(&row, tx).await? != "draft"
                && !(vals.len() == 1 && vals.commands("event_ids").is_some())
            {
                return Err(invalid(
                    "Edit planned quantities and locations before release.",
                ));
            }
        }
        sup.call(tx, rec, (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Production>, tx: &mut Transaction, sup: Super) -> Result<()> {
        let rec = this.as_records();
        rec.check_access(tx, Operation::Unlink).await?;
        for id in rec.ids() {
            let o = this.env().records("mrp.production")?.browse([id])?;
            if lock_order(&o, tx).await? != "draft" {
                return Err(invalid(
                    "Released manufacturing orders retain their transaction history.",
                ));
            }
        }
        sup.call(tx, rec, ()).await
    }
    /// Integration hook after material and operation snapshots exist.
    #[method]
    async fn _mrp_after_release(
        _this: &RecordSet<Production>,
        _tx: &mut Transaction,
    ) -> Result<()> {
        Ok(())
    }
    /// Settlement happens in the same transaction as the technical close.
    #[method]
    async fn _mrp_before_close(_this: &RecordSet<Production>, _tx: &mut Transaction) -> Result<()> {
        Ok(())
    }
    /// Refuses a cancellation while another document of the order is still open.
    #[method]
    async fn _mrp_before_cancel(
        _this: &RecordSet<Production>,
        _tx: &mut Transaction,
    ) -> Result<()> {
        Ok(())
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_release(this: &RecordSet<Production>, tx: &mut Transaction) -> Result<()> {
        tx.savepoint(async move |tx| {
        let r = this.as_records();
        let id = r.int()?;
        require_group(tx, this.env(), "mrp.group_mrp_planner").await?;
        let state = lock_order(r, tx).await?;
        if state != "draft" {
            return Ok(());
        }
        let quantity: Decimal = tx.query("SELECT quantity FROM mrp_production WHERE id=$1",&[&id]).await?[0].try_get(0).map_err(db)?;
        let postable: Decimal = this.env().records("uom.uom")?.call(tx, "round", (quantity,)).await?;
        if quantity != postable {
            return Err(Error::validation(format!(
                "The order quantity {} has more decimals than a posting may have. Enter {postable} or another quantity within the Product Unit precision, then release the order.",
                quantity.normalize()
            )));
        }
        let now=tx.now().unwrap_or_else(DateTime::now);
        let today:Date=tx.query("SELECT (coalesce(o.scheduled_date,$2::timestamp) AT TIME ZONE 'UTC' AT TIME ZONE coalesce(nullif(c.tz,''),'UTC'))::date
            FROM mrp_production o JOIN res_company c ON c.id=o.company_id WHERE o.id=$1",&[&id,&now]).await?[0].try_get(0).map_err(db)?;
        let valid=tx.query("SELECT o.id FROM mrp_production o JOIN mrp_bom b ON b.id=o.bom_id
              JOIN stock_warehouse h ON h.id=o.warehouse_id JOIN stock_location l ON l.id=o.stock_location_id JOIN stock_location v ON v.id=o.production_location_id
              WHERE o.id=$1 AND o.company_id=b.company_id AND h.company_id=o.company_id AND b.product_id=o.product_id
              AND b.state='published' AND daterange(b.effective_from,b.effective_to,'[]') @> $2::date
              AND l.active AND l.usage='internal' AND l.company_id=o.company_id AND l.warehouse_id=h.id
              AND v.active AND v.usage='production' AND (v.company_id IS NULL OR v.company_id=o.company_id)
              FOR SHARE OF b",&[&id,&today]).await?;
        if valid.is_empty() {
            return Err(invalid(
                "Release requires an effective published revision, an active stock bin in this warehouse, and a production location of this company.",
            ));
        }
        let stale=tx.query("WITH RECURSIVE revisions(id,depth) AS (
            SELECT bom_id,0 FROM mrp_production WHERE id=$1
            UNION ALL SELECT l.phantom_bom_id,r.depth+1 FROM revisions r JOIN mrp_bom_line l ON l.bom_id=r.id
            WHERE l.phantom_bom_id IS NOT NULL AND r.depth<64)
            SELECT 1 FROM revisions r JOIN mrp_bom b ON b.id=r.id JOIN mrp_production o ON o.id=$1
            WHERE b.state<>'published' OR NOT (daterange(b.effective_from,b.effective_to,'[]') @> $2::date)
            OR (r.depth=64 AND EXISTS(SELECT 1 FROM mrp_bom_line WHERE bom_id=r.id AND phantom_bom_id IS NOT NULL)) LIMIT 1",&[&id,&today]).await?;
        if !stale.is_empty() {
            return Err(invalid(
                "A nested phantom revision is no longer effective at the order date. Select an effective production definition.",
            ));
        }
        let uid = this.env().uid();
        let centers = tx.query("WITH created AS (INSERT INTO mrp_workorder (name,company_id,production_id,operation_id,workcenter_id,sequence,instructions,duration_minutes,state,actual_minutes,create_uid,write_uid,create_date,write_date)
           SELECT o.name||' · '||op.name,o.company_id,o.id,op.id,op.workcenter_id,op.sequence,op.instructions,
                  greatest(round(CASE WHEN op.basis='fixed' THEN op.duration_minutes ELSE op.duration_minutes*o.quantity/b.quantity END,8),0.00000001),'ready',0,$2,$2,now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC'
             FROM mrp_production o JOIN mrp_bom b ON b.id=o.bom_id JOIN mrp_routing_operation op ON op.bom_id=b.id WHERE o.id=$1 ORDER BY op.sequence RETURNING workcenter_id) SELECT DISTINCT workcenter_id FROM created",&[&id,&uid]).await?;
        tx.execute("WITH steps AS (SELECT id, lag(id) OVER (ORDER BY sequence,id) AS previous FROM mrp_workorder WHERE production_id=$1)
            UPDATE mrp_workorder w SET predecessor_id=s.previous FROM steps s WHERE s.id=w.id AND s.previous IS NOT NULL",&[&id]).await?;
        tx.execute(RELEASE_MATERIALS, &[&id, &uid]).await?;
        tx.execute(
            "UPDATE mrp_production SET state='released',write_uid=$2,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",
            &[&id, &uid],
        )
        .await?;
        // Set-based creation changes inverse lists on the order and its work centers.
        tx.invalidate_records(r, Some(&["material_ids", "workorder_ids"])).await?;
        let center_ids = centers.iter().map(|row| row.try_get::<_,i64>(0).map_err(db)).collect::<Result<Vec<_>>>()?;
        if !center_ids.is_empty() {
            let centers = this.env().records("mrp.workcenter")?.browse(center_ids)?;
            tx.invalidate_records(&centers, Some(&["workorder_ids","dashboard_card"])).await?;
        }
        r.modified_external(tx, &["state"]).await?;
        r.call::<(), ()>(tx, "_mrp_after_release", ()).await
        }).await
    }
    /// Accept actual yield so accounting can prepare adjustments before normal settlement and close.
    #[method]
    #[rpc(effect=write)]
    async fn action_close_short(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
        prompt_value: String,
    ) -> Result<()> {
        tx.savepoint(async move |tx| {
        let r = this.as_records();
        require_group(tx, r.env(), "mrp.group_mrp_manager").await?;
        let state = lock_order(r, tx).await?;
        let reason = prompt_value.trim();
        if reason.is_empty() || reason.chars().count() > 2000 {
            return Err(invalid(
                "Enter the reason for accepting the reduced output (up to 2000 characters).",
            ));
        }
        if matches!(state.as_str(),"produced"|"closed") && r.cell(tx, "short_close_reason").await? == Cell::Str(reason.into())
        {
            return Ok(());
        }
        let count=tx.execute("UPDATE mrp_production SET short_close_reason=$2,state='produced',write_uid=$3,write_date=now() AT TIME ZONE 'UTC'
            WHERE id=$1 AND state='progress' AND produced_qty>0 AND produced_qty<quantity",&[&r.int()?,&reason,&r.env().uid()]).await?;
        if count != 1 {
            return Err(invalid(
                "A short close requires a partially completed order with a positive actual yield.",
            ));
        }
        r.modified_external(tx, &["short_close_reason", "state"]).await
        }).await
    }
    /// Stop an order that will not be made. It keeps its posted transactions, which must balance.
    #[method]
    #[rpc(effect=write)]
    async fn action_cancel(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
        prompt_value: String,
    ) -> Result<()> {
        tx.savepoint(async move |tx| {
        let r = this.as_records();
        let id = r.int()?;
        require_group(tx, r.env(), "mrp.group_mrp_manager").await?;
        let state = lock_order(r, tx).await?;
        let reason = prompt_value.trim();
        if reason.is_empty() || reason.chars().count() > 2000 {
            return Err(invalid(
                "Enter the reason for the cancellation (up to 2000 characters).",
            ));
        }
        match state.as_str() {
            "released" | "progress" => {}
            "cancel" if r.cell(tx, "cancel_reason").await? == Cell::Str(reason.into()) => return Ok(()),
            "cancel" => return Err(invalid("This order is already cancelled.")),
            "draft" => return Err(invalid("Delete the draft order instead of cancelling it.")),
            _ => {
                return Err(invalid(
                    "The output of this order is posted. Reverse it with Unbuild transactions before you cancel the order.",
                ));
            }
        }
        let blockers=tx.query("SELECT EXISTS(SELECT 1 FROM mrp_material WHERE production_id=$1 AND done_qty<>0),
            EXISTS(SELECT 1 FROM mrp_workorder WHERE production_id=$1 AND state='running')",&[&id]).await?;
        if blockers[0].try_get(0).map_err(db)? {
            return Err(invalid(
                "Components or outputs of this order are still posted. Reverse them with Unbuild transactions, the outputs first, then cancel the order.",
            ));
        }
        if blockers[0].try_get(1).map_err(db)? {
            return Err(invalid(
                "Pause the running operation before you cancel the order.",
            ));
        }
        r.call::<(), ()>(tx, "_mrp_before_cancel", ()).await?;
        let drafts=tx.query("SELECT id FROM mrp_event WHERE production_id=$1 AND state='draft' ORDER BY id",&[&id]).await?
            .iter().map(|row| row.try_get::<_,i64>(0).map_err(db)).collect::<Result<Vec<_>>>()?;
        if !drafts.is_empty() {
            r.env().records("mrp.event")?.browse(drafts)?.unlink(tx).await?;
        }
        let uid = r.env().uid();
        // Finished operations keep their times. The others leave the shop floor and the schedule.
        let stopped=tx.query("UPDATE mrp_workorder SET state='cancel',planned_start=NULL,planned_end=NULL,write_uid=$2,write_date=now() AT TIME ZONE 'UTC'
            WHERE production_id=$1 AND state<>'done' RETURNING id",&[&id,&uid]).await?
            .iter().map(|row| row.try_get::<_,i64>(0).map_err(db)).collect::<Result<Vec<_>>>()?;
        if !stopped.is_empty() {
            r.env().records("mrp.workorder")?.browse(stopped)?.modified_external(tx, &["state", "planned_start", "planned_end"]).await?;
        }
        tx.execute(
            "UPDATE mrp_production SET state='cancel',cancel_reason=$2,write_uid=$3,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",
            &[&id, &reason, &uid],
        )
        .await?;
        r.modified_external(tx, &["state", "cancel_reason"]).await
        }).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_close(this: &RecordSet<Production>, tx: &mut Transaction) -> Result<()> {
        tx.savepoint(async move |tx| {
        let r = this.as_records();
        let id = r.int()?;
        require_group(tx, this.env(), "mrp.group_mrp_manager").await?;
        let state = lock_order(r, tx).await?;
        if state == "closed" {
            return Ok(());
        }
        if state != "produced" {
            return Err(invalid("Post the complete primary output before closing."));
        }
        let pending=tx.query("SELECT 1 WHERE EXISTS(SELECT 1 FROM mrp_workorder WHERE production_id=$1 AND state<>'done')
            OR EXISTS(SELECT 1 FROM mrp_event WHERE production_id=$1 AND state='draft') OR EXISTS(SELECT 1 FROM mrp_material WHERE production_id=$1 AND role='component' AND done_qty=0)",&[&id]).await?;
        if !pending.is_empty() {
            return Err(invalid(
                "Complete all operations, resolve draft transactions and record component consumption before close.",
            ));
        }
        r.call::<(), ()>(tx, "_mrp_before_close", ()).await?;
        tx.execute(
            "UPDATE mrp_production SET state='closed',write_uid=$2,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",
            &[&id, &this.env().uid()],
        )
        .await?;
        r.modified_external(tx, &["state"]).await
        }).await
    }
}

#[methods(Material, addon = "mrp")]
impl Material {
    #[method]
    #[rpc(effect=read)]
    async fn action_record(this: &RecordSet<Material>, tx: &mut Transaction) -> Result<Value> {
        let r = this.as_records();
        r.check_access(tx, Operation::Read).await?;
        let order = r.related(tx, "production_id").await?.int()?;
        let kind = if r.cell(tx, "role").await? == Cell::Str("component".into()) {
            "consume"
        } else {
            "produce"
        };
        Ok(Value::Json(Arc::new(
            erp_sdk::serde_json::json!({"type":"ir.actions.act_window","name":"Record Production Transaction","res_model":"mrp.event","views":[[false,"form"]],"target":"new","context":{"default_material_id":r.int()?,"default_production_id":order,"default_kind":kind}}),
        )))
    }
}
