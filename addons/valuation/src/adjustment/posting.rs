// SPDX-License-Identifier: MIT OR Apache-2.0
use super::{
    allowance::{self, Pool},
    check_open_period, closed_through, db,
};
use crate::{
    costing::{self, Method},
    ledger,
    profile::{self, PostingProfile},
};
use erp_addon_account::fiscal::{PeriodVerdict, WriteClass, period_admission};
use erp_sdk::{
    money::{ExactRatio, Increment, RoundingMode},
    prelude::*,
};

fn overflow() -> Error {
    Error::validation("Inventory adjustment exceeds decimal precision.")
}
pub(super) fn add(a: Decimal, b: Decimal) -> Result<Decimal> {
    a.checked_add(b).ok_or_else(overflow)
}

struct Document {
    id: i64,
    company: i64,
    product: i64,
    site: Option<i64>,
    date: Date,
    kind: String,
    qty: Decimal,
    amount: Decimal,
    receipt: Option<i64>,
    lot: Option<i64>,
    target: Option<i64>,
    original_close: Option<i64>,
    landed_line: Option<i64>,
    opening_line: Option<i64>,
    linked_offset: Option<i64>,
}

/// A receipt cost correction can wait for its approval while the goods move on. It keeps its own
/// date as long as nothing stands in the way. Once the pool moved, was measured or closed after that
/// date, or the fiscal period is locked, it is posted on the day of the approval. The pools that
/// received the goods from this one count as well: every part of a correction is posted on one date.
async fn correction_date(
    tx: &mut Transaction,
    company: i64,
    receipt: Option<i64>,
    prepared: Date,
) -> Result<Date> {
    let pools = tx
        .query(include_str!("reached_pools.sql"), &[&receipt, &company])
        .await?;
    if pools.is_empty() {
        return Ok(prepared);
    }
    let mut waits = period_admission(tx, WriteClass::Stock, &[(company, prepared)])
        .await?
        .iter()
        .any(|p| !p.is_open() && !matches!(p, PeriodVerdict::NoPeriod { .. }));
    let mut last = prepared;
    for pool in pools {
        let (book, product, site) = (
            pool.try_get(0).map_err(db)?,
            pool.try_get(1).map_err(db)?,
            pool.try_get(2).map_err(db)?,
        );
        last = last.max(pool.try_get(3).map_err(db)?);
        waits = waits
            || closed_through(tx, company, book, product, site, prepared, true)
                .await?
                .is_some();
    }
    if last == prepared && !waits {
        return Ok(prepared);
    }
    Ok(super::today(tx, company).await?.max(last))
}

