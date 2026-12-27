// SPDX-License-Identifier: MIT OR Apache-2.0
//! Period-end revaluation of foreign monetary items. A run lists what a company holds open in
//! foreign currencies at a date, values it at the closing rate, and posts the unrealised
//! difference on that date with its reversal on the next day. The difference goes to revaluation
//! accounts beside the control and bank accounts, so ageing and bank reconciliation keep the
//! booked values, and the realised difference of a later match is not affected.

mod entry;
mod items;

use std::collections::{BTreeMap, BTreeSet};

use erp_sdk::prelude::*;
use erp_sdk::{ErrorKind, Operation};

use crate::moves::post::strip_default_context;
use items::{Key, Valued};

fn db(error: impl std::fmt::Display) -> Error {
    Error::db(format!("Currency revaluation query failed: {error}"))
}

/// `account.currency.revaluation`: the revaluation of one company at one period end.
#[model(
    name = "account.currency.revaluation",
    description = "Currency Revaluation",
    order = "date desc, id desc",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    unique_indexes = [(
        "_posted_company_date",
        "(company_id, date) WHERE state = 'posted'",
        "This company already has a posted currency revaluation on that date. Cancel it first."
    )]
)]
pub struct AccountCurrencyRevaluation {
    /// Name of the run.
    #[field(char, compute = "_compute_name", store, string = "Name")]
    pub name: Option<Arc<str>>,
    /// The company whose items are valued. Each company of a group has its own runs.
    #[field(many2one, comodel = "res.company", required = true, index = true)]
    pub company_id: Option<RecId>,
    /// Company currency.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store = true,
        string = "Company Currency"
    )]
    pub company_currency_id: Option<RecId>,
    /// The closing date: the entry is posted on it and reversed on the next day.
    #[field(date, required = true, string = "Period End")]
    pub date: Option<Date>,
    /// Status.
    #[field(
        selection,
        selection = [("draft", "Draft"), ("posted", "Posted"), ("cancel", "Cancelled")],
        required = true,
        readonly = true,
        copy = false,
        default = "draft",
        string = "Status"
    )]
    pub state: Option<Arc<str>>,
    /// The foreign balances and their closing values.
    #[field(
        one2many,
        comodel = "account.currency.revaluation.line",
        inverse_name = "run_id",
        copy = false,
        string = "Balances"
    )]
    pub line_ids: Vec<RecId>,
    /// Net unrealised result of the included balances: a gain when positive.
    #[field(
        monetary,
        currency_field = "company_currency_id",
        compute = "_compute_total",
        string = "Unrealised Result"
    )]
    pub total_difference: Decimal,
    /// The entry at the period end.
    #[field(
        many2one,
        comodel = "account.move",
        ondelete = "restrict",
        readonly = true,
        copy = false,
        index = "btree_not_null",
        string = "Revaluation Entry"
    )]
    pub move_id: Option<RecId>,
    /// The reversal at the start of the next period.
    #[field(
        many2one,
        comodel = "account.move",
        ondelete = "restrict",
        readonly = true,
        copy = false,
        index = "btree_not_null",
        string = "Reversal Entry"
    )]
    pub reversal_move_id: Option<RecId>,
    /// The entries that reversed a cancelled run, on the same dates.
    #[field(
        many2one,
        comodel = "account.move",
        ondelete = "restrict",
        readonly = true,
        copy = false,
        index = "btree_not_null",
        string = "Cancelled Revaluation"
    )]
    pub cancel_move_id: Option<RecId>,
    /// The entry that reversed the reversal of a cancelled run.
    #[field(
        many2one,
        comodel = "account.move",
        ondelete = "restrict",
        readonly = true,
        copy = false,
        index = "btree_not_null",
        string = "Cancelled Reversal"
    )]
    pub cancel_reversal_move_id: Option<RecId>,
    /// The books or the closing rates changed after the balances were computed. A posted run is
    /// not corrected by itself: the accountant cancels it and posts a new one.
    #[field(
        boolean,
        compute = "_compute_outdated",
        string = "Out of Date",
        help = "The open items or closing rates changed after the balances were computed. Compute a draft again; cancel a posted revaluation and post a new one."
    )]
    pub outdated: bool,
}

