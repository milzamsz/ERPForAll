// SPDX-License-Identifier: MIT OR Apache-2.0
//! Live eligibility and coverage for sent quotations. Both preview and execution
//! use this selection and the caller's read rules.
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const PAGE: usize = 100;
const RELATED_LIMIT: u64 = 2_000;
pub(super) const DAYS_AHEAD: i32 = 6;

#[cfg(test)]
mod tests;

pub(super) struct Window {
    pub company: i64,
    pub today: Date,
}

pub(super) struct Receipt {
    pub id: i64,
    pub activity: i64,
    revision: Arc<str>,
    pub deadline: Date,
}

pub(super) struct Quotation {
    pub id: i64,
    pub name: Arc<str>,
    pub expiry: Date,
    pub revision: String,
    pub receipt: Option<Receipt>,
    private_receipt: bool,
    task: Option<Task>,
}

#[derive(Clone, Copy)]
struct Task {
    id: i64,
    due: Date,
    active: bool,
    done: Option<Date>,
}

impl Quotation {
    pub fn priority(&self, today: Date) -> &'static str {
        if self.expiry == today {
            "today"
        } else {
            "upcoming"
        }
    }

    pub(super) fn status(&self) -> &'static str {
        match self.task {
            Some(t) if t.active => "scheduled",
            Some(_) => "completed",
            None if self.receipt.is_some() || self.private_receipt => "recorded",
            None => "ready",
        }
    }

    fn deadline(&self, today: Date) -> Date {
        self.task
            .map(|t| t.due)
            .or_else(|| self.receipt.as_ref().map(|r| r.deadline))
            .unwrap_or(today)
    }

    fn validate_review(&self, revision: &str) -> Result<()> {
        if self.revision != revision || self.private_receipt {
            return Err(stale());
        }
        match &self.receipt {
            Some(r) if r.revision.as_ref() != revision => Err(stale()),
            None if self.task.is_some() => Err(stale()),
            _ => Ok(()),
        }
    }

    fn consider(&mut self, task: Task) {
        // A manual task also covers the quotation. Retain the earliest open
        // deadline, otherwise the most recent completion in this expiry window.
        if task.active {
            if self.task.is_none_or(|t| !t.active || task.due < t.due) {
                self.task = Some(task);
            }
        } else if task.done.is_some_and(|day| {
            self.receipt.as_ref().is_some_and(|r| r.activity == task.id)
                || (day.days() >= self.expiry.days() - DAYS_AHEAD && day <= self.expiry)
        }) && self.task.is_none_or(|t| !t.active && task.done > t.done)
        {
            self.task = Some(task);
        }
    }
}

fn stale() -> Error {
    Error::validation(
        "This quotation or its follow-up has changed. Refresh the queue and review it again.",
    )
}

impl Window {
    pub async fn current(tx: &mut Transaction, env: &Env) -> Result<Self> {
        Ok(Self::calendar(tx, env, env.tz()).await?.0)
    }

    pub(super) async fn calendar(
        tx: &mut Transaction,
        env: &Env,
        fallback_zone: &str,
    ) -> Result<(Self, Arc<str>)> {
        let company = env
            .company_id()?
            .ok_or_else(|| Error::validation("Select a company."))?;
        let user_zone = env
            .records("res.users")?
            .browse([env.uid()])?
            .cell(tx, "tz")
            .await?;
        let zone = match user_zone {
            Cell::Str(s) if !s.is_empty() => s,
            Cell::Null | Cell::Str(_) => Arc::from(fallback_zone),
            _ => return Err(Error::invariant("Invalid user time zone.")),
        };
        let today = Date::context_today_at(&zone, tx.now().unwrap_or_else(DateTime::now))?;
        Ok((Self { company, today }, zone))
    }

    pub(super) fn through(&self) -> Date {
        Date::from_days(self.today.days() + DAYS_AHEAD)
    }

    pub(super) fn eligible(&self, env: &Env) -> Result<Domain> {
        Ok(Domain::field("company_id")?.eq(self.company)
            & Domain::field("user_id")?.eq(env.uid())
            & Domain::field("state")?.eq("sent")
            & Domain::field("validity_date")?.ge(self.today.to_string()))
    }