pub(super) async fn approve(records: &Records, tx: &mut Transaction) -> Result<()> {
    let env = records.env();
    tx.flush().await?;
    let id = records.ids()[0];
    // Lock in the same order as physical posting and the matched-bill review. Recheck the
    // document after locking: an editable draft may have moved to another valuation unit.
    let scope = tx
        .query(
            "SELECT company_id,product_id,date,state,kind,receipt_id FROM stock_cost_adjustment WHERE id=$1",
            &[&id],
        )
        .await?;
    let scope = scope
        .first()
        .ok_or_else(|| Error::missing("Inventory cost adjustment no longer exists."))?;
    if scope.try_get::<_, &str>(3).map_err(db)? == "posted" {
        return Ok(());
    }
    let company: i64 = scope.try_get(0).map_err(db)?;
    let product: i64 = scope.try_get(1).map_err(db)?;
    let prepared: Date = scope.try_get(2).map_err(db)?;
    let date = match scope.try_get::<_, &str>(4).map_err(db)? {
        "landed_cost" | "conversion_cost" | "production_settlement" => {
            let receipt = scope.try_get(5).map_err(db)?;
            correction_date(tx, company, receipt, prepared).await?
        }
        _ => prepared,
    };
    super::require_due(tx, company, date).await?;
    let _: () = env
        .records("account.fiscal.period")?
        .call(tx, "_admit_inventory_cost", (company, date))
        .await?;
    ledger::lock_product(tx, company, product).await?;
    let r=tx.query("SELECT state,company_id::bigint,product_id::bigint,site_id::bigint,date,kind,COALESCE(quantity,0),COALESCE(amount,0),receipt_id::bigint,submitted_by::bigint,lot_id::bigint,target_book_id::bigint,reverses_id::bigint,landed_line_id,opening_line_id,linked_offset_id FROM stock_cost_adjustment WHERE id=$1 FOR UPDATE",&[&id]).await?;
    let row = r
        .first()
        .ok_or_else(|| Error::missing("Inventory cost adjustment no longer exists."))?;
    let state: String = row.try_get(0).map_err(db)?;
    if state == "posted" {
        return Ok(());
    }
    if state != "submitted" || row.try_get::<_, Option<i64>>(9).map_err(db)? == Some(env.uid()) {
        return Err(Error::access(
            "A submitted adjustment must be approved by someone other than its preparer.",
        ));
    }
    let mut d = Document {
        id,
        company: row.try_get(1).map_err(db)?,
        product: row.try_get(2).map_err(db)?,
        site: row.try_get(3).map_err(db)?,
        date: row.try_get(4).map_err(db)?,
        kind: row.try_get(5).map_err(db)?,
        qty: row.try_get(6).map_err(db)?,
        amount: row.try_get(7).map_err(db)?,
        receipt: row.try_get(8).map_err(db)?,
        lot: row.try_get(10).map_err(db)?,
        target: row.try_get(11).map_err(db)?,
        original_close: row.try_get(12).map_err(db)?,
        landed_line: row.try_get(13).map_err(db)?,
        opening_line: row.try_get(14).map_err(db)?,
        linked_offset: row.try_get(15).map_err(db)?,
    };
    let is_opening = matches!(d.kind.as_str(), "opening" | "opening_import");
    if matches!(d.kind.as_str(), "opening_import" | "conversion_cost") != d.opening_line.is_some()
        || (d.kind == "downstream_cost") != d.linked_offset.is_some()
    {
        return Err(Error::validation(
            "Inventory source evidence does not match the requested operation.",
        ));
    }
    if !is_opening && !d.qty.is_zero() {
        return Err(Error::validation(
            "Enter physical quantity only for an opening inventory document.",
        ));
    }
    if !matches!(
        d.kind.as_str(),
        "landed_cost" | "downstream_cost" | "conversion_cost" | "production_settlement"
    ) && d.receipt.is_some()
    {
        return Err(Error::validation(
            "A source receipt is only accepted for a receipt cost correction.",
        ));
    }
    if (d.kind == "period_reopen") != d.original_close.is_some() {
        return Err(Error::validation(
            "Choose an original closing document only for an inventory period reopening.",
        ));
    }
    if !is_opening && d.lot.is_some() {
        return Err(Error::validation(
            "Set a lot or serial number only for a specific-identification opening.",
        ));
    }
    if matches!(d.kind.as_str(), "period_close" | "period_reopen") && !d.amount.is_zero() {
        return Err(Error::validation(
            "Period closing calculates its own amount.",
        ));
    }
    if (company, product, prepared) != (d.company, d.product, d.date) {
        return Err(Error::validation(
            "The adjustment was edited while approval was pending. Review it again.",
        ));
    }
    if date != prepared {
        tx.execute(
            "UPDATE stock_cost_adjustment SET date=$2 WHERE id=$1",
            &[&id, &date],
        )
        .await?;
        d.date = date;
    }
    crate::billing::check_variance_source(tx, d.id).await?;
    let operation = match d.kind.as_str() {
        "conversion_cost" | "production_settlement" => "production_receipt",
        "opening_import" => "opening",
        "period_reopen" => "period_close",
        other => other,
    };
    let mut p = profile::resolve_target(
        env, tx, d.company, d.product, d.site, d.date, operation, d.target,
    )
    .await?
    .ok_or_else(|| {
        Error::validation("Publish an inventory posting book for this company first.")
    })?;
    if p.per_site && d.site.is_none() {
        return Err(Error::validation(
            "Choose the warehouse for this site-valued book.",
        ));
    }
    let site = if p.per_site { d.site } else { None };
    let unit = Pool {
        company: d.company,
        book: p.book_id,
        product: d.product,
        site,
    };
    match d.kind.as_str() {
        "period_reopen" => {}
        "period_close" => check_unclosed(tx, unit, d.date).await?,
        _ => check_open_period(tx, d.company, p.book_id, d.product, site, d.date).await?,
    }
    let last=tx.query("SELECT quantity,value,last_date,method,asset_account_id FROM stock_cost_pool WHERE company_id=$1 AND book_id=$2 AND product_id=$3 AND cost_site_id IS NOT DISTINCT FROM $4 FOR UPDATE",&[&d.company,&p.book_id,&d.product,&site]).await?;
    let last_date: Option<Date> = last.first().map(|r| r.try_get(2).map_err(db)).transpose()?;
    let (on_hand, gross): (Decimal, Decimal) = match last.first() {
        Some(r) => {
            // An opening comes before everything else, whatever was posted in the meantime. A close
            // takes the state of its own day, while the next period can already have movements.
            let earlier = is_opening || matches!(d.kind.as_str(), "period_close" | "period_reopen");
            if !earlier && last_date > Some(d.date) {
                return Err(Error::validation(
                    "Later inventory postings exist. Reconcile in the current open period.",
                ));
            }
            let qty: Decimal = r.try_get(0).map_err(db)?;
            let value: Decimal = r.try_get(1).map_err(db)?;
            if !(qty.is_zero() && value.is_zero()) {
                let method: &str = r.try_get(3).map_err(db)?;
                let asset: Option<i64> = r.try_get(4).map_err(db)?;
                if method != p.method {
                    return Err(ledger::changed_method(tx, d.product, method, &p.method).await?);
                }
                if asset != Some(p.asset_id) {
                    return Err(ledger::changed_account(tx, d.product, asset, p.asset_id).await?);
                }
            }
            (qty, value)
        }
        None => (Decimal::ZERO, Decimal::ZERO),
    };
    let cur=tx.query("SELECT c.rounding FROM res_currency c JOIN res_company co ON co.currency_id=c.id WHERE co.id=$1",&[&d.company]).await?;
    let inc: Decimal = cur
        .first()
        .ok_or_else(|| Error::validation("Missing company currency."))?
        .try_get(0)
        .map_err(db)?;
    let mode = Method::parse(&p.method)?;
    let (qty, value, entries) = match d.kind.as_str() {
        "opening" | "opening_import" => {
            if (mode == Method::Specific) != d.lot.is_some() {
                return Err(Error::validation(
                    "Specific identification requires one lot or serial per opening. Other costing methods use total owned stock.",
                ));
            }
            // A standard price approved before the opening moved no goods.
            if !tx.query("SELECT 1 FROM stock_cost_distribution WHERE company_id=$1 AND book_id=$2 AND product_id=$3 AND cost_site_id IS NOT DISTINCT FROM $4 AND CASE WHEN event IN ('opening','opening_import') THEN lot_id IS NOT DISTINCT FROM $5 ELSE quantity<>0 END LIMIT 1",&[&d.company,&p.book_id,&d.product,&site,&d.lot]).await?.is_empty() {
                return Err(Error::validation("Opening stock must precede movements, and may be entered only once per valuation unit or identified lot."));
            }
            if d.qty <= Decimal::ZERO || d.amount < Decimal::ZERO {
                return Err(Error::validation(
                    "Opening quantity must be positive and opening cost nonnegative.",
                ));
            }
            let physical=tx.query("SELECT COALESCE(SUM(q.quantity),0) FROM stock_quant q JOIN stock_location l ON l.id=q.location_id JOIN res_company c ON c.id=q.company_id WHERE q.company_id=$1 AND q.product_id=$2 AND (l.company_id IS NULL OR l.company_id=$1) AND l.usage IN ('internal','transit') AND (q.owner_id IS NULL OR q.owner_id=c.partner_id) AND ($3::bigint IS NULL OR l.warehouse_id=$3) AND ($4::bigint IS NULL OR q.lot_id=$4)",&[&d.company,&d.product,&site,&d.lot]).await?;
            let stock: Decimal = physical[0].try_get(0).map_err(db)?;
            if stock != d.qty {
                return Err(Error::validation(format!(
                    "Opening quantity must equal owned stock of {stock} base units."
                )));
            }
            let value = Increment::new(inc)?.quantize(d.amount, RoundingMode::HalfAwayFromZero)?;
            if let Some(line) = d.opening_line {
                super::opening::claim(
                    env,
                    tx,
                    unit,
                    p.asset_id,
                    d.date,
                    line,
                    value,
                    super::opening::Purpose::Cutover,
                )
                .await?;
                (d.qty, value, Vec::new())
            } else {
                let counter = p.opening_id.ok_or_else(|| {
                    Error::validation("Configure the opening inventory clearing account.")
                })?;
                let standard = if mode == Method::Standard {
                    let day = last_date.map_or(d.date, |last| last.max(d.date));
                    super::standard_at(tx, d.company, p.book_id, d.product, site, day).await?
                } else {
                    None
                };
                let mut entries = vec![(counter, -value)];
                let stock = if standard.is_some() {
                    let booked = costing::receipt(mode, d.qty, value, standard, inc)?;
                    let variance = p.variance_id.ok_or_else(|| {
                        Error::validation("Configure the standard cost variance account.")
                    })?;
                    entries.push((variance, booked.variance));
                    booked.inventory_value
                } else {
                    value
                };
                entries.push((p.asset_id, stock));
                (d.qty, stock, entries)
            }
        }
        "standard_revaluation" => {
            if mode != Method::Standard || d.amount < Decimal::ZERO {
                return Err(Error::validation(
                    "A new nonnegative standard unit cost requires the Standard costing method.",
                ));
            }
            let target = ExactRatio::from_decimal(d.amount)?
                .checked_mul(&ExactRatio::from_decimal(on_hand)?)?
                .quantize(&Increment::new(inc)?, RoundingMode::HalfAwayFromZero)?;
            let value = add(target, -gross)?;
            let counter = p.variance_id.ok_or_else(|| {
                Error::validation("Configure the standard cost variance account.")
            })?;
            (
                Decimal::ZERO,
                value,
                vec![(p.asset_id, value), (counter, -value)],
            )
        }
        "landed_cost" | "downstream_cost" | "conversion_cost" | "production_settlement" => {
            late_cost(env, tx, &d, &mut p, unit, mode, inc).await?
        }
        "period_close" => close(env, tx, &d, &p, unit, mode, on_hand, gross, inc).await?,
        "period_reopen" => reopen(env, tx, &d, &mut p, unit, inc).await?,
        "nrv" => {
            if on_hand <= Decimal::ZERO {
                return Err(Error::validation(
                    "An NRV measurement requires owned inventory in the valuation unit.",
                ));
            }
            let (delta, gl) =
                allowance::measure(env, tx, unit, id, d.date, &p, gross, d.amount, inc).await?;
            return finish(tx, records, unit, gl, delta).await;
        }
        _ => return Err(Error::validation("Unknown inventory adjustment operation.")),
    };
    allowance::check_cover(tx, unit, add(gross, value)?).await?;
    let gl = ledger::post_adjustment(
        env, tx, id, d.company, d.product, d.site, d.date, &d.kind, qty, value, &p, &entries,
    )
    .await?;
    finish(tx, records, unit, gl, value).await
}

