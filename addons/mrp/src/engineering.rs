// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_sdk::ValueMap;

async fn lock_definitions(
    env: &Env,
    tx: &mut Transaction,
    ids: &[i64],
    allow_published: bool,
) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    env.records("mrp.bom")?
        .browse(ids.iter().copied())?
        .check_access(tx, Operation::Write)
        .await?;
    tx.flush().await?;
    for row in tx
        .query(
            "SELECT state FROM mrp_bom WHERE id=ANY($1) ORDER BY id FOR UPDATE",
            &[&ids],
        )
        .await?
    {
        if !allow_published && row.try_get::<_, String>(0).map_err(db)? != "draft" {
            return Err(invalid(
                "Create a new revision to change a published production definition.",
            ));
        }
    }
    // A concurrent change to a child must invalidate a publisher's repeatable-read snapshot.
    tx.execute(
        "UPDATE mrp_bom SET write_date=now() AT TIME ZONE 'UTC' WHERE id=ANY($1)",
        &[&ids],
    )
    .await?;
    Ok(())
}

macro_rules! reject_upsert {
    ($ty:ident) => {
        #[methods($ty, addon="mrp")]
        impl $ty {
            #[method(override)]
            async fn upsert(_this:&RecordSet<$ty>, _tx:&mut Transaction, _call:erp_sdk::UpsertCall, _sup:Super)->Result<erp_sdk::UpsertResult>{
                Err(invalid("Use create or edit on the manufacturing record so its workflow can validate the change."))
            }
        }
    }
}

macro_rules! definition_detail {
    ($ty:ident) => {
        #[methods($ty, addon = "mrp")]
        impl $ty {
            #[method(override)]
            async fn create(
                this: &RecordSet<$ty>,
                tx: &mut Transaction,
                rows: Vec<RawVals>,
                sup: Super,
            ) -> Result<Records> {
                let ids = rows
                    .iter()
                    .map(|v| need_id(v, "bom_id"))
                    .collect::<Result<Vec<_>>>()?;
                lock_definitions(this.env(), tx, &ids, false).await?;
                sup.call(tx, this.as_records(), (rows,)).await
            }
            #[method(override)]
            async fn write(
                this: &RecordSet<$ty>,
                tx: &mut Transaction,
                vals: RawVals,
                sup: Super,
            ) -> Result<()> {
                this.as_records().check_access(tx, Operation::Write).await?;
                if vals.contains("bom_id") {
                    return Err(invalid(
                        "Create a line on the destination revision instead of moving it.",
                    ));
                }
                let ids = this.as_records().related(tx, "bom_id").await?.ids();
                lock_definitions(this.env(), tx, &ids, false).await?;
                sup.call(tx, this.as_records(), (vals,)).await
            }
            #[method(override)]
            async fn unlink(this: &RecordSet<$ty>, tx: &mut Transaction, sup: Super) -> Result<()> {
                this.as_records()
                    .check_access(tx, Operation::Unlink)
                    .await?;
                let ids = this.as_records().related(tx, "bom_id").await?.ids();
                lock_definitions(this.env(), tx, &ids, false).await?;
                sup.call(tx, this.as_records(), ()).await
            }
        }
        reject_upsert!($ty);
    };
}
definition_detail!(RoutingOperation);
definition_detail!(BomLine);
reject_upsert!(Bom);
reject_upsert!(Production);
reject_upsert!(Event);
reject_upsert!(Workorder);

