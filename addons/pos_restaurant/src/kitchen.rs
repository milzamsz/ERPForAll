// SPDX-License-Identifier: MIT OR Apache-2.0
//! A ticket is one dispatch, so an additional portion never erases the earlier kitchen state.
use crate::service::{children, number, privileged, string, write};
use erp_sdk::prelude::*;

pub(crate) async fn tickets(tx: &mut Transaction, line: &Records) -> Result<Records> {
    children(tx, line, "pos.restaurant.ticket", "line_id").await
}

pub(crate) async fn dispatched(tx: &mut Transaction, line: &Records) -> Result<Decimal> {
    let mut total = Decimal::ZERO;
    for t in tickets(tx, line).await?.iter() {
        total += number(tx, &t, "qty").await? - number(tx, &t, "cancelled_qty").await?;
    }
    Ok(total)
}

pub(crate) async fn send(tx: &mut Transaction, line: &Records) -> Result<Option<i64>> {
    let remaining = number(tx, line, "qty").await? - dispatched(tx, line).await?;
    if remaining <= Decimal::ZERO {
        return Ok(None);
    }
    let mut vals = RawVals::new()
        .set_cell("line_id", Cell::Id(line.int()?))
        .set_cell("qty", Cell::Decimal(remaining))
        .set_cell("state", Cell::Str("sent".into()));
    for field in ["station_id", "course", "note"] {
        vals.insert(field.into(), line.cell(tx, field).await?);
    }
    let t = privileged(line)
        .records("pos.restaurant.ticket")?
        .create(tx, vec![vals])
        .await?;
    Ok(Some(t.int()?))
}

/// Cancel latest unserved portions first. A served portion requires a POS return.
pub(crate) async fn reduce(tx: &mut Transaction, line: &Records, new_qty: Decimal) -> Result<()> {
    let mut remove = dispatched(tx, line).await? - new_qty;
    if remove <= Decimal::ZERO {
        return Ok(());
    }
    let all = tickets(tx, line).await?;
    let mut ids = all.ids().to_vec();
    ids.sort_unstable_by(|a, b| b.cmp(a));
    let mut updates = Vec::new();
    for id in ids {
        let ticket = all.browse([id])?;
        let state = string(tx, &ticket, "state").await?;
        if !matches!(state.as_str(), "ready" | "sent") {
            continue;
        }
        let qty = number(tx, &ticket, "qty").await?;
        let cancelled = number(tx, &ticket, "cancelled_qty").await?;
        let take = remove.min(qty - cancelled);
        let after = take + cancelled;
        let mut vals = RawVals::new().set_cell("cancelled_qty", Cell::Decimal(after));
        if after == qty {
            vals.insert("state".into(), Cell::Str("cancelled".into()));
        }
        updates.push((ticket, vals));
        remove -= take;
        if remove.is_zero() {
            break;
        }
    }
    if !remove.is_zero() {
        return Err(Error::validation(
            "Served portions cannot be cancelled. Use a POS return.",
        ));
    }
    for (ticket, vals) in updates {
        write(tx, &ticket, vals).await?;
    }
    Ok(())
}

pub(crate) fn transition(old: &str, new: &str) -> Result<()> {
    if matches!((old, new), ("sent", "ready") | ("ready", "served")) {
        return Ok(());
    }
    Err(Error::validation(
        "Kitchen tickets move from Sent to Ready, then Served.",
    ))
}

pub(crate) fn pending_tickets(check: &Records) -> Result<Domain> {
    Ok(Domain::field("line_id.check_id")?.eq(check.int()?)
        & (Domain::field("state")?.eq("sent") | Domain::field("state")?.eq("ready")))
}

pub(crate) async fn finished(tx: &mut Transaction, check: &Records) -> Result<bool> {
    let pending = check
        .env()
        .records("pos.restaurant.ticket")?
        .search_with(
            tx,
            &pending_tickets(check)?,
            &erp_sdk::SearchOptions::new().limit(1),
        )
        .await?;
    Ok(pending.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn served_items_cannot_be_reopened_or_skip_preparation() {
        assert!(transition("sent", "ready").is_ok());
        assert!(transition("ready", "served").is_ok());
        assert!(transition("sent", "served").is_err());
        assert!(transition("served", "ready").is_err());
        assert!(transition("cancelled", "ready").is_err());
    }
}
