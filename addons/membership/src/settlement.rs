// SPDX-License-Identifier: MIT OR Apache-2.0
//! One clearing item for every financial event. Finance posts both companies in one transaction.
use crate::{
    ledger::*,
    models::{PostSettlements, Settlement},
};
use erp_sdk::prelude::*;
use erp_sdk::{Command, Operation};

/// Settlements posted by one click, each with up to two journal entries.
const BATCH: u64 = 200;

pub(crate) async fn record(tx: &mut Transaction, entry: &Records, program: &Records) -> Result<()> {
    let amount = num(tx, entry, "settlement_value").await?;
    if amount.is_zero() {
        return Ok(());
    }
    let vals = RawVals::new()
        .set_cell("entry_id", Cell::Id(entry.int()?))
        .set_cell("name", entry.cell(tx, "name").await?)
        .set_cell("program_id", Cell::Id(program.int()?))
        .set_cell("company_id", entry.cell(tx, "company_id").await?)
        .set_cell("currency_id", program.cell(tx, "currency_id").await?)
        .set_cell("date", entry.cell(tx, "date").await?)
        .set_cell("amount", Cell::Decimal(amount));
    entry
        .env()
        .records("membership.settlement")?
        .create(tx, vec![vals])
        .await?;
    Ok(())
}

pub(crate) async fn profile(
    tx: &mut Transaction,
    env: &Env,
    program: i64,
    company: i64,
) -> Result<Records> {
    let rows = env
        .records("membership.finance")?
        .search(
            tx,
            &(Domain::field("program_id")?.eq(program) & Domain::field("company_id")?.eq(company)),
        )
        .await?;
    if rows.is_empty() {
        return Err(Error::validation(
            "Configure the program's accounting and gift delivery for this company.",
        ));
    }
    rows.ensure_one()?;
    Ok(rows)
}
struct Posting {
    company: i64,
    debit: i64,
    credit: i64,
    counterpart: Option<i64>,
    intercompany_debit: bool,
}
async fn post(
    tx: &mut Transaction,
    profile: &Records,
    settlement: &Records,
    leg: Posting,
) -> Result<i64> {
    let env = profile
        .env()
        .with_context_replaced(erp_sdk::Context::new().with_company_id(leg.company))
        .without_default_overrides();
    let amount = num(tx, settlement, "amount").await?.abs();
    let currency = id(tx, settlement, "currency_id").await?;
    let journal = id(tx, profile, "journal_id").await?;
    let journal_rec = env.records("account.journal")?.browse([journal])?;
    if id(tx, &journal_rec, "company_id").await? != leg.company {
        return Err(Error::validation(
            "Settlement journal belongs to another company.",
        ));
    }
    let date = settlement.cell(tx, "date").await?;
    let reference = settlement.cell(tx, "name").await?;
    let partner = if let Some(co) = leg.counterpart {
        env.records("res.company")?
            .browse([co])?
            .sudo(true)
            .cell(tx, "partner_id")
            .await?
    } else {
        Cell::Null
    };
    if leg.debit == leg.credit {
        return Err(Error::validation("Choose distinct settlement accounts."));
    }
    let line = |account: i64, value: Decimal, is_counterparty: bool| {
        let mut row = RawVals::new()
            .set_cell("account_id", Cell::Id(account))
            .set_cell("currency_id", Cell::Id(currency))
            .set_cell("amount_currency", Cell::Decimal(value))
            .set_cell("balance", Cell::Decimal(value))
            .set_cell("name", reference.clone());
        if is_counterparty {
            row = row
                .set_cell("partner_id", partner.clone())
                .set_cell("date_maturity", date.clone());
        }
        Command::create(row)
    };
    let move_ = env
        .records("account.move")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("company_id", Cell::Id(leg.company))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("currency_id", Cell::Id(currency))
                    .set_cell("date", date.clone())
                    .set_cell("ref", reference.clone())
                    .set_cell("move_type", Cell::Str("entry".into()))
                    .set_commands(
                        "line_ids",
                        vec![
                            line(leg.debit, amount, leg.intercompany_debit),
                            line(leg.credit, -amount, !leg.intercompany_debit),
                        ],
                    ),
            ],
        )
        .await?;
    let () = move_.call(tx, "_post_generated", ()).await?;
    move_.int()
}
#[methods(Settlement, addon = "membership")]
impl Settlement {
    // A network settlement belongs to the store, while its operator leg belongs to the
    // company running the program. The participant leg retains the standard company check.
    #[constrains("operator_move_id", "program_id")]
    async fn _check_operator_move_company(
        this: &RecordSet<Settlement>,
        tx: &mut Transaction,
    ) -> Result<()> {
        for settlement in this.as_records().iter() {
            let operator_move = settlement.related(tx, "operator_move_id").await?;
            if operator_move.is_empty() {
                continue;
            }
            let program = settlement.related(tx, "program_id").await?;
            if id(tx, &operator_move, "company_id").await? != id(tx, &program, "manager_id").await?
            {
                return Err(Error::validation(
                    "The operator journal entry must belong to the membership program operator.",
                ));
            }
        }
        Ok(())
    }

