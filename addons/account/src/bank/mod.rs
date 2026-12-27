// SPDX-License-Identifier: MIT OR Apache-2.0
//! Bank Statements (`account.bank.statement`) and Bank Reconciliation
//! (`account.bank.statement.line`).

pub(crate) mod adoption;
mod batch;
mod documents;

use std::str::FromStr;

use erp_sdk::Operation;
use erp_sdk::prelude::*;

use crate::fiscal::ensure::ANCESTOR_OF_C;
use crate::moves::post::post_generated_moves;
use crate::moves::post::strip_default_context;
use crate::moves::{Conversion, convert_amounts, take_back};
use crate::reconcile::reconcile_lines;
use batch::Source;
use documents::{Offset, Transfer};

const MAX_CSV_BYTES: usize = 1_048_576;
const MAX_CSV_ROWS: usize = 5_000;

/// One parsed row from a bank statement CSV snippet (`date,label,amount[,ref]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvStatementRow {
    pub date: Date,
    pub label: String,
    pub amount: Decimal,
    pub reference: Option<String>,
}

/// Splits one CSV line honoring RFC-4180 double-quoted fields and escaped `""`.
fn split_csv_line(line: &str) -> Result<Vec<String>> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    let mut in_quotes = false;
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(ch);
            }
        } else if ch == '"' && cur.trim().is_empty() {
            cur.clear();
            in_quotes = true;
        } else if ch == ',' {
            fields.push(cur.trim().to_owned());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    if in_quotes {
        return Err(Error::user("Unterminated quoted field in CSV line."));
    }
    fields.push(cur.trim().to_owned());
    Ok(fields)
}

/// Pure exact-decimal parser for bank statement CSV lines (`YYYY-MM-DD,Label,Amount[,Reference]`).
/// Skips empty lines and an optional header row starting with `date`.
pub fn parse_bank_statement_csv(raw: &str) -> Result<Vec<CsvStatementRow>> {
    if raw.len() > MAX_CSV_BYTES {
        return Err(Error::validation(format!(
            "CSV import exceeds the maximum size of {MAX_CSV_BYTES} bytes."
        )));
    }
    let mut rows = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cols = split_csv_line(trimmed)?;
        if idx == 0 && cols.first().is_some_and(|c| c.eq_ignore_ascii_case("date")) {
            continue;
        }
        if rows.len() >= MAX_CSV_ROWS {
            return Err(Error::validation(format!(
                "CSV import exceeds the maximum of {MAX_CSV_ROWS} transaction rows."
            )));
        }
        if cols.len() < 3 {
            return Err(Error::user(format!(
                "CSV line {} must have at least 3 columns (date,label,amount): {trimmed}",
                idx + 1
            )));
        }
        let date = Date::parse_odoo(&cols[0]).ok_or_else(|| {
            Error::user(format!(
                "CSV line {} has an invalid date {:?}; expected YYYY-MM-DD.",
                idx + 1,
                cols[0]
            ))
        })?;
        let label = cols[1].clone();
        if label.is_empty() {
            return Err(Error::user(format!(
                "CSV line {} has an empty label.",
                idx + 1
            )));
        }
        let amount = Decimal::from_str(&cols[2]).map_err(|_| {
            Error::user(format!(
                "CSV line {} has an invalid decimal amount {:?}.",
                idx + 1,
                cols[2]
            ))
        })?;
        let reference = cols.get(3).filter(|s| !s.is_empty()).cloned();
        rows.push(CsvStatementRow {
            date,
            label,
            amount,
            reference,
        });
    }
    if rows.is_empty() {
        return Err(Error::user(
            "Provide at least one transaction row (YYYY-MM-DD,Label,Amount).",
        ));
    }
    Ok(rows)
}

async fn resolve_default_today(tx: &mut Transaction, env: &Env) -> Result<Date> {
    if let Some(cid) = env.company_id()? {
        erp_addon_base::company_calendar::business_date(tx, cid).await
    } else {
        env.context_today()
    }
}

fn db(err: impl std::fmt::Display) -> Error {
    Error::db(format!("Bank statement query failed: {err}"))
}

async fn display_name(tx: &mut Transaction, record: &Records) -> Result<String> {
    match record.cell(tx, "display_name").await? {
        Cell::Str(name) => Ok(name.to_string()),
        other => Err(Error::invariant(format!("A record name is {other:?}."))),
    }
}

/// `account.bank.statement`: periodic bank or cash statement grouping statement lines.
#[model(
    name = "account.bank.statement",
    description = "Bank Statement",
    order = "date desc, id desc",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct AccountBankStatement {
    /// Auto-numbered statement reference (`BNKST/2026/00001`).
    #[field(
        char,
        required = true,
        default = "New",
        copy = false,
        string = "Reference"
    )]
    pub name: Option<Arc<str>>,
    /// Bank, cash or credit-card journal.
    #[field(
        many2one,
        comodel = "account.journal",
        required = true,
        check_company = true,
        ondelete = "restrict",
        domain = [("type", "in", ["bank", "cash", "credit"])],
        string = "Journal"
    )]
    pub journal_id: Option<RecId>,
    /// Owning company from the journal.
    #[field(
        many2one,
        comodel = "res.company",
        related = "journal_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Currency from the journal or its company.
    #[field(
        many2one,
        comodel = "res.currency",
        compute = "_compute_currency",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Statement date.
    #[field(date, required = true, string = "Date")]
    pub date: Option<Date>,
    /// Opening balance carried from the previous statement.
    #[field(monetary, currency_field = "currency_id", string = "Starting Balance")]
    pub balance_start: Decimal,
    /// Closing balance reported by the bank.
    #[field(monetary, currency_field = "currency_id", string = "Ending Balance")]
    pub balance_end_real: Decimal,
    /// Computed closing balance (`balance_start + sum(line_ids.amount)`).
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_balances",
        store = true,
        string = "Computed Balance"
    )]
    pub balance_end: Decimal,
    /// True when `balance_end == balance_end_real`.
    #[field(
        boolean,
        compute = "_compute_balances",
        store = true,
        string = "Balance Matches"
    )]
    pub is_complete: bool,
    /// Count of statement lines not yet reconciled.
    #[field(
        integer,
        compute = "_compute_balances",
        store = true,
        string = "Lines To Reconcile"
    )]
    pub unreconciled_count: i32,
    /// Open while reconciling; Posted once balanced and reconciled.
    #[field(
        selection,
        selection = [("open", "Open"), ("posted", "Posted")],
        required = true,
        readonly = true,
        copy = false,
        default = "open",
        string = "Status"
    )]
    pub state: Option<Arc<str>>,
    /// Statement transactions.
    #[field(
        one2many,
        comodel = "account.bank.statement.line",
        inverse_name = "statement_id",
        string = "Transactions"
    )]
    pub line_ids: Vec<RecId>,
    /// Optional pasted CSV rows (`YYYY-MM-DD,Label,Amount[,Reference]`) imported via button.
    #[field(text, string = "Import CSV (date,label,amount,ref)")]
    pub csv_import_data: Option<Arc<str>>,
    /// Lets the next import add rows that the journal has already.
    #[field(boolean, copy = false, string = "Import Repeated Rows")]
    pub csv_import_repeated: bool,
    /// Says that the starting balance does not continue the previous statement of the journal.
    #[field(
        char,
        compute = "_compute_start_warning",
        string = "Starting Balance Check"
    )]
    pub start_warning: Option<Arc<str>>,
}

