// SPDX-License-Identifier: MIT OR Apache-2.0
//! Approved hours go to a sales order as one delivered line, and leave it again while they are
//! not invoiced.
use crate::{Entry, hourly_rate};
use erp_addon_base::{
    decimal_precision::precision_get,
    ir_actions::IrActionsServer,
    server_action::{ActionResult, RunnerCtx},
};
use erp_addon_sale::order_ops::{swap_lock, take_back};
use erp_sdk::{
    BoxFuture, Command, Context, Operation, SearchOptions,
    money::{Increment, RoundingMode},
    prelude::*,
    serde_json::json,
};

erp_sdk::model_ref!(Week = "hr.timesheet.week");

fn decode(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Reading released hours failed.").with_source(error)
}

/// Admit the caller to the entry and hold it together with the entry it corrects. The stored
/// write makes a concurrent release, withdrawal or reopened week start again and see this one.
async fn hold(tx: &mut Transaction, entry: &Records) -> Result<(i64, Records)> {
    entry.check_access(tx, Operation::Read).await?;
    let company = entry.related(tx, "company_id").await?.int()?;
    if tx.companies(entry.env()).await?.first().map(|id| id.get()) != Some(company) {
        return Err(Error::access("Select the time entry company."));
    }
    let original = entry.related(tx, "correction_id").await?;
    let mut ids = original.ids();
    ids.extend(entry.ids());
    entry.browse(ids.clone())?.lock_for_update(tx, true).await?;
    tx.execute(
        "UPDATE hr_timesheet_entry SET write_date=write_date WHERE id=ANY($1)",
        &[&ids],
    )
    .await?;
    Ok((company, original))
}

/// The release of an entry that the caller may read, or none.
async fn released(tx: &mut Transaction, entry: &Records) -> Result<Records> {
    entry
        .env()
        .records("sale.timesheet.release")?
        .search_with(
            tx,
            &Domain::field("entry_id")?.eq(entry.int()?),
            &SearchOptions::new().limit(1),
        )
        .await
}

/// The hours to bill for `minutes` more on `original`, at the precision of quantities. A correction
/// brings the released total to the rounded total, so that a full correction leaves nothing over.
async fn quantity(tx: &mut Transaction, env: &Env, original: i64, minutes: i32) -> Result<Decimal> {
    let digits = precision_get(env, tx, "Product Unit").await?;
    let step = Increment::from_places(digits).map_err(|e| Error::validation(e.to_string()))?;
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT COALESCE(SUM(e.minutes),0)::bigint, COALESCE(SUM(l.qty_delivered),0)::numeric
             FROM sale_timesheet_release r JOIN hr_timesheet_entry e ON e.id=r.entry_id
             JOIN sale_order_line l ON l.id=r.sale_line_id WHERE $1 IN (e.id,e.correction_id)",
            &[&original],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::invariant("Missing released hours."))?;
    let (earlier, billed): (i64, Decimal) = (
        row.try_get(0).map_err(decode)?,
        row.try_get(1).map_err(decode)?,
    );
    let hours = Decimal::from(earlier + i64::from(minutes)) / Decimal::from(60);
    let total = step.quantize(hours, RoundingMode::HalfAwayFromZero)?;
    Ok(step.quantize(total - billed, RoundingMode::HalfAwayFromZero)?)
}

