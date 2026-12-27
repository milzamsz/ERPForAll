// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{
    decode,
    models::{MrpCapacityWindow, MrpPlan},
    planner, scoped,
};
use erp_sdk::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

const CALENDAR_WINDOWS: &str = "SELECT workcenter_id,kind,start_at,end_at FROM mrp_capacity_window WHERE company_id=$1 AND ($2::timestamp IS NULL OR end_at>$2) AND ($3::timestamp IS NULL OR start_at<$3) ORDER BY start_at,id";

const RESERVATIONS: &str =
    "SELECT workcenter_id,planned_start,planned_end,state,started_at,duration_minutes,actual_minutes
     FROM mrp_workorder WHERE company_id=$1 AND NOT(id=ANY($2))
       AND (state='running' OR (state IN ('ready','paused') AND planned_start IS NOT NULL AND planned_end IS NOT NULL
           AND ($3::timestamp IS NULL OR planned_end>$3) AND ($4::timestamp IS NULL OR planned_start<$4)))";

const PLAN_HORIZON: &str = "SELECT p.company_id,p.warehouse_id,
                (p.date_from::timestamp AT TIME ZONE coalesce(nullif(c.tz,''),'UTC')) AT TIME ZONE 'UTC',
                ((p.date_to + 1)::timestamp AT TIME ZONE coalesce(nullif(c.tz,''),'UTC')) AT TIME ZONE 'UTC'
            FROM mrp_plan p JOIN res_company c ON c.id=p.company_id WHERE p.id=$1 FOR UPDATE OF p";

const ORDERS_IN_HORIZON: &str = "SELECT w.id,w.production_id,w.workcenter_id,w.state,w.planned_end,w.duration_minutes,p.scheduled_date,w.name,w.started_at,w.actual_minutes
            FROM mrp_workorder w JOIN mrp_production p ON p.id=w.production_id
            WHERE p.company_id=$1 AND p.warehouse_id=$2 AND p.state IN ('released','progress')
              AND (p.scheduled_date IS NULL OR p.scheduled_date < $3)
            ORDER BY p.scheduled_date NULLS LAST,p.id,w.sequence,w.id FOR UPDATE OF w";

const RESCHEDULED_OPERATIONS: &str = "SELECT w.id,w.workcenter_id,w.state,w.planned_start,w.planned_end,w.duration_minutes,
                (SELECT max(s.planned_end) FROM mrp_workorder s WHERE s.production_id=w.production_id AND s.sequence < w.sequence AND s.state<>'done'),
                (SELECT min(s.planned_start) FROM mrp_workorder s WHERE s.production_id=w.production_id AND s.sequence > w.sequence),
                EXISTS(SELECT 1 FROM mrp_workorder s WHERE s.production_id=w.production_id AND s.sequence < w.sequence AND s.state<>'done' AND s.planned_end IS NULL)
                FROM mrp_workorder w WHERE w.company_id=$1 AND w.id=ANY($2) ORDER BY w.sequence,w.id";

const READY_RESERVATIONS: &str = "SELECT w.id,w.production_id,w.workcenter_id,w.duration_minutes,w.planned_start,w.planned_end
            FROM mrp_workorder w WHERE w.company_id=$1 AND w.state='ready' AND w.planned_start IS NOT NULL
            AND w.planned_end >= (now() AT TIME ZONE 'UTC') ORDER BY w.production_id,w.sequence,w.id";

const CLEAR_SLOTS: &str = "UPDATE mrp_workorder SET planned_start=NULL,planned_end=NULL,write_uid=$2,write_date=clock_timestamp() AT TIME ZONE 'UTC' WHERE id=ANY($1)";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Interval {
    start: i64,
    end: i64,
}

