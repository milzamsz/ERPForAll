// SPDX-License-Identifier: MIT OR Apache-2.0
//! Management-cost allocations are private to labour-cost analysts and stay outside the journal.
use crate::{
    models::Entry,
    week::{company, serialize, service},
};
use erp_addon_analytic::dimensions::{Share, parse_distribution, split_amount, split_currency};
use erp_addon_base::{
    ir_actions::IrActionsServer,
    server_action::{ActionResult, RunnerCtx},
};
use erp_sdk::prelude::*;
use erp_sdk::{BoxFuture, Operation};
use std::collections::{BTreeMap, BTreeSet};

#[model(name="hr.timesheet.cost.share", description="Approved labour cost allocation", rec_name="dimensions",
    company_access=direct(field="company_id",branch="exact",empty="deny",parent="entry_id"),
    constraints=[("_entry_combination","UNIQUE(entry_id, allocation_key)","Each time entry has one share per analytic combination.")])]
pub struct CostShare {
    #[field(
        many2one,
        comodel = "hr.timesheet.entry",
        required,
        ondelete = "restrict",
        readonly,
        string = "Time entry"
    )]
    pub entry_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        required,
        ondelete = "restrict",
        readonly
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        readonly
    )]
    pub currency_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "project.project",
        ondelete = "restrict",
        readonly,
        string = "Project"
    )]
    pub project_id: Option<RecId>,
    #[field(date, required, index = true, readonly, string = "Work date")]
    pub work_date: Option<Date>,
    #[field(char, required, readonly, string = "Combination key")]
    pub allocation_key: Option<Arc<str>>,
    #[field(char, required, readonly, string = "Analytic dimensions")]
    pub dimensions: Option<Arc<str>>,
    #[field(integer, readonly, string = "Minutes")]
    pub minutes: i32,
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly,
        string = "Labour cost"
    )]
    pub labour_cost: Decimal,
}

fn invalid(error: impl std::fmt::Display) -> Error {
    Error::db(format!("Could not read approved allocation: {error}"))
}

/// Apportion the cumulative valuation. Full or partial corrections reverse prior rounded
/// amounts even when individual changes are smaller than one currency increment.
async fn publish(
    tx: &mut Transaction,
    entry: &Records,
    original: Option<i64>,
    minutes: i32,
    hourly: Decimal,
    rounding: Decimal,
) -> Result<Decimal> {
    let company = entry.related(tx, "company_id").await?.int()?;
    let cell = entry.cell(tx, "analytic_distribution").await?;
    let mut shares = match &cell {
        Cell::Json(raw) => parse_distribution(Some(raw), None)?,
        Cell::Null => Vec::new(),
        _ => return Err(Error::invariant("Invalid stored timesheet allocation.")),
    };
    if shares.is_empty() {
        shares.push(Share {
            accounts: Vec::new(),
            percentage: Decimal::from(100),
        });
    }
    let mut prior = BTreeMap::new();
    let mut total_minutes = Decimal::from(minutes);
    let mut prior_cost = Decimal::ZERO;
    if let Some(id) = original {
        tx.flush().await?;
        let rows=tx.query("SELECT s.allocation_key, MIN(s.dimensions), SUM(s.minutes)::numeric, SUM(s.labour_cost)
            FROM hr_timesheet_cost_share s JOIN hr_timesheet_entry e ON e.id=s.entry_id
            WHERE (e.id=$1 OR e.correction_id=$1) AND s.company_id=$2 GROUP BY s.allocation_key", &[&id,&company]).await?;
        if rows.is_empty() {
            return Err(Error::invariant(
                "The original approved time has no cost allocation.",
            ));
        }
        for row in rows {
            let mins: Decimal = row.try_get(2).map_err(invalid)?;
            let amount: Decimal = row.try_get(3).map_err(invalid)?;
            prior.insert(
                row.try_get::<_, String>(0).map_err(invalid)?,
                (row.try_get::<_, String>(1).map_err(invalid)?, mins, amount),
            );
            total_minutes += mins;
            prior_cost += amount;
        }
    }
    let value = erp_sdk::money::Increment::new(rounding)?.quantize(
        hourly * total_minutes / Decimal::from(60),
        erp_sdk::money::RoundingMode::HalfAwayFromZero,
    )?;
    let amounts = split_currency(value, &shares, rounding)?;
    let durations = split_amount(total_minutes, &shares, 0)?;
    let project = entry.cell(tx, "project_id").await?;
    let date = entry.cell(tx, "work_date").await?;
    let ids = shares
        .iter()
        .flat_map(|s| s.accounts.iter().copied())
        .collect::<Vec<_>>();
    let mut labels = BTreeMap::new();
    if original.is_none() && !ids.is_empty() {
        for row in tx
            .query(
                "SELECT a.id, p.id, concat_ws(' · ',COALESCE(p.name->>'en_US',p.id::text),a.name)
            FROM account_analytic_account a JOIN account_analytic_plan p ON p.id=a.plan_id
            WHERE a.id=ANY($1::int8[]) AND a.company_id=$2",
                &[&ids, &company],
            )
            .await?
        {
            labels.insert(
                row.try_get::<_, i64>(0).map_err(invalid)?,
                (
                    row.try_get::<_, i64>(1).map_err(invalid)?,
                    row.try_get::<_, String>(2).map_err(invalid)?,
                ),
            );
        }
    }
    let mut values = Vec::with_capacity(shares.len());
    for ((s, amount), minutes) in shares.iter().zip(amounts).zip(durations) {
        let key = if s.accounts.is_empty() {
            "unassigned".to_owned()
        } else {
            s.accounts
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",")
        };
        let (label, previous_minutes, previous_amount) = if let Some(old) = prior.remove(&key) {
            old
        } else if original.is_some() {
            return Err(Error::invariant(
                "A correction must keep the original analytic dimensions.",
            ));
        } else {
            let mut names=s.accounts.iter().map(|id|labels.get(id).ok_or_else(||Error::validation("An allocated timesheet account is missing or belongs to another company."))).collect::<Result<Vec<_>>>()?;
            names.sort_by_key(|(plan, _)| *plan);
            let label = if names.is_empty() {
                "Unassigned".to_owned()
            } else {
                names
                    .into_iter()
                    .map(|(_, name)| name.as_str())
                    .collect::<Vec<_>>()
                    .join(" / ")
            };
            (label, Decimal::ZERO, Decimal::ZERO)
        };
        let minutes = i32::try_from(minutes - previous_minutes)
            .map_err(|_| Error::invariant("Invalid approved split duration."))?;
        values.push(
            RawVals::new()
                .set_cell("entry_id", Cell::Id(entry.int()?))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("work_date", date.clone())
                .set_cell("project_id", project.clone())
                .set_cell("allocation_key", Cell::Str(key.into()))
                .set_cell("dimensions", Cell::Str(label.into()))
                .set_cell("minutes", Cell::Int(minutes))
                .set_cell("labour_cost", Cell::Decimal(amount - previous_amount)),
        );
    }
    if !prior.is_empty() {
        return Err(Error::invariant(
            "An original timesheet share is missing from its correction.",
        ));
    }
    entry
        .env()
        .records("hr.timesheet.cost.share")?
        .create(tx, values)
        .await?;
    Ok(value - prior_cost)
}

