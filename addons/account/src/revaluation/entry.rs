// SPDX-License-Identifier: MIT OR Apache-2.0
//! The journal entries of a revaluation run.

use std::collections::BTreeMap;

use erp_sdk::prelude::*;

use super::items::{Key, Valued};
use super::{Header, db};
use crate::fiscal::calendar::next_day;
use crate::moves::post::{
    account_names, first_open_date, post_generated_moves, post_moves, reverse_move_with_options,
    strip_default_context,
};

/// Refuses a date before the reversal of an earlier run: both differences would stand at once.
/// The reversal is normally on the next day, but a lock can move it further.
pub(super) async fn refuse_overlap(tx: &mut Transaction, company: i64, date: Date) -> Result<()> {
    let rows = tx
        .query(
            "SELECT r.date, m.date FROM account_currency_revaluation r \
             JOIN account_move m ON m.id = r.reversal_move_id \
             WHERE r.company_id = $1 AND r.state = 'posted' AND r.date < $2 AND m.date > $2 \
             ORDER BY r.date LIMIT 1",
            &[&company, &date],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(());
    };
    let (earlier, reversed): (Date, Date) =
        (row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?);
    Err(Error::user(format!(
        "The currency revaluation of {earlier} is reversed on {reversed}, after {date}. Its \
         difference would count twice. Cancel that revaluation first."
    )))
}

/// Where a company posts its revaluations: from the company or its nearest parent that sets it.
struct Settings {
    journal: i64,
    gain: Option<i64>,
    loss: Option<i64>,
    receivable: Option<i64>,
    payable: Option<i64>,
    bank: Option<i64>,
}

async fn settings(tx: &mut Transaction, company: i64) -> Result<Settings> {
    let nearest = |column: &str| {
        format!(
            "(SELECT a.{column}::int8 FROM res_company a WHERE a.{column} IS NOT NULL \
              AND starts_with(c.parent_path, a.parent_path) \
              ORDER BY length(a.parent_path) DESC LIMIT 1)"
        )
    };
    let columns = [
        "currency_exchange_journal_id",
        "unrealised_exchange_gain_account_id",
        "unrealised_exchange_loss_account_id",
        "receivable_revaluation_account_id",
        "payable_revaluation_account_id",
        "bank_revaluation_account_id",
    ]
    .map(nearest)
    .join(", ");
    let rows = tx
        .query(
            &format!("SELECT {columns} FROM res_company c WHERE c.id = $1"),
            &[&company],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::missing("The company of the revaluation no longer exists."))?;
    let get = |index: usize| row.try_get::<_, Option<i64>>(index).map_err(db);
    Ok(Settings {
        journal: get(0)?.ok_or_else(|| missing("exchange difference journal"))?,
        gain: get(1)?,
        loss: get(2)?,
        receivable: get(3)?,
        payable: get(4)?,
        bank: get(5)?,
    })
}

fn missing(what: &str) -> Error {
    Error::user(format!(
        "Set the {what} of the company in the accounting settings before posting a currency \
         revaluation."
    ))
}

/// An account of the ledger as the entry needs it.
struct Account {
    name: String,
    kind: String,
    group: String,
    own: Option<i64>,
}

async fn accounts(tx: &mut Transaction, env: &Env, ids: &[i64]) -> Result<BTreeMap<i64, Account>> {
    let names = account_names(tx, env, &ids.iter().copied().collect()).await?;
    let rows = tx
        .query(
            "SELECT id::int8, account_type::text, internal_group::text, \
                    revaluation_account_id::int8 \
             FROM account_account WHERE id = ANY($1::int8[])",
            &[&ids],
        )
        .await?;
    rows.iter()
        .map(|row| {
            let id: i64 = row.try_get(0).map_err(db)?;
            Ok((
                id,
                Account {
                    name: names.get(&id).cloned().unwrap_or_else(|| id.to_string()),
                    kind: row.try_get(1).map_err(db)?,
                    group: row.try_get(2).map_err(db)?,
                    own: row.try_get(3).map_err(db)?,
                },
            ))
        })
        .collect()
}