#[derive(Default)]
struct Center {
    capacity: i32,
    shifts: Vec<Interval>,
    downtime: Vec<Interval>,
    booked: Vec<Interval>,
}
/// Part of a calendar in which the shifts, the downtime and the bookings stay the same.
struct Stretch {
    start: i64,
    end: i64,
    /// A shift runs and nothing stops the center.
    open: bool,
    /// Every place at the center is taken.
    full: bool,
}
impl Center {
    /// Sweep the half-open intervals between two moments.
    fn stretches(&self, from: i64, to: i64) -> Vec<Stretch> {
        let mut changes = BTreeMap::<i64, [i32; 3]>::new();
        changes.entry(to).or_default();
        for (index, set) in [&self.shifts, &self.downtime, &self.booked]
            .into_iter()
            .enumerate()
        {
            for interval in set {
                let start = interval.start.max(from);
                let end = interval.end.min(to);
                if end <= start {
                    continue;
                }
                changes.entry(start).or_default()[index] += 1;
                changes.entry(end).or_default()[index] -= 1;
            }
        }
        let mut active = [0; 3];
        let mut start = from;
        let mut result = Vec::new();
        for (end, changes) in changes {
            if end > start {
                result.push(Stretch {
                    start,
                    end,
                    open: active[0] > 0 && active[1] == 0,
                    full: active[2] >= self.capacity,
                });
            }
            for (count, delta) in active.iter_mut().zip(changes) {
                *count += delta;
            }
            start = end;
        }
        result
    }

    /// The first place for an operation. It stays within one shift, or adjacent shifts, unless
    /// it can be finished over several shifts before such a window opens. A longer operation
    /// stops at the end of a shift and goes on in the next one; it keeps its place in between.
    fn next(&self, earliest: i64, limit: i64, duration: i64) -> Option<Interval> {
        if duration <= 0 || limit <= earliest {
            return None;
        }
        // Start of the work and the time that is still to do.
        let (mut whole, mut split) = (None, None);
        let mut across: Option<Interval> = None;
        let work = |run: &mut Option<(i64, i64)>, part: &Stretch| {
            let (start, left) = run.unwrap_or((part.start, duration));
            let length = part.end - part.start;
            *run = Some((start, left - length));
            (left <= length).then(|| Interval {
                start,
                end: part.start + left,
            })
        };
        for part in self.stretches(earliest, limit) {
            if part.full {
                (whole, split) = (None, None);
            } else if part.open {
                if across.is_none() {
                    across = work(&mut split, &part);
                }
                if let Some(slot) = work(&mut whole, &part) {
                    return Some(across.filter(|a| a.end <= slot.start).unwrap_or(slot));
                }
            } else {
                whole = None;
            }
        }
        across
    }

    /// Whether an operation can keep these dates: they begin and end in working time, hold
    /// enough of it, and leave the center within its capacity.
    fn fits(&self, slot: Interval, duration: i64) -> bool {
        let parts = self.stretches(slot.start, slot.end);
        let open: i64 = parts
            .iter()
            .filter(|p| p.open)
            .map(|p| p.end - p.start)
            .sum();
        parts.iter().all(|p| !p.full)
            && parts.first().is_some_and(|p| p.open)
            && parts.last().is_some_and(|p| p.open)
            && open >= duration
    }
}
fn duration(minutes: Decimal) -> Result<i64> {
    minutes
        .checked_mul(Decimal::from(60_000_000))
        .and_then(|d| i64::try_from(d.ceil()).ok())
        .filter(|&us| us > 0)
        .ok_or_else(|| Error::validation("Operation duration is outside the supported range."))
}

/// An unplanned but already running task still occupies a station. An overrun with no
/// future finish stays reserved through the horizon until the operator pauses or finishes it.
fn running_end(
    start: i64,
    planned: Option<i64>,
    expected: Decimal,
    previously_timed: Decimal,
    now: i64,
    through: i64,
) -> Result<i64> {
    let left = expected
        .checked_sub(previously_timed)
        .ok_or_else(|| Error::validation("Invalid remaining operation time."))?;
    let estimate = if left > Decimal::ZERO {
        start.checked_add(duration(left)?).ok_or_else(|| {
            Error::validation("Operation end date is outside the supported range.")
        })?
    } else {
        start
    };
    let end = planned.map_or(estimate, |p| p.max(estimate));
    Ok(if end > now { end } else { through })
}

