// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::{prelude::*, serde_json::json};

erp_sdk::addon!(
    name = "mrp_quality",
    exact_only = true,
    depends = ["base", "mrp", "quality_control"]
);
use erp_sdk::Operation;
erp_sdk::model_ref!(Production = "mrp.production");
erp_sdk::model_ref!(Point = "quality.point");
erp_sdk::model_ref!(Check = "quality.check");
erp_sdk::model_ref!(Event = "mrp.event");

fn db(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Reading production inspections.").with_source(e)
}

#[extend(Point, addon = "mrp_quality")]
struct ProductionPoint {
    #[field(selection,selection_add=[("production","Manufacturing")],ondelete=[("production","set default")])]
    inspection_scope: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "mrp.routing.operation",
        string = "Operation",
        help = "The inspection applies to this operation in every revision that was made with New Revision."
    )]
    mrp_operation_id: Option<RecId>,
    #[field(boolean, string = "Inspect each output lot", default = false)]
    mrp_each_lot: bool,
}

#[extend(Check, addon = "mrp_quality")]
struct ProductionCheck {
    #[field(char, readonly = true, copy = false, string = "Measurement unit")]
    mrp_measurement_unit: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "mrp.production",
        ondelete = "restrict",
        index = true,
        readonly = true,
        copy = false
    )]
    mrp_production_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mrp.workorder",
        ondelete = "restrict",
        readonly = true,
        copy = false
    )]
    mrp_workorder_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mrp.material",
        ondelete = "restrict",
        readonly = true,
        copy = false
    )]
    mrp_material_id: Option<RecId>,
    #[field(
        boolean,
        default = false,
        readonly = true,
        copy = false,
        string = "Lot inspection template"
    )]
    mrp_lot_template: bool,
    #[field(
        many2one,
        comodel = "quality.check",
        ondelete = "restrict",
        readonly = true,
        copy = false
    )]
    mrp_template_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "quality.check",
        ondelete = "restrict",
        readonly = true,
        copy = false
    )]
    mrp_retests_id: Option<RecId>,
    #[field(text, readonly = true, copy = false)]
    mrp_retest_reason: Option<Arc<str>>,
}

#[derive(Default)]
struct Generating(bool);
async fn generate(env: &Env, tx: &mut Transaction, vals: RawVals) -> Result<i64> {
    let Some(Cell::Id(company)) = vals.get("company_id") else {
        return Err(Error::invariant(
            "A generated inspection needs its order company.",
        ));
    };
    // The released specification owns these values, including defaults on the native check.
    let checks = env
        .sudo(true)
        .with_context_replaced(erp_sdk::Context::new().with_company_id(*company))
        .records("quality.check")?;
    let previous = std::mem::replace(&mut tx.extension::<Generating>().0, true);
    let result = checks.create(tx, vec![vals]).await;
    tx.extension::<Generating>().0 = previous;
    result?.int()
}

const ANCHORS: &[&str] = &[
    "mrp_measurement_unit",
    "mrp_production_id",
    "mrp_workorder_id",
    "mrp_material_id",
    "mrp_template_id",
    "mrp_retests_id",
    "mrp_lot_template",
    "mrp_retest_reason",
];
const SPEC: &[&str] = &[
    "company_id",
    "title",
    "team_id",
    "product_id",
    "lot_id",
    "point_id",
    "picking_id",
    "test_type",
    "norm",
    "tolerance_min",
    "tolerance_max",
];