/// The last statement of the journal before a statement of `date`, among those `env` may read;
/// `own` is that statement itself once it is saved.
async fn previous_statement(
    tx: &mut Transaction,
    env: &Env,
    journal: i64,
    date: Date,
    own: Option<i64>,
) -> Result<Option<(String, Decimal)>> {
    let day = Domain::field("date")?;
    let before = match own {
        Some(id) => Domain::or([
            day.lt(date.to_string()),
            Domain::and([day.eq(date.to_string()), Domain::field("id")?.lt(id)]),
        ]),
        None => day.le(date.to_string()),
    };
    let found = env
        .records("account.bank.statement")?
        .search_with(
            tx,
            &Domain::and([Domain::field("journal_id")?.eq(journal), before]),
            &erp_sdk::SearchOptions::new().limit(1),
        )
        .await?;
    if found.is_empty() {
        return Ok(None);
    }
    let (Cell::Str(name), Cell::Decimal(closing)) = (
        found.cell(tx, "name").await?,
        found.cell(tx, "balance_end_real").await?,
    ) else {
        return Ok(None);
    };
    Ok(Some((name.to_string(), closing)))
}

#[methods(AccountBankStatement, addon = "account")]
impl AccountBankStatement {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountBankStatement>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        let env = this.env();
        if names.iter().any(|n| n == "date") && !values.contains_key("date") {
            let today = resolve_default_today(tx, env).await?;
            values.insert("date".to_owned(), Value::Date(today));
        }
        if let Some(cid) = env.company_id()?
            && names.iter().any(|n| n == "journal_id")
            && !values.contains_key("journal_id")
        {
            let jrows = tx
                .query(
                    "SELECT id::int8 FROM account_journal \
                     WHERE company_id = $1 AND type IN ('bank', 'cash') AND active = true \
                     ORDER BY CASE type WHEN 'bank' THEN 0 ELSE 1 END, sequence, id LIMIT 1",
                    &[&cid],
                )
                .await?;
            if let Some(row) = jrows.first() {
                let jid: i64 = row.try_get(0).map_err(db)?;
                values.insert("journal_id".to_owned(), Value::Int(jid));
            }
        }
        if names.iter().any(|n| n == "balance_start")
            && !values.contains_key("balance_start")
            && let (Some(Value::Int(journal)), Some(Value::Date(date))) =
                (values.get("journal_id"), values.get("date"))
            && let Some((_, closing)) = previous_statement(tx, env, *journal, *date, None).await?
        {
            values.insert("balance_start".to_owned(), Value::Decimal(closing));
        }
        Ok(values)
    }

    /// Another journal has another previous statement.
    #[onchange("journal_id")]
    async fn _onchange_journal_id(
        this: &RecordSet<AccountBankStatement>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let (Some(journal), Some(date)) = (
            this.get(tx, AccountBankStatement::JOURNAL_ID).await?,
            this.get(tx, AccountBankStatement::DATE).await?,
        ) else {
            return Ok(OnchangeResult::none());
        };
        let own = own_id(this);
        let closing = previous_statement(tx, this.env(), journal.get(), date, own)
            .await?
            .map_or(Decimal::ZERO, |(_, closing)| closing);
        this.as_records()
            .write_base(
                tx,
                RawVals::new().set_cell("balance_start", Cell::Decimal(closing)),
            )
            .await?;
        Ok(OnchangeResult::none())
    }

    #[compute(depends = ["journal_id", "date", "balance_start"])]
    async fn _compute_start_warning(
        this: &RecordSet<AccountBankStatement>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountBankStatement>,
    ) -> Result<()> {
        for (i, statement) in this.iter().enumerate() {
            let start = statement
                .get(tx, AccountBankStatement::BALANCE_START)
                .await?;
            let mut warning = None;
            if let (Some(journal), Some(date)) = (
                statement.get(tx, AccountBankStatement::JOURNAL_ID).await?,
                statement.get(tx, AccountBankStatement::DATE).await?,
            ) && let Some((name, closing)) =
                previous_statement(tx, this.env(), journal.get(), date, own_id(&statement)).await?
                && closing != start
            {
                warning = Some(Arc::from(format!(
                    "The previous statement {name} closed at {closing}, but this one starts at \
                     {start}. Check for a missing statement. This statement is not posted \
                     automatically."
                )));
            }
            out.set(i, AccountBankStatement::START_WARNING, warning)?;
        }
        Ok(())
    }

    #[compute(candidate, depends = ["journal_id"])]
    async fn _compute_currency(
        this: &RecordSet<AccountBankStatement>,
        tx: &mut ReadTx<'_>,
        out: &mut Assign<'_, AccountBankStatement>,
    ) -> Result<()> {
        let journals = tx.mapped(this, AccountBankStatement::JOURNAL_ID).await?;
        for (i, journal) in journals.into_iter().enumerate() {
            let mut currency_id = None;
            if let Some(jid) = journal {
                let rows = tx
                    .query(
                        "SELECT COALESCE(j.currency_id, c.currency_id)::int8 \
                         FROM account_journal j JOIN res_company c ON c.id = j.company_id \
                         WHERE j.id = $1",
                        &[&jid.get()],
                    )
                    .await?;
                if let Some(row) = rows.first() {
                    let cid: Option<i64> = row.try_get(0).map_err(db)?;
                    currency_id = cid.and_then(RecId::from_real);
                }
            }
            out.set(i, AccountBankStatement::CURRENCY_ID, currency_id)?;
        }
        Ok(())
    }

    #[compute(depends = [
        "balance_start",
        "balance_end_real",
        "line_ids",
        "line_ids.amount",
        "line_ids.is_reconciled",
    ])]
    async fn _compute_balances(
        this: &RecordSet<AccountBankStatement>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountBankStatement>,
    ) -> Result<()> {
        for (i, statement) in this.iter().enumerate() {
            let lines = statement.as_records().related(tx, "line_ids").await?;
            let mut end = statement
                .get(tx, AccountBankStatement::BALANCE_START)
                .await?;
            for amount in lines.cells(tx, "amount").await? {
                if let Cell::Decimal(amount) = amount {
                    end += amount;
                }
            }
            let open = lines
                .cells(tx, "is_reconciled")
                .await?
                .iter()
                .filter(|cell| **cell != Cell::Bool(true))
                .count();
            let closing = statement
                .get(tx, AccountBankStatement::BALANCE_END_REAL)
                .await?;
            out.set(i, AccountBankStatement::BALANCE_END, end)?;
            out.set(i, AccountBankStatement::IS_COMPLETE, end == closing)?;
            out.set(
                i,
                AccountBankStatement::UNRECONCILED_COUNT,
                i32::try_from(open).map_err(db)?,
            )?;
        }
        Ok(())
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<AccountBankStatement>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let mut today_cache: Option<Date> = None;
        for vals in &mut vals_list {
            if !this.env().su()
                && (this.env().context().contains("default_state")
                    || matches!(vals.get("state"), Some(Cell::Str(st)) if st.as_ref() != "open"))
            {
                return Err(Error::validation(
                    "Bank statements must start in Open status.",
                ));
            }
            if !vals.contains("date") {
                let d = match today_cache {
                    Some(d) => d,
                    None => {
                        let d = resolve_default_today(tx, this.env()).await?;
                        today_cache = Some(d);
                        d
                    }
                };
                vals.insert("date".into(), Cell::Date(d));
            }
            let needs_name = match vals.get("name") {
                None | Some(Cell::Null) => true,
                Some(Cell::Str(s)) => s.trim().is_empty() || s.as_ref() == "New",
                _ => false,
            };
            if needs_name {
                let date = match vals.get("date") {
                    Some(Cell::Date(d)) => *d,
                    _ => resolve_default_today(tx, this.env()).await?,
                };
                let year = date.ymd().0;
                // Use atomic PG serial sequence instead of non-atomic count(*) + 1.
                let next: i64 = tx
                    .query(
                        "SELECT nextval(pg_get_serial_sequence('account_bank_statement', 'id'))::int8",
                        &[],
                    )
                    .await?
                    .first()
                    .ok_or_else(|| Error::invariant("Missing nextval row for bank statement."))?
                    .try_get(0)
                    .map_err(db)?;
                vals.insert(
                    "name".into(),
                    Cell::Str(format!("BNKST/{year}/{next:05}").into()),
                );
            }
            if !vals.contains("balance_start")
                && let (Some(Cell::Id(journal)), Some(Cell::Date(date))) =
                    (vals.get("journal_id"), vals.get("date"))
                && let Some((_, closing)) =
                    previous_statement(tx, this.env(), *journal, *date, None).await?
            {
                vals.insert("balance_start".into(), Cell::Decimal(closing));
            }
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountBankStatement>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            if vals.contains("state") {
                return Err(Error::validation(
                    "Bank statement status must be changed through Post or Reopen actions.",
                ));
            }
            let ids: Vec<i64> = this.as_records().ids().to_vec();
            if !ids.is_empty() {
                tx.flush().await?;
                let posted = tx
                    .query(
                        "SELECT id::int8 FROM account_bank_statement \
                         WHERE id = ANY($1::int8[]) AND state = 'posted' LIMIT 1",
                        &[&ids],
                    )
                    .await?;
                if !posted.is_empty() {
                    return Err(Error::user(
                        "A posted bank statement cannot be modified; reopen it first.",
                    ));
                }
            }
        }
        let journal = match vals.get("journal_id") {
            Some(Cell::Id(journal)) => Some(*journal),
            _ => None,
        };
        sup.call(tx, this.as_records(), (vals,)).await?;
        match journal {
            Some(journal) => move_lines_to_journal(tx, this.as_records(), journal).await,
            None => Ok(()),
        }
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountBankStatement>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            let ids: Vec<i64> = this.as_records().ids().to_vec();
            if !ids.is_empty() {
                tx.flush().await?;
                let blocked = tx
                    .query(
                        "SELECT s.id::int8 FROM account_bank_statement s \
                         WHERE s.id = ANY($1::int8[]) \
                           AND (s.state = 'posted' OR EXISTS ( \
                                SELECT 1 FROM account_bank_statement_line l \
                                WHERE l.statement_id = s.id \
                                  AND (COALESCE(l.is_reconciled, false) OR l.move_id IS NOT NULL) \
                           )) \
                         LIMIT 1",
                        &[&ids],
                    )
                    .await?;
                if !blocked.is_empty() {
                    return Err(Error::user(
                        "Cannot delete a posted bank statement or one with reconciled transactions.",
                    ));
                }
            }
        }
        sup.call(tx, this.as_records(), ()).await
    }

    /// Parses pasted CSV rows (`YYYY-MM-DD,Label,Amount[,Ref]`) and appends them as statement lines.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_import_csv(
        this: &RecordSet<AccountBankStatement>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let stmt = this.ensure_one()?;
        stmt.as_records().check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        let sid = stmt.as_records().ids()[0];
        let srows = tx
            .query(
                "SELECT state::text, journal_id::int8, COALESCE(csv_import_data, '')::text, \
                        COALESCE(csv_import_repeated, false) \
                 FROM account_bank_statement WHERE id = $1 FOR UPDATE",
                &[&sid],
            )
            .await?;
        let Some(srow) = srows.first() else {
            return Err(Error::missing("Bank statement not found."));
        };
        let state: String = srow.try_get(0).map_err(db)?;
        if state != "open" {
            return Err(Error::user(
                "Only open statements can import new CSV transactions.",
            ));
        }
        let journal_id: Option<i64> = srow.try_get(1).map_err(db)?;
        let journal_id = journal_id
            .ok_or_else(|| Error::validation("Choose a journal for this bank statement."))?;
        let raw: String = srow.try_get(2).map_err(db)?;
        let parsed = parse_bank_statement_csv(&raw)?;
        if !srow.try_get::<_, bool>(3).map_err(db)? {
            refuse_recorded_rows(tx, journal_id, &parsed).await?;
        }
        let mut line_vals = Vec::with_capacity(parsed.len());
        for row in parsed {
            let mut v = RawVals::new();
            v.insert("statement_id".into(), Cell::Id(sid));
            v.insert("journal_id".into(), Cell::Id(journal_id));
            v.insert("date".into(), Cell::Date(row.date));
            v.insert("payment_ref".into(), Cell::Str(row.label.into()));
            v.insert("amount".into(), Cell::Decimal(row.amount));
            if let Some(r) = row.reference {
                v.insert("ref".into(), Cell::Str(r.into()));
            }
            line_vals.push(v);
        }
        strip_default_context(stmt.env())
            .records("account.bank.statement.line")?
            .create(tx, line_vals)
            .await?;
        let uid = stmt.env().uid();
        tx.execute(
            "UPDATE account_bank_statement SET csv_import_data = NULL, csv_import_repeated = false, \
             write_uid = $2, write_date = now() AT TIME ZONE 'UTC' WHERE id = $1",
            &[&sid, &uid],
        )
        .await?;
        refresh_statement_totals(tx, sid).await?;
        tx.invalidate_records(
            stmt.as_records(),
            Some(&[
                "csv_import_data",
                "csv_import_repeated",
                "line_ids",
                "balance_end",
                "is_complete",
                "unreconciled_count",
            ]),
        )
        .await
    }

    /// Reconciles each open transaction using its selected document, payment batch or counterpart.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_reconcile_all(
        this: &RecordSet<AccountBankStatement>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let stmt = this.ensure_one()?;
        stmt.as_records().check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        let sid = stmt.as_records().ids()[0];
        let srows = tx
            .query(
                "SELECT state::text FROM account_bank_statement WHERE id = $1 FOR UPDATE",
                &[&sid],
            )
            .await?;
        let Some(srow) = srows.first() else {
            return Err(Error::missing("Bank statement not found."));
        };
        if srow.try_get::<_, String>(0).map_err(db)? != "open" {
            return Err(Error::user(
                "Only open bank statements can reconcile transactions.",
            ));
        }
        let rows = tx
            .query(
                "SELECT id::int8 FROM account_bank_statement_line \
                 WHERE statement_id = $1 AND NOT COALESCE(is_reconciled, false) \
                 ORDER BY date, id",
                &[&sid],
            )
            .await?;
        if rows.is_empty() {
            return Err(Error::user(
                "All transactions on this statement are already reconciled.",
            ));
        }
        let ids: Vec<i64> = rows
            .iter()
            .map(|r| r.try_get::<_, i64>(0).map_err(db))
            .collect::<Result<_>>()?;
        let lines = stmt
            .env()
            .records("account.bank.statement.line")?
            .browse(ids)?;
        for line in lines.iter() {
            let _: () = line.call(tx, "action_reconcile_line", ()).await?;
        }
        refresh_statement_totals(tx, sid).await?;
        tx.invalidate_records(
            stmt.as_records(),
            Some(&["balance_end", "is_complete", "unreconciled_count"]),
        )
        .await
    }

    /// Validates that the statement balances (`balance_end == balance_end_real`) and all lines
    /// are reconciled, then posts/locks the statement.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_post_statement(
        this: &RecordSet<AccountBankStatement>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let stmt = this.ensure_one()?;
        stmt.as_records().check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        let sid = stmt.as_records().ids()[0];
        let rows = tx
            .query(
                "SELECT state::text FROM account_bank_statement WHERE id = $1 FOR UPDATE",
                &[&sid],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Err(Error::missing("Bank statement not found."));
        };
        let state: String = row.try_get(0).map_err(db)?;
        if state != "open" {
            return Err(Error::user("Only open bank statements can be posted."));
        }
        refresh_statement_totals(tx, sid).await?;
        let rows = tx
            .query(
                "SELECT COALESCE(balance_end, 0), COALESCE(balance_end_real, 0), \
                        COALESCE(unreconciled_count, 0) \
                 FROM account_bank_statement WHERE id = $1",
                &[&sid],
            )
            .await?;
        let row = rows
            .first()
            .ok_or_else(|| Error::missing("Bank statement not found."))?;
        let end_computed: Decimal = row.try_get(0).map_err(db)?;
        let end_real: Decimal = row.try_get(1).map_err(db)?;
        let unrec: i32 = row.try_get(2).map_err(db)?;
        if end_computed != end_real {
            let diff = end_real - end_computed;
            return Err(Error::user(format!(
                "Ending balance ({end_real}) does not match computed balance ({end_computed}); \
                 difference is {diff}."
            )));
        }
        if unrec > 0 {
            return Err(Error::user(format!(
                "{unrec} statement line(s) are not yet reconciled; reconcile all transactions \
                 before posting the statement."
            )));
        }
        let uid = stmt.env().uid();
        let updated = tx
            .execute(
                "UPDATE account_bank_statement SET state = 'posted', \
                 write_uid = $2, write_date = now() AT TIME ZONE 'UTC' \
                 WHERE id = $1 AND state = 'open'",
                &[&sid, &uid],
            )
            .await?;
        if updated != 1 {
            return Err(Error::user(
                "Bank statement state changed concurrently; reload and retry.",
            ));
        }
        tx.invalidate_records(stmt.as_records(), Some(&["state"]))
            .await
    }

    /// Reopens a posted statement for additional adjustments (managers only, honoring lock dates).
    #[method]
    #[rpc(effect = write)]
    pub async fn action_reopen(
        this: &RecordSet<AccountBankStatement>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let stmt = this.ensure_one()?;
        stmt.as_records().check_access(tx, Operation::Write).await?;
        if !stmt.env().su()
            && !tx
                .has_group(stmt.env(), "account.group_account_manager")
                .await?
        {
            return Err(Error::access(
                "Only Accounting Managers can reopen a posted bank statement.",
            ));
        }
        tx.flush().await?;
        let sid = stmt.as_records().ids()[0];
        // A branch follows the lock dates of its parent companies.
        let rows = tx
            .query(
                &format!(
                    "SELECT s.state::text, s.date, \
                       (SELECT max(GREATEST(a.hard_lock_date, a.fiscalyear_lock_date)) \
                        FROM res_company a WHERE {ANCESTOR_OF_C}) \
                     FROM account_bank_statement s JOIN res_company c ON c.id = s.company_id \
                     WHERE s.id = $1 FOR UPDATE OF s"
                ),
                &[&sid],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Err(Error::missing("Bank statement not found."));
        };
        let state: String = row.try_get(0).map_err(db)?;
        let date: Date = row.try_get(1).map_err(db)?;
        let locked: Option<Date> = row.try_get(2).map_err(db)?;
        if state != "posted" {
            return Err(Error::user("Only posted bank statements can be reopened."));
        }
        if locked.is_some_and(|through| date <= through) {
            return Err(Error::validation(format!(
                "Cannot reopen bank statement dated {date}: period is locked."
            )));
        }
        let uid = stmt.env().uid();
        tx.execute(
            "UPDATE account_bank_statement SET state = 'open', \
             write_uid = $2, write_date = now() AT TIME ZONE 'UTC' \
             WHERE id = $1 AND state = 'posted'",
            &[&sid, &uid],
        )
        .await?;
        tx.invalidate_records(stmt.as_records(), Some(&["state"]))
            .await
    }
}

