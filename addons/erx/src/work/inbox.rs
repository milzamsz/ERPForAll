// SPDX-License-Identifier: MIT OR Apache-2.0
//! A case changes only on an explicit scan or a reviewer action. The source
//! rule determines resolution. Loss of access can never resolve a case.
use super::{Rule, Window, Work, authorize_work, rules, text, unavailable};
use erp_sdk::Operation;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use std::collections::{BTreeMap, BTreeSet};

/// No generic user ACL. Read history only after checking the source as the caller.
#[model(name="erx.work.case", description="Operations Inbox Case",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints=[("_occurrence", "UNIQUE(company_id, rule, source_id, occurrence)", "This case already exists. Refresh the inbox.")])]
pub struct WorkCase {
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict",
        readonly
    )]
    pub company_id: Option<RecId>,
    #[field(char, required = true, readonly)]
    pub rule: Option<Arc<str>>,
    #[field(bigint, required = true, readonly)]
    pub source_id: BigInt,
    #[field(integer, required = true, readonly)]
    pub occurrence: i32,
    #[field(many2one, comodel = "res.users", ondelete = "restrict", readonly)]
    pub owner_id: Option<RecId>,
    #[field(bigint, readonly)]
    pub activity_ref: BigInt,
    #[field(json, readonly, required = true)]
    pub history: Option<Json>,
}

#[methods(Work, addon = "erx")]
impl Work {
    #[method]
    #[rpc(effect = write, model)]
    async fn erp_inbox(this: &RecordSet<Work>, tx: &mut Transaction) -> Result<Value> {
        let env = this.env().without_default_overrides();
        tx.savepoint(async move |tx| inbox(tx, &env, None).await)
            .await
    }

    #[method]
    #[rpc(effect = write, model)]
    async fn erp_review_case(
        this: &RecordSet<Work>,
        tx: &mut Transaction,
        case_id: i64,
        action: String,
    ) -> Result<Value> {
        let env = this.env().without_default_overrides();
        if case_id < 1 || !matches!(action.as_str(), "take" | "activity") {
            return Err(unavailable());
        }
        tx.savepoint(async move |tx| inbox(tx, &env, Some((case_id, action.as_str()))).await)
            .await
    }
}

struct Case {
    id: i64,
    occurrence: i32,
    owner: Option<i64>,
    activity: Option<i64>,
    history: Vec<Json>,
}

impl Case {
    fn resolved(&self) -> bool {
        self.history
            .last()
            .is_some_and(|event| event["resolved"] == true)
    }
    fn new(occurrence: i32) -> Self {
        Self {
            id: 0,
            occurrence,
            owner: None,
            activity: None,
            history: Vec::new(),
        }
    }
    fn values(&self) -> RawVals {
        RawVals::new()
            .set_cell("owner_id", self.owner.map_or(Cell::Null, Cell::Id))
            .set_cell(
                "activity_ref",
                self.activity
                    .map_or(Cell::Null, |id| Cell::BigInt(BigInt::from_i64(id))),
            )
            .set_cell("history", Cell::Json(Arc::new(json!(self.history))))
    }
}

async fn inbox(tx: &mut Transaction, env: &Env, action: Option<(i64, &str)>) -> Result<Value> {
    authorize_work(tx, env).await?;
    let window = Window::current(tx, env).await?;
    // Serialize discovery and claims, including the gap before a first occurrence exists.
    tx.query(
        "SELECT pg_advisory_xact_lock(hashtextextended('erx.work.case', $1))",
        &[&window.company],
    )
    .await?;
    tx.flush().await?;
    let now = tx.now().unwrap_or_else(DateTime::now);
    let mut rows = Vec::new();
    let mut handled = action.is_none();
    for rule in rules(&window, env.uid(), now)? {
        if matches!(rule.key, "finance_receivable" | "sale_invoice")
            && rule.available(env, tx).await?
        {
            let cases = scan(tx, env, &window, &rule, action, &mut handled).await?;
            rows.extend(cases);
        }
    }
    if !handled {
        return Err(unavailable());
    }
    Ok(Value::Json(Arc::new(
        json!({"company_id":window.company, "cases":rows}),
    )))
}

