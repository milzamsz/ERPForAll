// SPDX-License-Identifier: MIT OR Apache-2.0
//! Recognition periods (`account.recurring.period`): the dated plan of every schedule, and the
//! adoption of issued recognition journals without generating or reposting an original period.
#![allow(
    clippy::too_many_arguments,
    reason = "The RPC and its generated binding preserve typed original controls and period columns."
)]

use super::{AccountRecurringEntry, db};
use erp_sdk::{
    Operation,
    prelude::*,
    serde_json::{Value as Json, json},
};
use std::collections::BTreeSet;

#[model(name = "account.recurring.period", description = "Recognition Period",
    order = "entry_id, sequence", company_access = parent(edge = "entry_id"),
    indexes = [("_planned_date", "(date) WHERE state = 'planned'")],
    keys = [key(name = "_move", fields = ["move_id"], nulls_distinct = true, message = "A journal belongs to one recognition period."),
            key(name = "_entry_sequence", fields = ["entry_id", "sequence"], message = "A recognition period is already present.")])]
pub struct AccountRecurringPeriod {
    #[field(
        many2one,
        comodel = "account.recurring.entry",
        required = true,
        ondelete = "restrict"
    )]
    pub entry_id: Option<RecId>,
    #[field(integer, required = true)]
    pub sequence: i32,
    #[field(date, required = true)]
    pub date: Option<Date>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "entry_id.currency_id",
        store = true
    )]
    pub currency_id: Option<RecId>,
    #[field(monetary, currency_field = "currency_id", required = true)]
    pub amount: Decimal,
    /// `amount` as the analysis adds it up: negative on the schedule of a credit note, which takes
    /// back what the schedule of its original recognizes.
    #[field(monetary, currency_field = "currency_id", string = "Net Amount")]
    pub net_amount: Decimal,
    /// The period's journal entry: reserved from the start on an adopted schedule, written when
    /// the period is posted on any other.
    #[field(many2one, comodel = "account.move", ondelete = "restrict")]
    pub move_id: Option<RecId>,
    #[field(boolean, string = "Originally Posted")]
    pub original_posted: bool,
    #[field(
        selection,
        selection = [("planned", "Planned"), ("posted", "Posted")],
        required = true,
        default = "planned",
        string = "Status"
    )]
    pub state: Option<Arc<str>>,
    #[field(
        selection,
        selection = [
            ("recurring", "Recurring Entry"),
            ("deferred_revenue", "Deferred Revenue"),
            ("deferred_expense", "Deferred Expense"),
        ],
        related = "entry_id.entry_kind",
        store = true,
        string = "Schedule Type"
    )]
    pub entry_kind: Option<Arc<str>>,
}

#[methods(AccountRecurringPeriod, addon = "account")]
impl AccountRecurringPeriod {
    #[method(override)]
    async fn create(
        _this: &RecordSet<Self>,
        _tx: &mut Transaction,
        _vals_list: Vec<RawVals>,
        _sup: Super,
    ) -> Result<Records> {
        Err(Error::user(
            "Recognition periods are planned by their schedule: start the schedule, or adopt its original journals.",
        ))
    }
    #[method(override)]
    async fn write(
        _this: &RecordSet<Self>,
        _tx: &mut Transaction,
        _vals: RawVals,
        _sup: Super,
    ) -> Result<()> {
        Err(Error::user(
            "A recognition period changes only through its schedule.",
        ))
    }
    #[method(override)]
    async fn unlink(_this: &RecordSet<Self>, _tx: &mut Transaction, _sup: Super) -> Result<()> {
        Err(Error::user(
            "A recognition period is removed only by resetting its schedule to draft.",
        ))
    }
}