async fn lock_capacity(tx: &mut Transaction, company: i64) -> Result<()> {
    tx.query(
        "SELECT pg_advisory_xact_lock(hashtextextended('mrp/capacity/' || $1::bigint::text,0))",
        &[&company],
    )
    .await?;
    // A row version also protects a reschedule using a repeatable-read snapshot created
    // before the advisory lock was acquired. PostgreSQL retries conflicting snapshots.
    tx.execute(
        "UPDATE mrp_workcenter SET capacity=capacity WHERE company_id=$1",
        &[&company],
    )
    .await?;
    Ok(())
}

async fn centers(
    tx: &mut Transaction,
    company: i64,
    exclude: &[i64],
    from: Option<DateTime>,
    through: Option<DateTime>,
) -> Result<BTreeMap<i64, Center>> {
    let now = DateTime::now().micros();
    let mut centers = BTreeMap::new();
    for r in tx
        .query(
            "SELECT id,capacity,blocked FROM mrp_workcenter WHERE company_id=$1 ORDER BY id",
            &[&company],
        )
        .await?
    {
        let capacity = if r.try_get::<_, bool>(2).map_err(decode)? {
            0
        } else {
            r.try_get(1).map_err(decode)?
        };
        centers.insert(
            r.try_get::<_, i64>(0).map_err(decode)?,
            Center {
                capacity,
                ..Default::default()
            },
        );
    }
    for r in tx
        .query(CALENDAR_WINDOWS, &[&company, &from, &through])
        .await?
    {
        let center = centers
            .get_mut(&r.try_get::<_, i64>(0).map_err(decode)?)
            .ok_or_else(|| Error::invariant("Shift center is missing."))?;
        let span = Interval {
            start: r.try_get::<_, DateTime>(2).map_err(decode)?.micros(),
            end: r.try_get::<_, DateTime>(3).map_err(decode)?.micros(),
        };
        if r.try_get::<_, &str>(1).map_err(decode)? == "shift" {
            center.shifts.push(span);
        } else {
            center.downtime.push(span);
        }
    }
    for r in tx
        .query(RESERVATIONS, &[&company, &exclude, &from, &through])
        .await?
    {
        let center = centers
            .get_mut(&r.try_get::<_, i64>(0).map_err(decode)?)
            .ok_or_else(|| Error::invariant("Work order center is missing."))?;
        let planned = r
            .try_get::<_, Option<DateTime>>(2)
            .map_err(decode)?
            .map(DateTime::micros);
        let span = if r.try_get::<_, &str>(3).map_err(decode)? == "running" {
            let start = r.try_get::<_, DateTime>(4).map_err(decode)?.micros();
            let end = running_end(
                start,
                planned,
                r.try_get(5).map_err(decode)?,
                r.try_get(6).map_err(decode)?,
                now,
                // Without a horizon an overrun holds only the time that it has used.
                through.map_or(now, DateTime::micros),
            )?;
            Interval { start, end }
        } else {
            Interval {
                start: r.try_get::<_, DateTime>(1).map_err(decode)?.micros(),
                end: planned.ok_or_else(|| Error::invariant("Scheduled finish is missing."))?,
            }
        };
        center.booked.push(span);
    }
    Ok(centers)
}