/// `account.currency.revaluation.line`: one foreign balance of a run.
#[model(
    name = "account.currency.revaluation.line",
    description = "Currency Revaluation Balance",
    order = "run_id, account_id, currency_id, id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct AccountCurrencyRevaluationLine {
    /// The run.
    #[field(
        many2one,
        comodel = "account.currency.revaluation",
        required = true,
        readonly = true,
        ondelete = "cascade",
        index = true,
        string = "Revaluation"
    )]
    pub run_id: Option<RecId>,
    /// The company of the run.
    #[field(
        many2one,
        comodel = "res.company",
        related = "run_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Company currency.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "run_id.company_currency_id",
        string = "Company Currency"
    )]
    pub company_currency_id: Option<RecId>,
    /// The account that carries the balance.
    #[field(
        many2one,
        comodel = "account.account",
        required = true,
        readonly = true,
        ondelete = "restrict",
        string = "Account"
    )]
    pub account_id: Option<RecId>,
    /// The partner of a receivable or payable balance.
    #[field(
        many2one,
        comodel = "res.partner",
        readonly = true,
        ondelete = "restrict",
        string = "Partner"
    )]
    pub partner_id: Option<RecId>,
    /// The foreign currency.
    #[field(
        many2one,
        comodel = "res.currency",
        required = true,
        readonly = true,
        ondelete = "restrict",
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// An unmatched payment that may be an advance. An advance is not revalued.
    #[field(
        many2one,
        comodel = "account.move.line",
        readonly = true,
        ondelete = "set null",
        string = "Unmatched Payment"
    )]
    pub payment_item_id: Option<RecId>,
    /// Whether the balance is revalued. Only an unmatched payment leaves the choice open.
    #[field(
        boolean,
        default = false,
        string = "Revalue",
        help = "An unmatched payment may be an advance, which is not revalued. Include it only when it settles goods or services already delivered."
    )]
    pub included: bool,
    /// Open balance in the foreign currency.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        string = "Foreign Balance"
    )]
    pub foreign_balance: Decimal,
    /// What the balance is carried at.
    #[field(
        monetary,
        currency_field = "company_currency_id",
        readonly = true,
        string = "Booked Value"
    )]
    pub booked_value: Decimal,
    /// Company currency per unit of the foreign currency.
    #[field(float, digits = (16, 6), readonly = true, string = "Closing Rate")]
    pub closing_rate: Decimal,
    /// The day the closing rate was entered for.
    #[field(date, readonly = true, string = "Rate Date")]
    pub rate_date: Option<Date>,
    /// The newer of the two rate days when the conversion used two.
    #[field(date, readonly = true, string = "Newer Rate Date")]
    pub newer_rate_date: Option<Date>,
    /// The balance at the closing rate.
    #[field(
        monetary,
        currency_field = "company_currency_id",
        readonly = true,
        string = "Closing Value"
    )]
    pub closing_value: Decimal,
    /// Closing value less booked value: a gain when positive.
    #[field(
        monetary,
        currency_field = "company_currency_id",
        readonly = true,
        string = "Difference"
    )]
    pub difference: Decimal,
}

/// The run row as the actions read it, locked.
struct Header {
    id: i64,
    company: i64,
    date: Date,
}

/// Checks the caller's write access and holds the runs; every one must be in `state`.
async fn lock(
    tx: &mut Transaction,
    records: &Records,
    operation: Operation,
    state: &str,
    refusal: &str,
) -> Result<Vec<Header>> {
    records.check_access(tx, operation).await?;
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT id::int8, company_id::int8, date, state::text \
             FROM account_currency_revaluation WHERE id = ANY($1::int8[]) ORDER BY id FOR UPDATE",
            &[&records.ids()],
        )
        .await?;
    let mut headers = Vec::with_capacity(rows.len());
    for row in &rows {
        if row.try_get::<_, String>(3).map_err(db)? != state {
            return Err(Error::user(refusal));
        }
        headers.push(Header {
            id: row.try_get(0).map_err(db)?,
            company: row.try_get(1).map_err(db)?,
            date: row.try_get(2).map_err(db)?,
        });
    }
    Ok(headers)
}

async fn lock_one(
    tx: &mut Transaction,
    records: &Records,
    state: &str,
    refusal: &str,
) -> Result<Header> {
    lock(tx, records, Operation::Write, state, refusal)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| Error::missing("The currency revaluation no longer exists."))
}

const NOT_DRAFT: &str = "Only a draft currency revaluation can be changed. Cancel a posted one to \
     reverse its entries.";