#[methods(Check, addon = "mrp_quality")]
impl ProductionCheck {
    #[method(override)]
    async fn create(
        this: &RecordSet<Check>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if !tx.extension::<Generating>().0
            && ANCHORS.iter().any(|f| {
                this.env().context().contains(&format!("default_{f}"))
                    || vals_list.iter().any(|v| v.contains(f))
            })
        {
            return Err(Error::validation(
                "Production inspections must originate from their released order.",
            ));
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Check>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if ANCHORS.iter().any(|f| vals.contains(f)) {
            return Err(Error::validation(
                "Production inspection references are immutable.",
            ));
        }
        if let Some(state) = inspection_state(this.as_records(), tx).await? {
            inspector(this.env(), tx).await?;
            if state.template
                || SPEC.iter().any(|f| vals.contains(f))
                || state.completed && (vals.contains("worksheet_notes") || vals.contains("measure"))
            {
                return Err(Error::validation(
                    "The released inspection specification or completed result cannot be changed.",
                ));
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Check>, tx: &mut Transaction, sup: Super) -> Result<()> {
        if inspection_state(this.as_records(), tx).await?.is_some() {
            return Err(Error::validation(
                "Production inspection history must be retained.",
            ));
        }
        sup.call(tx, this.as_records(), ()).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_mrp_retest(
        this: &RecordSet<Check>,
        tx: &mut Transaction,
        prompt_value: String,
    ) -> Result<Value> {
        let r = this.ensure_one()?.as_records();
        r.check_access(tx, Operation::Write).await?;
        inspector(r.env(), tx).await?;
        if prompt_value.trim().is_empty() {
            return Err(Error::validation(
                "Describe the corrective action before retesting.",
            ));
        }
        let rows = tx
            .query(
                "SELECT quality_state,mrp_production_id FROM quality_check WHERE id=$1 FOR UPDATE",
                &[&r.int()?],
            )
            .await?;
        let row = rows
            .first()
            .ok_or_else(|| Error::missing("Quality check not found."))?;
        if row.try_get::<_, String>(0).map_err(db)? != "fail"
            || row.try_get::<_, Option<i64>>(1).map_err(db)?.is_none()
        {
            return Err(Error::user("Select a failed production check."));
        }
        let existing = tx
            .query(
                "SELECT id FROM quality_check WHERE mrp_retests_id=$1",
                &[&r.int()?],
            )
            .await?;
        let id = if let Some(row) = existing.first() {
            row.try_get(0).map_err(db)?
        } else {
            let mut vals = copy_spec(r, tx).await?;
            vals.insert("mrp_retests_id".into(), Cell::Id(r.int()?));
            vals.insert(
                "mrp_retest_reason".into(),
                Cell::Str(prompt_value.trim().into()),
            );
            generate(r.env(), tx, vals).await?
        };
        Ok(check_form(id))
    }
}

struct CheckState {
    template: bool,
    completed: bool,
}
async fn inspection_state(r: &Records, tx: &mut Transaction) -> Result<Option<CheckState>> {
    let rows=tx.query("SELECT bool_or(COALESCE(mrp_lot_template,false)),bool_or(quality_state<>'none') FROM quality_check WHERE id=ANY($1) AND mrp_production_id IS NOT NULL HAVING count(*)>0",&[&r.ids()]).await?;
    rows.first()
        .map(|row| {
            Ok(CheckState {
                template: row.try_get(0).map_err(db)?,
                completed: row.try_get(1).map_err(db)?,
            })
        })
        .transpose()
}
async fn inspector(env: &Env, tx: &mut Transaction) -> Result<()> {
    if !env.su() && !tx.has_group(env, "mrp_quality.group_mrp_inspector").await? {
        return Err(Error::access(
            "A manufacturing quality inspector must record the disposition.",
        ));
    }
    Ok(())
}
fn check_form(id: i64) -> Value {
    Value::Json(Arc::new(
        json!({"name":"Production inspection","type":"ir.actions.act_window","res_model":"quality.check","res_id":id,"views":[[false,"form"]],"target":"current"}),
    ))
}
async fn copy_spec(r: &Records, tx: &mut Transaction) -> Result<RawVals> {
    let mut vals = RawVals::new();
    for field in SPEC.iter().copied().chain([
        "worksheet_notes",
        "mrp_measurement_unit",
        "mrp_production_id",
        "mrp_material_id",
        "mrp_workorder_id",
        "mrp_template_id",
    ]) {
        vals.insert(field.into(), r.cell(tx, field).await?);
    }
    Ok(vals)
}

#[extend(Production, addon = "mrp_quality")]
struct QualityOrder {
    #[field(
        one2many,
        comodel = "quality.check",
        inverse_name = "mrp_production_id",
        string = "Inspections"
    )]
    mrp_check_ids: Vec<RecId>,
}
#[methods(Production, addon = "mrp_quality")]
impl QualityOrder {
    #[method(override)]
    async fn _mrp_after_release(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        let _: () = sup.call(tx, r, ()).await?;
        tx.flush().await?;
        let rows=tx.query("
            SELECT q.id,m.id,m.product_id,COALESCE(w.id,m.workorder_id),q.mrp_each_lot
            FROM mrp_production o JOIN mrp_material m ON m.production_id=o.id
            JOIN quality_point q ON q.company_id=o.company_id AND q.inspection_scope='production' AND q.active
              AND (q.product_id IS NULL OR q.product_id=m.product_id)
            LEFT JOIN mrp_workorder w ON w.production_id=o.id AND EXISTS(SELECT 1 FROM mrp_routing_operation op,mrp_routing_operation point
                WHERE op.id=w.operation_id AND point.id=q.mrp_operation_id AND COALESCE(op.origin_id,op.id)=COALESCE(point.origin_id,point.id))
            WHERE o.id=$1 AND (q.mrp_operation_id IS NULL OR w.id IS NOT NULL AND (m.workorder_id=w.id OR m.role='primary')) AND m.role IN ('primary','co_product','by_product','intermediate')
            AND NOT EXISTS(SELECT 1 FROM quality_check c WHERE c.mrp_production_id=o.id AND c.mrp_material_id=m.id AND c.point_id=q.id)
            ORDER BY m.id,q.id",&[&r.int()?]).await?;
        for row in rows {
            let point: i64 = row.try_get(0).map_err(db)?;
            let mat: i64 = row.try_get(1).map_err(db)?;
            let p = r
                .env()
                .sudo(true)
                .records("quality.point")?
                .browse([point])?;
            let mut vals = RawVals::new();
            for f in [
                "title",
                "team_id",
                "company_id",
                "test_type",
                "norm",
                "tolerance_min",
                "tolerance_max",
            ] {
                vals.insert(f.into(), p.cell(tx, f).await?);
            }
            vals.insert("worksheet_notes".into(), p.cell(tx, "note").await?);
            vals.insert(
                "mrp_measurement_unit".into(),
                p.cell(tx, "norm_unit").await?,
            );
            vals.insert("point_id".into(), Cell::Id(point));
            vals.insert("mrp_production_id".into(), Cell::Id(r.int()?));
            vals.insert("mrp_material_id".into(), Cell::Id(mat));
            vals.insert("product_id".into(), Cell::Id(row.try_get(2).map_err(db)?));
            if let Some(work) = row.try_get::<_, Option<i64>>(3).map_err(db)? {
                vals.insert("mrp_workorder_id".into(), Cell::Id(work));
            }
            vals.insert(
                "mrp_lot_template".into(),
                Cell::Bool(
                    row.try_get::<_, Option<bool>>(4)
                        .map_err(db)?
                        .unwrap_or(false),
                ),
            );
            generate(r.env(), tx, vals).await?;
        }
        Ok(())
    }
    #[method(override)]
    async fn _mrp_before_close(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        let _: () = sup.call(tx, r, ()).await?;
        let blockers=tx.query("SELECT 1 FROM quality_check c WHERE c.mrp_production_id=$1 AND c.mrp_lot_template IS NOT TRUE AND c.quality_state<>'pass' AND c.released_at IS NULL AND NOT EXISTS(SELECT 1 FROM quality_check n WHERE n.mrp_retests_id=c.id) LIMIT 1",&[&r.int()?]).await?;
        if !blockers.is_empty() {
            return Err(Error::user(
                "Pass, retest or release all outstanding production inspections before closing.",
            ));
        }
        Ok(())
    }
}

#[extend(Event, addon = "mrp_quality")]
struct InspectEvent {}
#[methods(Event, addon = "mrp_quality")]
impl InspectEvent {
    #[method]
    #[rpc(effect=write)]
    async fn action_prepare_inspection(
        this: &RecordSet<Event>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let event = this.ensure_one()?.as_records();
        event.check_access(tx, Operation::Read).await?;
        let order = event.related(tx, "production_id").await?;
        order.check_access(tx, Operation::Read).await?;
        event.check_access(tx, Operation::Write).await?;
        let mat = event.related(tx, "material_id").await?.int()?;
        let lot = event.related(tx, "lot_id").await?.ids().first().copied();
        tx.flush().await?;
        tx.query(
            "SELECT id FROM mrp_production WHERE id=$1 FOR UPDATE",
            &[&order.int()?],
        )
        .await?;
        let templates=tx.query("SELECT id FROM quality_check WHERE mrp_production_id=$1 AND mrp_material_id=$2 AND mrp_lot_template ORDER BY id",&[&order.int()?,&mat]).await?;
        for row in templates {
            let lot = lot.ok_or_else(|| {
                Error::user("Select an output lot before preparing its inspection.")
            })?;
            let id: i64 = row.try_get(0).map_err(db)?;
            let exists = tx
                .query(
                    "SELECT id FROM quality_check WHERE mrp_template_id=$1 AND lot_id=$2",
                    &[&id, &lot],
                )
                .await?;
            if exists.is_empty() {
                let template = event
                    .env()
                    .sudo(true)
                    .records("quality.check")?
                    .browse([id])?;
                let mut vals = copy_spec(&template, tx).await?;
                vals.insert("lot_id".into(), Cell::Id(lot));
                vals.insert("mrp_template_id".into(), Cell::Id(id));
                generate(event.env(), tx, vals).await?;
            }
        }
        Ok(Value::Json(Arc::new(
            json!({"type":"ir.actions.act_window","name":"Production inspections","res_model":"quality.check","views":[[false,"list"],[false,"form"]],"target":"current","domain":[["mrp_production_id","=",order.int()?],["mrp_material_id","=",mat],["mrp_lot_template","=",false]]}),
        )))
    }
    #[method(override)]
    async fn _mrp_before_post(
        this: &RecordSet<Event>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        let _: () = sup.call(tx, r, ()).await?;
        if r.cell(tx, "kind").await? != Cell::Str("produce".into()) {
            return Ok(());
        }
        tx.flush().await?;
        let blockers=tx.query("
            SELECT c.name FROM mrp_event e JOIN quality_check c ON c.mrp_production_id=e.production_id AND c.mrp_material_id=e.material_id
            WHERE e.id=$1 AND ((c.mrp_lot_template IS TRUE AND NOT EXISTS(SELECT 1 FROM quality_check s
                WHERE s.mrp_template_id=c.id AND s.lot_id=e.lot_id AND (s.quality_state='pass' OR s.released_at IS NOT NULL)))
              OR (c.mrp_lot_template IS NOT TRUE AND (c.lot_id IS NULL OR c.lot_id=e.lot_id)
                AND c.quality_state<>'pass' AND c.released_at IS NULL AND NOT EXISTS(SELECT 1 FROM quality_check s WHERE s.mrp_retests_id=c.id)))
            ORDER BY c.id LIMIT 1",&[&r.int()?]).await?;
        if let Some(c) = blockers.first() {
            return Err(Error::user(format!(
                "Output is on quality hold. Prepare and pass inspection {}, or release its quality hold, before you receive the output.",
                c.try_get::<_, String>(0).map_err(db)?
            )));
        }
        Ok(())
    }
}

erp_sdk::model_ref!(Work = "mrp.workorder");
#[extend(Work, addon = "mrp_quality")]
struct WorkChecks {}
#[methods(Work, addon = "mrp_quality")]
impl WorkChecks {
    #[method(override)]
    async fn _mrp_before_finish(
        this: &RecordSet<Work>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let work = this.ensure_one()?.as_records();
        let _: () = sup.call(tx, work, ()).await?;
        let failed=tx.query("SELECT c.name FROM quality_check c WHERE c.mrp_workorder_id=$1 AND c.mrp_lot_template IS NOT TRUE AND c.quality_state<>'pass' AND c.released_at IS NULL AND NOT EXISTS(SELECT 1 FROM quality_check n WHERE n.mrp_retests_id=c.id) ORDER BY c.id LIMIT 1",&[&work.int()?]).await?;
        if let Some(row) = failed.first() {
            return Err(Error::user(format!(
                "Pass operation inspection {} or release its quality hold first.",
                row.try_get::<_, String>(0).map_err(db)?
            )));
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manufacturing_inspection_anchors_and_limits_are_protected() {
        assert!(ANCHORS.contains(&"mrp_template_id"));
        assert!(SPEC.contains(&"tolerance_min"));
        assert!(!SPEC.contains(&"measure"));
    }
}
