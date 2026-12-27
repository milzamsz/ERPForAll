// SPDX-License-Identifier: MIT OR Apache-2.0
//! Timed operation intervals and work-center effectiveness for an explicit time window.
//! Percentages are calculated from their denominators at query time and never aggregated.
use crate::{
    capacity::Workorder,
    decode,
    planning::{Visibility, check_visibility, list_action},
};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;

#[extend(Workorder, addon = "mrp_planning")]
struct OperationPerformance {
    #[field(float,digits=(20,4),compute="_compute_minutes_difference",store=true,readonly=true,string="Time variance (min)")]
    variance_minutes: Decimal,
}
#[methods(Workorder, addon = "mrp_planning")]
impl OperationPerformance {
    #[compute(depends=["state","duration_minutes","actual_minutes"])]
    async fn _compute_minutes_difference(
        this: &RecordSet<Workorder>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Workorder>,
    ) -> Result<()> {
        let ids = this.ids();
        let mut values = std::collections::BTreeMap::new();
        for r in tx.query("SELECT id,CASE WHEN state='done' THEN actual_minutes-duration_minutes ELSE 0 END FROM mrp_workorder WHERE id=ANY($1)",&[&ids]).await? {
            values.insert(r.try_get::<_,i64>(0).map_err(decode)?,r.try_get::<_,Decimal>(1).map_err(decode)?);
        }
        for (idx, id) in ids.iter().enumerate() {
            out.set(
                idx,
                OperationPerformance::VARIANCE_MINUTES,
                values.get(id).copied().unwrap_or_default(),
            )?;
        }
        Ok(())
    }
}

#[model(name="mrp.performance.review",description="Work Center Effectiveness", rec_name="workcenter_id",order="start_at desc,id desc",
    check_company_auto=true,company_access=direct(field="company_id",branch="exact",empty="deny"),
    constraints=[("_duration","CHECK(end_at>start_at)","Select a positive analysis period.")])]
struct PerformanceReview {
    #[field(
        many2one,
        comodel = "mrp.workcenter",
        required = true,
        ondelete = "restrict",
        index = true,
        check_company = true
    )]
    workcenter_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "workcenter_id.company_id",
        store = true,
        readonly = true,
        index = true
    )]
    company_id: Option<RecId>,
    #[field(datetime, required = true, string = "From")]
    start_at: Option<DateTime>,
    #[field(datetime, required = true, string = "Until")]
    end_at: Option<DateTime>,
    #[field(char, compute = "_compute_performance", readonly = true)]
    availability: Option<Arc<str>>,
    #[field(char, compute = "_compute_performance", readonly = true)]
    performance: Option<Arc<str>>,
    #[field(char, compute = "_compute_performance", readonly = true)]
    quality: Option<Arc<str>>,
    #[field(
        char,
        compute = "_compute_performance",
        readonly = true,
        string = "OEE"
    )]
    oee: Option<Arc<str>>,
    #[field(
        text,
        compute = "_compute_performance",
        readonly = true,
        string = "Measurement basis"
    )]
    basis: Option<Arc<str>>,
}

// All ranges below are half-open, including the period. Adjacent/overlapping shifts are a
// union, so a duplicate shift cannot double the available time. One live interval occupies
// one machine slot. Quantities of different units become comparable through ideal minutes.
const PERIODS:&str = "WITH bounds AS (
    SELECT r.id,r.workcenter_id,c.capacity,tsrange(r.start_at,greatest(r.start_at,least(r.end_at,now() AT TIME ZONE 'UTC')),'[)') AS span
    FROM mrp_performance_review r JOIN mrp_workcenter c ON c.id=r.workcenter_id WHERE r.id=ANY($1)
), periods AS (
    SELECT b.*,coalesce((SELECT range_agg(tsrange(w.start_at,w.end_at,'[)') * b.span)
      FROM mrp_capacity_window w WHERE w.workcenter_id=b.workcenter_id AND w.kind='shift'
        AND tsrange(w.start_at,w.end_at,'[)') && b.span),'{}'::tsmultirange) AS shifts
    FROM bounds b
), transitions AS (
    SELECT k.id,k.workorder_id,w.workcenter_id,k.create_date,k.action='start' AS running,
           lead(k.id) OVER next_transition AS stop_id,lead(k.create_date) OVER next_transition AS stop_time
    FROM mrp_operation_confirmation k JOIN mrp_workorder w ON w.id=k.workorder_id
    WHERE k.changed IS TRUE AND w.workcenter_id IN (SELECT workcenter_id FROM bounds)
    WINDOW next_transition AS (PARTITION BY k.workorder_id ORDER BY k.id)
), runs AS (
    SELECT id,stop_id,workorder_id,workcenter_id,
           tsrange(create_date,greatest(create_date,coalesce(stop_time,now() AT TIME ZONE 'UTC')),'[)') AS span
    FROM transitions WHERE running
)";