async fn finish(
    tx: &mut Transaction,
    records: &Records,
    u: Pool,
    gl: Option<i64>,
    value: Decimal,
) -> Result<()> {
    tx.execute("UPDATE stock_cost_adjustment SET state='posted',book_id=$2,cost_site_id=$3,account_move_id=$4,value_change=$5,approved_by=$6,write_uid=$6,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",&[&records.ids()[0],&u.book,&u.site,&gl,&value,&records.env().uid()]).await?;
    if tx
        .query(
            "SELECT 1 FROM stock_cost_adjustment WHERE id=$1 AND kind='period_reopen'",
            &[&records.ids()[0]],
        )
        .await?
        .len()
        == 1
    {
        // Reopening is itself a compensating event, not a new lower bound on dates. Preserve
        // chronology after the last surviving physical movement or standard-cost adjustment.
        tx.execute("UPDATE stock_cost_pool p SET last_date=coalesce((SELECT max(d.recognition_date) FROM stock_cost_distribution d
            WHERE d.book_id=p.book_id AND d.product_id=p.product_id AND d.cost_site_id IS NOT DISTINCT FROM p.cost_site_id
              AND d.event <> 'period_reopen' AND NOT EXISTS(SELECT 1 FROM stock_cost_adjustment r WHERE r.reverses_id=d.adjustment_id AND r.state='posted')),
            (SELECT effective_from FROM stock_posting_book WHERE id=p.book_id))
            WHERE p.company_id=$1 AND p.book_id=$2 AND p.product_id=$3 AND p.cost_site_id IS NOT DISTINCT FROM $4",&[&u.company,&u.book,&u.product,&u.site]).await?;
    }
    super::landed::finish_source(tx, records).await?;
    tx.invalidate_records(records, None).await
}