/// The employee's present hourly cost in the currency of `company`, and the rounding of that
/// currency. They may work for a company with another currency by now.
pub(crate) async fn present_rate(
    tx: &mut Transaction,
    elevated: &Env,
    employee: i64,
    company: i64,
    day: Date,
) -> Result<(Decimal, Decimal)> {
    let person = elevated.records("hr.employee")?.browse([employee])?;
    let mut rate = match person.cell(tx, "hourly_cost").await? {
        Cell::Decimal(rate) if rate >= Decimal::ZERO => rate,
        Cell::Null => Decimal::ZERO,
        _ => return Err(Error::invariant("Invalid hourly cost of an employee.")),
    };
    let company = elevated.records("res.company")?.browse([company])?;
    let currency = company.related(tx, "currency_id").await?;
    let paid = person.related(tx, "currency_id").await?;
    if rate != Decimal::ZERO && paid.ids() != currency.ids() {
        let to = (
            currency.ensure_one()?.rec_ids()[0],
            company.rec_ids()[0],
            day,
            rate,
        );
        let (converted, _): (Decimal, String) = paid.call(tx, "_convert_with_factor", to).await?;
        rate = converted;
    }
    let Cell::Decimal(rounding) = currency.cell(tx, "rounding").await? else {
        return Err(Error::invariant("The company currency has no rounding."));
    };
    Ok((rate, rounding))
}

/// Record the labour cost of approved `lines`: at `rate`, a correction at the rate of its original.
/// An original among the lines comes before its corrections.
pub(crate) async fn value(
    tx: &mut Transaction,
    lines: &Records,
    rate: Decimal,
    rounding: Decimal,
) -> Result<()> {
    for entry in lines.iter() {
        let Cell::Int(minutes) = entry.cell(tx, "minutes").await? else {
            return Err(Error::invariant("Missing approved duration."));
        };
        let original = entry.related(tx, "correction_id").await?;
        let hourly = if original.is_empty() {
            rate
        } else {
            match original.cell(tx, "hourly_cost").await? {
                Cell::Decimal(rate) => rate,
                _ => return Err(Error::invariant("The corrected time has no hourly cost.")),
            }
        };
        let origin = original.ids().first().copied();
        let cost = publish(tx, &entry, origin, minutes, hourly, rounding).await?;
        entry
            .write(
                tx,
                RawVals::new()
                    .set_cell("hourly_cost", Cell::Decimal(hourly))
                    .set_cell("labour_cost", Cell::Decimal(cost)),
            )
            .await?;
    }
    Ok(())
}