    #[method]
    #[rpc(effect=write)]
    async fn action_post(this: &RecordSet<Settlement>, tx: &mut Transaction) -> Result<()> {
        let env = this.env();
        if !env.su()
            && (!tx.has_group(env, "membership.group_member_manager").await?
                || !tx.has_group(env, "account.group_account_manager").await?)
        {
            return Err(Error::access(
                "Posting requires membership and accounting manager rights.",
            ));
        }
        for row in this.as_records().iter() {
            row.check_access(tx, Operation::Read).await?;
            row.lock_for_update(tx, true).await?;
            if !row.cell(tx, "operator_move_id").await?.is_null() {
                continue;
            }
            let prog = row.related(tx, "program_id").await?;
            let co = id(tx, &row, "company_id").await?;
            let operator = id(tx, &prog, "manager_id").await?;
            let op_env = env.with_company(operator)?;
            let owner = profile(tx, &op_env, prog.int()?, operator).await?;
            let branch_env = env.with_company(co)?;
            let participant = profile(tx, &branch_env, prog.int()?, co).await?;
            let positive = num(tx, &row, "amount").await? > Decimal::ZERO;
            let entry = row.related(tx, "entry_id").await?;
            let kind = entry.cell(tx, "kind").await?;
            let operator_account = if kind == Cell::Str("refund_expiry".into()) {
                "breakage_id"
            } else {
                "liability_id"
            };
            let liability = id(tx, &owner, operator_account).await?;
            let counterpart_account = match kind {
                Cell::Str(kind) => match kind.as_ref() {
                    "refund_voucher" | "voucher_restore" | "voucher_spend" => "voucher_clearing_id",
                    "expiry" | "voucher_expiry" => "breakage_id",
                    "earn" | "refund" | "refund_expiry" | "reward" | "reward_cancel" => {
                        "benefit_id"
                    }
                    _ => return Err(Error::validation("Unknown settlement event.")),
                },
                _ => return Err(Error::invariant("Settlement has no event kind.")),
            };
            let (op_move, participant_move) = if co == operator {
                let expense = id(tx, &owner, counterpart_account).await?;
                let (dr, cr) = if positive {
                    (expense, liability)
                } else {
                    (liability, expense)
                };
                let posted = post(
                    tx,
                    &owner,
                    &row,
                    Posting {
                        company: operator,
                        debit: dr,
                        credit: cr,
                        counterpart: None,
                        intercompany_debit: false,
                    },
                )
                .await?;
                (posted, posted)
            } else {
                let local_clear = id(
                    tx,
                    &participant,
                    if positive {
                        "payable_id"
                    } else {
                        "receivable_id"
                    },
                )
                .await?;
                let hub_clear = id(
                    tx,
                    &owner,
                    if positive {
                        "receivable_id"
                    } else {
                        "payable_id"
                    },
                )
                .await?;
                let local_benefit = id(tx, &participant, counterpart_account).await?;
                let (ld, lc, hd, hc) = if positive {
                    (local_benefit, local_clear, hub_clear, liability)
                } else {
                    (local_clear, local_benefit, liability, hub_clear)
                };
                let local = post(
                    tx,
                    &participant,
                    &row,
                    Posting {
                        company: co,
                        debit: ld,
                        credit: lc,
                        counterpart: Some(operator),
                        intercompany_debit: !positive,
                    },
                )
                .await?;
                let hub = post(
                    tx,
                    &owner,
                    &row,
                    Posting {
                        company: operator,
                        debit: hd,
                        credit: hc,
                        counterpart: Some(co),
                        intercompany_debit: positive,
                    },
                )
                .await?;
                (hub, local)
            };
            row.with_env(elevated(env))
                .write(
                    tx,
                    RawVals::new()
                        .set_cell("operator_move_id", Cell::Id(op_move))
                        .set_cell("participant_move_id", Cell::Id(participant_move)),
                )
                .await?;
        }
        Ok(())
    }
}
#[methods(PostSettlements, addon = "membership")]
impl PostSettlements {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<PostSettlements>,
        tx: &mut Transaction,
        fields: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let wants = |name: &str| fields.iter().any(|field| field == name);
        let (company, date) = (wants("company_id"), wants("date_to"));
        let mut vals: erp_sdk::ValueMap = sup.call(tx, this.as_records(), (fields,)).await?;
        if company && let Some(id) = this.env().company_id()? {
            vals.entry("company_id".into()).or_insert(Value::Int(id));
        }
        if date {
            let now = tx.now().unwrap_or_else(DateTime::now);
            let today = Date::context_today_at(this.env().tz(), now)?;
            vals.entry("date_to".into()).or_insert(Value::Date(today));
        }
        Ok(vals)
    }
    /// Post the oldest pending settlements of one company up to a date.
    #[method]
    #[rpc(effect=write)]
    async fn action_post_pending(
        this: &RecordSet<PostSettlements>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let wizard = this.as_records();
        wizard.ensure_one()?;
        wizard.check_access(tx, Operation::Write).await?;
        let Cell::Date(until) = wizard.cell(tx, "date_to").await? else {
            return Err(Error::validation("Choose the last settlement date."));
        };
        let mut due = Domain::field("operator_move_id")?.eq(false)
            & Domain::field("company_id")?.eq(id(tx, wizard, "company_id").await?)
            & Domain::field("date")?.le(until.to_string());
        if let Cell::Id(program) = wizard.cell(tx, "program_id").await? {
            due = due & Domain::field("program_id")?.eq(program);
        }
        let settlements = this.env().records("membership.settlement")?;
        let waiting = settlements.search_count(tx, &due, None).await?;
        let batch = settlements
            .search_with(
                tx,
                &due,
                &erp_sdk::SearchOptions::new().order("date, id").limit(BATCH),
            )
            .await?;
        batch.call::<_, ()>(tx, "action_post", ()).await?;
        let posted = batch.len() as u64;
        let mut params = erp_sdk::serde_json::json!({
            "type": "success", "title": "Settlements",
            "message": format!("Posted: {posted}. Still waiting up to {until}: {}.", waiting - posted),
        });
        // The dialog stays open while there is more to post.
        if waiting == posted {
            params["next"] = erp_sdk::serde_json::json!({"type": "ir.actions.act_window_close"});
        }
        Ok(Value::Json(Arc::new(erp_sdk::serde_json::json!({
            "type": "ir.actions.client", "tag": "display_notification", "params": params
        }))))
    }
}