#[methods(MrpPlan, addon = "mrp_planning")]
impl MrpPlan {
    #[method]
    #[rpc(effect=write)]
    async fn action_schedule(this: &RecordSet<MrpPlan>, tx: &mut Transaction) -> Result<Value> {
        tx.savepoint(async move |tx| {
        let id = planner(this.as_records(), tx).await?;
        this.as_records()
            .check_access(tx, erp_sdk::Operation::Write)
            .await?;
        let row=tx.query(PLAN_HORIZON,&[&id]).await?;
        let row = row
            .first()
            .ok_or_else(|| Error::missing("The manufacturing plan no longer exists."))?;
        let company: i64 = row.try_get(0).map_err(decode)?;
        let warehouse: i64 = row.try_get(1).map_err(decode)?;
        let from = row
            .try_get::<_, DateTime>(2)
            .map_err(decode)?
            .micros()
            .max(DateTime::now().micros());
        let through = row.try_get::<_, DateTime>(3).map_err(decode)?.micros();
        if through <= from {
            return Err(Error::user(
                "This plan has ended. Choose a later \"Through\" date, then schedule again.",
            ));
        }
        lock_capacity(tx, company).await?;
        let orders=tx.query(ORDERS_IN_HORIZON,&[&company,&warehouse,&DateTime::from_micros(through)]).await?;
        let eligible: Vec<i64> = orders
            .iter()
            .filter_map(|r| match r.try_get::<_, &str>(3) {
                Ok("ready") => Some(r.try_get::<_, i64>(0).map_err(decode)),
                Ok(_) => None,
                Err(e) => Some(Err(decode(e))),
            })
            .collect::<Result<_>>()?;
        let env = scoped(this.env(), company)?;
        let records = env.records("mrp.workorder")?;
        if !eligible.is_empty() {
            records
                .browse(eligible.iter().copied())?
                .check_access(tx, erp_sdk::Operation::Write)
                .await?;
        }
        let mut availability = centers(
            tx,
            company,
            &eligible,
            Some(DateTime::from_micros(from)),
            Some(DateTime::from_micros(through)),
        )
        .await?;
        let mut ends = BTreeMap::<i64, i64>::new();
        let mut changes = Vec::new();
        let mut unplaced = Vec::new();
        let mut names = Vec::new();
        for row in orders {
            let order: i64 = row.try_get(1).map_err(decode)?;
            let earliest = ends.entry(order).or_insert(from);
            let center_data = availability
                .get_mut(&row.try_get::<_, i64>(2).map_err(decode)?)
                .ok_or_else(|| Error::invariant("Operation center is missing."))?;
            let minutes = row.try_get::<_, Decimal>(5).map_err(decode)?;
            let state=row.try_get::<_,&str>(3).map_err(decode)?;
            if state!="ready" {
                let planned=row.try_get::<_,Option<DateTime>>(4).map_err(decode)?.map(DateTime::micros);
                let used:Decimal=row.try_get(9).map_err(decode)?;
                let end=if state=="running"{
                    running_end(row.try_get::<_,DateTime>(8).map_err(decode)?.micros(),planned,minutes,used,DateTime::now().micros(),through)?
                }else if state!="paused" || (minutes<=used && planned.is_none_or(|end|end<from)) {
                    // A finished operation holds nothing back, whatever its old dates say. Nor
                    // does a paused one that has used its time: how long it still needs is unknown.
                    from
                }else if let Some(end)=planned.filter(|end|*end>=from) {
                    end
                }else if let Some(slot)=center_data.next(from,through,duration(minutes-used)?) {
                    // Its dates have passed: keep the rest of its time free for when it resumes.
                    center_data.booked.push(slot);
                    slot.end
                }else{
                    through
                };
                *earliest=(*earliest).max(end);
                continue;
            }
            let earliest_start = row
                .try_get::<_, Option<DateTime>>(6)
                .map_err(decode)?
                .map_or(*earliest, |d| (*earliest).max(d.micros()));
            let id = row.try_get::<_, i64>(0).map_err(decode)?;
            if let Some(slot)=center_data.next(earliest_start,through,duration(minutes)?) {
                center_data.booked.push(slot);
                *earliest = slot.end;
                changes.push((id, slot));
            } else {
                // The operations after it have to wait as well.
                *earliest = through;
                unplaced.push(id);
                names.push(row.try_get::<_, String>(7).map_err(decode)?);
            }
        }
        // All candidate changes are validated together above; avoiding per-row transient conflicts
        // is important when two existing slots exchange dates in the new schedule.
        for (id, slot) in changes {
            tx.execute(
                "UPDATE mrp_workorder SET planned_start=$2,planned_end=$3,write_uid=$4,write_date=clock_timestamp() AT TIME ZONE 'UTC' WHERE id=$1",
                &[
                    &id,
                    &DateTime::from_micros(slot.start),
                    &DateTime::from_micros(slot.end),
                    &this.env().uid(),
                ],
            )
            .await?;
        }
        if !unplaced.is_empty() {
            // Another operation may hold their old slots now.
            tx.execute(CLEAR_SLOTS, &[&unplaced, &this.env().uid()]).await?;
        }
        if !eligible.is_empty() {
            records
                .browse(eligible)?
                .modified_external(tx, &["planned_start", "planned_end"])
                .await?;
        }
        if !names.is_empty() {
            let more = names.len().saturating_sub(10);
            names.truncate(10);
            let mut listed = names.join(", ");
            if more > 0 {
                listed.push_str(&format!(" and {more} more"));
            }
            return Ok(Value::Json(Arc::new(erp_sdk::serde_json::json!({
                "type":"ir.actions.client","tag":"display_notification",
                "params":{"type":"warning","title":"Some operations are not scheduled","message":format!(
                    "No free slot before {} for {listed}. These operations have no planned dates now; the others are scheduled. Finish or pause an operation that runs late, unblock its work center, add a shift or extend the plan. Then schedule again.",
                    DateTime::from_micros(through-1).date())}
            }))));
        }
        Ok(crate::planning::list_action("Work Center Schedule","mrp.workorder",&["gantt","calendar","list","form"],
               erp_sdk::serde_json::json!([["production_id.warehouse_id","=",warehouse],
                                           ["planned_start","<",DateTime::from_micros(through).to_string()],
                                           ["planned_end",">",DateTime::from_micros(from).to_string()]]),erp_sdk::serde_json::json!({})))
        }).await
    }
}