/// Bill one approved entry on the order of its contract and return that order. An entry that was
/// released before keeps its line.
pub(crate) async fn release(tx: &mut Transaction, entry: &Records) -> Result<i64> {
    let env = entry.env();
    let (c, original) = hold(tx, entry).await?;
    if entry.cell(tx, "state").await? != Cell::Str("approved".into())
        || entry.cell(tx, "billable").await? != Cell::Bool(true)
    {
        return Err(Error::user("Release only approved billable time."));
    }
    let existing = released(tx, entry).await?;
    if !existing.is_empty() {
        let order = existing
            .related(tx, "sale_line_id")
            .await?
            .related(tx, "order_id")
            .await?;
        if order.cell(tx, "state").await? == Cell::Str("cancel".into())
            && let Cell::Str(name) = order.cell(tx, "name").await?
        {
            return Err(Error::user(format!(
                "These hours are on the cancelled sales order {name}. Open the time entry, choose \
                 Withdraw released hours and release them again."
            )));
        }
        return order.int();
    }
    let project = entry.related(tx, "project_id").await?;
    let (contract, terms) = if original.is_empty() {
        let policy = env
            .records("sale.timesheet.contract")?
            .search_with(
                tx,
                &Domain::from_json(&json!([
                    ["project_id", "=", project.int()?],
                    ["company_id", "=", c]
                ]))?,
                &SearchOptions::new().limit(1),
            )
            .await?;
        if policy.is_empty() {
            return Err(Error::user(
                "Configure an hourly billing contract for this project.",
            ));
        }
        policy.lock_for_update(tx, true).await?;
        let rate = policy.related(tx, "rate_line_id").await?;
        (rate.clone(), rate)
    } else {
        let previous = released(tx, &original).await?;
        if previous.is_empty() {
            return Err(Error::user(
                "Release the original time entry before its correction.",
            ));
        }
        (
            previous.related(tx, "rate_line_id").await?,
            previous.related(tx, "sale_line_id").await?,
        )
    };
    let order = terms.related(tx, "order_id").await?;
    order.check_access(tx, Operation::Write).await?;
    order.lock_for_update(tx, true).await?;
    // The entry and its contract admit the seller. The project only confirms customer and company,
    // and the seller may have no access to it.
    let project = project.with_env(env.sudo(true));
    project.lock_for_update(tx, true).await?;
    terms.lock_for_update(tx, true).await?;
    let checked_order = hourly_rate(tx, &project, &terms, c).await?;
    if checked_order.ids() != order.ids() {
        return Err(Error::user(
            "The contract line changed orders. Refresh and retry.",
        ));
    }
    if order.cell(tx, "invoicing_closed").await? == Cell::Bool(true) {
        return Err(Error::user("Reopen invoicing on the sales order first."));
    }
    let Cell::Int(minutes) = entry.cell(tx, "minutes").await? else {
        return Err(Error::invariant("Missing approved duration."));
    };
    let Cell::Str(name) = entry.cell(tx, "name").await? else {
        return Err(Error::invariant("Missing approved activity."));
    };
    let origin = original.ids().first().copied().unwrap_or(entry.int()?);
    let hours = quantity(tx, env, origin, minutes).await?;
    let mut vals = RawVals::new()
        .set_cell("order_id", Cell::Id(order.int()?))
        .set_cell(
            "name",
            Cell::Str(format!("{name} · TS-{}", entry.int()?).into()),
        )
        .set_cell("product_uom_qty", Cell::Decimal(Decimal::ZERO))
        .set_cell("qty_delivered", Cell::Decimal(hours));
    for f in [
        "product_id",
        "product_uom_id",
        "price_unit",
        "discount",
        "analytic_account_id",
        "analytic_distribution",
    ] {
        vals = vals.set_cell(f, terms.cell(tx, f).await?);
    }
    if original.is_empty() {
        let distribution = entry.cell(tx, "analytic_distribution").await?;
        if matches!(distribution, Cell::Json(_)) {
            vals = vals
                .set_cell("analytic_account_id", Cell::Null)
                .set_cell("analytic_distribution", distribution);
        }
    }
    vals = vals.set_commands(
        "tax_ids",
        [Command::set(
            terms
                .related(tx, "tax_ids")
                .await?
                .rec_ids()
                .iter()
                .copied(),
        )],
    );
    let clean = env.with_context_replaced(Context::new()).with_company(c)?;
    let locked = swap_lock(tx, &order, false).await?;
    let line = clean
        .records("sale.order.line")?
        .create(tx, vec![vals])
        .await?;
    swap_lock(tx, &order, locked).await?;
    // The caller created the commercial document under ordinary Sales rights. Only the immutable association is privileged.
    clean
        .sudo(true)
        .records("sale.timesheet.release")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("entry_id", Cell::Id(entry.int()?))
                    .set_cell("sale_line_id", Cell::Id(line.int()?))
                    .set_cell("rate_line_id", Cell::Id(contract.int()?)),
            ],
        )
        .await?;
    order.int()
}