// Scrapped and reworked units were received first, so they are part of what was made. A reversal
// counts in the period of its original posting: a later correction must not spoil another period.
const MEASURES:&str = "SELECT p.id,
    coalesce((SELECT sum(extract(epoch FROM (upper(s)-lower(s)))/60)*p.capacity FROM unnest(p.shifts) s),0)::numeric,
    coalesce((SELECT sum(extract(epoch FROM (upper(x)-lower(x)))/60)
        FROM runs i CROSS JOIN LATERAL unnest(p.shifts * tsmultirange(i.span)) x
        WHERE i.workcenter_id=p.workcenter_id),0)::numeric,
    coalesce(output.made,0)::numeric,coalesce(output.lost,0)::numeric
FROM periods p LEFT JOIN LATERAL (
    SELECT sum((CASE WHEN e.kind='produce' THEN e.quantity-back.undone ELSE 0 END)*w.duration_minutes/nullif(m.planned_qty,0)) AS made,
           sum((CASE WHEN e.kind='scrap' THEN e.quantity ELSE back.reworked END)*w.duration_minutes/nullif(m.planned_qty,0)) AS lost
    FROM mrp_event e JOIN mrp_material m ON m.id=e.material_id JOIN mrp_workorder w ON w.id=e.workorder_id
    CROSS JOIN LATERAL (SELECT coalesce(sum(r.quantity) FILTER(WHERE r.kind='unbuild'),0) AS undone,
           coalesce(sum(r.quantity) FILTER(WHERE r.kind='rework'),0) AS reworked
        FROM mrp_event r WHERE r.original_id=e.id AND r.state='posted') back
    WHERE w.workcenter_id=p.workcenter_id AND m.role='primary' AND e.state='posted' AND e.kind IN ('produce','scrap')
      AND p.shifts @> e.write_date
) output ON true";