erp_sdk::model_ref!(pub(crate) Workorder = "mrp.workorder");
#[extend(Workorder, addon = "mrp_planning")]
struct ScheduledWorkorder {}

#[methods(Workorder, addon = "mrp_planning")]
impl ScheduledWorkorder {
    #[method(override)]
    async fn write(
        this: &RecordSet<Workorder>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        tx.savepoint(async move |tx| {
        if !vals.contains("planned_start") && !vals.contains("planned_end") {
            return sup.call(tx, this.as_records(), (vals,)).await;
        }
        let records = this.as_records();
        records.check_access(tx, erp_sdk::Operation::Write).await?;
        if !this.env().su()
            && !tx.has_group(this.env(), "mrp.group_mrp_planner").await?
            && !tx.has_group(this.env(), "mrp.group_mrp_manager").await?
        {
            return Err(Error::access("Only planners may reschedule operations."));
        }
        let ids = records.ids();
        let mut companies = BTreeSet::new();
        for r in tx
            .query(
                "SELECT DISTINCT company_id FROM mrp_workorder WHERE id=ANY($1)",
                &[&ids],
            )
            .await?
        {
            companies.insert(r.try_get::<_, i64>(0).map_err(decode)?);
        }
        for company in &companies {
            lock_capacity(tx, *company).await?;
        }
        let (): () = sup.call(tx, records, (vals,)).await?;
        tx.flush().await?;
        for company in companies {
            let mut availability = centers(tx, company, &ids, None, None).await?;
            for r in tx.query(RESCHEDULED_OPERATIONS,&[&company,&ids]).await?{
                if r.try_get::<_,&str>(2).map_err(decode)? != "ready"{return Err(Error::validation("Only ready operations can be rescheduled."));}
                let (Some(start),Some(end))=(r.try_get::<_,Option<DateTime>>(3).map_err(decode)?,r.try_get::<_,Option<DateTime>>(4).map_err(decode)?) else {return Err(Error::validation("Provide both start and finish for this operation."));};
                if r.try_get::<_,bool>(8).map_err(decode)? || r.try_get::<_,Option<DateTime>>(6).map_err(decode)?.is_some_and(|v|v>start) || r.try_get::<_,Option<DateTime>>(7).map_err(decode)?.is_some_and(|v|v<end) {
                    return Err(Error::validation("The dates conflict with a preceding or following operation."));
                }
                let center=availability.get_mut(&r.try_get::<_,i64>(1).map_err(decode)?).ok_or_else(||Error::invariant("Operation center is missing."))?;
                let slot=Interval{start:start.micros(),end:end.micros()};
                let needed=duration(r.try_get(5).map_err(decode)?)?;
                if !center.fits(slot,needed) {
                    let alt=center.next(slot.start,i64::MAX,needed).map_or_else(||String::from("no available shift"),|v|format!("{} to {}",DateTime::from_micros(v.start),DateTime::from_micros(v.end)));
                    return Err(Error::validation(format!("The selected window conflicts with duration, shift, downtime, or capacity. Next slot: {alt}.")));
                }
                center.booked.push(slot);
            }
        }
        Ok(())
        }).await
    }
}