/// The id of a saved record.
fn own_id(statement: &RecordSet<AccountBankStatement>) -> Option<i64> {
    statement.origin().as_records().ids().first().copied()
}

/// The transactions of a statement follow its new journal. One that has an entry stays where it
/// was booked, and so does the statement.
async fn move_lines_to_journal(
    tx: &mut Transaction,
    statements: &Records,
    journal: i64,
) -> Result<()> {
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT l.id::int8, COALESCE(l.is_reconciled, false) OR l.move_id IS NOT NULL \
             FROM account_bank_statement_line l \
             WHERE l.statement_id = ANY($1::int8[]) AND l.journal_id <> $2 ORDER BY l.id",
            &[&statements.ids(), &journal],
        )
        .await?;
    let mut lines = Vec::with_capacity(rows.len());
    for row in &rows {
        if row.try_get::<_, bool>(1).map_err(db)? {
            return Err(Error::user(
                "This statement has reconciled transactions, so its journal cannot change. \
                 Create a statement in the other journal for the transactions of that bank.",
            ));
        }
        lines.push(row.try_get::<_, i64>(0).map_err(db)?);
    }
    if lines.is_empty() {
        return Ok(());
    }
    statements
        .env()
        .records("account.bank.statement.line")?
        .browse(lines)?
        .write(tx, RawVals::new().set_cell("journal_id", Cell::Id(journal)))
        .await
}