/// Posts the difference of the included balances on the period end and its reversal on the next
/// day; returns both entries.
///
/// # Errors
///
/// `UserError` for a missing setting, an unsuitable account, a locked period end or a run without
/// a difference.
pub(super) async fn post(
    tx: &mut Transaction,
    env: &Env,
    header: &Header,
    lines: &BTreeMap<Key, (Valued, bool)>,
) -> Result<(i64, i64)> {
    // One item per account and currency; the partners stay on the run.
    let mut differences: BTreeMap<(i64, i64), Decimal> = BTreeMap::new();
    let (mut gain, mut loss) = (Decimal::ZERO, Decimal::ZERO);
    for (key, (value, included)) in lines {
        let difference = value.closing - value.booked;
        if !included || difference.is_zero() {
            continue;
        }
        *differences.entry((key.0, key.2)).or_default() += difference;
        if difference > Decimal::ZERO {
            gain += difference;
        } else {
            loss -= difference;
        }
    }
    if gain.is_zero() && loss.is_zero() {
        return Err(Error::user(
            "There is no difference to post: no included balance has another value at the \
             closing rate.",
        ));
    }
    let settings = settings(tx, header.company).await?;
    let gain_account = settings
        .gain
        .ok_or_else(|| missing("unrealised exchange gain account"))?;
    let loss_account = settings
        .loss
        .ok_or_else(|| missing("unrealised exchange loss account"))?;
    if gain_account == loss_account {
        return Err(Error::user(
            "Set two different accounts for unrealised exchange gains and losses in the \
             accounting settings.",
        ));
    }
    let sources: Vec<i64> = differences.keys().map(|(account, _)| *account).collect();
    let source = accounts(tx, env, &sources).await?;
    let mut items: Vec<(i64, Decimal, String)> = Vec::new();
    for ((account, currency), difference) in &differences {
        if difference.is_zero() {
            continue;
        }
        let account = source
            .get(account)
            .ok_or_else(|| Error::invariant("An account of the revaluation was not read."))?;
        let (default, label) = match account.kind.as_str() {
            "asset_receivable" => (settings.receivable, "receivable revaluation account"),
            "liability_payable" => (settings.payable, "payable revaluation account"),
            _ => (settings.bank, "bank revaluation account"),
        };
        let target = account.own.or(default).ok_or_else(|| missing(label))?;
        let code = lines_currency(tx, *currency).await?;
        items.push((
            target,
            *difference,
            format!("Revaluation of {} in {code}", account.name),
        ));
    }
    let label = format!("Currency revaluation at {}", header.date);
    check_targets(tx, env, &items, &[gain_account, loss_account]).await?;
    for (account, balance) in [(gain_account, -gain), (loss_account, loss)] {
        if !balance.is_zero() {
            items.push((account, balance, label.clone()));
        }
    }
    let entry = create(tx, env, header, settings.journal, &label, items).await?;
    let clean = strip_default_context(env).with_company(header.company)?;
    let moves = clean.records("account.move")?;
    Box::pin(post_moves(tx, &moves.browse([entry])?)).await?;
    require_date(tx, entry, header.date, "post").await?;
    // nobody chooses this date: a lock moves the reversal to the first open one
    let reversed_on = first_open_date(tx, &clean, header.company, next_day(header.date)).await?;
    let reversal = Box::pin(reverse_move_with_options(
        tx,
        &moves.browse([entry])?,
        Some(reversed_on),
        None,
        Some("start of the next period"),
    ))
    .await?;
    Box::pin(post_generated_moves(tx, &moves.browse([reversal])?)).await?;
    Ok((entry, reversal))
}

async fn lines_currency(tx: &mut Transaction, id: i64) -> Result<String> {
    tx.query("SELECT name::text FROM res_currency WHERE id = $1", &[&id])
        .await?
        .first()
        .ok_or_else(|| Error::missing("A currency of the revaluation no longer exists."))?
        .try_get(0)
        .map_err(db)
}

/// A revaluation account on a control or bank account would change what the run must leave alone,
/// and the result belongs in profit or loss.
async fn check_targets(
    tx: &mut Transaction,
    env: &Env,
    items: &[(i64, Decimal, String)],
    results: &[i64],
) -> Result<()> {
    let ids: Vec<i64> = items
        .iter()
        .map(|(id, ..)| *id)
        .chain(results.iter().copied())
        .collect();
    let found = accounts(tx, env, &ids).await?;
    for (id, ..) in items {
        let account = found
            .get(id)
            .ok_or_else(|| Error::missing("A revaluation account no longer exists."))?;
        let control = matches!(
            account.kind.as_str(),
            "asset_receivable" | "liability_payable" | "asset_cash" | "liability_credit_card"
        );
        if control || !matches!(account.group.as_str(), "asset" | "liability") {
            return Err(Error::user(format!(
                "{} cannot be a revaluation account. Choose an asset or liability account that is \
                 not a receivable, payable, bank or credit card account.",
                account.name
            )));
        }
    }
    for id in results {
        let account = found
            .get(id)
            .ok_or_else(|| Error::missing("An unrealised exchange account no longer exists."))?;
        if !matches!(account.group.as_str(), "income" | "expense") {
            return Err(Error::user(format!(
                "{} cannot take an unrealised exchange result. Choose an income or expense \
                 account.",
                account.name
            )));
        }
    }
    Ok(())
}

