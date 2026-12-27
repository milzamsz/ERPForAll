// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_sdk::serde_json::{Value as Json, json};
use std::collections::HashMap;

fn transition(state: &str, action: &str) -> Result<&'static str> {
    match (state, action) {
        ("ready" | "paused" | "running", "start") => Ok("running"),
        ("running" | "paused", "pause") => Ok("paused"),
        ("paused" | "running" | "done", "finish") => Ok("done"),
        _ => Err(invalid(
            "The operation cannot perform this action from its current state.",
        )),
    }
}
async fn change(
    r: &Records,
    tx: &mut Transaction,
    action: &str,
    external_key: Option<&str>,
) -> Result<()> {
    require_group(tx, r.env(), "mrp.group_mrp_operator").await?;
    r.check_access(tx, Operation::Write).await?;
    let id = r.int()?;
    let order = r.related(tx, "production_id").await?;
    let order_state = lock_order(&order, tx).await?;
    let key = if let Some(key) = external_key {
        if key.trim().is_empty() || key.len() > 128 {
            return Err(invalid(
                "Enter a distinct time-clock request identity of 1 to 128 bytes.",
            ));
        }
        Some(format!("device/{key}"))
    } else {
        r.env()
            .operation_identity()
            .map(|identity| format!("request/{}/{action}", identity.operation()))
    };
    if let Some(key)=key.as_deref() && let Some(row)=tx.query("SELECT action FROM mrp_operation_confirmation WHERE workorder_id=$1 AND event_key=$2",&[&id,&key]).await?.first() {
        return if row.try_get::<_,String>(0).map_err(db)? == action {Ok(())} else {Err(invalid("This time-clock identity was used for another action."))};
    }
    if !matches!(order_state.as_str(), "released" | "progress" | "produced") {
        return Err(invalid("This order is not open for production."));
    }
    let rows=tx.query("SELECT w.state,c.blocked,w.workcenter_id,c.capacity FROM mrp_workorder w JOIN mrp_workcenter c ON c.id=w.workcenter_id WHERE w.id=$1 FOR UPDATE OF w,c",&[&id]).await?;
    let row = rows
        .first()
        .ok_or_else(|| invalid("The operation no longer exists."))?;
    let state: String = row.try_get(0).map_err(db)?;
    let next = transition(&state, action)?;
    if state == next && key.is_none() {
        return Ok(());
    }
    tx.execute("INSERT INTO mrp_operation_confirmation(workorder_id,event_key,action,changed,create_uid,write_uid,create_date,write_date)
        VALUES($1,$2,$3,$5,$4,$4,now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC')",&[&id,&key,&action,&r.env().uid(),&(state!=next)]).await?;
    tx.invalidate_records(r, Some(&["confirmation_ids"]))
        .await?;
    if state == next {
        return Ok(());
    }
    if action == "start" {
        // An ordered write fence makes a new start retry if its snapshot predates another worker taking the last slot.
        let center: i64 = row.try_get(2).map_err(db)?;
        tx.execute(
            "UPDATE mrp_workcenter SET capacity=capacity WHERE id=$1",
            &[&center],
        )
        .await?;
        if row.try_get::<_, bool>(1).map_err(db)? {
            return Err(invalid(
                "Unblock this work center or assign an available resource before starting.",
            ));
        }
        let capacity = row.try_get::<_, i32>(3).map_err(db)?;
        if tx.query("SELECT count(*)::bigint FROM mrp_workorder WHERE workcenter_id=$1 AND state='running'",&[&center]).await?[0].try_get::<_,i64>(0).map_err(db)?>=i64::from(capacity) {return Err(invalid("This work center is already at capacity."))}
        if !tx.query("SELECT 1 FROM mrp_workorder w JOIN mrp_workorder p ON p.id=w.predecessor_id WHERE w.id=$1 AND p.state<>'done' LIMIT 1",&[&id]).await?.is_empty(){return Err(invalid("Finish the preceding operation before starting this one."))}
    }
    if action == "finish" {
        r.call::<(), ()>(tx, "_mrp_before_finish", ()).await?;
    }
    // PostgreSQL timestamps resolve microseconds. Eight decimal places of a minute retain each
    // microsecond (one step is 0.6 µs). Accumulate integral microseconds so pause/resume cannot
    // compound rounding, then persist minutes that the record decimal transport can represent.
    tx.execute("UPDATE mrp_workorder SET state=$2,actual_minutes=CASE WHEN started_at IS NULL THEN actual_minutes ELSE
        round((round(actual_minutes * 60000000) + greatest(0, extract(epoch FROM ((now() AT TIME ZONE 'UTC') - started_at)) * 1000000)) / 60000000, 8) END,
        started_at=CASE WHEN $2::varchar='running' THEN now() AT TIME ZONE 'UTC' ELSE NULL END,write_uid=$3,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",&[&id,&next,&r.env().uid()]).await?;
    if order_state == "released" {
        tx.execute(
            "UPDATE mrp_production SET state='progress',write_uid=$2,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",
            &[&order.int()?, &r.env().uid()],
        )
        .await?;
        order.modified_external(tx, &["state"]).await?;
    }
    r.modified_external(tx, &["state", "started_at", "actual_minutes"])
        .await
}
#[methods(Workorder, addon = "mrp")]
impl Workorder {
    #[method(override)]
    async fn write(
        this: &RecordSet<Workorder>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        records.check_access(tx, Operation::Write).await?;
        require_group(tx, this.env(), "mrp.group_mrp_planner").await?;
        if vals
            .iter()
            .any(|(key, _)| !matches!(key, "planned_start" | "planned_end"))
            || vals.iter_commands().next().is_some()
        {
            return Err(invalid(
                "Use Shop Floor actions to update a released operation.",
            ));
        }
        for r in records.iter() {
            let o = r.related(tx, "production_id").await?;
            lock_order(&o, tx).await?;
            if r.cell(tx, "state").await? != Cell::Str("ready".into()) {
                return Err(invalid(
                    "Only operations that have not started can be rescheduled.",
                ));
            }
        }
        sup.call(tx, records, (vals,)).await
    }
    /// Vendor integration verifies the accepted operation and invoiced service line.
    #[method]
    async fn _mrp_vendor_charge_source(
        _this: &RecordSet<Workorder>,
        _tx: &mut Transaction,
        _line: i64,
    ) -> Result<bool> {
        Ok(false)
    }
    #[method]
    async fn _mrp_before_finish(_this: &RecordSet<Workorder>, _tx: &mut Transaction) -> Result<()> {
        Ok(())
    }
    /// Device time confirmations can be retried even after subsequent operator actions.
    #[method]
    #[rpc(effect=write)]
    async fn record_operation(
        this: &RecordSet<Workorder>,
        tx: &mut Transaction,
        event_key: String,
        action: String,
    ) -> Result<()> {
        tx.savepoint(async |tx| change(this.as_records(), tx, &action, Some(&event_key)).await)
            .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_start(this: &RecordSet<Workorder>, tx: &mut Transaction) -> Result<()> {
        tx.savepoint(async |tx| change(this.as_records(), tx, "start", None).await)
            .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_pause(this: &RecordSet<Workorder>, tx: &mut Transaction) -> Result<()> {
        tx.savepoint(async |tx| change(this.as_records(), tx, "pause", None).await)
            .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_finish(this: &RecordSet<Workorder>, tx: &mut Transaction) -> Result<()> {
        tx.savepoint(async |tx| change(this.as_records(), tx, "finish", None).await)
            .await
    }
}
#[methods(Material, addon = "mrp")]
impl Material {
    #[compute(depends=["product_id","production_id.stock_location_id"],depends_context=["uid","allowed_company_ids"])]
    async fn _compute_available_qty(
        this: &RecordSet<Material>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Material>,
    ) -> Result<()> {
        let ids = this.ids();
        let mut by_id = HashMap::<i64, Decimal>::new();
        for row in tx.query("SELECT m.id,coalesce(sum(q.quantity-q.reserved_quantity),0)::numeric
            FROM mrp_material m JOIN mrp_production o ON m.production_id=o.id LEFT JOIN stock_quant q ON q.company_id=o.company_id AND q.product_id=m.product_id AND q.location_id=o.stock_location_id AND q.owner_id IS NULL AND q.package_id IS NULL
            WHERE m.id=ANY($1) GROUP BY m.id",&[&ids]).await?{
            by_id.insert(row.try_get(0).map_err(db)?,row.try_get(1).map_err(db)?);
        }
        for (i, rec) in this.rec_ids().iter().enumerate() {
            let available = rec
                .as_real()
                .or(rec.origin())
                .and_then(|id| by_id.get(&id.get()))
                .copied()
                .unwrap_or_default();
            out.set(i, Material::AVAILABLE_QTY, available)?;
        }
        Ok(())
    }
}
fn stat(center: i64, label: &str, count: i64, tone: &str, criteria: Vec<Json>) -> Json {
    let mut domain = vec![json!(["workcenter_id", "=", center])];
    domain.extend(criteria);
    json!({"label":label,"count":count,"tone":tone,"amount":null,"currency_id":null,"action":"mrp.action_workorders",
        "domain":domain,"context":{}})
}
#[methods(Workcenter, addon = "mrp")]
impl Workcenter {
    #[compute(depends=["name","blocked","workorder_ids.state","workorder_ids.planned_end","workorder_ids.predecessor_id.state"],depends_context=["uid","allowed_company_ids"])]
    async fn _compute_dashboard_card(
        this: &RecordSet<Workcenter>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Workcenter>,
    ) -> Result<()> {
        let ids = this.ids();
        let now = tx.now().unwrap_or_else(DateTime::now);
        let rows=tx.query("SELECT c.id,c.blocked,count(w.id) FILTER(WHERE w.state='ready' AND NOT c.blocked AND (p.id IS NULL OR p.state='done')),count(w.id) FILTER(WHERE w.state='running'),count(w.id) FILTER(WHERE w.state='paused'),count(w.id) FILTER(WHERE w.state<>'done' AND w.planned_end<$2),count(w.id) FILTER(WHERE w.state='ready' AND (c.blocked OR p.state<>'done'))
            FROM mrp_workcenter c LEFT JOIN mrp_workorder w ON w.workcenter_id=c.id LEFT JOIN mrp_workorder p ON p.id=w.predecessor_id WHERE c.id=ANY($1) GROUP BY c.id",&[&ids,&now]).await?;
        let mut cards = HashMap::new();
        for row in rows {
            let center: i64 = row.try_get(0).map_err(db)?;
            let blocked: bool = row.try_get(1).map_err(db)?;
            let ready: i64 = row.try_get(2).map_err(db)?;
            let active: i64 = row.try_get(3).map_err(db)?;
            let paused: i64 = row.try_get(4).map_err(db)?;
            let late: i64 = row.try_get(5).map_err(db)?;
            let waiting: i64 = row.try_get(6).map_err(db)?;
            let ready_domain = vec![
                json!(["state", "=", "ready"]),
                json!(["workcenter_id.blocked", "=", false]),
                json!("|"),
                json!(["predecessor_id", "=", false]),
                json!(["predecessor_id.state", "=", "done"]),
            ];
            let mut blocked_domain = vec![json!(["state", "=", "ready"])];
            if !blocked {
                blocked_domain.push(json!(["predecessor_id", "!=", false]));
                blocked_domain.push(json!(["predecessor_id.state", "!=", "done"]));
            }
            let stats = vec![
                stat(center, "Ready", ready, "neutral", ready_domain),
                stat(center, "Blocked", waiting, "danger", blocked_domain),
                stat(
                    center,
                    "Running",
                    active,
                    "neutral",
                    vec![json!(["state", "=", "running"])],
                ),
                stat(
                    center,
                    "Paused",
                    paused,
                    "warning",
                    vec![json!(["state", "=", "paused"])],
                ),
                stat(
                    center,
                    "Late",
                    late,
                    "danger",
                    vec![
                        json!(["state", "!=", "done"]),
                        json!(["planned_end", "<", now.to_string()]),
                    ],
                ),
            ];
            cards.insert(
                center,
                json!({"v":1,"buttons":[],"stats":stats,"chart":null}).to_string(),
            );
        }
        for (i, rec) in this.rec_ids().iter().enumerate() {
            let card = match rec.as_real().or(rec.origin()) {
                Some(id) => cards
                    .get(&id.get())
                    .ok_or_else(|| invalid("The work center no longer exists."))?
                    .clone(),
                None => json!({"v":1,"buttons":[],"stats":[],"chart":null}).to_string(),
            };
            out.set(i, Workcenter::DASHBOARD_CARD, card)?;
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timer_transitions_are_retriable_and_finished_operations_stay_finished() {
        assert_eq!(transition("ready", "start").unwrap(), "running");
        assert_eq!(transition("running", "start").unwrap(), "running");
        assert_eq!(transition("running", "pause").unwrap(), "paused");
        assert_eq!(transition("paused", "pause").unwrap(), "paused");
        assert_eq!(transition("paused", "finish").unwrap(), "done");
        assert_eq!(transition("done", "finish").unwrap(), "done");
        assert!(transition("done", "start").is_err());
        assert!(transition("ready", "finish").is_err());
    }
}