/// The balances a run holds, and whether each is revalued.
async fn stored(tx: &mut Transaction, run: i64) -> Result<BTreeMap<Key, (Valued, bool)>> {
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT account_id::int8, partner_id::int8, currency_id::int8, payment_item_id::int8, \
                    foreign_balance, booked_value, closing_value, closing_rate, rate_date, \
                    COALESCE(included, false), newer_rate_date \
             FROM account_currency_revaluation_line WHERE run_id = $1",
            &[&run],
        )
        .await?;
    let mut lines = BTreeMap::new();
    for row in &rows {
        let amount = |index: usize| {
            row.try_get::<_, Decimal>(index)
                .map(|value| value.normalize())
                .map_err(db)
        };
        lines.insert(
            (
                row.try_get(0).map_err(db)?,
                row.try_get(1).map_err(db)?,
                row.try_get(2).map_err(db)?,
                row.try_get(3).map_err(db)?,
            ),
            (
                Valued {
                    foreign: amount(4)?,
                    booked: amount(5)?,
                    closing: amount(6)?,
                    rate: amount(7)?,
                    rate_date: row.try_get(8).map_err(db)?,
                    newer_rate_date: row.try_get(10).map_err(db)?,
                },
                row.try_get(9).map_err(db)?,
            ),
        );
    }
    Ok(lines)
}

/// Whether the books now give other balances, rates or closing values than `lines`.
fn differs(lines: &BTreeMap<Key, (Valued, bool)>, now: &BTreeMap<Key, Valued>) -> bool {
    lines.len() != now.len()
        || lines.iter().any(|(key, (line, _))| {
            now.get(key).is_none_or(|value| {
                (
                    value.foreign,
                    value.booked,
                    value.closing,
                    value.rate,
                    value.rate_date,
                    value.newer_rate_date,
                ) != (
                    line.foreign,
                    line.booked,
                    line.closing,
                    line.rate,
                    line.rate_date,
                    line.newer_rate_date,
                )
            })
        })
}

/// Removes the computed balances of `runs`; the caller holds them.
async fn clear(tx: &mut Transaction, runs: &Records) -> Result<()> {
    let env = strip_default_context(runs.env()).sudo(true);
    tx.flush().await?;
    let ids = tx
        .query(
            "SELECT id::int8 FROM account_currency_revaluation_line WHERE run_id = ANY($1::int8[])",
            &[&runs.ids()],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(db))
        .collect::<Result<Vec<i64>>>()?;
    if ids.is_empty() {
        return Ok(());
    }
    env.records("account.currency.revaluation.line")?
        .browse(ids)?
        .unlink(tx)
        .await?;
    tx.invalidate_records(runs, None).await
}

/// What only the actions write.
const OUTCOME: [&str; 5] = [
    "state",
    "move_id",
    "reversal_move_id",
    "cancel_move_id",
    "cancel_reversal_move_id",
];

fn protect_outcome(vals: &RawVals) -> Result<()> {
    if OUTCOME.iter().any(|name| vals.contains(name)) {
        return Err(Error::validation(
            "The status and entries of a currency revaluation are maintained by its actions.",
        ));
    }
    Ok(())
}