pub(super) fn protect_fields(vals: &RawVals) -> Result<()> {
    if [
        "issued_schedule",
        "issued_period_ids",
        "issued_origin_ids",
        "origin_line_id",
        "origin_move_id",
        "deferral_move_id",
    ]
    .iter()
    .any(|field| vals.contains(field))
    {
        return Err(Error::user(
            "Original recognition evidence is owned by its schedule.",
        ));
    }
    Ok(())
}

pub(super) async fn protect_schedules(tx: &mut Transaction, ids: &[i64]) -> Result<()> {
    for row in tx.query("SELECT issued_schedule IS NOT NULL FROM account_recurring_entry WHERE id=ANY($1) ORDER BY id FOR UPDATE", &[&ids]).await? {
        if row.try_get::<_,bool>(0).map_err(db)? {
            return Err(Error::user("Retain the issued schedule and its original journals."));
        }
    }
    Ok(())
}

/// SQL: the sign of a period of the schedule `entry` in the analysis. Revenue is recognized in
/// credit and expense in debit; the other side takes it back.
fn direction(entry: &str) -> String {
    format!(
        "(SELECT CASE WHEN (e.entry_kind = 'deferred_revenue' AND debit.own AND NOT credit.own) \
                        OR (e.entry_kind = 'deferred_expense' AND credit.own AND NOT debit.own) \
                      THEN -1 ELSE 1 END \
          FROM account_recurring_entry e \
          CROSS JOIN LATERAL (SELECT COALESCE(a.internal_group, '') IN ('income', 'expense') AS own \
                              FROM account_account a WHERE a.id = e.debit_account_id) debit \
          CROSS JOIN LATERAL (SELECT COALESCE(a.internal_group, '') IN ('income', 'expense') AS own \
                              FROM account_account a WHERE a.id = e.credit_account_id) credit \
          WHERE e.id = {entry})"
    )
}

/// The periods written before 1.51 have no net amount.
#[erp_sdk::migration(addon = "account", version = "1.51", stage = post)]
pub async fn sign_recognition_periods(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    tx.execute(
        &format!(
            "UPDATE account_recurring_period p SET net_amount = p.amount * {}",
            direction("p.entry_id")
        ),
        &[],
    )
    .await?;
    tx.invalidate_model("account.recurring.period", Some(&["net_amount"]))
        .await
}

/// Writes `plan` as the schedule's planned periods, numbered from `first`.
pub(super) async fn plan_periods(
    tx: &mut Transaction,
    entry: i64,
    first: i32,
    currency: i64,
    kind: &str,
    uid: i64,
    plan: &[super::plan::Planned],
) -> Result<()> {
    let dates: Vec<Date> = plan.iter().map(|p| p.date).collect();
    let amounts: Vec<Decimal> = plan.iter().map(|p| p.amount).collect();
    tx.execute(&format!("INSERT INTO account_recurring_period(entry_id,sequence,date,amount,net_amount,currency_id,original_posted,state,entry_kind,create_uid,write_uid,create_date,write_date)
                SELECT $1,($2::int8+e.seq-1)::int4,e.dt,e.amount,e.amount*{},$3,false,'planned',$4,$5,$5,now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC'
                FROM unnest($6::date[],$7::numeric[]) WITH ORDINALITY e(dt,amount,seq)", direction("$1")),
                &[&entry,&i64::from(first),&currency,&kind,&uid,&dates,&amounts]).await?;
    Ok(())
}

/// Removes the planned periods that posted nothing; a posted period stays with its journal.
pub(super) async fn drop_plan(tx: &mut Transaction, entries: &[i64]) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    tx.flush().await?;
    let removed = tx
        .execute(
            "DELETE FROM account_recurring_period \
             WHERE entry_id = ANY($1::int8[]) AND state = 'planned' AND move_id IS NULL",
            &[&entries],
        )
        .await?;
    if removed > 0 {
        tx.invalidate_model("account.recurring.period", None)
            .await?;
    }
    Ok(())
}

fn qualified(alias: &str) -> bool {
    alias.len() <= 512
        && alias
            .split_once('.')
            .is_some_and(|(module, name)| !module.is_empty() && !name.is_empty())
}