async fn create(
    tx: &mut Transaction,
    env: &Env,
    header: &Header,
    journal: i64,
    label: &str,
    items: Vec<(i64, Decimal, String)>,
) -> Result<i64> {
    let home: i64 = tx
        .query(
            "SELECT currency_id::int8 FROM res_company WHERE id = $1",
            &[&header.company],
        )
        .await?
        .first()
        .ok_or_else(|| Error::missing("The company of the revaluation no longer exists."))?
        .try_get(0)
        .map_err(db)?;
    let clean = strip_default_context(env).with_company(header.company)?;
    let entry = crate::moves::unchecked(&clean.records("account.move")?)
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", Cell::Str("entry".into()))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("company_id", Cell::Id(header.company))
                    .set_cell("currency_id", Cell::Id(home))
                    .set_cell("date", Cell::Date(header.date))
                    .set_cell("ref", Cell::Str(label.into())),
            ],
        )
        .await?
        .int()?;
    let lines = items
        .into_iter()
        .map(|(account, balance, name)| {
            RawVals::new()
                .set_cell("move_id", Cell::Id(entry))
                .set_cell("account_id", Cell::Id(account))
                .set_cell("name", Cell::Str(name.into()))
                .set_cell("currency_id", Cell::Id(home))
                .set_cell("balance", Cell::Decimal(balance))
                .set_cell("amount_currency", Cell::Decimal(balance))
        })
        .collect();
    crate::moves::unchecked(&clean.records("account.move.line")?)
        .create(tx, lines)
        .await?;
    Ok(entry)
}

/// Posting moves an entry out of a period with a soft lock. The accountant chose this date, so a
/// moved entry is refused.
async fn require_date(tx: &mut Transaction, entry: i64, date: Date, what: &str) -> Result<()> {
    let posted: Date = tx
        .query("SELECT date FROM account_move WHERE id = $1", &[&entry])
        .await?
        .first()
        .ok_or_else(|| Error::invariant("A revaluation entry is missing."))?
        .try_get(0)
        .map_err(db)?;
    if posted == date {
        return Ok(());
    }
    Err(Error::user(format!(
        "You cannot {what} this currency revaluation: {date} is in a locked period."
    )))
}

/// Reverses the entries of a run, each on its own date, and returns the two new entries. The run
/// is already marked as cancelled.
pub(super) async fn cancel(tx: &mut Transaction, env: &Env, run: i64) -> Result<[i64; 2]> {
    let rows = tx
        .query(
            "SELECT m.id::int8, m.date FROM account_currency_revaluation r \
             JOIN account_move m ON m.id IN (r.move_id, r.reversal_move_id) \
             WHERE r.id = $1 ORDER BY m.id = r.reversal_move_id",
            &[&run],
        )
        .await?;
    if rows.len() != 2 {
        return Err(Error::invariant(
            "A posted currency revaluation has no entry or no reversal.",
        ));
    }
    let moves = strip_default_context(env).records("account.move")?;
    let mut entries = [0; 2];
    for (row, slot) in rows.iter().zip(&mut entries) {
        let entry: i64 = row.try_get(0).map_err(db)?;
        let date: Date = row.try_get(1).map_err(db)?;
        crate::moves::post::mark_cancelled_revaluation(tx, entry);
        let reversal = Box::pin(reverse_move_with_options(
            tx,
            &moves.browse([entry])?,
            Some(date),
            None,
            Some("the currency revaluation was cancelled"),
        ))
        .await?;
        Box::pin(post_moves(tx, &moves.browse([reversal])?)).await?;
        require_date(tx, reversal, date, "cancel").await?;
        *slot = reversal;
    }
    Ok(entries)
}
