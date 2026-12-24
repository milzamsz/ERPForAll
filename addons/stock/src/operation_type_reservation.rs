// SPDX-License-Identifier: MIT OR Apache-2.0
//! Bounded reservation policy and maintenance of open moves' local reservation dates.
use erp_sdk::prelude::*;

pub(crate) fn validate(vals: &RawVals) -> Result<()> {
    let mut nonzero = false;
    for field in [
        "reservation_days_before",
        "reservation_days_before_priority",
    ] {
        match vals.get(field) {
            Some(Cell::Int(days)) if (0..=365).contains(days) => {
                nonzero |= *days != 0;
            }
            None => {} // absent new-record values take the declared zero default
            Some(_) => {
                return Err(Error::validation(format!(
                    "stock.picking.type.{field} must be between 0 and 365 days."
                )));
            }
        }
    }
    let by_date = matches!(vals.get("reservation_method"),Some(Cell::Str(method)) if method.as_ref()=="by_date");
    if nonzero && !by_date {
        return Err(Error::validation(
            "stock.picking.type reservation lead times must be zero unless reservation_method is by_date.",
        ));
    }
    Ok(())
}
pub(crate) async fn transition(
    operation: &Records,
    tx: &mut Transaction,
    old: &Cell,
) -> Result<()> {
    let method = operation.cell(tx, "reservation_method").await?;
    let entering = method == Cell::Str("by_date".into());
    let leaving = *old == Cell::Str("by_date".into());
    if !entering && !leaving {
        return Ok(());
    }
    let states = Domain::field("state")?;
    let domain = Domain::and([
        Domain::field("picking_type_id")?.eq(operation.ids()[0]),
        if entering {
            states.in_(vec!["draft", "confirmed", "waiting", "partially_available"])
        } else {
            states.not_in(vec!["assigned", "done", "cancel"])
        },
    ]);
    let moves = operation
        .env()
        .records("stock.move")?
        .search_with(tx, &domain, &SearchOptions::new().order("id"))
        .await?;
    // Search applies record rules. A policy change must not silently reschedule only its
    // visible subset. This existence/count probe discloses no identity or count to the caller;
    // all actual reads and writes still use the ordinary authorized recordset.
    tx.flush().await?;
    let operation_id = operation.ids()[0];
    let rows=tx.query("SELECT count(*)::int8 FROM stock_move WHERE picking_type_id=$1 AND (( $2 AND state IN ('draft','confirmed','waiting','partially_available')) OR (NOT $2 AND state NOT IN ('assigned','done','cancel')))",&[&operation_id,&entering]).await?;
    let count: i64 = rows
        .first()
        .ok_or_else(|| Error::internal("Reservation dependency probe returned no row."))?
        .try_get(0)
        .map_err(|e| Error::db("Reservation dependency count is invalid.").with_source(e))?;
    let visible = i64::try_from(moves.len())
        .map_err(|e| Error::internal("Reservation move count is out of range.").with_source(e))?;
    if count != visible {
        return Err(Error::access(
            "You cannot change this reservation method because some affected stock moves are not accessible.",
        ));
    }
    if !entering {
        return moves
            .write(tx, RawVals::new().set_cell("reservation_date", Cell::Null))
            .await;
    }
    reschedule(moves.env(), tx, &moves.ids(), &[]).await
}

// A transfer controls its schedule. Unlinked moves carry their own schedule and priority.
// Datetimes are UTC timestamps without time zone. Subtract calendar days after conversion,
// so a DST boundary never adds or removes a day. Shared with confirmation and the upgrade.
macro_rules! due_date {
    () => {
        "((COALESCE(p.scheduled_date, s.date) AT TIME ZONE 'UTC') AT TIME ZONE c.tz)::date
         - CASE WHEN COALESCE(p.priority, s.priority) = '1'
                THEN t.reservation_days_before_priority ELSE t.reservation_days_before END"
    };
}
pub(crate) use due_date;

pub(crate) async fn reschedule(
    env: &Env,
    tx: &mut Transaction,
    moves: &[i64],
    transfers: &[i64],
) -> Result<()> {
    if moves.is_empty() && transfers.is_empty() {
        return Ok(());
    }
    tx.flush().await?;
    let rows = tx
        .query(
            concat!(
                "SELECT s.id, ",
                due_date!(),
                " FROM stock_move s
                  JOIN res_company c ON c.id = s.company_id
                  LEFT JOIN stock_picking p ON p.id = s.picking_id
                  JOIN stock_picking_type t ON t.id = COALESCE(s.picking_type_id, p.picking_type_id)
                  WHERE (s.id = ANY($1) OR s.picking_id = ANY($2))
                    AND t.reservation_method = 'by_date'
                    AND s.state IN ('draft','confirmed','waiting','partially_available')
                  ORDER BY s.id"
            ),
            &[&moves, &transfers],
        )
        .await?;
    let mut groups = std::collections::BTreeMap::<i32, Vec<i64>>::new();
    let mut ids = Vec::new();
    for row in rows {
        let id: i64 = row
            .try_get(0)
            .map_err(|e| Error::db("Invalid reservation move.").with_source(e))?;
        let date: Date = row
            .try_get(1)
            .map_err(|e| Error::db("Invalid reservation date.").with_source(e))?;
        ids.push(id);
        groups.entry(date.days()).or_default().push(id);
    }
    if ids.is_empty() {
        return Ok(());
    }
    // Preserve the original field and record access checks for all derived writes.
    for (model, field) in [
        ("stock.move", "date"),
        ("stock.move", "priority"),
        ("stock.picking.type", "reservation_days_before"),
        ("stock.picking.type", "reservation_days_before_priority"),
        ("res.company", "tz"),
    ] {
        if !tx
            .has_field_access(env, model, field, FieldOp::Read)
            .await?
        {
            return Err(Error::access(format!(
                "Reading {model}.{field} is required to reschedule stock moves."
            )));
        }
    }
    let model = env.records("stock.move")?;
    model
        .browse(ids.iter().copied())?
        .check_access(tx, erp_sdk::Operation::Write)
        .await?;
    crate::move_counters::lock_move_roots(tx, &ids, &[]).await?;
    for (date, ids) in groups {
        model
            .browse(ids)?
            .write(
                tx,
                RawVals::new().set_cell("reservation_date", Cell::Date(Date::from_days(date))),
            )
            .await?;
    }
    Ok(())
}