#[methods(AccountRecurringEntry, addon = "account")]
impl AccountRecurringEntry {
    /// Verify and adopt every existing journal on a complete chronological recognition board.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_adopt_issued_schedule(
        this: &RecordSet<AccountRecurringEntry>,
        tx: &mut Transaction,
        schedule_ref: String,
        move_refs: Vec<String>,
        dates: Vec<String>,
        amounts: Vec<String>,
        posted_count: i64,
        original_state: String,
        original_basis: String,
        original_remaining: String,
        nominal_periods: i64,
        issued_debit_account_id: i64,
        issued_credit_account_id: i64,
        #[arg(default = Vec::<String>::new())] origin_refs: Vec<String>,
    ) -> Result<()> {
        let rec = this.ensure_one()?;
        rec.as_records().check_access(tx, Operation::Write).await?;
        let env = rec.env();
        if !env.su() && !tx.has_group(env, "account.group_account_manager").await? {
            return Err(Error::access(
                "Only Accounting Managers may adopt an issued recognition schedule.",
            ));
        }
        let n = move_refs.len();
        if n == 0
            || n > 1000
            || dates.len() != n
            || amounts.len() != n
            || posted_count < 0
            || posted_count as usize > n
            || !(1..=1000).contains(&nominal_periods)
            || !qualified(&schedule_ref)
            || move_refs.iter().any(|x| !qualified(x))
            || move_refs.iter().collect::<BTreeSet<_>>().len() != n
            || origin_refs.len() > 1000
            || origin_refs.iter().any(|x| !qualified(x))
            || origin_refs.iter().collect::<BTreeSet<_>>().len() != origin_refs.len()
            || !matches!(original_state.as_str(), "open" | "closed" | "disabled")
            || (original_state == "closed" && posted_count as usize != n)
            || issued_debit_account_id <= 0
            || issued_credit_account_id <= 0
            || issued_debit_account_id == issued_credit_account_id
        {
            return Err(Error::validation(
                "Supply one complete, uniquely identified chronological board and its original status.",
            ));
        }
        let dates: Vec<Date> = dates
            .iter()
            .map(|s| {
                Date::parse_odoo(s)
                    .ok_or_else(|| Error::validation("Invalid original recognition date."))
            })
            .collect::<Result<_>>()?;
        let parse = |s: &str| {
            Decimal::from_str_exact(s)
                .map_err(|_| Error::validation("Invalid original recognition amount."))
        };
        let amounts: Vec<Decimal> = amounts.iter().map(|s| parse(s)).collect::<Result<_>>()?;
        let basis = parse(&original_basis)?;
        let remaining = parse(&original_remaining)?;
        let total = amounts.iter().try_fold(Decimal::ZERO, |v, n| {
            v.checked_add(*n).ok_or_else(|| {
                Error::validation("Original scheduled amounts exceed the supported precision.")
            })
        })?;
        if basis.abs() != total
            || amounts.iter().any(|v| *v <= Decimal::ZERO)
            || dates.windows(2).any(|p| p[0] >= p[1])
            || remaining.abs() != amounts[posted_count as usize..].iter().sum::<Decimal>()
            || (remaining != Decimal::ZERO
                && remaining.is_sign_negative() != basis.is_sign_negative())
        {
            return Err(Error::validation(
                "Original recognition periods must conserve the signed basis and remaining value.",
            ));
        }
        let proof = json!({"schedule":schedule_ref,"moves":move_refs,"dates":dates.iter().map(|d|d.to_string()).collect::<Vec<_>>(),"amounts":amounts.iter().map(|x|x.normalize().to_string()).collect::<Vec<_>>(),
            "original_posted":posted_count,"original_state":original_state,"signed_basis":basis.normalize().to_string(),"signed_remaining":remaining.normalize().to_string(),"nominal_periods":nominal_periods,
            "issued_debit":issued_debit_account_id,"issued_credit":issued_credit_account_id,"origins":origin_refs});
        let board = IssuedBoard {
            schedule_ref,
            move_refs,
            dates,
            amounts,
            posted_count,
            original_state,
            issued_debit_account_id,
            issued_credit_account_id,
            origin_refs,
            total,
            basis,
            proof,
        };
        tx.savepoint(async |tx| adopt(tx, rec.as_records(), board).await)
            .await
    }
}