type ResultLines = (Decimal, Decimal, Vec<(i64, Decimal)>);

async fn late_cost(
    env: &Env,
    tx: &mut Transaction,
    d: &Document,
    p: &mut PostingProfile,
    u: Pool,
    mode: Method,
    inc: Decimal,
) -> Result<ResultLines> {
    let receipt = d
        .receipt
        .ok_or_else(|| Error::validation("Choose the original receipt distribution."))?;
    let r=tx.query("SELECT d.quantity,d.asset_account_id::bigint,d.recognition_date,
        d.source_value+COALESCE((SELECT SUM(a.amount) FROM stock_cost_adjustment a WHERE a.receipt_id=d.id AND a.state='posted' AND a.kind IN ('landed_cost','downstream_cost','conversion_cost','production_settlement')),0),
        d.counterpart_account_id,d.event,d.method FROM stock_cost_distribution d
        WHERE d.id=$1 AND d.company_id=$2 AND d.book_id=$3 AND d.product_id=$4 AND d.cost_site_id IS NOT DISTINCT FROM $5 AND d.quantity>0
          AND (($6='downstream_cost' AND d.event IN ('transfer_in','production_receipt'))
            OR ($6='landed_cost' AND d.event IN ('receipt','opening'))
            OR ($6 IN ('conversion_cost','production_settlement') AND d.event='production_receipt'))",
        &[&receipt,&u.company,&u.book,&u.product,&u.site,&d.kind]).await?;
    let row = r.first().ok_or_else(|| {
        Error::validation(
            "The receipt must belong to this company, book, product and valuation site.",
        )
    })?;
    p.asset_id = row.try_get(1).map_err(db)?;
    if row.try_get::<_, Date>(2).map_err(db)? > d.date {
        return Err(Error::validation(
            "A cost correction must follow its receipt.",
        ));
    }
    let paid = Increment::new(inc)?.quantize(d.amount, RoundingMode::HalfAwayFromZero)?;
    if paid != d.amount {
        return Err(Error::validation(format!(
            "Enter a cost adjustment in multiples of the book currency increment ({inc})."
        )));
    }
    if add(row.try_get(3).map_err(db)?, paid)? < Decimal::ZERO {
        return Err(Error::validation(
            "The correction exceeds the original acquisition or conversion cost plus its previously approved adjustments.",
        ));
    }
    if paid.is_zero() {
        return Err(Error::validation(
            "The receipt cost correction rounds to zero.",
        ));
    }
    let (document_journal, charge_account) =
        super::landed::accounts(tx, d.id, d.landed_line, d.company).await?;
    if let Some(j) = document_journal {
        p.journal_id = j;
    }
    let ap_account = crate::billing::variance_account(tx, d.id).await?;
    let source = env.records("stock.cost.distribution")?.browse([receipt])?;
    let conversion_account = if d.kind == "production_settlement" {
        let expected: Option<Decimal> = source
            .call(tx, "_production_settlement_amount", (inc,))
            .await?;
        if expected != Some(paid) {
            return Err(Error::validation(
                "Production costs changed. Prepare this settlement again using the current order.",
            ));
        }
        let wip: i64 = row.try_get(4).map_err(db)?;
        if p.wip_id != Some(wip) {
            return Err(Error::validation(
                "Settlement must use the original WIP account.",
            ));
        }
        Some(wip)
    } else if d.kind == "conversion_cost" {
        if !source
            .call::<_, bool>(tx, "_production_conversion_source", ())
            .await?
        {
            return Err(Error::validation(
                "Select a finished production receipt for this conversion cost.",
            ));
        }
        let wip: i64 = row.try_get(4).map_err(db)?;
        if p.wip_id != Some(wip) {
            return Err(Error::validation(
                "The WIP account must match the original finished receipt.",
            ));
        }
        crate::publication::require_settled(tx, u.company, u.book, d.date).await?;
        let line = d
            .opening_line
            .ok_or_else(|| Error::validation("Select the posted labour or overhead WIP debit."))?;
        super::opening::claim(
            env,
            tx,
            u,
            wip,
            d.date,
            line,
            paid,
            super::opening::Purpose::Conversion,
        )
        .await?;
        Some(wip)
    } else {
        None
    };
    // An opening has no supplier or freight bill. Correct the money against
    // its original clearing account without changing the physical quantity.
    let opening = if row.try_get::<_, &str>(5).map_err(db)? == "opening" {
        let original = Method::parse(row.try_get::<_, &str>(6).map_err(db)?)?;
        if !matches!(mode, Method::MovingAverage | Method::Fifo)
            || original != mode
            || d.landed_line.is_some_and(|line| line > 0)
            || ap_account.is_some()
        {
            return Err(Error::validation(
                "Correct an opening directly on the original moving average or FIFO book.",
            ));
        }
        Some(
            row.try_get::<_, Option<i64>>(4)
                .map_err(db)?
                .or(p.opening_id)
                .ok_or_else(|| {
                    Error::validation("Configure the opening inventory clearing account.")
                })?,
        )
    } else {
        None
    };
    let offset = opening
        .or(ap_account)
        .or(conversion_account)
        .or(d.linked_offset)
        .or(charge_account)
        .or(p.landed_cost_id)
        .ok_or_else(|| {
            Error::validation("Configure the receipt cost correction clearing account.")
        })?;
    if mode == Method::Standard {
        let variance = p
            .variance_id
            .ok_or_else(|| Error::validation("Configure the purchase price variance account."))?;
        return Ok((
            Decimal::ZERO,
            Decimal::ZERO,
            vec![(variance, paid), (offset, -paid)],
        ));
    }
    let qty: Decimal = row.try_get(0).map_err(db)?;
    let pooled = matches!(mode, Method::MovingAverage | Method::PeriodicAverage);
    let (inventory, mut entries) = super::attribution::propagate(
        env,
        tx,
        u,
        d.id,
        d.date,
        p.landed_cost_id,
        receipt,
        qty,
        paid,
        inc,
        pooled,
        ap_account.is_some(),
        p.adjustment_id,
    )
    .await?;
    entries.push((p.asset_id, inventory));
    entries.push((offset, -paid));
    Ok((Decimal::ZERO, inventory, entries))
}