/// Refuses rows that the journal has already, so that one bank export is not booked twice.
async fn refuse_recorded_rows(
    tx: &mut Transaction,
    journal: i64,
    rows: &[CsvStatementRow],
) -> Result<()> {
    let dates: Vec<Date> = rows.iter().map(|r| r.date).collect();
    let amounts: Vec<Decimal> = rows.iter().map(|r| r.amount).collect();
    let labels: Vec<&str> = rows.iter().map(|r| r.label.as_str()).collect();
    let references: Vec<&str> = rows
        .iter()
        .map(|r| r.reference.as_deref().unwrap_or_default())
        .collect();
    let known = tx
        .query(
            "SELECT r.n::int8, min(s.name::text) \
             FROM unnest($2::date[], $3::numeric[], $4::text[], $5::text[]) \
                  WITH ORDINALITY AS r(date, amount, label, ref, n) \
             JOIN account_bank_statement_line l ON l.journal_id = $1 AND l.date = r.date \
                  AND l.amount = r.amount AND l.payment_ref = r.label AND COALESCE(l.ref, '') = r.ref \
             LEFT JOIN account_bank_statement s ON s.id = l.statement_id \
             GROUP BY r.n ORDER BY r.n",
            &[&journal, &dates, &amounts, &labels, &references],
        )
        .await?;
    let Some(first) = known.first() else {
        return Ok(());
    };
    let position: i64 = first.try_get(0).map_err(db)?;
    let row = usize::try_from(position - 1)
        .ok()
        .and_then(|index| rows.get(index))
        .ok_or_else(|| Error::invariant("A repeated CSV row is not in the import."))?;
    let place = first
        .try_get::<_, Option<String>>(1)
        .map_err(db)?
        .map_or_else(
            || "Bank Reconciliation".to_owned(),
            |name| format!("statement {name}"),
        );
    Err(Error::user(format!(
        "{} of the {} CSV rows are recorded in this journal already, the first one ({}, {}, {}) in \
         {place}. Remove them from the CSV, or tick Import Repeated Rows if the bank really shows \
         these transactions again.",
        known.len(),
        rows.len(),
        row.date,
        row.label,
        row.amount
    )))
}

/// Before 1.51 a transaction could keep the journal of another bank than its statement, a posted
/// statement could receive one more open transaction, and the totals missed a corrected amount.
/// Transactions that are booked already keep their entry and journal.
#[erp_sdk::migration(addon = "account", version = "1.51", stage = post)]
pub async fn align_statement_lines(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    for sql in [
        "UPDATE account_bank_statement_line l SET statement_id = NULL \
         FROM account_bank_statement s WHERE s.id = l.statement_id AND s.state = 'posted' \
           AND NOT COALESCE(l.is_reconciled, false) AND l.move_id IS NULL \
           AND l.history_adoption IS NULL",
        "UPDATE account_bank_statement_line l SET journal_id = s.journal_id, \
             company_id = s.company_id, currency_id = s.currency_id \
         FROM account_bank_statement s WHERE s.id = l.statement_id \
           AND l.journal_id <> s.journal_id AND NOT COALESCE(l.is_reconciled, false) \
           AND l.move_id IS NULL AND l.history_adoption IS NULL",
        "UPDATE account_bank_statement s SET balance_end = t.total, \
             is_complete = (t.total = COALESCE(s.balance_end_real, 0)), unreconciled_count = t.open \
         FROM (SELECT p.id, COALESCE(p.balance_start, 0) + COALESCE(SUM(l.amount), 0) AS total, \
                      count(l.id) FILTER (WHERE NOT COALESCE(l.is_reconciled, false))::int4 AS open \
               FROM account_bank_statement p \
               LEFT JOIN account_bank_statement_line l ON l.statement_id = p.id GROUP BY p.id) t \
         WHERE t.id = s.id AND (s.balance_end IS DISTINCT FROM t.total \
            OR s.is_complete IS DISTINCT FROM (t.total = COALESCE(s.balance_end_real, 0)) \
            OR s.unreconciled_count IS DISTINCT FROM t.open)",
    ] {
        tx.execute(sql, &[]).await?;
    }
    Ok(())
}