struct IssuedBoard {
    schedule_ref: String,
    move_refs: Vec<String>,
    dates: Vec<Date>,
    amounts: Vec<Decimal>,
    posted_count: i64,
    original_state: String,
    issued_debit_account_id: i64,
    issued_credit_account_id: i64,
    origin_refs: Vec<String>,
    total: Decimal,
    basis: Decimal,
    proof: Json,
}

async fn adopt(tx: &mut Transaction, rec: &Records, board: IssuedBoard) -> Result<()> {
    let IssuedBoard {
        schedule_ref,
        move_refs,
        dates,
        amounts,
        posted_count,
        original_state,
        issued_debit_account_id,
        issued_credit_account_id,
        origin_refs,
        total,
        basis,
        proof,
    } = board;
    let id = rec.ids()[0];
    let env = rec.env();
    let n = dates.len();
    tx.flush().await?;
    let rows=tx.query("SELECT e.company_id::bigint,e.currency_id::bigint,e.journal_id::bigint,e.debit_account_id::bigint,e.credit_account_id::bigint,
                    e.total_amount,e.total_periods,e.start_date,e.state::text,e.entry_kind::text,e.issued_schedule,e.posted_periods
                FROM account_recurring_entry e JOIN ir_model_data x ON x.model='account.recurring.entry' AND x.res_id=e.id
                 AND x.module=split_part($2::text,'.',1) AND x.name=substr($2,strpos($2,'.')+1) WHERE e.id=$1 FOR UPDATE OF e",&[&id,&schedule_ref]).await?;
    let header = rows.first().ok_or_else(|| {
        Error::validation("The original schedule alias does not identify this schedule.")
    })?;
    let company: i64 = header.try_get(0).map_err(db)?;
    let currency: i64 = header.try_get(1).map_err(db)?;
    let journal: i64 = header.try_get(2).map_err(db)?;
    let kind: String = header.try_get(9).map_err(db)?;
    let old: Option<Json> = header.try_get(10).map_err(db)?;
    let move_ids = resolve_and_lock(tx, "account.move", &move_refs).await?;
    env.records("account.move")?
        .browse(move_ids.iter().copied())?
        .check_access(tx, Operation::Read)
        .await?;
    if let Some(stored) = old {
        if stored != proof {
            return Err(Error::validation(
                "The issued recognition evidence differs from its retained original.",
            ));
        }
        let periods=tx.query("SELECT move_id::bigint FROM account_recurring_period WHERE entry_id=$1 ORDER BY sequence",&[&id]).await?;
        let actual: Vec<i64> = periods
            .iter()
            .map(|r| r.try_get(0).map_err(db))
            .collect::<Result<_>>()?;
        if actual != move_ids {
            return Err(Error::validation(
                "An original recognition journal alias or reservation has changed.",
            ));
        }
        let mut expected = resolve_and_lock(tx, "account.move.line", &origin_refs).await?;
        expected.sort_unstable();
        let origins=tx.query("SELECT line_id::bigint FROM account_recurring_origin_rel WHERE entry_id=$1 ORDER BY line_id",&[&id]).await?;
        let actual: Vec<i64> = origins
            .iter()
            .map(|r| r.try_get(0).map_err(db))
            .collect::<Result<_>>()?;
        if expected != actual {
            return Err(Error::validation(
                "An original source item alias has changed.",
            ));
        }
        return Ok(());
    }
    if header.try_get::<_, String>(8).map_err(db)? != "draft"
        || header.try_get::<_, i32>(11).map_err(db)? != 0
        || !matches!(kind.as_str(), "deferred_expense" | "deferred_revenue")
        || header.try_get::<_, Decimal>(5).map_err(db)? != total
        || header.try_get::<_, i32>(6).map_err(db)? != n as i32
        || header.try_get::<_, Date>(7).map_err(db)? != dates[0]
        || (posted_count as usize != n
            && (header.try_get::<_, i64>(3).map_err(db)? != issued_debit_account_id
                || header.try_get::<_, i64>(4).map_err(db)? != issued_credit_account_id))
    {
        return Err(Error::validation(
            "Adopt a pristine deferred schedule matching the original total, period count, date and ongoing accounts.",
        ));
    }
    if !tx
        .query(
            "SELECT id FROM account_asset_depreciation_line WHERE move_id=ANY($1) LIMIT 1",
            &[&move_ids],
        )
        .await?
        .is_empty()
    {
        return Err(Error::validation(
            "A recognition journal is already owned by a depreciation schedule.",
        ));
    }
    let period_rows=tx.query("SELECT e.seq::int, m.state::text, m.date, m.company_id::bigint,m.currency_id::bigint, m.journal_id::bigint,m.move_type::text,
                  count(l.id)::int, count(l.id) FILTER (WHERE l.company_id=$2 AND l.currency_id=$3 AND l.date=e.dt AND l.amount_currency=l.balance AND
                    ((l.account_id=$4 AND l.balance=e.amount) OR (l.account_id=$5 AND l.balance=-e.amount)))::int, COALESCE(sum(l.balance),0)=0
                FROM unnest($1::bigint[],$6::date[],$7::numeric[]) WITH ORDINALITY e(mid,dt,amount,seq)
                JOIN account_move m ON m.id=e.mid LEFT JOIN account_move_line l ON l.move_id=m.id GROUP BY e.seq,m.id ORDER BY e.seq",
                &[&move_ids,&company,&currency,&issued_debit_account_id,&issued_credit_account_id,&dates,&amounts]).await?;
    for (index, row) in period_rows.iter().enumerate() {
        let state = if index < (posted_count as usize) {
            "posted"
        } else {
            "draft"
        };
        if row.try_get::<_, String>(1).map_err(db)? != state
            || row.try_get::<_, Date>(2).map_err(db)? != dates[index]
            || row.try_get::<_, i64>(3).map_err(db)? != company
            || row.try_get::<_, i64>(4).map_err(db)? != currency
            || row.try_get::<_, i64>(5).map_err(db)? != journal
            || row.try_get::<_, String>(6).map_err(db)? != "entry"
            || row.try_get::<_, i32>(7).map_err(db)? != 2
            || row.try_get::<_, i32>(8).map_err(db)? != 2
            || !row.try_get::<_, bool>(9).map_err(db)?
        {
            return Err(Error::validation(
                "Original recognition requires matching dated journals, company, currency, state and two signed accounts.",
            ));
        }
    }
    if period_rows.len() != n {
        return Err(Error::validation(
            "Incomplete original recognition journals.",
        ));
    }
    if !origin_refs.is_empty() {
        let origins = resolve_and_lock(tx, "account.move.line", &origin_refs).await?;
        env.records("account.move.line")?
            .browse(origins.iter().copied())?
            .check_access(tx, Operation::Read)
            .await?;
        let origin_account = if kind == "deferred_expense" {
            issued_credit_account_id
        } else {
            issued_debit_account_id
        };
        let sums=tx.query("SELECT count(*)::int,COALESCE(sum(l.balance),0) FROM account_move_line l JOIN account_move m ON m.id=l.move_id WHERE l.id=ANY($1)
                    AND m.state='posted' AND l.company_id=$2 AND l.currency_id=$3 AND l.amount_currency=l.balance AND l.account_id=$4",
                    &[&origins,&company,&currency,&origin_account]).await?;
        if sums[0].try_get::<_, i32>(0).map_err(db)? != origins.len() as i32
            || sums[0].try_get::<_, Decimal>(1).map_err(db)? != basis
        {
            return Err(Error::validation(
                "Original source items must match the company, deferred account, currency and signed basis.",
            ));
        }
        tx.execute("INSERT INTO account_recurring_origin_rel(entry_id,line_id) SELECT $1,unnest($2::bigint[])",&[&id,&origins]).await?;
    }
    let uid = env.uid();
    tx.execute(&format!("INSERT INTO account_recurring_period(entry_id,sequence,date,amount,net_amount,move_id,currency_id,original_posted,state,entry_kind,create_uid,write_uid,create_date,write_date)
                SELECT $1,e.seq,e.dt,e.amount,e.amount*{},e.mid,$2,e.seq<=$3,CASE WHEN e.seq<=$3 THEN 'posted' ELSE 'planned' END,$8,$4,$4,now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC'
                FROM unnest($5::date[],$6::numeric[],$7::bigint[]) WITH ORDINALITY e(dt,amount,mid,seq)", direction("$1")),
                &[&id,&currency,&posted_count,&uid,&dates,&amounts,&move_ids,&kind]).await?;
    let operational = if original_state == "disabled" {
        "disabled"
    } else if posted_count as usize == n {
        "done"
    } else {
        "running"
    };
    let last = posted_count
        .checked_sub(1)
        .and_then(|i| usize::try_from(i).ok())
        .and_then(|i| move_ids.get(i));
    let next = dates
        .get(posted_count as usize)
        .filter(|_| operational == "running");
    tx.execute("UPDATE account_recurring_entry SET issued_schedule=$2,state=$3,posted_periods=$4,last_move_id=$5,next_date=$6,write_uid=$7,
                write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",&[&id,&proof,&operational,&(posted_count as i32),&last,&next,&uid]).await?;
    tx.invalidate_model("account.recurring.period", None)
        .await?;
    tx.invalidate_records(rec, None).await
}
async fn resolve_and_lock(
    tx: &mut Transaction,
    model: &str,
    aliases: &[String],
) -> Result<Vec<i64>> {
    if aliases.is_empty() {
        return Ok(Vec::new());
    }
    let table = if model == "account.move" {
        "account_move"
    } else {
        "account_move_line"
    };
    let rows=tx.query(&format!("SELECT e.seq::int,v.id::bigint FROM unnest($1::text[]) WITH ORDINALITY e(alias,seq)
        JOIN ir_model_data x ON x.model=$2 AND x.module=split_part(e.alias,'.',1) AND x.name=substr(e.alias,strpos(e.alias,'.')+1)
        JOIN {table} v ON v.id=x.res_id ORDER BY v.id FOR UPDATE OF v"),&[&aliases,&model]).await?;
    let mut ordered = vec![0; aliases.len()];
    let mut unique = BTreeSet::new();
    for row in rows {
        let i: i32 = row.try_get(0).map_err(db)?;
        let id: i64 = row.try_get(1).map_err(db)?;
        ordered[(i - 1) as usize] = id;
        unique.insert(id);
    }
    if unique.len() != aliases.len() || ordered.contains(&0) {
        return Err(Error::validation(
            "Original references must resolve to distinct existing records.",
        ));
    }
    Ok(ordered)
}

/// An adopted schedule always posts the original next journal.
pub(super) async fn post_reserved(tx: &mut Transaction, entry: &Records, id: i64) -> Result<()> {
    let pending=tx.query("SELECT p.move_id::bigint FROM account_recurring_period p JOIN account_recurring_entry e ON e.id=p.entry_id
        WHERE e.id=$1 AND p.sequence=e.posted_periods+1 AND e.state='running'",&[&id]).await?;
    let row = pending
        .first()
        .ok_or_else(|| Error::validation("The issued schedule has no next reserved journal."))?;
    let mid: i64 = row.try_get(0).map_err(db)?;
    super::post_generated_moves(tx, &entry.env().records("account.move")?.browse([mid])?).await
}

/// Called from the regular posting transaction for both schedule and direct journal posting.
pub(crate) async fn record_posted(tx: &mut Transaction, env: &Env, mids: &[i64]) -> Result<()> {
    let rows=tx.query("SELECT DISTINCT p.entry_id::bigint FROM account_recurring_period p WHERE p.move_id=ANY($1) ORDER BY 1",&[&mids]).await?;
    let owners: Vec<i64> = rows
        .iter()
        .map(|r| r.try_get(0).map_err(db))
        .collect::<Result<_>>()?;
    let states=tx.query("SELECT id::bigint,state::text,posted_periods,total_periods FROM account_recurring_entry
        WHERE id=ANY($1) ORDER BY id FOR UPDATE",&[&owners]).await?;
    for entry in states {
        let id: i64 = entry.try_get(0).map_err(db)?;
        let posted: i32 = entry.try_get(2).map_err(db)?;
        let total: i32 = entry.try_get(3).map_err(db)?;
        if entry.try_get::<_, String>(1).map_err(db)? != "running" {
            return Err(Error::user("This recognition schedule is not running."));
        }
        let rows=tx.query("SELECT p.sequence,p.move_id::bigint,m.date=p.date AND m.state='posted'
            AND m.company_id=e.company_id AND m.currency_id=e.currency_id AND m.journal_id=e.journal_id AND m.move_type='entry'
            AND (SELECT count(*)=2 AND COALESCE(sum(l.balance),0)=0 AND bool_and(l.company_id=m.company_id AND l.currency_id=m.currency_id
                AND l.date=p.date AND l.amount_currency=l.balance AND
                ((l.account_id=(e.issued_schedule->>'issued_debit')::bigint AND l.balance=p.amount) OR
                 (l.account_id=(e.issued_schedule->>'issued_credit')::bigint AND l.balance=-p.amount)))
                 FROM account_move_line l WHERE l.move_id=m.id)
            FROM account_recurring_period p JOIN account_recurring_entry e ON e.id=p.entry_id
            JOIN account_move m ON m.id=p.move_id WHERE p.entry_id=$1 AND p.move_id=ANY($2) ORDER BY p.sequence",&[&id,&mids]).await?;
        let mut next = posted;
        let mut last = None;
        for row in rows {
            next += 1;
            if row.try_get::<_, i32>(0).map_err(db)? != next
                || !row.try_get::<_, bool>(2).map_err(db)?
            {
                return Err(Error::user(
                    "Post reserved recognition periods in order with their exact original dates, company, currency, accounts and signed amounts.",
                ));
            }
            last = Some(row.try_get::<_, i64>(1).map_err(db)?);
        }
        let state = if next == total { "done" } else { "running" };
        tx.execute("UPDATE account_recurring_period SET state='posted',write_uid=$3,write_date=now() AT TIME ZONE 'UTC'
            WHERE entry_id=$1 AND move_id=ANY($2) AND state<>'posted'",&[&id,&mids,&env.uid()]).await?;
        tx.execute("UPDATE account_recurring_entry SET posted_periods=$2,last_move_id=$3,state=$4,
            next_date=(SELECT p.date FROM account_recurring_period p WHERE p.entry_id=$1 AND p.sequence=$2+1),
            write_uid=$5,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",&[&id,&next,&last,&state,&env.uid()]).await?;
    }
    if !owners.is_empty() {
        tx.invalidate_model("account.recurring.period", Some(&["state"]))
            .await?;
    }
    tx.invalidate_records(
        &env.records("account.recurring.entry")?.browse(owners)?,
        None,
    )
    .await
}