#[methods(Bom, addon = "mrp")]
impl Bom {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<Bom>,
        tx: &mut Transaction,
        fields: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let mut values: ValueMap = sup.call(tx, this.as_records(), (fields.clone(),)).await?;
        if fields.iter().any(|field| field == "effective_from") {
            values
                .entry("effective_from".into())
                .or_insert(Value::Date(this.env().context_today()?));
        }
        if fields.iter().any(|field| field == "company_id")
            && let Some(id) = this.env().company_id()?
        {
            values.entry("company_id".into()).or_insert(Value::Int(id));
        }
        Ok(values)
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_new_revision(
        this: &RecordSet<Bom>,
        tx: &mut Transaction,
        prompt_value: String,
    ) -> Result<Value> {
        let r = this.ensure_one()?.as_records();
        require_group(tx, r.env(), "mrp.group_mrp_planner").await?;
        let revision = prompt_value.trim();
        if revision.is_empty() || revision.chars().count() > 64 {
            return Err(invalid("Enter a new revision code of up to 64 characters."));
        }
        tx.savepoint(async |tx| {
            r.check_access(tx,Operation::Read).await?;
            let mut values=ValueMap::new();
            values.insert("revision".into(),Value::str(revision));
            values.insert("effective_from".into(),Value::Date(r.env().context_today()?));
            values.insert("effective_to".into(),Value::False);
            values.insert("operation_ids".into(),Value::list([]));
            values.insert("line_ids".into(),Value::list([]));
            let next=r.copy(tx,Some(values)).await?;
            let mut parent=ValueMap::new();
            parent.insert("bom_id".into(),Value::Int(next.int()?));
            let mut operations=std::collections::BTreeMap::new();
            for op in r.related(tx,"operation_ids").await?.iter(){
                let mut values=parent.clone();
                let origin=match op.cell(tx,"origin_id").await? {Cell::Id(first)=>first,_=>op.int()?};
                values.insert("origin_id".into(),Value::Int(origin));
                let copy=op.copy(tx,Some(values)).await?;
                operations.insert(op.int()?,copy.int()?);
            }
            for line in r.related(tx,"line_ids").await?.iter(){
                let mut values=parent.clone();
                if let Cell::Id(op)=line.cell(tx,"operation_id").await? {
                    values.insert("operation_id".into(),Value::Int(*operations.get(&op).ok_or_else(||invalid("The material uses an operation from a different revision."))?));
                }
                line.copy(tx,Some(values)).await?;
            }
            Ok(Value::Json(Arc::new(erp_sdk::serde_json::json!({"type":"ir.actions.act_window","name":"New production revision","target":"current","res_model":"mrp.bom","res_id":next.int()?,"views":[[false,"form"]]}))))
        }).await
    }
    #[method(override)]
    async fn create(
        this: &RecordSet<Bom>,
        tx: &mut Transaction,
        mut rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for v in &mut rows {
            v.insert("state".into(), Cell::Str("draft".into()));
            if !v.contains("company_id")
                && let Some(company) = this.env().company_id()?
            {
                v.insert("company_id".into(), Cell::Id(company));
            }
        }
        sup.call(tx, this.as_records(), (rows,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Bom>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("state") {
            return Err(invalid("Use Publish to release a production definition."));
        }
        lock_definitions(
            this.env(),
            tx,
            &this.ids(),
            vals.len() == 1 && vals.contains("effective_to"),
        )
        .await?;
        if let Some(value) = vals.get("effective_to") {
            let deadline = match value {
                Cell::Date(d) => Some(*d),
                Cell::Null => None,
                _ => return Err(invalid("Enter a valid effective-through date.")),
            };
            let extended=tx.query("SELECT 1 FROM mrp_bom WHERE id=ANY($1) AND state='published' AND effective_to IS NOT NULL AND ($2::date IS NULL OR $2>effective_to) LIMIT 1",&[&this.ids(), &deadline]).await?;
            if !extended.is_empty() {
                return Err(invalid(
                    "A published effective period can only be shortened. Publish a new revision to extend it.",
                ));
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Bom>, tx: &mut Transaction, sup: Super) -> Result<()> {
        lock_definitions(this.env(), tx, &this.ids(), false).await?;
        sup.call(tx, this.as_records(), ()).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_publish(this: &RecordSet<Bom>, tx: &mut Transaction) -> Result<()> {
        let rec = this.as_records();
        let id = rec.int()?;
        require_group(tx, this.env(), "mrp.group_mrp_planner").await?;
        lock_definitions(this.env(), tx, &[id], false).await?;
        // Two products can introduce a cycle when published concurrently. Touch a shared
        // company row before traversing the graph so one stale snapshot retries at commit.
        tx.execute("INSERT INTO mrp_publication_gate(company_id,create_uid,write_uid,create_date,write_date)
            SELECT company_id,$2,$2,now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC' FROM mrp_bom WHERE id=$1
            ON CONFLICT(company_id) DO UPDATE SET write_uid=EXCLUDED.write_uid,write_date=EXCLUDED.write_date",&[&id,&this.env().uid()]).await?;
        let rows=tx.query("SELECT COUNT(*) FILTER(WHERE role='primary'),COUNT(*) FILTER(WHERE role='component'),
                    COALESCE(SUM(allocation_percent) FILTER(WHERE role IN ('co_product','by_product','intermediate')),0)::numeric
                 FROM mrp_bom_line WHERE bom_id=$1",&[&id]).await?;
        let row = &rows[0];
        if row.try_get::<_, i64>(0).map_err(db)? != 1
            || row.try_get::<_, i64>(1).map_err(db)? == 0
            || row.try_get::<_, Decimal>(2).map_err(db)? > Decimal::from(100)
        {
            return Err(invalid(
                "Define exactly one primary output, at least one component, and at most 100% secondary output shares.",
            ));
        }
        let invalid_rows=tx.query("SELECT l.id FROM mrp_bom_line l JOIN mrp_bom b ON b.id=l.bom_id
          JOIN product_product p ON p.id=l.product_id JOIN product_template t ON t.id=p.product_tmpl_id
          LEFT JOIN mrp_routing_operation op ON op.id=l.operation_id
          LEFT JOIN mrp_bom phantom ON phantom.id=l.phantom_bom_id
          WHERE b.id=$1 AND (NOT t.is_storable OR (t.company_id IS NOT NULL AND t.company_id<>b.company_id)
          OR (l.role='primary' AND (l.product_id<>b.product_id OR l.quantity<>b.quantity OR l.basis<>'variable'))
          OR (l.role IN ('primary','component') AND (l.fixed_cost<>0 OR l.allocation_percent<>0))
          OR (l.role='component' AND l.product_id=b.product_id)
          OR (op.id IS NOT NULL AND op.bom_id<>b.id)
          OR (phantom.id IS NOT NULL AND (l.role<>'component' OR phantom.state<>'published' OR phantom.product_id<>l.product_id
          OR phantom.company_id<>b.company_id OR EXISTS (SELECT 1 FROM mrp_bom_line x WHERE x.bom_id=phantom.id AND x.role NOT IN ('primary','component'))))) LIMIT 1",&[&id]).await?;
        if !invalid_rows.is_empty() {
            return Err(invalid(
                "Review product ownership and tracking, the primary output quantity, operation assignment and phantom revision.",
            ));
        }
        let routed_phantoms=tx.query("SELECT 1 FROM mrp_bom_line l JOIN mrp_routing_operation op ON op.bom_id=l.phantom_bom_id WHERE l.bom_id=$1 LIMIT 1",&[&id]).await?;
        if !routed_phantoms.is_empty() {
            return Err(invalid(
                "A phantom supplies materials only. Assign the phantom line to a parent operation, or manufacture the routed subassembly on its own order.",
            ));
        }
        if !tx.query("SELECT op.id FROM mrp_routing_operation op JOIN mrp_workcenter w ON w.id=op.workcenter_id JOIN mrp_bom b ON b.id=op.bom_id WHERE b.id=$1 AND b.company_id<>w.company_id LIMIT 1",&[&id]).await?.is_empty(){return Err(invalid("Each operation must use a work center of this company."))}
        // Follow the selected revision's dependent manufactured components, including ordinary
        // non-phantom assemblies. Intersect effectivity along each path to permit retired designs.
        if !tx.query("WITH RECURSIVE dependency AS (
           SELECT id, ARRAY[product_id] AS path, daterange(effective_from,effective_to,'[]') AS validity,false AS cycle FROM mrp_bom WHERE id=$1
           UNION ALL SELECT b.id, d.path||b.product_id, d.validity * daterange(b.effective_from,b.effective_to,'[]'),
             b.product_id=ANY(d.path)
           FROM dependency d JOIN mrp_bom_line l ON l.bom_id=d.id AND l.role='component'
           JOIN mrp_bom b ON b.product_id=l.product_id AND (b.state='published' OR b.id=$1)
             AND b.company_id=(SELECT company_id FROM mrp_bom WHERE id=$1)
             AND (l.phantom_bom_id IS NULL OR b.id=l.phantom_bom_id)
             AND d.validity && daterange(b.effective_from,b.effective_to,'[]')
           WHERE NOT d.cycle AND cardinality(d.path)<=64)
           SELECT id FROM dependency WHERE cycle OR cardinality(path)>64 LIMIT 1",&[&id]).await?.is_empty(){return Err(invalid("The production definition contains a cycle or exceeds 64 assembly levels."))}
        tx.execute(
            "UPDATE mrp_bom SET state='published',write_uid=$2,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",
            &[&id, &this.env().uid()],
        )
        .await?;
        rec.modified_external(tx, &["state"]).await
    }
}

#[methods(Workcenter, addon = "mrp")]
impl Workcenter {
    #[method(override)]
    async fn write(
        this: &RecordSet<Workcenter>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        this.check_access(tx, Operation::Write).await?;
        if vals.contains("company_id") {
            return Err(invalid(
                "A work center remains with the company that owns its routing and confirmations.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn default_get(
        this: &RecordSet<Workcenter>,
        tx: &mut Transaction,
        fields: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let mut v: ValueMap = sup.call(tx, this.as_records(), (fields.clone(),)).await?;
        if fields.iter().any(|f| f == "company_id")
            && let Some(company) = this.env().company_id()?
        {
            v.entry("company_id".into()).or_insert(Value::Int(company));
        }
        Ok(v)
    }
}

// Order snapshots are populated by release, then advanced by the stock posting transaction.
// These overrides also protect direct CRUD by a database administrator using the model API.
macro_rules! snapshot_identity {
    ($ty:ident) => {
        #[methods($ty,addon="mrp")]
        impl $ty {
            #[method(override)]
            async fn create(_this:&RecordSet<$ty>,_tx:&mut Transaction,_rows:Vec<RawVals>,_sup:Super)->Result<Records>{
                Err(invalid("Release a production order to create its immutable requirements and operations."))
            }
            #[method(override)]
            async fn unlink(_this:&RecordSet<$ty>,_tx:&mut Transaction,_sup:Super)->Result<()>{
                Err(invalid("Released order snapshots retain their original identity."))
            }
        }
    }
}
snapshot_identity!(Material);
snapshot_identity!(Workorder);
reject_upsert!(Material);
#[methods(Material, addon = "mrp")]
impl Material {
    #[method(override)]
    async fn write(
        _this: &RecordSet<Material>,
        _tx: &mut Transaction,
        _vals: RawVals,
        _sup: Super,
    ) -> Result<()> {
        Err(invalid(
            "Post a material transaction to update order consumption or output.",
        ))
    }
}

snapshot_identity!(OperationConfirmation);
reject_upsert!(OperationConfirmation);
#[methods(OperationConfirmation, addon = "mrp")]
impl OperationConfirmation {
    #[method(override)]
    async fn write(
        _this: &RecordSet<OperationConfirmation>,
        _tx: &mut Transaction,
        _vals: RawVals,
        _sup: Super,
    ) -> Result<()> {
        Err(invalid("Operator time confirmations are read-only."))
    }
}

reject_upsert!(Workcenter);