    // Only ask about exact cycles read through the current owner's quotation rules.
    // Reassigning a quote cannot reset its unique cycle, even if the activity was removed.
    // Return only membership in that set, never another user's receipt or activity.
    pub(super) async fn recorded(
        &self,
        tx: &mut Transaction,
        ids: &[i64],
        dates: &[Date],
    ) -> Result<BTreeSet<i64>> {
        if ids.is_empty() {
            return Ok(BTreeSet::new());
        }
        let rows = tx
            .query(
                "SELECT q.id FROM unnest($1::bigint[], $2::date[]) AS q(id, expiry) \
             WHERE EXISTS (SELECT 1 FROM erx_execution e WHERE e.company_id=$3 \
                 AND e.order_id=q.id AND e.validity_date=q.expiry)",
                &[&ids, &dates, &self.company],
            )
            .await?;
        Ok(rows.iter().map(|row| row.get(0)).collect())
    }

    pub async fn preview(&self, tx: &mut Transaction, env: &Env) -> Result<Value> {
        let (quotes, document_count) = self.load(tx, env, None).await?;
        let mut rows = Vec::with_capacity(quotes.len());
        for (index, q) in quotes.iter().enumerate() {
            rows.push(json!({
                "order_id":q.id,"name":q.name.as_ref(),"validity_date":q.expiry.to_string(),
                "source_revision":q.revision,"priority":q.priority(self.today),"status":q.status(),
                "priority_rank":index + 1,
                "date_deadline":q.deadline(self.today).to_string(),
                "activity_ref":q.task.map(|t|t.id).or_else(||q.receipt.as_ref().map(|r|r.activity))
            }));
        }
        let count = |status: &str| quotes.iter().filter(|q| q.status() == status).count();
        Ok(Value::Json(Arc::new(json!({
            "from_date":self.today.to_string(),"through_date":self.through().to_string(),
            "document_count":document_count,"truncated":document_count > PAGE as u64,
            "total":quotes.len(),"ready":count("ready"),
            "scheduled":count("scheduled"),"completed":count("completed"),
            "recorded":count("recorded"),"rows":rows
        }))))
    }

    pub async fn review(
        &self,
        tx: &mut Transaction,
        env: &Env,
        id: i64,
        revision: &str,
    ) -> Result<Quotation> {
        let quote = self.selected(tx, env, id).await?.ok_or_else(stale)?;
        quote.validate_review(revision)?;
        Ok(quote)
    }

    pub(super) async fn selected(
        &self,
        tx: &mut Transaction,
        env: &Env,
        id: i64,
    ) -> Result<Option<Quotation>> {
        Ok(self.load(tx, env, Some(id)).await?.0.pop())
    }

    async fn load(
        &self,
        tx: &mut Transaction,
        env: &Env,
        selected: Option<i64>,
    ) -> Result<(Vec<Quotation>, u64)> {
        let mut domain =
            self.eligible(env)? & Domain::field("validity_date")?.le(self.through().to_string());
        if let Some(id) = selected {
            domain = domain & Domain::field("id")?.eq(id);
        }
        let sales = env.records("sale.order")?;
        let orders = sales
            .search_with(
                tx,
                &domain,
                &SearchOptions::new()
                    .order("validity_date asc, id asc")
                    .limit(PAGE as u64 + 1),
            )
            .await?;
        let ids = orders.ids();
        if ids.is_empty() {
            return Ok((vec![], 0));
        }
        // Count through the same eligibility and record rules only on overflow.
        // The page, its status counts and the activity lookup remain bounded.
        let document_count = if ids.len() > PAGE {
            sales.search_count(tx, &domain, None).await?
        } else {
            ids.len() as u64
        };
        let names = orders.cells(tx, "name").await?;
        let dates = orders.cells(tx, "validity_date").await?;
        let stamps = orders.cells(tx, "write_date").await?;
        let mut quotes = Vec::new();
        let mut positions = BTreeMap::new();
        for (i, &id) in ids.iter().take(PAGE).enumerate() {
            let (Cell::Str(name), Cell::Date(expiry), Cell::DateTime(stamp)) =
                (&names[i], &dates[i], &stamps[i])
            else {
                return Err(Error::invariant(
                    "Missing quotation reference, expiry or revision.",
                ));
            };
            positions.insert(id, i);
            quotes.push(Quotation {
                id,
                name: name.clone(),
                expiry: *expiry,
                revision: format!(
                    "{}-{}-{}-{}-{}-{}",
                    self.company,
                    env.uid(),
                    id,
                    self.today.days(),
                    expiry.days(),
                    stamp.micros()
                ),
                task: None,
                receipt: None,
                private_receipt: false,
            });
        }
        self.receipts(tx, env, &positions, &mut quotes).await?;
        let (ids_to_check, dates): (Vec<_>, Vec<_>) = quotes
            .iter()
            .filter(|q| q.receipt.is_none())
            .map(|q| (q.id, q.expiry))
            .unzip();
        for id in self.recorded(tx, &ids_to_check, &dates).await? {
            quotes[positions[&id]].private_receipt = true;
        }
        self.activities(tx, env, &positions, &mut quotes).await?;
        Ok((quotes, document_count))
    }