/// The company and the work center of each of these windows.
async fn window_centers(records: &Records, tx: &mut Transaction) -> Result<BTreeSet<(i64, i64)>> {
    let ids = records.ids();
    tx.query(
        "SELECT DISTINCT c.company_id,c.id FROM mrp_capacity_window w
              JOIN mrp_workcenter c ON c.id=w.workcenter_id WHERE w.id=ANY($1)",
        &[&ids],
    )
    .await?
    .into_iter()
    .map(|r| Ok((r.try_get(0).map_err(decode)?, r.try_get(1).map_err(decode)?)))
    .collect()
}

// Calendar edits and Gantt edits participate in the same schedule lock. A change that
// removes reserved working time invalidates the affected ready tasks and their successors.
// Tasks at other centers keep their dates. Started tasks keep their execution history and are
// never moved.
async fn refresh_slots(
    env: &Env,
    tx: &mut Transaction,
    edited: BTreeSet<(i64, i64)>,
) -> Result<()> {
    let companies: BTreeSet<i64> = edited.iter().map(|(company, _)| *company).collect();
    for company in companies {
        lock_capacity(tx, company).await?;
        let rows = tx.query(READY_RESERVATIONS, &[&company]).await?;
        let mut first: Option<DateTime> = None;
        for row in &rows {
            let start = row.try_get::<_, DateTime>(4).map_err(decode)?;
            first = Some(first.map_or(start, |f| f.min(start)));
        }
        // A slot may have begun in a shift that is over: read the calendar from its start.
        let Some(first) = first else { continue };
        let mut calendars = centers(tx, company, &[], Some(first), None).await?;
        let mut affected = BTreeSet::new();
        let mut invalid = Vec::new();
        for row in rows {
            let production: i64 = row.try_get(1).map_err(decode)?;
            let center_id = row.try_get::<_, i64>(2).map_err(decode)?;
            let center = calendars
                .get_mut(&center_id)
                .ok_or_else(|| Error::invariant("Operation center is missing."))?;
            let needed = duration(row.try_get(3).map_err(decode)?)?;
            let start = row.try_get::<_, DateTime>(4).map_err(decode)?.micros();
            let end = row.try_get::<_, DateTime>(5).map_err(decode)?.micros();
            let span = Interval { start, end };
            if let Some(position) = center.booked.iter().position(|b| *b == span) {
                center.booked.swap_remove(position);
            }
            if affected.contains(&production)
                || (edited.contains(&(company, center_id)) && !center.fits(span, needed))
            {
                affected.insert(production);
                invalid.push(row.try_get::<_, i64>(0).map_err(decode)?);
            } else {
                center.booked.push(span);
            }
        }
        if !invalid.is_empty() {
            let changed = env
                .records("mrp.workorder")?
                .browse(invalid.iter().copied())?;
            changed.check_access(tx, erp_sdk::Operation::Write).await?;
            tx.execute(CLEAR_SLOTS, &[&invalid, &env.uid()]).await?;
            changed
                .modified_external(tx, &["planned_start", "planned_end"])
                .await?;
        }
    }
    Ok(())
}

