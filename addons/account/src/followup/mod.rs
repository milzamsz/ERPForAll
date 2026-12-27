// SPDX-License-Identifier: MIT OR Apache-2.0
//! Payment Follow-Up Levels (`account.followup.level`) and Customer Follow-Up Statements
//! (`account.followup.report`).

mod daily;
pub use daily::job_kinds;

use erp_sdk::Operation;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

use crate::moves::id_cell;

/// Pure exact-decimal overdue summary computed from open customer invoices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverdueSummary {
    pub total_due: Decimal,
    pub total_overdue: Decimal,
    pub overdue_count: i32,
    pub max_days_overdue: i32,
    pub matched_level_id: Option<i64>,
    pub status: &'static str,
}

/// Classifies open customer invoices `(due_date, amount_residual)` against `today` and configured
/// follow-up levels `(level_id, delay_days)`.
pub fn classify_overdue(
    invoices: &[(Date, Decimal)],
    today: Date,
    levels: &[(i64, i32)],
) -> OverdueSummary {
    let rows = invoices
        .iter()
        .enumerate()
        .map(|(id, &(date, amount))| (id, date, amount));
    classify_installments(rows, today, levels)
}

/// Each installment ages independently, but each invoice counts at most once.
fn classify_installments<K: Ord>(
    installments: impl IntoIterator<Item = (K, Date, Decimal)>,
    today: Date,
    levels: &[(i64, i32)],
) -> OverdueSummary {
    let mut total_due = Decimal::ZERO;
    let mut total_overdue = Decimal::ZERO;
    let mut overdue_count = 0i32;
    let mut overdue_moves = BTreeSet::new();
    let mut max_days_overdue = 0i32;

    for (move_id, due, residual) in installments {
        if residual <= Decimal::ZERO {
            continue;
        }
        total_due += residual;
        let days = today.days() - due.days();
        if days > 0 {
            total_overdue += residual;
            if overdue_moves.insert(move_id) {
                overdue_count += 1;
            }
            if days > max_days_overdue {
                max_days_overdue = days;
            }
        }
    }

    let matched_level_id = if overdue_count > 0 {
        levels
            .iter()
            .filter(|&&(_, delay)| max_days_overdue >= delay)
            .max_by_key(|&&(_, delay)| delay)
            .map(|&(id, _)| id)
    } else {
        None
    };

    let status = if matched_level_id.is_some() {
        "in_need_of_action"
    } else if overdue_count > 0 {
        "with_overdue_invoices"
    } else {
        "no_action_needed"
    };

    OverdueSummary {
        total_due,
        total_overdue,
        overdue_count,
        max_days_overdue,
        matched_level_id,
        status,
    }
}

fn db(err: impl std::fmt::Display) -> Error {
    Error::db(format!("Follow-up query failed: {err}"))
}

/// SQL: joins the open receivable items `l` of the contact `contact` in the company `$1` on the day
/// `$2`. The Aged Receivable report counts the same items: a payment that is not matched yet and a
/// journal entry belong to the balance of a customer like an invoice.
const OPEN_ITEMS: &str = "JOIN account_move_line l ON l.partner_id = contact.id AND l.company_id = $1 \
         AND l.parent_state = 'posted' AND l.full_reconcile_id IS NULL AND l.date <= $2 \
     JOIN account_account a ON a.id = l.account_id AND a.account_type = 'asset_receivable' \
     JOIN account_move m ON m.id = l.move_id \
     JOIN account_journal j ON j.id = m.journal_id AND j.journal_group_id IS NULL \
     LEFT JOIN account_open_item o ON o.line_id = l.id";

/// SQL: what is open on the item `l` of [`OPEN_ITEMS`] in the company currency.
const RESIDUAL: &str = "COALESCE(o.amount_residual, l.balance)";

/// SQL: the day on which the item `l` of [`OPEN_ITEMS`] is due.
const DUE: &str = "COALESCE(l.date_maturity, m.invoice_date_due, m.invoice_date, m.date)";