#[methods(AccountCurrencyRevaluation, addon = "account")]
impl AccountCurrencyRevaluation {
    /// The company in use and the end of the last month.
    #[method(override)]
    async fn default_get(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut vals: erp_sdk::ValueMap = sup.call(tx, this.as_records(), (names.clone(),)).await?;
        let wants = |name: &str| names.iter().any(|n| n == name);
        if let Some(company) = this.env().company_id()? {
            if wants("company_id") {
                vals.entry("company_id".to_owned())
                    .or_insert(Value::Int(company));
            }
            if wants("date") && !vals.contains_key("date") {
                let today = erp_addon_base::company_calendar::business_date(tx, company).await?;
                let (year, month, _) = today.ymd();
                let first = Date::from_ymd(year, month, 1)
                    .ok_or_else(|| Error::invariant("Invalid first day of a month."))?;
                vals.insert(
                    "date".to_owned(),
                    Value::Date(crate::fiscal::calendar::previous_day(first)),
                );
            }
        }
        Ok(vals)
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut vals_list {
            protect_outcome(vals)?;
            // default_* context values must not supply a finished run either
            for name in OUTCOME {
                vals.insert(name.into(), Cell::Null);
            }
            vals.insert("state".into(), Cell::Str("draft".into()));
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        protect_outcome(&vals)?;
        lock(tx, this.as_records(), Operation::Write, "draft", NOT_DRAFT).await?;
        let moved = vals.contains("company_id") || vals.contains("date");
        sup.call(tx, this.as_records(), (vals,)).await?;
        if moved {
            // the balances are those of the earlier company and date
            clear(tx, this.as_records()).await?;
        }
        Ok(())
    }

    #[method(override)]
    async fn unlink(this: &RecordSet<Self>, tx: &mut Transaction, sup: Super) -> Result<()> {
        lock(tx, this.as_records(), Operation::Unlink, "draft", NOT_DRAFT).await?;
        sup.call(tx, this.as_records(), ()).await
    }

    #[compute(depends = ["date"])]
    fn _compute_name(batch: &mut Batch<'_, Self>) -> Result<()> {
        for i in batch.indices() {
            let name: Option<Arc<str>> = batch
                .get(i, Self::DATE)?
                .map(|date| format!("Currency Revaluation {date}").into());
            batch.set(i, Self::NAME, name)?;
        }
        Ok(())
    }

    #[compute(depends = ["line_ids.included", "line_ids.difference"])]
    async fn _compute_total(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Self>,
    ) -> Result<()> {
        let runs: Vec<Records> = this.as_records().iter().collect();
        for (index, run) in runs.iter().enumerate() {
            let mut total = Decimal::ZERO;
            for line in run.related(tx, "line_ids").await?.iter() {
                if matches!(line.cell(tx, "included").await?, Cell::Bool(true))
                    && let Cell::Decimal(difference) = line.cell(tx, "difference").await?
                {
                    total += difference;
                }
            }
            out.set(index, Self::TOTAL_DIFFERENCE, total)?;
        }
        Ok(())
    }

    /// Reads the books again, so it belongs on the form, not in a list.
    #[compute(depends = ["state", "date", "company_id", "line_ids"])]
    async fn _compute_outdated(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Self>,
    ) -> Result<()> {
        let states = this.mapped(tx, Self::STATE).await?;
        let dates = this.mapped(tx, Self::DATE).await?;
        let companies = this.mapped(tx, Self::COMPANY_ID).await?;
        let ids: Vec<Option<i64>> = this
            .as_records()
            .rec_ids()
            .iter()
            .map(|id| id.as_real().or(id.origin()).map(|real| real.get()))
            .collect();
        // The caller already reads the run; its balances may include items a record rule hides.
        let env = this.env().sudo(true);
        for (index, id) in ids.into_iter().enumerate() {
            let (Some(id), Some(date), Some(company)) = (id, dates[index], companies[index]) else {
                out.set(index, Self::OUTDATED, false)?;
                continue;
            };
            let lines = stored(tx, id).await?;
            let active = states[index].as_deref() != Some("cancel") && !lines.is_empty();
            let outdated = active
                && match items::read(tx, &env, None, company.get(), date).await {
                    Ok(now) => differs(&lines, &now),
                    // the rate the run used is gone
                    Err(error) if error.kind() == ErrorKind::UserError => true,
                    Err(error) => return Err(error),
                };
            out.set(index, Self::OUTDATED, outdated)?;
        }
        Ok(())
    }

    /// Lists the foreign balances of the company at the period end with their closing values.
    /// Nothing is posted. The choices made on unmatched payments are kept.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_compute(this: &RecordSet<Self>, tx: &mut Transaction) -> Result<()> {
        let run = this.ensure_one()?;
        let header = lock_one(tx, run.as_records(), "draft", NOT_DRAFT).await?;
        let env = strip_default_context(run.env()).sudo(true);
        let chosen: BTreeSet<Key> = stored(tx, header.id)
            .await?
            .into_iter()
            .filter(|(key, (_, included))| key.3.is_some() && *included)
            .map(|(key, _)| key)
            .collect();
        let balances = items::read(tx, &env, Some(run.env()), header.company, header.date).await?;
        clear(tx, run.as_records()).await?;
        let values: Vec<RawVals> = balances
            .iter()
            .map(|(key, value)| {
                let id = |id: Option<i64>| id.map_or(Cell::Null, Cell::Id);
                RawVals::new()
                    .set_cell("run_id", Cell::Id(header.id))
                    .set_cell("account_id", Cell::Id(key.0))
                    .set_cell("partner_id", id(key.1))
                    .set_cell("currency_id", Cell::Id(key.2))
                    .set_cell("payment_item_id", id(key.3))
                    .set_cell(
                        "included",
                        Cell::Bool(key.3.is_none() || chosen.contains(key)),
                    )
                    .set_cell("foreign_balance", Cell::Decimal(value.foreign))
                    .set_cell("booked_value", Cell::Decimal(value.booked))
                    .set_cell("closing_rate", Cell::Decimal(value.rate))
                    .set_cell("rate_date", value.rate_date.map_or(Cell::Null, Cell::Date))
                    .set_cell(
                        "newer_rate_date",
                        value.newer_rate_date.map_or(Cell::Null, Cell::Date),
                    )
                    .set_cell("closing_value", Cell::Decimal(value.closing))
                    .set_cell("difference", Cell::Decimal(value.closing - value.booked))
            })
            .collect();
        if !values.is_empty() {
            env.records("account.currency.revaluation.line")?
                .create(tx, values)
                .await?;
        }
        tx.invalidate_records(run.as_records(), None).await
    }