/// `account.bank.statement.line`: a single bank transaction that can be matched against an
/// open invoice/bill or booked to a counterpart account in one click.
#[model(
    name = "account.bank.statement.line",
    description = "Bank Statement Line",
    order = "date desc, id desc",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    unique_indexes = [(
        "_adopted_move",
        "(move_id) WHERE history_adoption IS NOT NULL",
        "A historical journal entry already belongs to another bank statement line."
    ), (
        "_matched_batch", "(matched_batch_id) WHERE matched_batch_id IS NOT NULL AND move_id IS NOT NULL",
        "A sent payment batch already belongs to a posted deposit."
    )]
)]
pub struct AccountBankStatementLine {
    /// Parent bank statement (optional for standalone bank feed transactions).
    #[field(
        many2one,
        comodel = "account.bank.statement",
        ondelete = "cascade",
        index = "btree_not_null",
        string = "Statement"
    )]
    pub statement_id: Option<RecId>,
    /// Bank, cash or credit-card journal.
    #[field(
        many2one,
        comodel = "account.journal",
        required = true,
        check_company = true,
        ondelete = "restrict",
        domain = [("type", "in", ["bank", "cash", "credit"])],
        string = "Journal"
    )]
    pub journal_id: Option<RecId>,
    /// Owning company from the journal.
    #[field(
        many2one,
        comodel = "res.company",
        related = "journal_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Currency from the journal or its company.
    #[field(
        many2one,
        comodel = "res.currency",
        compute = "_compute_currency",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Transaction date.
    #[field(date, required = true, string = "Date")]
    pub date: Option<Date>,
    /// Bank statement description / label.
    #[field(char, required = true, string = "Label")]
    pub payment_ref: Option<Arc<str>>,
    /// Optional bank reference.
    #[field(char, string = "Reference")]
    pub r#ref: Option<Arc<str>>,
    /// Optional customer or vendor partner.
    #[field(
        many2one,
        comodel = "res.partner",
        check_company = true,
        ondelete = "restrict",
        string = "Partner"
    )]
    pub partner_id: Option<RecId>,
    /// Transaction amount: positive = inflow (deposit), negative = outflow (withdrawal).
    #[field(monetary, currency_field = "currency_id", string = "Amount")]
    pub amount: Decimal,
    /// Open invoice or vendor bill to match and settle on reconciliation.
    #[field(
        many2one,
        comodel = "account.move",
        check_company = true,
        ondelete = "set null",
        domain = [
            ("state", "=", "posted"),
            ("payment_state", "in", ["not_paid", "partial"]),
            ("move_type", "in", ["out_invoice", "out_refund", "in_invoice", "in_refund", "out_receipt", "in_receipt"]),
        ],
        string = "Match Invoice/Bill"
    )]
    pub matched_move_id: Option<RecId>,
    /// Sent group whose original outstanding items make up this transaction.
    #[field(many2one, comodel="account.batch.payment", ondelete="restrict", check_company=true,
        copy=false, string="Match Payment Batch", domain=[("state","=","sent")])]
    pub matched_batch_id: Option<RecId>,
    /// One confirmed payment that this transaction carries out.
    #[field(
        many2one,
        comodel = "account.payment",
        ondelete = "restrict",
        check_company = true,
        copy = false,
        index = "btree_not_null",
        domain = [("state", "in", ["paid", "reconciled"]), ("is_matched", "=", false), ("batch_payment_id", "=", false)],
        string = "Match Payment"
    )]
    pub matched_payment_id: Option<RecId>,
    /// Further open documents that the same transaction settles, beside the matched one.
    // The form offers open documents only. A condition on their state here would also hide a
    // document that was paid elsewhere, and what a read hides cannot be removed.
    #[field(
        many2many,
        comodel = "account.move",
        relation = "account_bank_statement_line_move_rel",
        column1 = "line_id",
        column2 = "move_id",
        check_company = true,
        copy = false,
        domain = [("move_type", "in", ["out_invoice", "out_refund", "in_invoice", "in_refund", "out_receipt", "in_receipt"])],
        string = "More Invoices/Bills"
    )]
    pub more_move_ids: Vec<RecId>,
    /// Takes what the documents and the transaction differ by, such as a bank charge or a tax
    /// that the customer withheld.
    #[field(
        many2one,
        comodel = "account.account",
        check_company = true,
        ondelete = "restrict",
        copy = false,
        string = "Difference Account"
    )]
    pub difference_account_id: Option<RecId>,
    /// Counterpart account (e.g. Bank Charges, Revenue, Suspense) when not matching an invoice.
    #[field(
        many2one,
        comodel = "account.account",
        check_company = true,
        ondelete = "restrict",
        string = "Counterpart Account"
    )]
    pub counterpart_account_id: Option<RecId>,
    /// Optional dimensions of the direct counterpart. Never assign the bank or settlement leg.
    #[field(json, copy = false, string = "Analytic Distribution")]
    pub analytic_distribution: Option<erp_sdk::serde_json::Value>,
    /// Posted entry created by reconciliation or adopted from historical source evidence.
    #[field(
        many2one,
        comodel = "account.move",
        readonly = true,
        copy = false,
        ondelete = "set null",
        index = "btree_not_null",
        string = "Journal Entry"
    )]
    pub move_id: Option<RecId>,
    /// Immutable source references and the operator who adopted an existing posted entry.
    #[field(json, readonly = true, copy = false, string = "Historical Adoption")]
    pub history_adoption: Option<erp_sdk::serde_json::Value>,
    /// True once reconciled into a posted journal entry.
    #[field(
        boolean,
        readonly = true,
        copy = false,
        default = false,
        string = "Reconciled"
    )]
    pub is_reconciled: bool,
}

#[erp_sdk::__private::linkme::distributed_slice(erp_sdk::views::FIELD_WIDGETS)]
#[linkme(crate = erp_sdk::__private::linkme)]
static BANK_DOCUMENT_MATCH: erp_sdk::views::WidgetDecl =
    erp_sdk::views::WidgetDecl::new("account.bank_document_match", &["many2one"]);

/// What only reconciling and adoption set.
const MANAGED_FIELDS: [&str; 3] = ["is_reconciled", "move_id", "history_adoption"];

/// The journal of a statement the caller may read, with changes that are not stored yet.
async fn statement_journal(tx: &mut Transaction, env: &Env, statement: i64) -> Result<i64> {
    match env
        .records("account.bank.statement")?
        .browse([statement])?
        .cell(tx, "journal_id")
        .await?
    {
        Cell::Id(journal) => Ok(journal),
        other => Err(Error::invariant(format!(
            "The journal of a bank statement is {other:?}."
        ))),
    }
}

/// Whether one of the transactions has an entry or is on a posted statement.
async fn booked(tx: &mut Transaction, lines: &[i64]) -> Result<bool> {
    let found = tx
        .query(
            "SELECT 1 FROM account_bank_statement_line l \
             LEFT JOIN account_bank_statement s ON s.id = l.statement_id \
             WHERE l.id = ANY($1::int8[]) \
               AND (COALESCE(l.is_reconciled, false) OR l.move_id IS NOT NULL \
                    OR l.history_adoption IS NOT NULL OR s.state = 'posted') \
             LIMIT 1",
            &[&lines],
        )
        .await?;
    Ok(!found.is_empty())
}