/// The overdue items of [`OPEN_ITEMS`] of `customer` as a domain on journal items.
fn overdue_items(customer: i64, today: Date) -> Result<Domain> {
    let open_item = Domain::field("open_item_ids")?;
    let unmatched = open_item.not_any(Domain::TRUE) & Domain::field("balance")?.gt(0);
    let allocated = open_item.any(Domain::field("amount_residual")?.gt(0));
    let cutoff = today.to_string();
    let mut header = Domain::field("date")?.lt(cutoff.as_str());
    for field in ["invoice_date", "invoice_date_due"] {
        let date = Domain::field(field)?;
        header = date.lt(cutoff.as_str()) | (date.eq(false) & header);
    }
    let maturity = Domain::field("date_maturity")?;
    Ok(Domain::and([
        Domain::field("partner_id.commercial_partner_id")?.eq(customer),
        Domain::field("account_id.account_type")?.eq("asset_receivable"),
        Domain::field("journal_id.journal_group_id")?.eq(false),
        Domain::field("full_reconcile_id")?.eq(false),
        !Domain::field("date")?.gt(cutoff.as_str()),
        unmatched | allocated,
        maturity.lt(cutoff) | (maturity.eq(false) & Domain::field("move_id")?.any(header)),
    ]))
}

/// What a follow-up report remembers of its last reminder.
struct Reminder {
    logged: bool,
    next: Option<Date>,
    /// The delay of the level that the customer had reached at the last reminder.
    delay: Option<i32>,
}

impl Reminder {
    /// The customer stays off the work list until the next reminder is due or a higher level is
    /// reached. Without a logged reminder the user chose the day.
    fn holds(&self, today: Date, delay: Option<i32>) -> bool {
        self.next.is_some_and(|day| day > today) && (!self.logged || delay <= self.delay)
    }
}

/// The open items of one customer.
#[derive(Default)]
struct Statement {
    /// Document, due day and open amount of what the customer owes.
    owed: Vec<(i64, Date, Decimal)>,
    /// Open credit notes, payments on account and other credits, as a negative amount.
    credit: Decimal,
    lines: Vec<String>,
}

async fn statements(
    tx: &mut Transaction,
    company: i64,
    today: Date,
    reports: &[i64],
) -> Result<BTreeMap<i64, Statement>> {
    let sql = format!(
        "SELECT r.id::int8, COALESCE(m.name, 'Invoice')::text, m.id::int8, {DUE}, {RESIDUAL}, \
                CASE WHEN m.move_type <> 'entry' THEN 'Credit Note' \
                     WHEN j.type IN ('bank', 'cash', 'credit') THEN 'Payment' \
                     ELSE 'Journal Entry' END \
         FROM account_followup_report r \
         JOIN res_partner customer ON customer.id = r.partner_id \
         JOIN res_partner contact \
           ON contact.commercial_partner_id = customer.commercial_partner_id \
         {OPEN_ITEMS} \
         WHERE r.id = ANY($3::int8[]) AND {RESIDUAL} <> 0 \
         ORDER BY r.id, {DUE}, m.id, l.id"
    );
    let mut found = BTreeMap::<i64, Statement>::new();
    for row in tx.query(&sql, &[&company, &today, &reports]).await? {
        let statement = found.entry(row.try_get(0).map_err(db)?).or_default();
        let name: String = row.try_get(1).map_err(db)?;
        let due: Date = row.try_get(3).map_err(db)?;
        let residual: Decimal = row.try_get(4).map_err(db)?;
        if residual < Decimal::ZERO {
            let kind: String = row.try_get(5).map_err(db)?;
            statement.credit += residual;
            statement.lines.push(format!(
                "- {name} ({kind}) | Date {due} | Open Credit {residual}"
            ));
            continue;
        }
        statement
            .owed
            .push((row.try_get(2).map_err(db)?, due, residual));
        let days = today.days() - due.days();
        let flag = if days > 0 {
            format!("{days} day(s) overdue")
        } else {
            "not yet due".to_owned()
        };
        statement.lines.push(format!(
            "- {name} | Due {due} | Remaining {residual} ({flag})"
        ));
    }
    Ok(found)
}