    /// Posts the entry at the period end and its reversal on the next day.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_post(this: &RecordSet<Self>, tx: &mut Transaction) -> Result<()> {
        let run = this.ensure_one()?;
        tx.savepoint(async |tx| {
            let header = lock_one(
                tx,
                run.as_records(),
                "draft",
                "Only a draft currency revaluation can be posted.",
            )
            .await?;
            let lines = stored(tx, header.id).await?;
            let reader = run.env().sudo(true);
            let now =
                items::read(tx, &reader, Some(run.env()), header.company, header.date).await?;
            if differs(&lines, &now) {
                return Err(Error::user(
                    "The open items or closing rates are not those of the computed balances. \
                     Compute the balances again and review them.",
                ));
            }
            entry::refuse_overlap(tx, header.company, header.date).await?;
            let (entry, reversal) = entry::post(tx, run.env(), &header, &lines).await?;
            run.as_records()
                .write_base(
                    tx,
                    RawVals::new()
                        .set_cell("state", Cell::Str("posted".into()))
                        .set_cell("move_id", Cell::Id(entry))
                        .set_cell("reversal_move_id", Cell::Id(reversal)),
                )
                .await?;
            // a second run on the same date fails here, not at the end of the transaction
            tx.flush().await
        })
        .await
    }

    /// Reverses both entries of a posted run on their own dates.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_cancel(this: &RecordSet<Self>, tx: &mut Transaction) -> Result<()> {
        let run = this.ensure_one()?;
        tx.savepoint(async |tx| {
            let header = lock_one(
                tx,
                run.as_records(),
                "posted",
                "Only a posted currency revaluation can be cancelled.",
            )
            .await?;
            run.as_records()
                .write_base(
                    tx,
                    RawVals::new().set_cell("state", Cell::Str("cancel".into())),
                )
                .await?;
            tx.flush().await?;
            let [entry, reversal] = entry::cancel(tx, run.env(), header.id).await?;
            run.as_records()
                .write_base(
                    tx,
                    RawVals::new()
                        .set_cell("cancel_move_id", Cell::Id(entry))
                        .set_cell("cancel_reversal_move_id", Cell::Id(reversal)),
                )
                .await
        })
        .await
    }
}

#[methods(AccountCurrencyRevaluationLine, addon = "account")]
impl AccountCurrencyRevaluationLine {
    /// The accountant decides on unmatched payments; every other value comes from the books.
    #[method(override)]
    async fn write(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.iter().any(|(field, _)| field != "included") {
            return Err(Error::validation(
                "The balances of a currency revaluation come from the books. Only the choice to \
                 revalue an unmatched payment can be changed.",
            ));
        }
        this.as_records().check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        // Publish a new version of the run: a posting at the same time read the old choice, so
        // one of the two fails and is retried.
        tx.execute(
            "WITH held AS (SELECT r.id FROM account_currency_revaluation r \
                 WHERE r.id IN (SELECT run_id FROM account_currency_revaluation_line \
                                WHERE id = ANY($1::int8[])) \
                 ORDER BY r.id FOR UPDATE) \
             UPDATE account_currency_revaluation r SET write_date = r.write_date \
             FROM held WHERE r.id = held.id",
            &[&this.as_records().ids()],
        )
        .await?;
        let rows = tx
            .query(
                "SELECT 1 FROM account_currency_revaluation_line l \
                 JOIN account_currency_revaluation r ON r.id = l.run_id \
                 WHERE l.id = ANY($1::int8[]) \
                   AND (r.state <> 'draft' OR l.payment_item_id IS NULL) LIMIT 1",
                &[&this.as_records().ids()],
            )
            .await?;
        if !rows.is_empty() {
            return Err(Error::user(
                "Only an unmatched payment of a draft currency revaluation can be left out or \
                 included.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
}