#[methods(AccountBankStatementLine, addon = "account")]
impl AccountBankStatementLine {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountBankStatementLine>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        let env = this.env();
        if names.iter().any(|n| n == "date") && !values.contains_key("date") {
            let today = resolve_default_today(tx, env).await?;
            values.insert("date".to_owned(), Value::Date(today));
        }
        if let Some(Value::Int(statement)) = values.get("statement_id")
            && names.iter().any(|n| n == "journal_id")
        {
            let journal = statement_journal(tx, env, *statement).await?;
            values.insert("journal_id".to_owned(), Value::Int(journal));
        }
        if let Some(cid) = env.company_id()?
            && names.iter().any(|n| n == "journal_id")
            && !values.contains_key("journal_id")
        {
            let jrows = tx
                .query(
                    "SELECT id::int8 FROM account_journal \
                     WHERE company_id = $1 AND type IN ('bank', 'cash') AND active = true \
                     ORDER BY CASE type WHEN 'bank' THEN 0 ELSE 1 END, sequence, id LIMIT 1",
                    &[&cid],
                )
                .await?;
            if let Some(row) = jrows.first() {
                let jid: i64 = row.try_get(0).map_err(db)?;
                values.insert("journal_id".to_owned(), Value::Int(jid));
            }
        }
        Ok(values)
    }

    #[compute(candidate, depends = ["journal_id"])]
    async fn _compute_currency(
        this: &RecordSet<AccountBankStatementLine>,
        tx: &mut ReadTx<'_>,
        out: &mut Assign<'_, AccountBankStatementLine>,
    ) -> Result<()> {
        let journals = tx
            .mapped(this, AccountBankStatementLine::JOURNAL_ID)
            .await?;
        for (i, journal) in journals.into_iter().enumerate() {
            let mut cur = None;
            if let Some(jid) = journal {
                let rows = tx
                    .query(
                        "SELECT COALESCE(j.currency_id, c.currency_id)::int8 \
                         FROM account_journal j JOIN res_company c ON c.id = j.company_id \
                         WHERE j.id = $1",
                        &[&jid.get()],
                    )
                    .await?;
                if let Some(row) = rows.first() {
                    let cid: Option<i64> = row.try_get(0).map_err(db)?;
                    cur = cid.and_then(RecId::from_real);
                }
            }
            out.set(i, AccountBankStatementLine::CURRENCY_ID, cur)?;
        }
        Ok(())
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<AccountBankStatementLine>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let env = this.env();
        let mut today_cache: Option<Date> = None;
        for vals in &mut vals_list {
            if !env.su()
                && MANAGED_FIELDS.iter().any(|field| {
                    vals.contains(field) || env.context().contains(&format!("default_{field}"))
                })
            {
                return Err(Error::validation(
                    "Bank statement line reconciliation state is managed by the Reconcile action.",
                ));
            }
            if !vals.contains("date") {
                let d = match today_cache {
                    Some(d) => d,
                    None => {
                        let d = resolve_default_today(tx, env).await?;
                        today_cache = Some(d);
                        d
                    }
                };
                vals.insert("date".into(), Cell::Date(d));
            }
            if !vals.contains("journal_id")
                && let Some(Cell::Id(statement)) = vals.get("statement_id")
            {
                let journal = statement_journal(tx, env, *statement).await?;
                vals.insert("journal_id".into(), Cell::Id(journal));
            }
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    /// A transaction belongs to the bank account of its statement, and a posted statement
    /// receives no more transactions.
    #[constrains("statement_id", "journal_id")]
    async fn _check_statement(
        this: &RecordSet<AccountBankStatementLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        // constraints run elevated; the superuser stays one
        let env = this.env().sudo(false);
        tx.flush().await?;
        let rows = tx
            .query(
                "SELECT s.journal_id::int8, l.journal_id::int8, s.state::text \
                 FROM account_bank_statement_line l \
                 JOIN account_bank_statement s ON s.id = l.statement_id \
                 WHERE l.id = ANY($1::int8[]) \
                   AND (s.journal_id <> l.journal_id OR (s.state = 'posted' AND NOT $2)) \
                 ORDER BY s.journal_id = l.journal_id, l.id LIMIT 1",
                &[&this.as_records().ids(), &env.su()],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Ok(());
        };
        let theirs: i64 = row.try_get(0).map_err(db)?;
        let own: i64 = row.try_get(1).map_err(db)?;
        if theirs == own {
            return Err(Error::user(
                "Cannot add transactions to a posted bank statement. Reopen the statement first.",
            ));
        }
        let journals = env.records("account.journal")?;
        let theirs = display_name(tx, &journals.browse([theirs])?).await?;
        let own = display_name(tx, &journals.browse([own])?).await?;
        Err(Error::validation(format!(
            "The statement belongs to {theirs}, but the transaction to {own}. Use a statement of the same bank account."
        )))
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountBankStatementLine>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            if MANAGED_FIELDS.iter().any(|field| vals.contains(field)) {
                return Err(Error::validation(
                    "Bank statement line reconciliation state is managed by the Reconcile action.",
                ));
            }
            let ids: Vec<i64> = this.as_records().ids().to_vec();
            if !ids.is_empty() {
                tx.flush().await?;
                if booked(tx, &ids).await? {
                    return Err(Error::user(
                        "Cannot modify an adopted or reconciled bank transaction, or a line on a posted statement. Reopen the statement if it is posted, and use Undo Reconciliation on the transaction.",
                    ));
                }
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountBankStatementLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            let ids: Vec<i64> = this.as_records().ids().to_vec();
            if !ids.is_empty() {
                tx.flush().await?;
                if booked(tx, &ids).await? {
                    return Err(Error::user(
                        "Cannot delete an adopted or reconciled bank transaction, or a line on a posted statement. Reopen the statement if it is posted, and use Undo Reconciliation on the transaction.",
                    ));
                }
            }
        }
        sup.call(tx, this.as_records(), ()).await
    }

    /// Reconciles one statement line: posts a balanced bank journal entry and settles what was
    /// chosen on the line. That is a sent batch or one payment, open invoices and bills with an
    /// account for the difference, or a counterpart account alone.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_reconcile_line(
        this: &RecordSet<AccountBankStatementLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let line = this.ensure_one()?;
        line.as_records().check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        let lid = line.as_records().ids()[0];
        let base_env = strip_default_context(line.env());

        tx.savepoint(async |tx| {
            // Reconciliation locks journal headers before their bank rows. Unmatching takes
            // these same locks when a previously acknowledged suspense item becomes open again.
            tx.execute("SELECT m.id FROM account_move m JOIN account_bank_statement_line l ON l.move_id=m.id
                        WHERE l.id=$1 FOR UPDATE OF m", &[&lid]).await?;
            let rows = tx
                .query(
                    "SELECT l.statement_id::int8, l.journal_id::int8, j.company_id::int8, \
                            j.default_account_id::int8, COALESCE(j.currency_id, c.currency_id)::int8, \
                            c.currency_id::int8, l.date, l.payment_ref::text, \
                            (SELECT COALESCE(p.commercial_partner_id, p.id) FROM res_partner p \
                             WHERE p.id = l.partner_id)::int8, \
                            COALESCE(l.amount, 0), l.matched_move_id::int8, \
                            l.counterpart_account_id::int8, COALESCE(l.is_reconciled, false), l.move_id::int8,
                            (l.history_adoption->>'suspense_item')::int8, l.matched_batch_id::int8, \
                            l.matched_payment_id::int8, l.difference_account_id::int8, \
                            ARRAY(SELECT r.move_id::int8 FROM account_bank_statement_line_move_rel r \
                                  WHERE r.line_id = l.id ORDER BY r.move_id), l.analytic_distribution \
                     FROM account_bank_statement_line l \
                     JOIN account_journal j ON j.id = l.journal_id \
                     JOIN res_company c ON c.id = j.company_id \
                     WHERE l.id = $1 FOR UPDATE OF l",
                    &[&lid],
                )
                .await?;
            let Some(row) = rows.first() else {
                return Err(Error::missing("Bank statement line not found."));
            };
            let statement_id: Option<i64> = row.try_get(0).map_err(db)?;
            let journal_id: i64 = row.try_get(1).map_err(db)?;
            let company_id: i64 = row.try_get(2).map_err(db)?;
            let bank_account_id: Option<i64> = row.try_get(3).map_err(db)?;
            let currency_id: i64 = row.try_get(4).map_err(db)?;
            let company_currency_id: i64 = row.try_get(5).map_err(db)?;
            let date: Date = row.try_get(6).map_err(db)?;
            let label: String = row.try_get(7).map_err(db)?;
            let own_partner: Option<i64> = row.try_get(8).map_err(db)?;
            let amount: Decimal = row.try_get(9).map_err(db)?;
            let matched_move_id: Option<i64> = row.try_get(10).map_err(db)?;
            let counterpart_account_opt: Option<i64> = row.try_get(11).map_err(db)?;
            let is_reconciled: bool = row.try_get(12).map_err(db)?;

            let payments = match (
                row.try_get::<_, Option<i64>>(15).map_err(db)?,
                row.try_get::<_, Option<i64>>(16).map_err(db)?,
            ) {
                (Some(_), Some(_)) => {
                    return Err(Error::validation(
                        "Choose a payment batch or a single payment, not both.",
                    ));
                }
                (Some(batch), None) => Some(Source::Batch(batch)),
                (None, Some(payment)) => Some(Source::Payment(payment)),
                (None, None) => None,
            };
            if is_reconciled {
                return Err(Error::user(
                    "This bank statement line is already reconciled.",
                ));
            }
            if let Some(move_id) = row.try_get::<_, Option<i64>>(13).map_err(db)? {
                if let Some(source) = payments {
                    batch::rematch(tx, line.as_records(), source, amount, move_id).await?;
                    return refresh_after_reconciliation(tx, line.env(), statement_id).await;
                }
                let suspense = row.try_get::<_,Option<i64>>(14).map_err(db)?.ok_or_else(||Error::validation("This bank line already owns a journal entry. Review the existing entry."))?;
                adoption::acknowledge_cleared_suspense(tx, line.as_records(), move_id, suspense).await?;
                return refresh_after_reconciliation(tx, line.env(), statement_id).await;
            }
            if amount.is_zero() {
                return Err(Error::user(
                    "A bank statement line with a zero amount cannot be reconciled.",
                ));
            }
            let mut documents: Vec<i64> = row.try_get(18).map_err(db)?;
            if matched_move_id.is_none() && !documents.is_empty() {
                return Err(Error::user(
                    "Choose one of the documents in Match Invoice/Bill, or remove them all from More Invoices/Bills.",
                ));
            }
            documents.extend(matched_move_id);
            documents.sort_unstable();
            documents.dedup();
            let bank_account = bank_account_id
                .ok_or_else(|| Error::user("The bank journal has no default account configured."))?;
            let env = base_env.with_company(company_id)?;

            let deposit = match payments {
                Some(_) if !documents.is_empty() => {
                    return Err(Error::validation(
                        "A payment settles its documents itself. Remove the invoice or bill from this transaction.",
                    ));
                }
                Some(source) => Some(
                    batch::prepare(tx, line.as_records(), source, amount, bank_account).await?,
                ),
                None => None,
            };
            let offsets = if let Some(deposit) = &deposit {
                deposit.offsets()
            } else if !documents.is_empty() {
                let transfer = Transfer {
                    amount,
                    company: company_id,
                    currency: currency_id,
                    company_currency: company_currency_id,
                    partner: own_partner,
                    difference_account: row.try_get(17).map_err(db)?,
                };
                documents::offsets(tx, &env, &documents, &transfer).await?
            } else if let Some(account) = counterpart_account_opt {
                vec![Offset {
                    account,
                    partner: own_partner,
                    amount: -amount,
                    settles: Vec::new(),
                }]
            } else {
                return Err(Error::user(
                    "Choose an invoice/bill, a payment, a sent payment batch or a counterpart account before reconciling.",
                ));
            };
            let distribution: Option<erp_sdk::serde_json::Value> = row.try_get(19).map_err(db)?;
            let assigned = !erp_addon_analytic::dimensions::parse_distribution(distribution.as_ref(), None)?.is_empty();
            if assigned && (deposit.is_some() || !documents.is_empty()) {
                return Err(Error::validation(
                    "Clear Dimensions before matching a payment or document. Dimensions apply to a direct counterpart account.",
                ));
            }
            let first = &offsets[0];
            let counterpart_account = offsets
                .iter()
                .all(|offset| offset.account == first.account)
                .then_some(first.account);
            let partner_id = own_partner.or_else(|| {
                offsets
                    .iter()
                    .all(|offset| offset.settles.is_empty() || offset.partner == first.partner)
                    .then_some(first.partner)
                    .flatten()
            });

            // The bank item first, then the counterparts; the last one takes the rounding rest.
            let mut foreign = vec![amount];
            foreign.extend(offsets.iter().map(|offset| offset.amount));
            let mut balances = if currency_id == company_currency_id {
                foreign.clone()
            } else {
                let conversions: Vec<Conversion> = foreign
                    .iter()
                    .map(|&amount| Conversion {
                        company: company_id,
                        date,
                        company_currency: company_currency_id,
                        from: currency_id,
                        to: company_currency_id,
                        amount,
                    })
                    .collect();
                convert_amounts(&env, tx, &conversions).await?
            };
            let rest = balances.pop().map_or(Decimal::ZERO, |_| -balances.iter().sum::<Decimal>());
            balances.push(rest);

            let mut mvals = RawVals::new();
            mvals.insert("move_type".into(), Cell::Str("entry".into()));
            mvals.insert("journal_id".into(), Cell::Id(journal_id));
            mvals.insert("company_id".into(), Cell::Id(company_id));
            mvals.insert("currency_id".into(), Cell::Id(currency_id));
            mvals.insert("date".into(), Cell::Date(date));
            mvals.insert("ref".into(), Cell::Str(label.as_str().into()));
            if let Some(pid) = partner_id {
                mvals.insert("partner_id".into(), Cell::Id(pid));
            }

            let unchecked_moves = crate::moves::unchecked(&env.records("account.move")?);
            let created_move = unchecked_moves.create(tx, vec![mvals]).await?;
            let move_id = created_move.ids()[0];

            let accounts = std::iter::once((bank_account, partner_id))
                .chain(offsets.iter().map(|offset| (offset.account, offset.partner)));
            let mut items = Vec::with_capacity(foreign.len());
            for (((account, partner), &amount), &balance) in
                accounts.zip(&foreign).zip(&balances)
            {
                let mut entry = RawVals::new()
                    .set_cell("move_id", Cell::Id(move_id))
                    .set_cell("account_id", Cell::Id(account))
                    .set_cell("name", Cell::Str(label.as_str().into()))
                    .set_cell("currency_id", Cell::Id(currency_id))
                    .set_cell("balance", Cell::Decimal(balance))
                    .set_cell("amount_currency", Cell::Decimal(amount));
                if let Some(partner) = partner {
                    entry.insert("partner_id".into(), Cell::Id(partner));
                }
                items.push(entry);
            }
            if assigned && let Some(distribution) = distribution {
                // Direct counterparts have exactly two entries, bank first.
                items[1].insert("analytic_distribution".into(), Cell::Json(distribution.into()));
            }
            let unchecked_lines = crate::moves::unchecked(&env.records("account.move.line")?);
            let entries = unchecked_lines.create(tx, items).await?;
            let item_ids = entries.ids();

            let move_rec = env.records("account.move")?.browse([move_id])?;
            // the date is the one of the bank transaction
            post_generated_moves(tx, &move_rec).await?;

            // the documents ask whether the entry they are matched with books a bank transaction
            let uid = line.env().uid();
            tx.execute(
                "UPDATE account_bank_statement_line \
                 SET move_id = $2, is_reconciled = true, counterpart_account_id = $3, \
                     partner_id = COALESCE(partner_id, $4), write_uid = $5, \
                     write_date = now() AT TIME ZONE 'UTC' \
                 WHERE id = $1",
                &[&lid, &move_id, &counterpart_account, &partner_id, &uid],
            )
            .await?;
            tx.invalidate_records(
                line.as_records(),
                Some(&[
                    "move_id",
                    "is_reconciled",
                    "counterpart_account_id",
                    "partner_id",
                ]),
            )
            .await?;
            if let Some(deposit) = deposit {
                deposit.settle(tx, line.as_records(), &item_ids[1..]).await?;
            } else {
                let ledger = env.records("account.move.line")?;
                for (offset, &item) in offsets.iter().zip(&item_ids[1..]) {
                    if !offset.settles.is_empty() {
                        let mut matched = offset.settles.clone();
                        matched.push(item);
                        reconcile_lines(tx, &ledger.browse(matched)?).await?;
                    }
                }
            }

            refresh_after_reconciliation(tx, &env, statement_id).await
        })
        .await
    }

    /// Takes back what [`action_reconcile_line`](Self::action_reconcile_line) did: the matches of
    /// the bank entry go, the entry is reversed on its own date, a payment batch is sent again,
    /// and the transaction is open for another choice.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_unreconcile_line(
        this: &RecordSet<AccountBankStatementLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let line = this.ensure_one()?;
        line.as_records().check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        let lid = line.as_records().ids()[0];
        tx.savepoint(async |tx| {
            // the locks of action_reconcile_line, in its order
            tx.execute(
                "SELECT m.id FROM account_move m JOIN account_bank_statement_line l \
                 ON l.move_id = m.id WHERE l.id = $1 FOR UPDATE OF m",
                &[&lid],
            )
            .await?;
            let rows = tx
                .query(
                    "SELECT l.move_id::int8, m.date, l.statement_id::int8, \
                            COALESCE(s.state = 'posted', false), l.history_adoption IS NOT NULL, \
                            COALESCE(l.matched_move_id, l.matched_payment_id, l.matched_batch_id) \
                                IS NOT NULL \
                     FROM account_bank_statement_line l \
                     LEFT JOIN account_move m ON m.id = l.move_id \
                     LEFT JOIN account_bank_statement s ON s.id = l.statement_id \
                     WHERE l.id = $1 FOR UPDATE OF l",
                    &[&lid],
                )
                .await?;
            let Some(row) = rows.first() else {
                return Err(Error::missing("Bank statement line not found."));
            };
            let (Some(entry), Some(date)) = (
                row.try_get::<_, Option<i64>>(0).map_err(db)?,
                row.try_get::<_, Option<Date>>(1).map_err(db)?,
            ) else {
                return Err(Error::user("This bank transaction is not reconciled."));
            };
            let statement: Option<i64> = row.try_get(2).map_err(db)?;
            if row.try_get(3).map_err(db)? {
                return Err(Error::user(
                    "The statement of this transaction is posted. An accounting manager can Reopen the statement; then undo the reconciliation.",
                ));
            }
            if row.try_get(4).map_err(db)? {
                return Err(Error::user(
                    "This transaction was imported together with its journal entry. Use Reverse Entry on that journal entry to correct it.",
                ));
            }
            // what reconciling filled in from the document is not kept for the next choice
            let matched: bool = row.try_get(5).map_err(db)?;
            take_back(tx, line.env(), entry, date, "bank reconciliation undone").await?;
            tx.execute(
                "DELETE FROM account_bank_batch_item WHERE statement_line_id = $1",
                &[&lid],
            )
            .await?;
            tx.invalidate_model("account.bank.batch.item", None).await?;
            tx.execute(
                "DELETE FROM account_bank_statement_line_move_rel WHERE line_id = $1",
                &[&lid],
            )
            .await?;
            tx.execute(
                "UPDATE account_bank_statement_line SET move_id = NULL, is_reconciled = false, \
                     matched_move_id = NULL, matched_payment_id = NULL, matched_batch_id = NULL, \
                     difference_account_id = NULL, \
                     counterpart_account_id = CASE WHEN $2 THEN NULL ELSE counterpart_account_id END, \
                     partner_id = CASE WHEN $2 THEN NULL ELSE partner_id END, \
                     write_uid = $3, write_date = now() AT TIME ZONE 'UTC' \
                 WHERE id = $1",
                &[&lid, &matched, &line.env().uid()],
            )
            .await?;
            tx.invalidate_records(line.as_records(), None).await?;
            refresh_after_reconciliation(tx, line.env(), statement).await
        })
        .await
    }
}