#[allow(clippy::too_many_arguments)]
async fn close(
    env: &Env,
    tx: &mut Transaction,
    d: &Document,
    p: &PostingProfile,
    u: Pool,
    mode: Method,
    on_hand: Decimal,
    gross: Decimal,
    inc: Decimal,
) -> Result<ResultLines> {
    let plan = closing_plan(tx, u, d.date, mode, on_hand, gross, inc).await?;
    let mut entries = vec![(p.asset_id, plan.delta)];
    for (issue, account, diff) in plan.corrections {
        let account = super::downstream::carry(
            env,
            tx,
            d.id,
            issue,
            d.date,
            diff,
            p.landed_cost_id,
            account,
            inc,
        )
        .await?;
        super::attribution::restate(tx, u.company, d.id, issue, account, diff).await?;
        entries.push((account, diff));
    }
    Ok((Decimal::ZERO, plan.delta, entries))
}

/// A close can follow a later measurement: it changes the cost and leaves the allowance alone.
async fn check_unclosed(tx: &mut Transaction, u: Pool, date: Date) -> Result<()> {
    let day = closed_through(tx, u.company, u.book, u.product, u.site, date, false).await?;
    super::refuse_closed(day)
}

#[derive(Default)]
struct ClosingPlan {
    /// The units on hand at the end of the closing date, and their settled value.
    on_hand: Decimal,
    closing: Decimal,
    delta: Decimal,
    quantity_issued: Decimal,
    provisional: Decimal,
    settled: Decimal,
    corrections: Vec<(i64, i64, Decimal)>,
}