#[methods(MrpCapacityWindow, addon = "mrp_planning")]
impl MrpCapacityWindow {
    #[method(override)]
    async fn create(
        this: &RecordSet<MrpCapacityWindow>,
        tx: &mut Transaction,
        vals: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        tx.savepoint(async move |tx| {
            let rows: Records = sup.call(tx, this.as_records(), (vals,)).await?;
            tx.flush().await?;
            let edited = window_centers(&rows, tx).await?;
            refresh_slots(this.env(), tx, edited).await?;
            Ok(rows)
        })
        .await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<MrpCapacityWindow>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        tx.savepoint(async move |tx| {
            let mut edited = window_centers(this.as_records(), tx).await?;
            let (): () = sup.call(tx, this.as_records(), (vals,)).await?;
            tx.flush().await?;
            edited.extend(window_centers(this.as_records(), tx).await?);
            refresh_slots(this.env(), tx, edited).await
        })
        .await
    }
    #[method(override)]
    async fn unlink(
        this: &RecordSet<MrpCapacityWindow>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        tx.savepoint(async move |tx| {
            let edited = window_centers(this.as_records(), tx).await?;
            let (): () = sup.call(tx, this.as_records(), ()).await?;
            refresh_slots(this.env(), tx, edited).await
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn span(start: i64, end: i64) -> Interval {
        Interval { start, end }
    }
    #[test]
    fn active_timer_reserves_remaining_time_even_without_a_planned_slot() {
        let minute = 60_000_000;
        assert_eq!(
            running_end(0, None, 30.into(), 10.into(), 5 * minute, 60 * minute).unwrap(),
            20 * minute
        );
        assert_eq!(
            running_end(0, None, 30.into(), 10.into(), 25 * minute, 60 * minute).unwrap(),
            60 * minute
        );
        assert_eq!(
            running_end(
                0,
                Some(45 * minute),
                30.into(),
                10.into(),
                25 * minute,
                60 * minute
            )
            .unwrap(),
            45 * minute
        );
    }
    #[test]
    fn parallel_capacity_and_downtime_choose_first_contiguous_window() {
        let center = Center {
            capacity: 2,
            shifts: vec![span(0, 45)],
            downtime: vec![span(15, 18)],
            booked: vec![span(0, 12), span(2, 9)],
        };
        assert_eq!(center.next(1, 45, 8), Some(span(18, 26)));
        assert_eq!(center.next(0, 45, 2), Some(span(0, 2)));
        assert_eq!(center.next(9, 45, 6), Some(span(9, 15)));
    }
    #[test]
    fn only_an_operation_longer_than_a_shift_goes_on_in_the_next_one() {
        let mut c = Center {
            capacity: 1,
            shifts: vec![span(0, 6), span(6, 14), span(20, 28), span(40, 60)],
            downtime: vec![span(24, 25)],
            ..Default::default()
        };
        // Adjacent shifts are one window.
        assert_eq!(c.next(4, 60, 9), Some(span(4, 13)));
        // Four units fit after the break, so they are not split over it.
        assert_eq!(c.next(12, 60, 4), Some(span(20, 24)));
        // Nine units are done by 22, long before a window of nine opens at 40.
        assert_eq!(c.next(7, 60, 9), Some(span(7, 22)));
        // The end of the horizon also ends the search.
        assert_eq!(c.next(7, 21, 9), None);
        assert!(c.fits(span(7, 22), 9));
        assert!(!c.fits(span(7, 22), 10));
        assert!(!c.fits(span(7, 18), 7));
        // Its place stays taken during the break, and it does not make room for another.
        c.booked.push(span(15, 16));
        assert_eq!(c.next(7, 60, 9), Some(span(40, 49)));
        assert!(!c.fits(span(7, 22), 9));
        c.capacity = 0;
        assert_eq!(c.next(0, 60, 2), None);
        assert!(!c.fits(span(0, 2), 2));
    }
}