/// Writes the balances, the level and the status of the `reports` of one company.
async fn refresh_reports(
    tx: &mut Transaction,
    uid: i64,
    company: i64,
    reports: &[(i64, Reminder)],
) -> Result<()> {
    let today = erp_addon_base::company_calendar::business_date(tx, company).await?;
    let ids: Vec<i64> = reports.iter().map(|(id, _)| *id).collect();
    let mut open = statements(tx, company, today, &ids).await?;
    // Levels of the company and of the companies above it.
    let levels: Vec<(i64, i32)> = tx
        .query(
            "SELECT fl.id::int8, fl.delay \
             FROM account_followup_level fl \
             JOIN res_company target ON target.id = $1 \
             JOIN res_company lc ON lc.id = fl.company_id \
             WHERE lc.id = target.id OR target.parent_path LIKE lc.parent_path || '%' \
             ORDER BY fl.delay, fl.id",
            &[&company],
        )
        .await?
        .iter()
        .map(|row| Ok((row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?)))
        .collect::<Result<_>>()?;

    let mut found = Vec::with_capacity(reports.len());
    let mut texts = Vec::with_capacity(reports.len());
    for (id, reminder) in reports {
        let Statement {
            owed,
            credit,
            lines,
        } = open.remove(id).unwrap_or_default();
        let mut summary = classify_installments(owed, today, &levels);
        // Credits offset the overdue amount first; without a net overdue amount nothing escalates.
        summary.total_due = (summary.total_due + credit).max(Decimal::ZERO);
        summary.total_overdue = (summary.total_overdue + credit).max(Decimal::ZERO);
        if summary.total_overdue.is_zero() {
            summary.status = "no_action_needed";
            summary.matched_level_id = None;
        }
        let delay = levels
            .iter()
            .find(|(level, _)| Some(*level) == summary.matched_level_id)
            .map(|(_, delay)| *delay);
        if reminder.holds(today, delay) {
            summary.status = "no_action_needed";
        }
        found.push(summary);
        texts.push(if lines.is_empty() {
            "No open receivable items.".to_owned()
        } else {
            lines.join("\n")
        });
    }
    let due: Vec<Decimal> = found.iter().map(|s| s.total_due).collect();
    let overdue: Vec<Decimal> = found.iter().map(|s| s.total_overdue).collect();
    let documents: Vec<i32> = found.iter().map(|s| s.overdue_count).collect();
    let days: Vec<i32> = found.iter().map(|s| s.max_days_overdue).collect();
    let reached: Vec<Option<i64>> = found.iter().map(|s| s.matched_level_id).collect();
    let statuses: Vec<&str> = found.iter().map(|s| s.status).collect();
    tx.execute(
        "UPDATE account_followup_report r \
         SET total_due = e.due, total_overdue = e.overdue, overdue_invoice_count = e.documents, \
             max_days_overdue = e.days, followup_level_id = e.level, status = e.status, \
             summary = e.summary, as_of = $10, write_uid = $9, write_date = now() AT TIME ZONE 'UTC' \
         FROM unnest($1::int8[], $2::numeric[], $3::numeric[], $4::int4[], $5::int4[], \
                     $6::int8[], $7::text[], $8::text[]) \
           AS e(id, due, overdue, documents, days, level, status, summary) \
         WHERE r.id = e.id",
        &[
            &ids, &due, &overdue, &documents, &days, &reached, &statuses, &texts, &uid, &today,
        ],
    )
    .await?;
    Ok(())
}

/// The customers with an overdue balance in `company` that have no follow-up report there.
async fn unlisted_customers(tx: &mut Transaction, company: i64, today: Date) -> Result<Vec<i64>> {
    let sql = format!(
        "SELECT customer.id::int8 \
         FROM res_partner customer \
         JOIN res_partner contact ON contact.commercial_partner_id = customer.id \
         {OPEN_ITEMS} \
         WHERE (customer.company_id IS NULL OR customer.company_id = $1) \
           AND NOT EXISTS (SELECT 1 FROM account_followup_report r \
                           WHERE r.partner_id = customer.id AND r.company_id = $1 AND r.active) \
         GROUP BY customer.id \
         HAVING COALESCE(SUM({RESIDUAL}) FILTER (WHERE {RESIDUAL} < 0 OR {DUE} < $2), 0) > 0 \
         ORDER BY customer.id"
    );
    tx.query(&sql, &[&company, &today])
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(db))
        .collect()
}

/// A follow-up report covers a customer with all its contacts and addresses.
async fn name_customers(tx: &mut Transaction, env: &Env, vals: &mut [RawVals]) -> Result<()> {
    let contacts = vals
        .iter()
        .map(|v| id_cell(v.get("partner_id"), "partner_id"))
        .collect::<Result<Vec<_>>>()?;
    let ids = contacts.iter().flatten().copied().collect::<BTreeSet<_>>();
    if ids.is_empty() {
        return Ok(());
    }
    let records = env.records("res.partner")?.browse(ids)?;
    let customers: BTreeMap<_, _> = records
        .ids()
        .into_iter()
        .zip(records.cells(tx, "commercial_partner_id").await?)
        .collect();
    for (row, contact) in vals.iter_mut().zip(contacts) {
        if let Some(contact) = contact
            && let Some(customer) = id_cell(customers.get(&contact), "commercial_partner_id")?
        {
            row.insert("partner_id".into(), Cell::Id(customer));
        }
    }
    Ok(())
}