async fn closing_plan(
    tx: &mut Transaction,
    u: Pool,
    date: Date,
    mode: Method,
    on_hand: Decimal,
    gross: Decimal,
    inc: Decimal,
) -> Result<ClosingPlan> {
    crate::publication::require_settled(tx, u.company, u.book, date).await?;
    let later = tx.query("SELECT COALESCE(SUM(quantity),0),COALESCE(SUM(value),0) FROM stock_cost_distribution WHERE company_id=$1 AND book_id=$2 AND product_id=$3 AND cost_site_id IS NOT DISTINCT FROM $4 AND recognition_date>$5",&[&u.company,&u.book,&u.product,&u.site,&date]).await?;
    let on_hand = add(on_hand, -later[0].try_get::<_, Decimal>(0).map_err(db)?)?;
    let gross = add(gross, -later[0].try_get::<_, Decimal>(1).map_err(db)?)?;
    let unchanged = ClosingPlan {
        on_hand,
        closing: gross,
        ..ClosingPlan::default()
    };
    if mode != Method::PeriodicAverage {
        return Ok(unchanged);
    }
    let rows = tx
        .query(
            include_str!("period_issues.sql"),
            &[&u.company, &u.book, &u.product, &u.site, &date],
        )
        .await?;
    let mut issues = Vec::new();
    let (mut issued, mut provisional) = (Decimal::ZERO, Decimal::ZERO);
    for r in &rows {
        let id: i64 = r.try_get(0).map_err(db)?;
        let acc: i64 = r.try_get(1).map_err(db)?;
        let qty: Decimal = r.try_get(2).map_err(db)?;
        let value: Decimal = r.try_get(3).map_err(db)?;
        if qty < Decimal::ZERO || value < Decimal::ZERO {
            return Err(Error::validation(
                "Period return allocations exceed their originating issues.",
            ));
        }
        issued = add(issued, qty)?;
        provisional = add(provisional, value)?;
        issues.push((id, acc, qty, value, r.try_get(4).map_err(db)?));
    }
    if issued.is_zero() && provisional.is_zero() {
        return Ok(unchanged);
    }
    let totals = costing::period_close(
        add(on_hand, issued)?,
        add(gross, provisional)?,
        issued,
        provisional,
        inc,
    )?;
    let mut delta = Decimal::ZERO;
    let mut corrections = Vec::new();
    let (mut remaining, mut to_distribute) = (issued, totals.issue_value);
    for (id, account, qty, old, kept) in issues {
        if qty.is_zero() {
            if !old.is_zero() {
                return Err(Error::validation(
                    "Period issue cost remains on a fully returned transaction.",
                ));
            }
            continue;
        }
        let target = costing::return_issue(qty, remaining, to_distribute, inc)?;
        // Units that came back after the closing date did so at the old cost. Their share stays
        // with the stock.
        let diff = costing::cost_adjustment(qty, kept, add(target, -old)?, inc)?.inventory_value;
        if !diff.is_zero() {
            corrections.push((id, account, diff));
            delta = add(delta, -diff)?;
        }
        remaining = add(remaining, -qty)?;
        to_distribute = add(to_distribute, -target)?;
    }
    Ok(ClosingPlan {
        on_hand,
        closing: add(gross, delta)?,
        delta,
        quantity_issued: issued,
        provisional,
        settled: totals.issue_value,
        corrections,
    })
}