// Drill-down uses the exact same shift intersection and output attribution as the KPIs.
// Checking the underlying records also respects narrower company or document rules.
async fn sources(records: &Records, tx: &mut Transaction) -> Result<Visibility> {
    let ids = records.ids();
    let sql=format!("{PERIODS}
        SELECT p.workcenter_id, 'mrp.workcenter' FROM periods p
        UNION SELECT w.id,'mrp.capacity.window' FROM periods p JOIN mrp_capacity_window w
          ON w.workcenter_id=p.workcenter_id AND w.kind='shift' AND tsrange(w.start_at,w.end_at,'[)') && p.span
        UNION SELECT src.id,src.model FROM periods p JOIN runs i ON i.workcenter_id=p.workcenter_id AND p.shifts && i.span
          CROSS JOIN LATERAL (VALUES (i.id,'mrp.operation.confirmation'),(i.stop_id,'mrp.operation.confirmation'),(i.workorder_id,'mrp.workorder')) src(id,model)
          WHERE src.id IS NOT NULL
        UNION SELECT src.id,src.model FROM periods p JOIN mrp_workorder w ON w.workcenter_id=p.workcenter_id
          JOIN mrp_event e ON w.id=e.workorder_id JOIN mrp_material m ON m.id=e.material_id
          LEFT JOIN mrp_event r ON r.original_id=e.id AND r.state='posted'
          CROSS JOIN LATERAL (VALUES(e.id,'mrp.event'),(r.id,'mrp.event'),(w.id,'mrp.workorder'),(m.id,'mrp.material')) src(id,model)
          WHERE m.role='primary' AND e.state='posted' AND e.kind IN ('produce','scrap') AND p.shifts @> e.write_date AND src.id IS NOT NULL");
    let mut found = Visibility::new();
    for row in tx.query(&sql, &[&ids]).await? {
        let model = match row.try_get::<_, &str>(1).map_err(decode)? {
            "mrp.workcenter" => "mrp.workcenter",
            "mrp.capacity.window" => "mrp.capacity.window",
            "mrp.operation.confirmation" => "mrp.operation.confirmation",
            "mrp.event" => "mrp.event",
            "mrp.workorder" => "mrp.workorder",
            "mrp.material" => "mrp.material",
            _ => return Err(Error::invariant("Unknown performance evidence type.")),
        };
        found
            .entry(model)
            .or_default()
            .insert(row.try_get(0).map_err(decode)?);
    }
    Ok(found)
}

async fn open_evidence(
    records: &Records,
    tx: &mut Transaction,
    name: &str,
    model: &'static str,
) -> Result<Value> {
    records.int()?;
    records.check_access(tx, erp_sdk::Operation::Read).await?;
    let mut evidence = sources(records, tx).await?;
    let ids = evidence
        .remove(model)
        .unwrap_or_default()
        .into_iter()
        .collect::<Vec<_>>();
    // The target's standard fetch also enforces the access policy. Reject incomplete evidence.
    if !ids.is_empty() {
        records
            .env()
            .records(model)?
            .browse(ids.iter().copied())?
            .check_access(tx, erp_sdk::Operation::Read)
            .await?;
    }
    Ok(list_action(
        name,
        model,
        &["list", "form"],
        json!([["id", "in", ids]]),
        json!({}),
    ))
}
fn percentage(num: Decimal, den: Decimal) -> Result<String> {
    if den <= Decimal::ZERO {
        return Ok("Insufficient data".to_owned());
    }
    let result = num
        .checked_div(den)
        .and_then(|q| q.checked_mul(100.into()))
        .ok_or_else(|| Error::validation("Work center effectiveness exceeds decimal precision."))?;
    Ok(format!("{}%", result.round_dp(2).normalize()))
}
#[methods(PerformanceReview, addon = "mrp_planning")]
impl PerformanceReview {
    #[method]
    #[rpc(effect=read)]
    async fn action_timers(
        this: &RecordSet<PerformanceReview>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        open_evidence(
            this.as_records(),
            tx,
            "Operation Time Confirmations",
            "mrp.operation.confirmation",
        )
        .await
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_output(
        this: &RecordSet<PerformanceReview>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        open_evidence(
            this.as_records(),
            tx,
            "Yield and Scrap Evidence",
            "mrp.event",
        )
        .await
    }

    #[compute(depends=["workcenter_id","start_at","end_at"],depends_context=["uid","allowed_company_ids"])]
    async fn _compute_performance(
        this: &RecordSet<PerformanceReview>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PerformanceReview>,
    ) -> Result<()> {
        let records = this.as_records();
        // A draft has no stored period. Its origin, if any, describes a different
        // interval and must never supply figures for the edited work center.
        let ids: Vec<_> = records
            .rec_ids()
            .iter()
            .filter_map(|id| id.as_real().map(|v| v.get()))
            .collect();
        let mut measures = std::collections::BTreeMap::new();
        if !ids.is_empty() {
            let saved = records.browse(ids.iter().copied())?;
            saved.check_access(tx, erp_sdk::Operation::Read).await?;
            let visible = sources(&saved, tx).await?;
            check_visibility(this.env(), tx, visible).await?;
            let sql = format!("{PERIODS} {MEASURES}");
            for row in tx.query(&sql, &[&ids]).await? {
                let id: i64 = row.try_get(0).map_err(decode)?;
                let minutes = [
                    row.try_get::<_, Decimal>(1).map_err(decode)?,
                    row.try_get(2).map_err(decode)?,
                    row.try_get(3).map_err(decode)?,
                    row.try_get(4).map_err(decode)?,
                ];
                if measures.insert(id, minutes).is_some() {
                    return Err(Error::invariant("Duplicate performance review."));
                }
            }
        }
        for (idx, id) in records.rec_ids().iter().enumerate() {
            let Some([planned, run, made, lost]) =
                id.as_real().and_then(|v| measures.get(&v.get())).copied()
            else {
                for field in [
                    PerformanceReview::AVAILABILITY,
                    PerformanceReview::PERFORMANCE,
                    PerformanceReview::QUALITY,
                    PerformanceReview::OEE,
                ] {
                    out.set(idx, field, "Insufficient data".to_owned())?;
                }
                out.set(
                    idx,
                    PerformanceReview::BASIS,
                    "Choose a work center and a period.".to_owned(),
                )?;
                continue;
            };
            // Scrap of output from an earlier period can exceed what this one made.
            let good = made
                .checked_sub(lost)
                .ok_or_else(|| Error::validation("Output time exceeds decimal precision."))?
                .max(Decimal::ZERO);
            out.set(
                idx,
                PerformanceReview::AVAILABILITY,
                percentage(run, planned)?,
            )?;
            out.set(
                idx,
                PerformanceReview::PERFORMANCE,
                if made > Decimal::ZERO {
                    percentage(made, run)?
                } else {
                    "Insufficient data".into()
                },
            )?;
            out.set(idx, PerformanceReview::QUALITY, percentage(good, made)?)?;
            out.set(
                idx,
                PerformanceReview::OEE,
                if run > Decimal::ZERO && made > Decimal::ZERO {
                    percentage(good, planned)?
                } else {
                    "Insufficient data".into()
                },
            )?;
            out.set(idx,PerformanceReview::BASIS,format!("{} staffed machine-minutes at current work-center capacity, {} timed run minutes. Primary outputs assigned to this operation represent {} ideal good minutes and {} ideal minutes of scrap and rework in the selected shifts.",planned.round_dp(2),run.round_dp(2),good.round_dp(2),lost.round_dp(2)))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ratio_uses_minutes_and_handles_undefined_denominators() {
        assert_eq!(percentage(90.into(), 120.into()).unwrap(), "75%");
        assert_eq!(percentage(7.into(), 0.into()).unwrap(), "Insufficient data");
    }
}

erp_sdk::model_ref!(PostedEvent = "mrp.event");
#[extend(PostedEvent, addon = "mrp_planning")]
struct OutputAnalysis {
    #[field(
        many2one,
        comodel = "product.product",
        related = "material_id.product_id",
        store = true,
        readonly = true,
        string = "Product"
    )]
    analysis_product_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mrp.workcenter",
        related = "workorder_id.workcenter_id",
        store = true,
        readonly = true,
        string = "Work center"
    )]
    analysis_center_id: Option<RecId>,
}