/// A caller may set the next reminder date but cannot rewrite the statement or its history.
fn check_inputs(vals: &RawVals, defaults: Option<&Env>) -> Result<()> {
    for field in [
        "reminder_log",
        "last_reminder_level_id",
        "last_reminder_date",
        "as_of",
        "summary",
        "total_overdue",
        "total_due",
        "overdue_invoice_count",
        "max_days_overdue",
        "followup_level_id",
        "status",
    ] {
        if vals.contains(field)
            || defaults.is_some_and(|env| env.context().contains(&format!("default_{field}")))
        {
            return Err(Error::user(format!(
                "The follow-up report sets {field}. Refresh the statement or log a reminder instead."
            )));
        }
    }
    Ok(())
}

/// `account.followup.level`: configurable escalation step for overdue customer receivables.
#[model(
    name = "account.followup.level",
    description = "Follow-up Level",
    order = "delay, id",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "ancestor", empty = "deny"),
    company_match = "parent_of"
)]
pub struct AccountFollowupLevel {
    /// Human-readable name (e.g. "First Reminder", "Final Notice").
    #[field(char, required = true, string = "Description")]
    pub name: Option<Arc<str>>,
    /// Number of days past the invoice due date before triggering this level.
    #[field(integer, required = true, default = 15, string = "Due Days")]
    pub delay: i32,
    /// Owning company.
    #[field(many2one, comodel = "res.company", required = true, string = "Company")]
    pub company_id: Option<RecId>,
    // Nothing sends a reminder yet, so no form offers the settings from here on. The columns keep
    // what was entered.
    /// Send email reminder when executing this follow-up level.
    #[field(boolean, default = false, string = "Send Email")]
    pub send_email: bool,
    /// Send SMS reminder when executing this follow-up level.
    #[field(boolean, default = false, string = "Send SMS")]
    pub send_sms: bool,
    /// Trigger automatically when invoices cross the due-days threshold.
    #[field(boolean, default = false, string = "Automatic")]
    pub auto_execute: bool,
    /// Attach open invoices to the reminder.
    #[field(boolean, default = false, string = "Attach Open Invoices")]
    pub join_invoices: bool,
    /// Reminder message template shown on customer follow-up statements.
    #[field(text, string = "Reminder Message")]
    pub note: Option<Arc<str>>,
}

#[methods(AccountFollowupLevel, addon = "account")]
impl AccountFollowupLevel {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountFollowupLevel>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        if names.iter().any(|n| n == "company_id")
            && !values.contains_key("company_id")
            && let Some(cid) = this.env().company_id()?
        {
            values.insert("company_id".to_owned(), Value::Int(cid));
        }
        Ok(values)
    }
}