/// A close is undone by equal and opposite entries. A newer cost source could have consumed the
/// restated cost; wait for a current-period adjustment in that case.
async fn reopen(
    env: &Env,
    tx: &mut Transaction,
    d: &Document,
    p: &mut PostingProfile,
    u: Pool,
    inc: Decimal,
) -> Result<ResultLines> {
    let source = d
        .original_close
        .ok_or_else(|| Error::validation("Select the original period close."))?;
    crate::publication::require_settled(tx, u.company, u.book, d.date).await?;
    let rows=tx.query("WITH RECURSIVE family AS (
         SELECT id,book_id,product_id,cost_site_id FROM stock_cost_adjustment WHERE id=$1
         UNION ALL SELECT a.id,a.book_id,a.product_id,a.cost_site_id FROM stock_cost_adjustment a JOIN family f ON a.parent_adjustment_id=f.id WHERE a.state='posted'
        ) SELECT v.id,v.value,v.asset_account_id::bigint,v.journal_id::bigint
        FROM stock_cost_adjustment c JOIN stock_cost_distribution v ON v.adjustment_id=c.id
        WHERE c.id=$1 AND c.state='posted' AND c.kind='period_close' AND c.date=$2
          AND c.company_id=$3 AND c.book_id=$4 AND c.product_id=$5 AND c.cost_site_id IS NOT DISTINCT FROM $6
          AND NOT EXISTS(SELECT 1 FROM stock_cost_adjustment r WHERE r.reverses_id=c.id AND r.state='posted')
          AND NOT EXISTS(SELECT 1 FROM family f JOIN stock_posting_transition t ON t.book_id=f.book_id AND t.product_id=f.product_id AND t.site_id IS NOT DISTINCT FROM f.cost_site_id WHERE t.state='approved' AND t.date>c.date)
          AND NOT EXISTS(SELECT 1 FROM family f JOIN stock_cost_distribution later ON later.book_id=f.book_id AND later.product_id=f.product_id AND later.cost_site_id IS NOT DISTINCT FROM f.cost_site_id WHERE later.id>v.id)
          AND NOT EXISTS(SELECT 1 FROM family f JOIN stock_cost_allowance a ON a.book_id=f.book_id AND a.product_id=f.product_id AND a.cost_site_id IS NOT DISTINCT FROM f.cost_site_id JOIN stock_cost_adjustment n ON a.adjustment_id=n.id WHERE n.write_date>=c.write_date)
          FOR UPDATE OF c",&[&source,&d.date,&u.company,&u.book,&u.product,&u.site]).await?;
    let row=rows.first().ok_or_else(||Error::validation("Reopen the latest unreversed close for the same book, product, site and date. Subsequent inventory activity requires a current-period correction."))?;
    let value: Decimal = row.try_get(1).map_err(db)?;
    p.asset_id = row.try_get(2).map_err(db)?;
    p.journal_id = row.try_get(3).map_err(db)?;
    let mut entries = vec![(p.asset_id, -value)];
    for r in tx.query("SELECT distribution_id::bigint,account_id::bigint,amount FROM stock_cost_issue_restatement WHERE adjustment_id=$1 ORDER BY distribution_id",&[&source]).await?{
        let issue:i64=r.try_get(0).map_err(db)?;
        let account:i64=r.try_get(1).map_err(db)?;
        let amount:Decimal=r.try_get(2).map_err(db)?;
        let account=super::downstream::carry(env,tx,d.id,issue,d.date,-amount,Some(account),account,inc).await?;
        super::attribution::restate(tx,u.company,d.id,issue,account,-amount).await?;
        entries.push((account,-amount));
    }
    Ok((Decimal::ZERO, -value, entries))
}