#[methods(PostedEvent, addon = "mrp_planning")]
impl OutputAnalysis {
    #[method(override)]
    async fn formatted_read_grouping_sets(
        this: &RecordSet<PostedEvent>,
        tx: &mut Transaction,
        mut args: erp_sdk::web::FormattedReadGroupingSets,
        sup: Super,
    ) -> Result<Vec<Vec<Value>>> {
        if args.grouping_sets.is_empty()
            || !args
                .aggregates
                .iter()
                .any(|a| a == "quantity:sum" || a == "quantity:avg")
        {
            return sup.call(tx, this.as_records(), (args,)).await;
        }
        let requested = args.grouping_sets.len();
        let total = args
            .grouping_sets
            .iter()
            .position(Vec::is_empty)
            .unwrap_or_else(|| {
                args.grouping_sets.push(vec![]);
                requested
            });
        let distinct = "analysis_product_id:count_distinct";
        let appended = !args.aggregates.iter().any(|a| a == distinct);
        if appended {
            args.aggregates.push(distinct.to_owned());
        }
        let mut out: Vec<Vec<Value>> = sup.call(tx, this.as_records(), (args,)).await?;
        let Some([Value::Map(row)]) = out.get(total).map(Vec::as_slice) else {
            return Err(Error::invariant("Missing output analysis total."));
        };
        match row.get(distinct) {
            Some(Value::Int(0 | 1)) => {}
            Some(Value::Int(n)) if *n > 1 => {
                return Err(Error::validation(
                    "Select one product before totaling manufacturing quantities in its stock unit.",
                ));
            }
            _ => return Err(Error::invariant("Invalid output product count.")),
        }
        out.truncate(requested);
        if appended {
            for row in out.iter_mut().flatten() {
                let Value::Map(values) = row else {
                    return Err(Error::invariant("Invalid output analysis row."));
                };
                Arc::make_mut(values).shift_remove(distinct);
            }
        }
        Ok(out)
    }
}