/// `account.followup.report`: customer overdue statement and follow-up tracker.
#[model(
    name = "account.followup.report",
    description = "Customer Follow-up",
    order = "total_overdue desc, id desc",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    unique_indexes = [(
        "_customer_uniq",
        "(partner_id, company_id) WHERE active",
        "This customer already has a follow-up report in this company. Open that report instead."
    )]
)]
pub struct AccountFollowupReport {
    /// Older duplicate reports are archived at upgrade, with their history intact.
    #[field(boolean, default = true, string = "Active")]
    pub active: bool,
    /// Business date of the last refresh in this company.
    #[field(date, readonly = true, copy = false, string = "As of")]
    pub as_of: Option<Date>,
    /// Auto-numbered follow-up reference (`FUP/00001`).
    #[field(
        char,
        required = true,
        readonly = true,
        copy = false,
        default = "New",
        string = "Reference"
    )]
    pub name: Option<Arc<str>>,
    /// Customer being followed up.
    #[field(
        many2one,
        comodel = "res.partner",
        required = true,
        check_company = true,
        ondelete = "restrict",
        string = "Customer"
    )]
    pub partner_id: Option<RecId>,
    /// Owning company.
    #[field(many2one, comodel = "res.company", required = true, string = "Company")]
    pub company_id: Option<RecId>,
    /// Company currency for due/overdue totals.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Highest applicable follow-up level reached by overdue invoices.
    #[field(
        many2one,
        comodel = "account.followup.level",
        check_company = true,
        ondelete = "set null",
        readonly = true,
        copy = false,
        string = "Follow-up Level"
    )]
    pub followup_level_id: Option<RecId>,
    /// Follow-up action status.
    #[field(
        selection,
        selection = [
            ("in_need_of_action", "In Need of Action"),
            ("with_overdue_invoices", "With Overdue Invoices"),
            ("no_action_needed", "No Action Needed"),
        ],
        required = true,
        readonly = true,
        default = "no_action_needed",
        string = "Follow-up Status"
    )]
    pub status: Option<Arc<str>>,
    /// Total open receivable amount due from this customer.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        string = "Total Due"
    )]
    pub total_due: Decimal,
    /// Portion of open receivables already past due date.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        string = "Total Overdue"
    )]
    pub total_overdue: Decimal,
    /// Number of overdue posted invoices and other documents.
    #[field(integer, readonly = true, string = "Overdue Documents")]
    pub overdue_invoice_count: i32,
    /// Age in days of the oldest overdue invoice.
    #[field(integer, readonly = true, string = "Max Days Overdue")]
    pub max_days_overdue: i32,
    /// Date of the most recent reminder.
    #[field(date, readonly = true, string = "Last Reminder")]
    pub last_reminder_date: Option<Date>,
    /// Level that the customer had reached at the most recent reminder.
    #[field(
        many2one,
        comodel = "account.followup.level",
        check_company = true,
        ondelete = "set null",
        readonly = true,
        copy = false,
        string = "Last Reminder Level"
    )]
    pub last_reminder_level_id: Option<RecId>,
    /// Next scheduled follow-up reminder date.
    #[field(date, string = "Next Reminder")]
    pub next_reminder_date: Option<Date>,
    /// Itemized breakdown of the open items, rebuilt by every refresh.
    #[field(text, readonly = true, string = "Statement Summary")]
    pub summary: Option<Arc<str>>,
    /// One line for each day on which a reminder was logged.
    #[field(text, readonly = true, copy = false, string = "Reminder Log")]
    pub reminder_log: Option<Arc<str>>,
}