/// Remove the labour cost of `lines`.
pub(crate) async fn clear(tx: &mut Transaction, lines: &Records) -> Result<()> {
    lines
        .env()
        .records("hr.timesheet.cost.share")?
        .search(tx, &Domain::field("entry_id")?.in_(lines.ids()))
        .await?
        .unlink(tx)
        .await?;
    lines
        .write(
            tx,
            RawVals::new()
                .set_cell("hourly_cost", Cell::Null)
                .set_cell("labour_cost", Cell::Null),
        )
        .await
}

#[methods(Entry, addon = "hr_timesheet")]
impl Entry {
    /// Record the labour cost of time that was approved before the employee had an hourly cost.
    #[method]
    #[rpc(effect=write)]
    async fn action_value_time(this: &RecordSet<Entry>, tx: &mut Transaction) -> Result<()> {
        tx.savepoint(async |tx| {
            let env = this.env();
            let c = company(env, tx).await?;
            if !tx.has_group(env, "hr_timesheet.group_cost").await? {
                return Err(Error::access(
                    "Only a labour cost analyst can record the cost of approved time.",
                ));
            }
            let selected = this.as_records();
            selected.check_access(tx, Operation::Read).await?;
            let mut originals = BTreeSet::new();
            for entry in selected.iter() {
                let original = entry.related(tx, "correction_id").await?;
                originals.insert(original.ids().first().copied().unwrap_or(entry.int()?));
            }
            let elevated = service(env, c)?;
            for id in originals {
                value_original(tx, env.uid(), &elevated, c, id).await?;
            }
            Ok(())
        })
        .await
    }
}

async fn value_original(
    tx: &mut Transaction,
    uid: i64,
    elevated: &Env,
    c: i64,
    id: i64,
) -> Result<()> {
    let entries = elevated.records("hr.timesheet.entry")?;
    let entry = entries.browse([id])?;
    if entry.cell(tx, "company_id").await? != Cell::Id(c) {
        return Err(Error::access("Select the timesheet company."));
    }
    let person = entry.related(tx, "employee_id").await?;
    serialize(tx, uid, person.int()?).await?;
    entry.lock_for_update(tx, true).await?;
    let (Cell::Str(name), Cell::Date(day)) = (
        entry.cell(tx, "name").await?,
        entry.cell(tx, "work_date").await?,
    ) else {
        return Err(Error::invariant("Incomplete time entry."));
    };
    if entry.cell(tx, "state").await? != Cell::Str("approved".into()) {
        return Err(Error::user(format!(
            "\"{name}\" of {day} is not approved yet. Its approval records the cost."
        )));
    }
    if matches!(entry.cell(tx, "hourly_cost").await?, Cell::Decimal(rate) if rate != Decimal::ZERO)
    {
        return Err(Error::user(format!(
            "\"{name}\" of {day} already has an hourly cost. Remove it from the selection."
        )));
    }
    let (rate, rounding) = present_rate(tx, elevated, person.int()?, c, day).await?;
    if rate == Decimal::ZERO {
        let Cell::Str(name) = person.cell(tx, "name").await? else {
            return Err(Error::invariant("Missing employee name."));
        };
        return Err(Error::user(format!(
            "Ask HR to set the hourly cost of {name} first."
        )));
    }
    let family = tx
        .query(
            "SELECT e.id::bigint FROM hr_timesheet_entry e JOIN hr_timesheet_week w ON w.id=e.week_id
             WHERE $1 IN (e.id,e.correction_id) AND w.state='approved' ORDER BY e.id",
            &[&id],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(invalid))
        .collect::<Result<Vec<i64>>>()?;
    let family = entries.browse(family)?;
    clear(tx, &family).await?;
    value(tx, &family, rate, rounding).await
}

#[extend(IrActionsServer, addon = "hr_timesheet")]
struct ValueAction {
    #[field(selection, selection_add=[("value_time","Record labour cost")], ondelete=[("value_time","cascade")])]
    state: Option<Arc<str>>,
}

erp_addon_base::server_action_runner!(
    /// `value_time`: records the labour cost of the selected time entries.
    VALUE = { state: "value_time", multi: true, run: value_selected }
);

fn value_selected(mut ctx: RunnerCtx<'_>) -> BoxFuture<'_, Result<Option<ActionResult>>> {
    Box::pin(async move {
        let entries = ctx.records();
        entries
            .call::<_, ()>(ctx.tx(), "action_value_time", ())
            .await?;
        Ok(None)
    })
}

#[erp_sdk::migration(addon="hr_timesheet",version="1.1",stage=post)]
async fn backfill_approved_costs(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    tx.execute("INSERT INTO hr_timesheet_cost_share(entry_id,company_id,project_id,work_date,allocation_key,dimensions,minutes,labour_cost)
        SELECT e.id,e.company_id,e.project_id,e.work_date,'unassigned','Unassigned',e.minutes,e.labour_cost
        FROM hr_timesheet_entry e JOIN hr_timesheet_week w ON w.id=e.week_id
        WHERE w.state='approved' AND e.analytic_distribution IS NULL
        ON CONFLICT (entry_id,allocation_key) DO NOTHING",&[]).await?;
    Ok(())
}