async fn refresh_after_reconciliation(
    tx: &mut Transaction,
    env: &Env,
    statement_id: Option<i64>,
) -> Result<()> {
    let uid = env.uid();
    if let Some(sid) = statement_id {
        refresh_statement_totals(tx, sid).await?;
        let srows = tx
                    .query(
                        "SELECT s.state::text, COALESCE(s.is_complete, false), \
                                COALESCE(s.unreconciled_count, 0), \
                                (SELECT count(*)::int8 FROM account_bank_statement_line WHERE statement_id = s.id) \
                         FROM account_bank_statement s WHERE s.id = $1 FOR UPDATE",
                        &[&sid],
                    )
                    .await?;
        if let Some(srow) = srows.first() {
            let sstate: String = srow.try_get(0).map_err(db)?;
            let complete: bool = srow.try_get(1).map_err(db)?;
            let unrec: i32 = srow.try_get(2).map_err(db)?;
            let line_count: i64 = srow.try_get(3).map_err(db)?;
            let statement = env.records("account.bank.statement")?.browse([sid])?;
            if sstate == "open"
                && complete
                && unrec == 0
                && line_count > 0
                && statement.cell(tx, "start_warning").await? == Cell::Null
            {
                tx.execute(
                    "UPDATE account_bank_statement SET state = 'posted', \
                             write_uid = $2, write_date = now() AT TIME ZONE 'UTC' \
                             WHERE id = $1 AND state = 'open'",
                    &[&sid, &uid],
                )
                .await?;
            }
        }
        tx.invalidate_records(
            &env.records("account.bank.statement")?.browse([sid])?,
            Some(&["state", "is_complete", "unreconciled_count", "balance_end"]),
        )
        .await?;
    }
    Ok(())
}