#[methods(AccountFollowupReport, addon = "account")]
impl AccountFollowupReport {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountFollowupReport>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        if names.iter().any(|n| n == "company_id")
            && !values.contains_key("company_id")
            && let Some(cid) = this.env().company_id()?
        {
            values.insert("company_id".to_owned(), Value::Int(cid));
        }
        Ok(values)
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<AccountFollowupReport>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        this.as_records()
            .check_access(tx, Operation::Create)
            .await?;
        let mut unnamed = Vec::new();
        for (i, vals) in vals_list.iter_mut().enumerate() {
            check_inputs(vals, Some(this.env()))?;
            if !vals.contains("partner_id")
                && let Some(Value::Int(partner)) = this.env().context().get("default_partner_id")
            {
                vals.insert("partner_id".into(), Cell::Id(partner));
            }
            let needs_name = match vals.get("name") {
                None | Some(Cell::Null) => true,
                Some(Cell::Str(s)) => s.trim().is_empty() || s.as_ref() == "New",
                _ => false,
            };
            if needs_name {
                unnamed.push(i);
            }
        }
        name_customers(tx, this.env(), &mut vals_list).await?;
        if !unnamed.is_empty() {
            let count = i64::try_from(unnamed.len())
                .map_err(|_| Error::invariant("Too many follow-up reports."))?;
            let numbers = tx
                .query(
                    "SELECT nextval(pg_get_serial_sequence('account_followup_report', 'id'))::int8 \
                 FROM generate_series(1, $1::int8)",
                    &[&count],
                )
                .await?;
            for (i, row) in unnamed.into_iter().zip(numbers) {
                let next: i64 = row.try_get(0).map_err(db)?;
                vals_list[i].insert("name".into(), Cell::Str(format!("FUP/{next:05}").into()));
            }
        }
        let created: Records = sup.call(tx, this.as_records(), (vals_list,)).await?;
        let _: () = created.call(tx, "action_compute_overdue", ()).await?;
        Ok(created)
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountFollowupReport>,
        tx: &mut Transaction,
        mut vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        check_inputs(&vals, None)?;
        let changed_owner = vals.contains("partner_id") || vals.contains("company_id");
        let refresh = changed_owner || vals.contains("next_reminder_date");
        if changed_owner {
            this.as_records().check_access(tx, Operation::Write).await?;
            if this
                .as_records()
                .cells(tx, "last_reminder_date")
                .await?
                .iter()
                .any(|v| *v != Cell::Null)
            {
                return Err(Error::user(
                    "A follow-up with reminders must keep its customer and company.",
                ));
            }
            name_customers(tx, this.env(), std::slice::from_mut(&mut vals)).await?;
        }
        sup.call(tx, this.as_records(), (vals,)).await?;
        if refresh {
            let _: () = this
                .as_records()
                .call(tx, "action_compute_overdue", ())
                .await?;
        }
        Ok(())
    }

    /// Recomputes the open and overdue balances of the customers, matches the follow-up level and
    /// rebuilds the itemized statement. A customer who was reminded stays off the work list until
    /// the next reminder is due or a higher level is reached.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_compute_overdue(
        this: &RecordSet<AccountFollowupReport>,
        tx: &mut Transaction,
    ) -> Result<()> {
        this.as_records().check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        let rows = tx
            .query(
                "SELECT r.id::int8, r.company_id::int8, r.last_reminder_date IS NOT NULL, \
                        r.next_reminder_date, reminded.delay \
                 FROM account_followup_report r \
                 LEFT JOIN account_followup_level reminded ON reminded.id = r.last_reminder_level_id \
                 WHERE r.id = ANY($1::int8[]) ORDER BY r.id FOR UPDATE OF r",
                &[&this.as_records().ids()],
            )
            .await?;
        let mut companies = BTreeMap::<i64, Vec<(i64, Reminder)>>::new();
        for row in &rows {
            let reminder = Reminder {
                logged: row.try_get(2).map_err(db)?,
                next: row.try_get(3).map_err(db)?,
                delay: row.try_get(4).map_err(db)?,
            };
            companies
                .entry(row.try_get(1).map_err(db)?)
                .or_default()
                .push((row.try_get(0).map_err(db)?, reminder));
        }
        let uid = this.env().uid();
        for (company, reports) in companies {
            refresh_reports(tx, uid, company, &reports).await?;
        }
        tx.invalidate_records(
            this.as_records(),
            Some(&[
                "as_of",
                "total_due",
                "total_overdue",
                "overdue_invoice_count",
                "max_days_overdue",
                "followup_level_id",
                "status",
                "summary",
                "write_uid",
                "write_date",
            ]),
        )
        .await
    }

    /// Logs a reminder that the user gave the customer and schedules the next one. It sends nothing.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_send_reminder(
        this: &RecordSet<AccountFollowupReport>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let rec = this.ensure_one()?;
        Self::action_compute_overdue(rec, tx).await?;
        let fid = rec.as_records().ids()[0];
        let overdue = rec.get(tx, AccountFollowupReport::TOTAL_OVERDUE).await?;
        if overdue <= Decimal::ZERO {
            return Err(Error::user("This customer has no overdue balance."));
        }
        let company_id = rec
            .get(tx, AccountFollowupReport::COMPANY_ID)
            .await?
            .ok_or_else(|| Error::validation("Choose a company for this follow-up."))?
            .get();
        let today = erp_addon_base::company_calendar::business_date(tx, company_id).await?;
        let next_date = Date::from_days(today.days() + 7);
        let entry = format!("Reminder logged on {today} — Net Overdue: {overdue}");
        let uid = rec.env().uid();
        tx.execute(
            "UPDATE account_followup_report \
             SET reminder_log = CASE WHEN last_reminder_date = $2 AND reminder_log IS NOT NULL \
                                     THEN reminder_log \
                                     ELSE concat_ws(E'\\n', reminder_log, $4::text) END, \
                 last_reminder_date = $2, next_reminder_date = $3, \
                 last_reminder_level_id = followup_level_id, status = 'no_action_needed', \
                 write_uid = $5, write_date = now() AT TIME ZONE 'UTC' \
             WHERE id = $1",
            &[&fid, &today, &next_date, &entry, &uid],
        )
        .await?;
        tx.invalidate_records(
            rec.as_records(),
            Some(&[
                "last_reminder_date",
                "last_reminder_level_id",
                "next_reminder_date",
                "status",
                "reminder_log",
                "write_uid",
                "write_date",
            ]),
        )
        .await?;
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.client",
            "tag": "display_notification",
            "params": {
                "message": format!("Follow-up reminder logged for {today} (next due {next_date})."),
                "type": "success",
            },
        }))))
    }

    /// Opens the overdue invoices and other documents of the customer.
    #[method]
    #[rpc(effect = read)]
    pub async fn action_view_overdue_invoices(
        this: &RecordSet<AccountFollowupReport>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let rec = this.ensure_one()?;
        let partner_id = rec
            .get(tx, AccountFollowupReport::PARTNER_ID)
            .await?
            .ok_or_else(|| Error::validation("No customer set on this follow-up."))?
            .get();
        let company_id = rec
            .get(tx, AccountFollowupReport::COMPANY_ID)
            .await?
            .ok_or_else(|| Error::validation("No company set on this follow-up."))?
            .get();
        let today = erp_addon_base::company_calendar::business_date(tx, company_id).await?;
        let customer = this
            .env()
            .records("res.partner")?
            .browse([partner_id])?
            .cell(tx, "commercial_partner_id")
            .await?;
        let customer = id_cell(Some(&customer), "commercial_partner_id")?.unwrap_or(partner_id);
        let overdue = overdue_items(customer, today)?.to_json()?;
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window",
            "name": "Overdue Customer Documents",
            "res_model": "account.move",
            "target": "current",
            "views": [[false, "list"], [false, "form"]],
            "domain": [
                ["company_id", "=", company_id],
                ["state", "=", "posted"],
                ["line_ids", "any", overdue],
            ],
        }))))
    }
}