async fn scan(
    tx: &mut Transaction,
    env: &Env,
    window: &Window,
    rule: &Rule,
    action: Option<(i64, &str)>,
    handled: &mut bool,
) -> Result<Vec<Json>> {
    let previous = tx
        .query(
            "SELECT id,source_id,occurrence,owner_id,activity_ref,history FROM erx_work_case
        WHERE company_id=$1 AND rule=$2 ORDER BY source_id,occurrence",
            &[&window.company, &rule.key],
        )
        .await?;
    let mut cases = BTreeMap::<i64, Vec<Case>>::new();
    for row in previous {
        let Json::Array(history) = row.get(5) else {
            return Err(Error::invariant("Invalid case history."));
        };
        cases.entry(row.get(1)).or_default().push(Case {
            id: row.get(0),
            occurrence: row.get(2),
            owner: row.get(3),
            activity: row.get(4),
            history,
        });
    }
    let model = env.records(rule.model)?;
    let matches: BTreeSet<_> = model
        .search(tx, &rule.filter)
        .await?
        .ids()
        .into_iter()
        .collect();
    let mut candidates = matches.clone();
    candidates.extend(cases.keys().copied());
    if candidates.is_empty() {
        return Ok(vec![]);
    }
    let visible = model
        .search(
            tx,
            &(Domain::field("company_id")?.eq(window.company)
                & Domain::field("id")?.in_(candidates.into_iter().collect::<Vec<_>>())),
        )
        .await?;
    let receivable = rule.key == "finance_receivable";
    let names = visible.cells(tx, "name").await?;
    let amounts = visible
        .cells(
            tx,
            if receivable {
                "amount_residual"
            } else {
                "amount_total"
            },
        )
        .await?;
    let currencies = visible.related(tx, "currency_id").await?;
    currencies.check_access(tx, Operation::Read).await?;
    let codes: BTreeMap<_, _> = currencies
        .ids()
        .into_iter()
        .zip(currencies.cells(tx, "name").await?)
        .collect();
    let currency_ids = visible.cells(tx, "currency_id").await?;
    let states = visible.cells(tx, "state").await?;
    let statuses = visible
        .cells(
            tx,
            if receivable {
                "payment_state"
            } else {
                "invoice_status"
            },
        )
        .await?;
    let dates = if receivable {
        visible.cells(tx, "invoice_date_due").await?
    } else {
        vec![]
    };
    let store = env.sudo(true).records("erx.work.case")?;
    let now = tx.now().unwrap_or_else(DateTime::now).to_string();
    let mut rows = Vec::new();
    let mut pending = Vec::new();
    for (i, source) in visible.ids().into_iter().enumerate() {
        let active = matches.contains(&source);
        let history = cases.entry(source).or_default();
        if active && history.last().is_none_or(Case::resolved) {
            history.push(Case::new(
                i32::try_from(history.len() + 1)
                    .map_err(|_| Error::invariant("Too many occurrences."))?,
            ));
        }
        let Some(current) = history.last_mut() else {
            continue;
        };
        // An invoice can lose its posted number when it returns to draft.
        // Its persistent record ID still identifies the source of earlier cases.
        let fallback;
        let name = match &names[i] {
            Cell::Str(name) if !name.is_empty() => name.as_ref(),
            Cell::Null | Cell::Str(_) if receivable => {
                fallback = format!("{} #{source}", text(("Invoice", "Faktur"), env.lang()));
                &fallback
            }
            _ => return Err(Error::invariant("Missing case source name.")),
        };
        let (Cell::Decimal(amount), Cell::Id(currency), Cell::Str(state), Cell::Str(status)) =
            (&amounts[i], &currency_ids[i], &states[i], &statuses[i])
        else {
            return Err(Error::invariant("Incomplete case evidence."));
        };
        let Some(Cell::Str(code)) = codes.get(currency) else {
            return Err(Error::invariant("Unknown currency."));
        };
        let due = match dates.get(i) {
            Some(Cell::Date(d)) => Some(d.to_string()),
            _ => None,
        };
        if let Some((id, operation)) = action
            && current.id == id
            && active
        {
            let document = model.browse([source])?;
            document.check_access(tx, Operation::Write).await?;
            document.lock_for_update(tx, false).await?;
            tx.invalidate_records(&document, None).await?;
            if document.filtered_domain(tx, &rule.filter).await?.is_empty() {
                return Err(unavailable());
            }
            match operation {
                "take" if current.owner.is_none_or(|owner| owner == env.uid()) => {
                    current.owner = Some(env.uid())
                }
                "activity" if current.owner == Some(env.uid()) => {
                    if current.activity.is_none() {
                        current.activity = Some(
                            crate::follow_up(
                                tx,
                                env,
                                rule.model,
                                source,
                                window.today,
                                text(rule.name, env.lang()),
                                text(rule.hint, env.lang()),
                            )
                            .await?,
                        );
                    }
                }
                _ => {
                    return Err(Error::user(
                        "Only the assigned reviewer can follow up. Refresh the inbox.",
                    ));
                }
            }
            *handled = true;
        }
        let mut event = json!({"resolved":!active, "status":status.as_ref(), "state":state.as_ref(),
            "amount":amount.to_string(),"currency":code.as_ref(),"due":due,
            "assigned":current.owner.is_some(),"scheduled":current.activity.is_some()});
        if !current.resolved()
            && current.history.last().is_none_or(|last| {
                event
                    .as_object()
                    .is_some_and(|fields| fields.iter().any(|(key, v)| last[key] != *v))
            })
        {
            event["at"] = json!(now);
            current.history.push(event);
            if current.id == 0 {
                pending.push(
                    current
                        .values()
                        .set_cell("company_id", Cell::Id(window.company))
                        .set_cell("rule", Cell::Str(rule.key.into()))
                        .set_cell("source_id", Cell::BigInt(BigInt::from_i64(source)))
                        .set_cell("occurrence", Cell::Int(current.occurrence)),
                );
            } else {
                store
                    .browse([current.id])?
                    .write(tx, current.values())
                    .await?;
            }
        }
        for case in history.iter() {
            let bucket = if case.resolved() {
                "resolved"
            } else if case.owner.is_some() {
                "review"
            } else {
                "attention"
            };
            rows.push(json!({"id":case.id,"source":source,"name":name,"model":rule.model,
                "rule":text(rule.name,env.lang()),"hint":text(rule.hint,env.lang()),"occurrence":case.occurrence,
                "bucket":bucket,"mine":case.owner==Some(env.uid()),"owner":case.owner,"history":case.history}));
        }
    }
    if !pending.is_empty() {
        let created = store.create(tx, pending).await?;
        for (row, id) in rows.iter_mut().filter(|r| r["id"] == 0).zip(created.ids()) {
            row["id"] = json!(id);
        }
    }
    let owners = rows
        .iter()
        .filter_map(|r| r["owner"].as_i64())
        .collect::<BTreeSet<_>>();
    if !owners.is_empty() {
        let users = env
            .records("res.users")?
            .browse(owners)?
            .filtered_access(tx, Operation::Read)
            .await?;
        let labels: BTreeMap<_, _> = users
            .ids()
            .into_iter()
            .zip(users.cells(tx, "display_name").await?)
            .collect();
        for row in &mut rows {
            row["owner"] = match row["owner"].as_i64().and_then(|id| labels.get(&id)) {
                Some(Cell::Str(name)) => json!(name.as_ref()),
                _ => Json::Null,
            };
        }
    }
    Ok(rows)
}