async fn refresh_statement_totals(tx: &mut Transaction, statement_id: i64) -> Result<()> {
    tx.execute(
        "UPDATE account_bank_statement s \
         SET balance_end = COALESCE(s.balance_start, 0) + COALESCE(t.total, 0), \
             is_complete = (COALESCE(s.balance_start, 0) + COALESCE(t.total, 0) = COALESCE(s.balance_end_real, 0)), \
             unreconciled_count = COALESCE(t.unrec, 0), \
             write_date = now() AT TIME ZONE 'UTC' \
         FROM (SELECT COALESCE(SUM(amount), 0) AS total, \
                      count(*) FILTER (WHERE NOT COALESCE(is_reconciled, false))::int4 AS unrec \
               FROM account_bank_statement_line WHERE statement_id = $1) t \
         WHERE s.id = $1",
        &[&statement_id],
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse_bank_statement_csv;
    use erp_sdk::{Date, Decimal};
    use std::str::FromStr;

    #[test]
    fn csv_parser_parses_exact_decimals_and_skips_header() {
        let csv = "date,label,amount,ref\n\
                   2026-11-20,Customer Wire Transfer,1250.75,WIRE-01\n\
                   2026-11-21,Monthly Bank Fee,-15.50,\n";
        let rows = parse_bank_statement_csv(csv).expect("valid csv");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].date, Date::from_ymd(2026, 11, 20).unwrap());
        assert_eq!(rows[0].amount, Decimal::from_str("1250.75").unwrap());
        assert_eq!(rows[0].reference.as_deref(), Some("WIRE-01"));
        assert_eq!(rows[1].amount, Decimal::from_str("-15.50").unwrap());
        assert_eq!(rows[1].reference, None);
    }
}