/// `account.followup.refresh`: the dialog that lists every customer with an overdue balance.
#[model(
    name = "account.followup.refresh",
    description = "Refresh Follow-ups",
    kind = "transient",
    transient_max_age_seconds = 3600,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct AccountFollowupRefresh {
    /// Company whose customers are listed.
    #[field(many2one, comodel = "res.company", required = true, string = "Company")]
    pub company_id: Option<RecId>,
    /// A one-time refresh leaves a daily job unchanged.
    #[field(selection, selection = [
        ("manual", "Refresh now without changing the schedule"),
        ("daily", "Refresh now and daily"),
        ("stop", "Refresh now and stop my daily refresh")
    ], required = true, default = "manual", string = "Schedule")]
    pub schedule: Option<Arc<str>>,
}

#[methods(AccountFollowupRefresh, addon = "account")]
impl AccountFollowupRefresh {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountFollowupRefresh>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        if names.iter().any(|n| n == "company_id")
            && !values.contains_key("company_id")
            && let Some(cid) = this.env().company_id()?
        {
            values.insert("company_id".to_owned(), Value::Int(cid));
        }
        Ok(values)
    }

    /// Adds the customers that became overdue, refreshes the reports that exist and opens the list.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_refresh(
        this: &RecordSet<AccountFollowupRefresh>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let dialog = this.ensure_one()?;
        dialog
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        let company = dialog
            .get(tx, AccountFollowupRefresh::COMPANY_ID)
            .await?
            .ok_or_else(|| Error::validation("Choose the company whose follow-ups to refresh."))?
            .get();
        let mode = dialog
            .get(tx, AccountFollowupRefresh::SCHEDULE)
            .await?
            .ok_or_else(|| Error::validation("Choose a follow-up refresh schedule."))?;
        refresh_company(tx, dialog.env(), company).await?;
        daily::schedule(tx, dialog.env(), company, &mode).await?;
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window",
            "name": "Follow-up Reports",
            "res_model": "account.followup.report",
            "target": "current",
            "views": [[false, "list"], [false, "form"]],
            "domain": [["company_id", "=", company]],
        }))))
    }
}

async fn refresh_company(tx: &mut Transaction, env: &Env, company: i64) -> Result<()> {
    let reports = env
        .with_company(company)?
        .records("account.followup.report")?;
    reports.check_access(tx, Operation::Create).await?;
    let listed = reports
        .search(tx, &Domain::field("company_id")?.eq(company))
        .await?;
    if !listed.is_empty() {
        let _: () = listed.call(tx, "action_compute_overdue", ()).await?;
    } else {
        tx.flush().await?;
    }
    let today = erp_addon_base::company_calendar::business_date(tx, company).await?;
    let added: Vec<RawVals> = unlisted_customers(tx, company, today)
        .await?
        .into_iter()
        .map(|customer| {
            RawVals::new()
                .set_cell("partner_id", Cell::Id(customer))
                .set_cell("company_id", Cell::Id(company))
        })
        .collect();
    if !added.is_empty() {
        reports.create(tx, added).await?;
    }
    Ok(())
}