/// Calculate against the current settled book without inserting adjustments or journals.
pub(super) async fn preview_close(records: &Records, tx: &mut Transaction) -> Result<Value> {
    let env = records.env();
    let row=tx.query("SELECT c.company_id::bigint,c.product_id::bigint,c.site_id::bigint,c.target_book_id::bigint,c.date,rc.rounding,rc.name FROM stock_cost_adjustment c JOIN res_company co ON co.id=c.company_id JOIN res_currency rc ON rc.id=co.currency_id WHERE c.id=$1 AND c.kind='period_close' AND c.state IN ('submitted','draft')",&[&records.ids()[0]]).await?;
    let r = row
        .first()
        .ok_or_else(|| Error::validation("Preview an open period closing request."))?;
    let company = r.try_get(0).map_err(db)?;
    let product = r.try_get(1).map_err(db)?;
    let site = r.try_get(2).map_err(db)?;
    let target = r.try_get(3).map_err(db)?;
    let date = r.try_get(4).map_err(db)?;
    let inc = r.try_get(5).map_err(db)?;
    let currency: String = r.try_get(6).map_err(db)?;
    let p = profile::select_effective_profile(
        env,
        tx,
        company,
        product,
        site,
        date,
        "period_close",
        target,
    )
    .await?
    .ok_or_else(|| Error::validation("Select an effective inventory book."))?;
    if p.per_site && site.is_none() {
        return Err(Error::validation(
            "Select a warehouse for this inventory book.",
        ));
    }
    let unit = Pool {
        company,
        product,
        book: p.book_id,
        site: if p.per_site { site } else { None },
    };
    check_unclosed(tx, unit, date).await?;
    let snapshot=tx.query("SELECT quantity,value FROM stock_cost_pool WHERE company_id=$1 AND book_id=$2 AND product_id=$3 AND cost_site_id IS NOT DISTINCT FROM $4",&[&company,&unit.book,&product,&unit.site]).await?;
    let (qty, gross) = if let Some(r) = snapshot.first() {
        (r.try_get(0).map_err(db)?, r.try_get(1).map_err(db)?)
    } else {
        (Decimal::ZERO, Decimal::ZERO)
    };
    let plan = closing_plan(tx, unit, date, Method::parse(&p.method)?, qty, gross, inc).await?;
    allowance::check_cover(tx, unit, add(gross, plan.delta)?).await?;
    let (qty, closing) = (plan.on_hand, plan.closing);
    let message = if p.method == "periodic_average" {
        format!(
            "Closing stock {qty} units at {closing} {currency}. Issued {} units. Provisional issue cost {} {currency}, final {} {currency}. Inventory correction {} {currency} across {} affected issues.",
            plan.quantity_issued,
            plan.provisional,
            plan.settled,
            plan.delta,
            plan.corrections.len()
        )
    } else {
        format!(
            "Closing stock {qty} units at {closing} {currency}. Closing through {date} locks the valuation unit."
        )
    };
    Ok(Value::Json(Arc::new(
        erp_sdk::serde_json::json!({"type":"ir.actions.client","tag":"display_notification","params":{"type":"info","title":"Inventory period preview","message":message,"sticky":true}}),
    )))
}