/// Take the hours of one entry off their order, so that they can be released again at another
/// price or on another order. The line stays as history with nothing to invoice.
pub(crate) async fn withdraw(tx: &mut Transaction, entry: &Records) -> Result<()> {
    hold(tx, entry).await?;
    let release = released(tx, entry).await?;
    if release.is_empty() {
        return Err(Error::user(
            "These hours are not released to a sales order.",
        ));
    }
    let line = release.related(tx, "sale_line_id").await?;
    line.check_access(tx, Operation::Write).await?;
    let order = line.related(tx, "order_id").await?;
    order.lock_for_update(tx, true).await?;
    line.lock_for_update(tx, true).await?;
    if line.cell(tx, "qty_invoiced").await? != Cell::Decimal(Decimal::ZERO) {
        return Err(Error::user(
            "These hours are on an invoice. Cancel the draft invoice, or post a credit note for \
             the hours, then withdraw them.",
        ));
    }
    tx.flush().await?;
    let corrections = tx
        .query(
            "SELECT e.name, e.id::bigint FROM sale_timesheet_release r
             JOIN hr_timesheet_entry e ON e.id=r.entry_id
             WHERE e.correction_id=$1 ORDER BY e.id LIMIT 1",
            &[&entry.int()?],
        )
        .await?;
    if let Some(row) = corrections.first() {
        let name: String = row.try_get(0).map_err(decode)?;
        let id: i64 = row.try_get(1).map_err(decode)?;
        return Err(Error::user(format!(
            "Withdraw the released correction \"{name}\" (TS-{id}) first."
        )));
    }
    release.with_env(entry.env().sudo(true)).unlink(tx).await?;
    take_back(tx, &line).await
}

#[extend(Week, addon = "sale_timesheet")]
struct ReleasedWeek {}

#[methods(Week, addon = "sale_timesheet")]
impl ReleasedWeek {
    /// Released hours are on an order at their approved duration.
    #[method(override)]
    async fn _check_reopen(this: &RecordSet<Week>, tx: &mut Transaction, sup: Super) -> Result<()> {
        let _: () = sup.call(tx, this.as_records(), ()).await?;
        tx.flush().await?;
        let rows = tx
            .query(
                "SELECT e.name FROM sale_timesheet_release r
                 JOIN hr_timesheet_entry e ON e.id=r.entry_id
                 WHERE e.week_id=ANY($1) ORDER BY e.id LIMIT 5",
                &[&this.ids()],
            )
            .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let names = rows
            .iter()
            .map(|row| row.try_get(0).map_err(decode))
            .collect::<Result<Vec<String>>>()?;
        Err(Error::user(format!(
            "Sales released hours of this week to a sales order: {}. Ask Sales to withdraw them first.",
            names.join(", ")
        )))
    }
}

#[extend(IrActionsServer, addon = "sale_timesheet")]
struct ReleaseAction {
    #[field(selection, selection_add=[("release_hours","Release billable hours")], ondelete=[("release_hours","cascade")])]
    state: Option<Arc<str>>,
}

erp_addon_base::server_action_runner!(
    /// `release_hours`: releases the selected time entries and opens their sales orders.
    RELEASE = { state: "release_hours", multi: true, run: release_selected }
);

fn release_selected(mut ctx: RunnerCtx<'_>) -> BoxFuture<'_, Result<Option<ActionResult>>> {
    Box::pin(async move {
        let entries = RecordSet::<Entry>::try_from(ctx.records().clone())?;
        let Value::Json(action) = entries
            .as_records()
            .call(ctx.tx(), "action_release_hours", ())
            .await?
        else {
            return Err(Error::invariant("Releasing hours opened no sales order."));
        };
        Ok(Some(ActionResult::new((*action).clone())?))
    })
}