/// Before 1.51 a customer could have several follow-up reports in a company, also through its
/// contacts. Only the one with the latest reminder stays active. Keep the rest for the audit trail.
#[erp_sdk::migration(addon = "account", version = "1.51", stage = pre)]
pub async fn merge_followup_reports(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    let installed: bool = tx
        .query(
            "SELECT to_regclass('account_followup_report') IS NOT NULL",
            &[],
        )
        .await?
        .first()
        .ok_or_else(|| Error::invariant("The follow-up reports could not be looked up."))?
        .try_get(0)
        .map_err(db)?;
    if !installed {
        return Ok(());
    }
    tx.batch(
        "ALTER TABLE account_followup_report ADD COLUMN IF NOT EXISTS active boolean;
         WITH ranked AS (
             SELECT s.id, row_number() OVER (
                 PARTITION BY s.company_id, COALESCE(p.commercial_partner_id, p.id)
                 ORDER BY s.last_reminder_date DESC NULLS LAST, s.id) AS place
             FROM account_followup_report s JOIN res_partner p ON p.id = s.partner_id
             WHERE s.active IS NOT FALSE)
         UPDATE account_followup_report r SET active = (ranked.place = 1)
         FROM ranked WHERE r.id = ranked.id;
         UPDATE account_followup_report r SET partner_id = p.commercial_partner_id
         FROM res_partner p WHERE r.active AND p.id = r.partner_id AND p.commercial_partner_id <> p.id;",
    ).await?;
    Ok(())
}

/// Before 1.51 the last reminder was a line of the summary, which the next refresh erased.
#[erp_sdk::migration(addon = "account", version = "1.51", stage = post)]
pub async fn keep_followup_reminders(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    tx.execute(
        "UPDATE account_followup_report \
         SET last_reminder_level_id = followup_level_id, \
             reminder_log = substring(summary from '\\[(Reminder logged on [^\\n]*)\\]$'), \
             summary = regexp_replace(summary, '\\n?\\[Reminder logged on [^\\n]*\\]$', '') \
         WHERE last_reminder_date IS NOT NULL AND reminder_log IS NULL",
        &[],
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{classify_installments, classify_overdue};
    use erp_sdk::{Date, Decimal};
    use std::str::FromStr;

    #[test]
    fn overdue_classification_computes_exact_totals_and_highest_level() {
        let today = Date::from_ymd(2026, 11, 25).unwrap();
        let invoices = vec![
            (
                Date::from_ymd(2026, 10, 20).unwrap(),
                Decimal::from_str("250.50").unwrap(),
            ), // 36 days overdue
            (
                Date::from_ymd(2026, 11, 5).unwrap(),
                Decimal::from_str("100.25").unwrap(),
            ), // 20 days overdue
            (
                Date::from_ymd(2026, 12, 10).unwrap(),
                Decimal::from_str("400.00").unwrap(),
            ), // future
        ];
        let levels = vec![(1, 15), (2, 30), (3, 60)];
        let res = classify_overdue(&invoices, today, &levels);
        assert_eq!(res.total_due, Decimal::from_str("750.75").unwrap());
        assert_eq!(res.total_overdue, Decimal::from_str("350.75").unwrap());
        assert_eq!(res.overdue_count, 2);
        assert_eq!(res.max_days_overdue, 36);
        assert_eq!(res.matched_level_id, Some(2));
        assert_eq!(res.status, "in_need_of_action");
    }

    #[test]
    fn overdue_count_counts_each_invoice_once() {
        let today = Date::from_ymd(2026, 11, 25).unwrap();
        let installments = vec![
            (
                7,
                Date::from_ymd(2026, 10, 20).unwrap(),
                Decimal::from_str("10.00").unwrap(),
            ), // 36 days overdue
            (
                7,
                Date::from_ymd(2026, 10, 1).unwrap(),
                Decimal::from_str("20.00").unwrap(),
            ), // 55 days overdue, same invoice
            (
                8,
                Date::from_ymd(2026, 12, 10).unwrap(),
                Decimal::from_str("5.00").unwrap(),
            ), // future
        ];
        let res = classify_installments(installments, today, &[(1, 15), (2, 30)]);
        assert_eq!(res.overdue_count, 1);
        assert_eq!(res.total_overdue, Decimal::from_str("30.00").unwrap());
        assert_eq!(res.max_days_overdue, 55);
        assert_eq!(res.matched_level_id, Some(2));
    }
}