    async fn receipts(
        &self,
        tx: &mut Transaction,
        env: &Env,
        positions: &BTreeMap<i64, usize>,
        quotes: &mut [Quotation],
    ) -> Result<()> {
        let validity = Domain::field("validity_date")?;
        let domain = Domain::field("company_id")?.eq(self.company)
            & Domain::field("user_id")?.eq(env.uid())
            & Domain::field("order_id")?.in_(positions.keys().copied().collect::<Vec<_>>())
            & validity.ge(self.today.to_string())
            & validity.le(self.through().to_string());
        let records = env.records("erx.execution")?.search(tx, &domain).await?;
        let orders = records.cells(tx, "order_id").await?;
        let dates = records.cells(tx, "validity_date").await?;
        let refs = records.cells(tx, "activity_ref").await?;
        let revisions = records.cells(tx, "source_revision").await?;
        let deadlines = records.cells(tx, "date_deadline").await?;
        for (i, id) in records.ids().into_iter().enumerate() {
            let (
                Cell::Id(order),
                Cell::Date(date),
                Cell::BigInt(activity),
                Cell::Str(revision),
                Cell::Date(deadline),
            ) = (
                &orders[i],
                &dates[i],
                &refs[i],
                &revisions[i],
                &deadlines[i],
            )
            else {
                return Err(Error::invariant("Invalid quotation follow-up receipt."));
            };
            let q = &mut quotes[positions[order]];
            if *date == q.expiry {
                q.receipt = Some(Receipt {
                    id,
                    activity: activity.get(),
                    revision: revision.clone(),
                    deadline: *deadline,
                });
            }
        }
        Ok(())
    }

    async fn activities(
        &self,
        tx: &mut Transaction,
        env: &Env,
        positions: &BTreeMap<i64, usize>,
        quotes: &mut [Quotation],
    ) -> Result<()> {
        // Mail archives in UTC. A task from the first local day may already
        // be completed on the preceding UTC date. Its receipt ties it to this cycle.
        let earliest = Date::from_days(self.today.days() - DAYS_AHEAD - 1);
        let domain = Domain::field("res_model")?.eq("sale.order")
            & Domain::field("res_id")?.in_(positions.keys().copied().collect::<Vec<_>>())
            & (Domain::field("active")?.eq(true)
                | Domain::field("date_done")?.ge(earliest.to_string()));
        let records = env
            .with_context([("active_test", Value::Bool(false))])
            .records("mail.activity")?
            .search_with(
                tx,
                &domain,
                &SearchOptions::new()
                    .order("id asc")
                    .limit(RELATED_LIMIT + 1),
            )
            .await?;
        let ids = records.ids();
        if ids.len() as u64 > RELATED_LIMIT {
            return Err(Error::user(
                "Too many activities to verify this queue. Review the quotations individually.",
            ));
        }
        let orders = records.cells(tx, "res_id").await?;
        let active = records.cells(tx, "active").await?;
        let deadlines = records.cells(tx, "date_deadline").await?;
        let completed = records.cells(tx, "date_done").await?;
        for (i, id) in ids.into_iter().enumerate() {
            let (Cell::Id(order), Cell::Bool(active), Cell::Date(due)) =
                (&orders[i], &active[i], &deadlines[i])
            else {
                return Err(Error::invariant("Invalid quotation activity."));
            };
            let done = match completed[i] {
                Cell::Date(day) => Some(day),
                Cell::Null => None,
                _ => return Err(Error::invariant("Invalid activity completion date.")),
            };
            quotes[positions[order]].consider(Task {
                id,
                active: *active,
                due: *due,
                done,
            });
        }
        Ok(())
    }
}
