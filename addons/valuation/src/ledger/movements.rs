// SPDX-License-Identifier: MIT OR Apache-2.0
use super::{store::*, *};
use erp_sdk::money::{ExactRatio, Increment, RoundingMode};
use std::collections::BTreeSet;
#[path = "bundle.rs"]
mod bundle;
#[path = "returns.rs"]
mod returns;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Flow {
    Receipt,
    Delivery,
    CustomerReturn,
    VendorReturn,
    Gain,
    Loss,
    Transfer,
    ProductionIn,
    ProductionOut,
}
impl Flow {
    fn name(self) -> &'static str {
        match self {
            Self::Receipt => "receipt",
            Self::Delivery => "delivery",
            Self::CustomerReturn => "customer_return",
            Self::VendorReturn => "vendor_return",
            Self::Gain => "inventory_gain",
            Self::Loss => "inventory_loss",
            Self::Transfer => "transit",
            Self::ProductionIn => "production_receipt",
            Self::ProductionOut => "production_issue",
        }
    }
}
fn flow(from: &str, to: &str, own_src: bool, own_dst: bool) -> Result<Option<Flow>> {
    match (own_src, own_dst) {
        (false, false) => Ok(None),
        (true, true) => Ok(Some(Flow::Transfer)),
        (false, true) => match from {
            "supplier" => Ok(Some(Flow::Receipt)),
            "customer" => Ok(Some(Flow::CustomerReturn)),
            "inventory" => Ok(Some(Flow::Gain)),
            "production" => Ok(Some(Flow::ProductionIn)),
            _ => Err(Error::validation(format!(
                "Configure an ownership posting for receipts from {from}."
            ))),
        },
        (true, false) => match to {
            "customer" => Ok(Some(Flow::Delivery)),
            "supplier" => Ok(Some(Flow::VendorReturn)),
            "inventory" => Ok(Some(Flow::Loss)),
            "production" => Ok(Some(Flow::ProductionOut)),
            _ => Err(Error::validation(format!(
                "Configure an ownership posting for issues to {to}."
            ))),
        },
    }
}

const SOURCES: &str = r"
WITH pieces AS (
 SELECT l.company_id,l.product_id,l.id AS line,l.move_id,((l.done_at AT TIME ZONE 'UTC') AT TIME ZONE COALESCE(NULLIF(c.tz,''),'UTC'))::date AS day,
        s.id AS serial,coalesce(s.lot_id,l.lot_id) AS lot,
        coalesce(s.location_id,l.location_id) AS src,coalesce(s.location_dest_id,l.location_dest_id) AS dst,
        coalesce(s.owner_id,l.owner_id) AS owner,
        CASE WHEN s.id IS NULL THEN l.quantity_product_uom ELSE 1::numeric END AS qty
 FROM stock_move_line l JOIN res_company c ON c.id=l.company_id LEFT JOIN stock_move_line_serial s ON s.line_id=l.id AND s.active
 WHERE l.id=ANY($1) AND l.membership='done' AND l.active AND l.done_at IS NOT NULL AND l.quantity_product_uom>0
)
SELECT z.company_id,z.product_id,z.line,z.move_id,z.day,z.serial,z.lot,z.qty,
       a.usage,b.usage,
       (a.usage IN ('internal','transit') AND (a.company_id=z.company_id OR a.company_id IS NULL)),
       (b.usage IN ('internal','transit') AND (b.company_id=z.company_id OR b.company_id IS NULL)),
       a.warehouse_id,b.warehouse_id,
       m.origin_returned_move_id,m.picking_id,z.src,z.dst
FROM pieces z JOIN res_company c ON c.id=z.company_id JOIN stock_move m ON m.id=z.move_id
JOIN product_product v ON v.id=z.product_id JOIN product_template t ON t.id=v.product_tmpl_id
JOIN stock_location a ON a.id=z.src JOIN stock_location b ON b.id=z.dst
WHERE t.is_storable AND (z.owner IS NULL OR z.owner=c.partner_id)
ORDER BY z.company_id,m.picking_id,CASE WHEN a.usage='production' THEN 1 ELSE 0 END,z.line,z.serial";

struct Movement {
    company: i64,
    product: i64,
    line: i64,
    movement: i64,
    date: Date,
    serial: Option<i64>,
    lot: Option<i64>,
    qty: Decimal,
    from_site: Option<i64>,
    to_site: Option<i64>,
    origin_move: Option<i64>,
    picking: Option<i64>,
    loss_location: Option<i64>,
    flow: Flow,
}
impl Movement {
    fn source(&self, site: Option<i64>, purchase_line: Option<i64>) -> Source {
        Source {
            line: Some(self.line),
            serial: self.serial,
            movement: Some(self.movement),
            adjustment: None,
            lot: self.lot,
            site,
            purchase_line,
        }
    }
}

pub(crate) async fn complete(records: &Records, tx: &mut Transaction) -> Result<()> {
    let env = records.env();
    let ids = records.ids();
    if ids.is_empty() {
        return Ok(());
    }
    tx.flush().await?;
    let mut enabled = BTreeSet::new();
    for row in tx.query("SELECT DISTINCT l.company_id,((l.done_at AT TIME ZONE 'UTC') AT TIME ZONE COALESCE(NULLIF(c.tz,''),'UTC'))::date FROM stock_move_line l JOIN res_company c ON c.id=l.company_id WHERE l.id=ANY($1) AND membership='done' AND done_at IS NOT NULL",&[&ids]).await?{
        let company=row.try_get(0).map_err(decode)?; let date=row.try_get(1).map_err(decode)?;
        if crate::profile::is_enabled(env,tx,company,date).await? {enabled.insert((company,date));}
    }
    if enabled.is_empty() {
        return Ok(());
    }
    for &(company, date) in &enabled {
        env.records("account.fiscal.period")?
            .call::<_, ()>(tx, "_admit_inventory_cost", (company, date))
            .await?;
    }
    let mut movements = Vec::new();
    let mut keys = BTreeSet::new();
    for row in tx.query(SOURCES, &[&ids]).await? {
        let company = row.try_get(0).map_err(decode)?;
        let date = row.try_get(4).map_err(decode)?;
        if !enabled.contains(&(company, date)) {
            continue;
        }
        let product = row.try_get(1).map_err(decode)?;
        let a: String = row.try_get(8).map_err(decode)?;
        let b: String = row.try_get(9).map_err(decode)?;
        let Some(flow) = flow(
            &a,
            &b,
            row.try_get(10).map_err(decode)?,
            row.try_get(11).map_err(decode)?,
        )?
        else {
            continue;
        };
        let from_site: Option<i64> = row.try_get(12).map_err(decode)?;
        let to_site: Option<i64> = row.try_get(13).map_err(decode)?;
        if flow == Flow::Transfer && from_site.is_some() && from_site == to_site {
            continue;
        }
        keys.insert((company, product));
        movements.push(Movement {
            company,
            product,
            line: row.try_get(2).map_err(decode)?,
            movement: row.try_get(3).map_err(decode)?,
            date,
            serial: row.try_get(5).map_err(decode)?,
            lot: row.try_get(6).map_err(decode)?,
            qty: row.try_get(7).map_err(decode)?,
            from_site,
            to_site,
            origin_move: row.try_get(14).map_err(decode)?,
            picking: row.try_get(15).map_err(decode)?,
            loss_location: match flow {
                Flow::Gain => Some(row.try_get(16).map_err(decode)?),
                Flow::Loss => Some(row.try_get(17).map_err(decode)?),
                _ => None,
            },
            flow,
        });
    }
    for (company, product) in keys {
        super::lock_product(tx, company, product).await?;
    }
    let mut units = BTreeSet::new();
    for m in movements {
        process(env, tx, m, &mut units).await?;
    }
    verify_quantities(tx, &units).await
}

async fn process(
    env: &Env,
    tx: &mut Transaction,
    m: Movement,
    units: &mut BTreeSet<Unit>,
) -> Result<()> {
    let inbound = matches!(
        m.flow,
        Flow::Receipt | Flow::CustomerReturn | Flow::Gain | Flow::ProductionIn
    );
    let site = if inbound { m.to_site } else { m.from_site };
    let event = m.flow.name();
    crate::profile::lock_posting_policy(env, tx, m.company).await?;
    let p = crate::profile::select_at(
        env,
        tx,
        m.company,
        m.product,
        site,
        m.date,
        event,
        None,
        m.loss_location,
    )
    .await?
    .ok_or_else(|| {
        Error::validation("The inventory posting book changed during valuation. Retry.")
    })?;
    let mut books = vec![p];
    books.extend(
        crate::profile::shadows_at(
            env,
            tx,
            m.company,
            m.product,
            site,
            m.date,
            event,
            m.loss_location,
        )
        .await?,
    );
    for p in books {
        let u = Unit::new(m.company, m.product, site, &p)?;
        if m.flow == Flow::Transfer {
            let destination = Unit::new(m.company, m.product, m.to_site, &p)?;
            if destination != u {
                units.insert(destination);
            }
        }
        units.insert(u);
        process_book(env, tx, &m, p, site, inbound, event).await?;
    }
    Ok(())
}

/// An empty or partially opened unit must never absorb pre-cutover inventory at the next
/// receipt price. Compare the complete operation once, including every lot actually owned.
async fn verify_quantities(tx: &mut Transaction, units: &BTreeSet<Unit>) -> Result<()> {
    if units.is_empty() {
        return Ok(());
    }
    let companies: Vec<_> = units.iter().map(|u| u.company).collect();
    let books: Vec<_> = units.iter().map(|u| u.book).collect();
    let products: Vec<_> = units.iter().map(|u| u.product).collect();
    let sites: Vec<_> = units.iter().map(|u| u.site.unwrap_or_default()).collect();
    let mismatch=tx.query(
        "SELECT u.product,physical.qty,COALESCE(p.quantity,0) FROM
         unnest($1::bigint[],$2::bigint[],$3::bigint[],$4::bigint[]) u(company,book,product,site)
         JOIN res_company c ON c.id=u.company
         LEFT JOIN stock_cost_pool p ON p.company_id=u.company AND p.book_id=u.book AND p.product_id=u.product
                AND p.cost_site_id IS NOT DISTINCT FROM NULLIF(u.site,0)
         CROSS JOIN LATERAL (
            SELECT COALESCE(SUM(q.quantity),0) AS qty FROM stock_quant q JOIN stock_location l ON l.id=q.location_id
            WHERE q.company_id=u.company AND q.product_id=u.product AND (q.owner_id IS NULL OR q.owner_id=c.partner_id)
              AND l.usage IN ('internal','transit') AND (l.company_id=u.company OR l.company_id IS NULL)
              AND (u.site=0 OR l.warehouse_id=u.site)
         ) AS physical
         WHERE COALESCE(p.quantity,0)<>physical.qty LIMIT 1",
        &[&companies,&books,&products,&sites],
    ).await?;
    if let Some(r) = mismatch.first() {
        let product: i64 = r.try_get(0).map_err(decode)?;
        let physical: Decimal = r.try_get(1).map_err(decode)?;
        let financial: Decimal = r.try_get(2).map_err(decode)?;
        return Err(Error::validation(format!(
            "Product #{product} has {physical} owned units and {financial} valued units. Complete its approved opening balances and reconcile stock before posting."
        )));
    }
    Ok(())
}

async fn process_book(
    env: &Env,
    tx: &mut Transaction,
    m: &Movement,
    p: PostingProfile,
    site: Option<i64>,
    inbound: bool,
    event: &str,
) -> Result<()> {
    let u = Unit::new(m.company, m.product, site, &p)?;
    if !tx.query("SELECT 1 FROM stock_cost_distribution WHERE move_line_id=$1 AND serial_id IS NOT DISTINCT FROM $2 AND book_id=$3 LIMIT 1",&[&m.line,&m.serial,&p.book_id]).await?.is_empty(){return Ok(());}
    let method = costing::Method::parse(&p.method)?;
    if inbound && method == costing::Method::Specific && m.lot.is_none() {
        return Err(Error::validation(
            "Specific identification requires a lot or serial number. Enable tracking and identify the received stock.",
        ));
    }
    crate::adjustment::check_open_period(tx, m.company, p.book_id, m.product, u.site, m.date)
        .await?;
    let (cur, inc) = currency(tx, m.company).await?;
    let balance = u.balance(tx, Some(m.date), &p.method).await?;
    let mut po_line = None;
    let mut foreign = None;
    let mut std = None;
    let returned = matches!(m.flow, Flow::CustomerReturn | Flow::VendorReturn);
    // Goods that moved before the book started have no entry to undo. They come back, or leave, at
    // the present cost like any other movement of the opening stock.
    let unrecorded = returned && returns::before_book(tx, m, p.book_id).await?;
    if (unrecorded || matches!(m.flow, Flow::Receipt | Flow::Gain | Flow::ProductionIn))
        && method == costing::Method::Standard
    {
        std = crate::adjustment::standard_at(tx, m.company, p.book_id, m.product, u.site, m.date)
            .await?;
    }
    let label = format!(
        "Inventory · {event} · stock move #{} · line #{}",
        m.movement, m.line
    );
    if returned && !unrecorded {
        return returns::post(env, tx, m, &p, u, balance, method, cur, inc, &label).await;
    }
    if m.flow == Flow::Transfer {
        return transfer(env, tx, m, &p, u, balance, method, cur, inc, &label).await;
    }
    // Only an order-backed dispatch can be matched to a customer invoice. Unlinked
    // deliveries (including POS and free issues) keep their normal expense treatment.
    let sale = if m.flow == Flow::Delivery && !p.management {
        sales::delivery_source(env, tx, u, m.movement, p.delivered_interim_id.is_some()).await?
    } else {
        None
    };
    let mut layers = Vec::new();
    let (qty, value, source_value, counterpart, entries) = if inbound {
        let mut counterpart = match m.flow {
            Flow::Receipt => p.grni_id,
            Flow::ProductionIn => p
                .wip_id
                .ok_or_else(|| Error::validation("Configure the work in progress account."))?,
            Flow::CustomerReturn => p.cogs_id,
            _ => p.adjustment_id,
        };
        let actual = if m.flow == Flow::Receipt {
            let (po, amount, grni, document) = purchase_amount(env, tx, m, &p, inc).await?;
            po_line = Some(po);
            foreign = Some(document);
            counterpart = grni;
            amount
        } else if m.flow == Flow::ProductionIn {
            let source = match bundle::output_value(tx, m, &p, counterpart, inc).await? {
                Some(v) => Some(v),
                None => {
                    env.records("stock.move")?
                        .browse([m.movement])?
                        .call(
                            tx,
                            "_production_output_value",
                            (p.book_id, counterpart, m.qty, inc),
                        )
                        .await?
                }
            };
            match source {
                Some(cost) => cost,
                None => m.qty.checked_mul(std.ok_or_else(|| Error::validation(
                    "Receiving actual-cost production requires a source with costed component consumption.",
                ))?).ok_or_else(arithmetic)?,
            }
        } else {
            // A count gain and a return of goods sold before the book started use the current unit
            // cost, or a configured initial cost.
            let unit = if let Some(price) = std {
                price
            } else if balance.qty > Decimal::ZERO {
                balance
                    .cost()
                    .checked_div(balance.qty)
                    .ok_or_else(arithmetic)?
            } else if m.flow == Flow::Gain {
                empty_pool_gain_cost(env, tx, u, m.date).await?
            } else {
                item_cost(env, tx, m.company, m.product).await?
            };
            m.qty.checked_mul(unit).ok_or_else(arithmetic)?
        };
        let received = costing::receipt(method, m.qty, actual, std, inc)?;
        let amount = received
            .inventory_value
            .checked_add(received.variance)
            .ok_or_else(arithmetic)?;
        let mut entries = vec![
            (p.asset_id, received.inventory_value),
            (counterpart, -amount),
        ];
        if !received.variance.is_zero() {
            entries.push((
                p.variance_id.ok_or_else(|| {
                    Error::validation("Configure the purchase price variance account.")
                })?,
                received.variance,
            ));
        }
        (
            m.qty,
            received.inventory_value,
            amount,
            counterpart,
            entries,
        )
    } else {
        if m.flow == Flow::ProductionOut {
            crate::adjustment::require_unimpaired(tx, m.company, p.book_id, m.product, u.site)
                .await?;
        }
        let issue = deplete(tx, m, method, u, balance, inc).await?;
        let counterpart = match m.flow {
            Flow::Delivery if sale.is_some() => p.delivered_interim_id.ok_or_else(|| {
                Error::invariant("A deferred delivery requires its interim account.")
            })?,
            Flow::Delivery => p.cogs_id,
            Flow::VendorReturn => returns::billed_account(env, tx, m)
                .await?
                .unwrap_or(p.grni_id),
            Flow::ProductionOut => p
                .wip_id
                .ok_or_else(|| Error::validation("Configure the work in progress account."))?,
            _ => p.adjustment_id,
        };
        layers = issue.allocations;
        (
            -m.qty,
            -issue.value,
            -issue.value,
            counterpart,
            vec![(p.asset_id, -issue.value), (counterpart, issue.value)],
        )
    };

    let mut posting = Posting {
        unit: u,
        source: m.source(site, po_line),
        date: m.date,
        event,
        method: &p.method,
        quantity: qty,
        value,
        source_value,
        currency: cur,
        foreign,
        journal: p.journal_id,
        asset: p.asset_id,
        analytic: p.analytic_account_id,
        counterpart: Some(counterpart),
        grni: if m.flow == Flow::Receipt {
            counterpart
        } else {
            p.grni_id
        },
        voucher: None,
    };
    let id = posting
        .publish(env, tx, balance, &p, &label, &entries)
        .await?;
    if let Some(source) = sale {
        sales::match_delivery(env, tx, source, id, p.cogs_id, inc).await?;
    }
    if inbound && layered(method) {
        posting.open_layer(tx, id).await?;
    }
    for layer in layers {
        posting.consume(tx, id, &layer).await?;
    }
    if !inbound {
        crate::adjustment::release_allowance(
            env,
            tx,
            m.company,
            p.book_id,
            m.product,
            u.site,
            m.date,
            id,
            m.qty,
            balance.qty,
            inc,
        )
        .await?;
    }
    Ok(())
}

/// The last issue is the most recent carrying cost of an empty pool. A later
/// catalog edit must not change the value of units rediscovered in this warehouse.
async fn empty_pool_gain_cost(
    env: &Env,
    tx: &mut Transaction,
    unit: Unit,
    date: Date,
) -> Result<Decimal> {
    let history = tx.query(
        "SELECT value, quantity FROM stock_cost_distribution
         WHERE company_id=$1 AND book_id=$2 AND product_id=$3 AND cost_site_id IS NOT DISTINCT FROM $4
           AND quantity<0 AND value<0 AND move_line_id IS NOT NULL AND recognition_date<=$5
         ORDER BY recognition_date DESC, id DESC LIMIT 1",
        &[&unit.company, &unit.book, &unit.product, &unit.site, &date],
    ).await?;
    if let Some(row) = history.first() {
        let value: Decimal = row.try_get(0).map_err(decode)?;
        let quantity: Decimal = row.try_get(1).map_err(decode)?;
        return value.checked_div(quantity).ok_or_else(arithmetic);
    }
    let cost = item_cost(env, tx, unit.company, unit.product).await?;
    if cost.is_zero() {
        let product = env.records("product.product")?.browse([unit.product])?;
        let Cell::Str(name) = product.cell(tx, "display_name").await? else {
            return Err(Error::missing("A counted product has no display name."));
        };
        return Err(Error::validation(format!(
            "Set a positive unit cost for {name} before applying the inventory gain. No previous issue cost is available."
        )));
    }
    Ok(cost)
}

pub(super) async fn item_cost(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    product: i64,
) -> Result<Decimal> {
    let item = env
        .with_company(company)?
        .sudo(true)
        .records("product.product")?
        .browse([product])?;
    let vals: Vec<Decimal> = item.call(tx, "_get_standard_price", ()).await?;
    match vals.as_slice() {
        [v] if *v >= Decimal::ZERO => Ok(*v),
        _ => Err(Error::validation(
            "Set a valid unit cost for the inventory gain.",
        )),
    }
}
async fn deplete(
    tx: &mut Transaction,
    m: &Movement,
    method: costing::Method,
    u: Unit,
    b: Balance,
    inc: Decimal,
) -> Result<costing::Issue> {
    let layers = if layered(method) {
        let lot = if method == costing::Method::Specific {
            Some(
                m.lot
                    .ok_or_else(|| Error::validation("Identify the serial or lot being costed."))?,
            )
        } else {
            None
        };
        u.layers(tx, m.qty, lot).await?
    } else {
        Vec::new()
    };
    let mut selections = Vec::new();
    if method == costing::Method::Specific {
        let mut left = m.qty;
        for l in &layers {
            let q = left.min(l.quantity);
            selections.push(costing::Selection {
                source_id: l.source_id,
                quantity: q,
            });
            left = left.checked_sub(q).ok_or_else(arithmetic)?;
        }
    }
    costing::issue(method, m.qty, b.qty, b.cost(), &layers, &selections, inc)
}

async fn purchase_amount(
    env: &Env,
    tx: &mut Transaction,
    m: &Movement,
    p: &PostingProfile,
    inc: Decimal,
) -> Result<(i64, Decimal, i64, Foreign)> {
    if !env
        .registry()
        .addons()
        .iter()
        .any(|a| a.name == "purchase_stock")
    {
        return Err(Error::validation(
            "A perpetual supplier receipt needs a priced purchase order. Install the Purchase Stock bridge.",
        ));
    }
    // Use the purchase tax calculation, including its currency rounding. Older
    // orders have no opted-in tax and keep their original receipt basis.
    let rows=tx.query("SELECT l.id,l.price_subtotal+COALESCE(l.price_inventory_tax,0),l.product_uom_qty,o.currency_rate,o.currency_id=c.currency_id,o.currency_id,cur.rounding
        FROM stock_move m JOIN purchase_stock_receipt_move_link k ON k.move_id=COALESCE(m.backorder_root_move_id,m.id) AND k.company_id=m.company_id
        JOIN purchase_order_line l ON l.id=k.purchase_line_id AND l.company_id=k.company_id AND l.product_id=m.product_id
        JOIN purchase_order o ON o.id=l.order_id AND o.company_id=l.company_id JOIN res_company c ON c.id=o.company_id JOIN res_currency cur ON cur.id=o.currency_id WHERE m.id=$1 AND m.company_id=$2 AND o.state IN ('purchase','done')",&[&m.movement,&m.company]).await?;
    let [r] = rows.as_slice() else {
        return Err(Error::validation(
            "Link this supplier receipt to exactly one confirmed purchase line with a price.",
        ));
    };
    let po: i64 = r.try_get(0).map_err(decode)?;
    let subtotal: Decimal = r.try_get(1).map_err(decode)?;
    let qty: Decimal = r.try_get(2).map_err(decode)?;
    let rate: Decimal = if r.try_get(4).map_err(decode)? {
        Decimal::ONE
    } else {
        r.try_get(3).map_err(decode)?
    };
    if rate <= Decimal::ZERO || qty <= Decimal::ZERO || subtotal < Decimal::ZERO {
        return Err(Error::validation(
            "Check the quantity, net price and frozen exchange rate of the purchase line.",
        ));
    }
    let document_currency: i64 = r.try_get(5).map_err(decode)?;
    let rounding: Decimal = r.try_get(6).map_err(decode)?;
    let prior=tx.query("SELECT coalesce(sum(quantity),0),MIN(grni_account_id),MAX(grni_account_id),bool_and(transaction_currency_id=$4 AND exchange_rate=$5 AND transaction_rounding=$6) FROM stock_cost_distribution WHERE company_id=$1 AND purchase_line_id=$2 AND book_id=$3 AND event IN ('receipt','vendor_return')",&[&m.company,&po,&p.book_id,&document_currency,&rate,&rounding]).await?;
    let r = prior
        .first()
        .ok_or_else(|| Error::invariant("Missing receipt aggregate."))?;
    let received: Decimal = r.try_get(0).map_err(decode)?;
    if r.try_get::<_, Option<bool>>(3).map_err(decode)? == Some(false) {
        return Err(Error::validation(
            "Split the purchase line before changing the frozen receipt currency, rate or monetary precision.",
        ));
    }
    let minimum: Option<i64> = r.try_get(1).map_err(decode)?;
    let maximum: Option<i64> = r.try_get(2).map_err(decode)?;
    if minimum != maximum {
        return Err(Error::validation(
            "Split purchase receipts that use different GRNI accounts.",
        ));
    }
    let mut historical_grni = minimum;
    if !p.management {
        for row in tx.query("SELECT DISTINCT account_id FROM stock_cost_bill_clearing WHERE company_id=$1 AND purchase_line_id=$2",&[&m.company,&po]).await? {
            let account: i64 = row.try_get(0).map_err(decode)?;
            if historical_grni.is_some_and(|prior| prior != account) {
                return Err(Error::validation("The purchase line has inconsistent historical clearing accounts."));
            }
            historical_grni=Some(account);
        }
    }
    let actual = receipt_share(subtotal, rate, received, m.qty, qty, inc)?;
    let amount = receipt_share(subtotal, Decimal::ONE, received, m.qty, qty, rounding)?;
    Ok((
        po,
        actual,
        historical_grni.unwrap_or(p.grni_id),
        Foreign {
            currency: document_currency,
            amount,
            rate,
            rounding,
        },
    ))
}

/// Value the arriving units at the present unit price, whatever the earlier receipts of the line cost.
/// The difference of two rounded cumulative amounts avoids overaccrual when the unit price is less
/// than the currency increment.
fn receipt_share(
    net: Decimal,
    rate: Decimal,
    received: Decimal,
    arriving: Decimal,
    ordered: Decimal,
    inc: Decimal,
) -> Result<Decimal> {
    let total = ExactRatio::quotient(net, rate)?;
    let increment = Increment::new(inc)?;
    let through = |quantity: Decimal| -> Result<Decimal> {
        Ok(total
            .checked_mul(&ExactRatio::quotient(quantity, ordered)?)?
            .quantize(&increment, RoundingMode::HalfAwayFromZero)?)
    };
    through(received.checked_add(arriving).ok_or_else(arithmetic)?)?
        .checked_sub(through(received)?)
        .ok_or_else(arithmetic)
}

#[allow(clippy::too_many_arguments)]
async fn transfer(
    env: &Env,
    tx: &mut Transaction,
    m: &Movement,
    p: &PostingProfile,
    from: Unit,
    prior: Balance,
    method: costing::Method,
    currency_id: i64,
    inc: Decimal,
    label: &str,
) -> Result<()> {
    let dest = if p.management {
        crate::profile::shadow_profiles(env, tx, m.company, m.product, m.to_site, m.date, "transit")
            .await?
            .into_iter()
            .find(|v| v.book_id == p.book_id)
    } else {
        crate::profile::resolve(env, tx, m.company, m.product, m.to_site, m.date, "transit").await?
    }
    .ok_or_else(|| Error::validation("Destination warehouse has no matching posting book."))?;
    let to = Unit::new(m.company, m.product, m.to_site, &dest)?;
    if to.book != from.book || p.method != dest.method {
        return Err(Error::validation(
            "Harmonize the methods and book on both sides of this internal transfer.",
        ));
    }
    if to.site == from.site {
        if dest.asset_id != p.asset_id {
            return Err(Error::validation(
                "Use site valuation pools when transfers change the inventory control account.",
            ));
        }
        return Ok(());
    }
    crate::adjustment::check_open_period(tx, to.company, to.book, to.product, to.site, m.date)
        .await?;
    let target = to.balance(tx, Some(m.date), &dest.method).await?;
    let result = deplete(tx, m, method, from, prior, inc).await?;
    let v = result.value;
    let dest_value = if method == costing::Method::Standard {
        let approved =
            crate::adjustment::standard_at(tx, to.company, to.book, to.product, to.site, m.date)
                .await?;
        costing::receipt(method, m.qty, v, approved, inc)?.inventory_value
    } else {
        v
    };
    let mut entries = vec![(p.asset_id, -v), (dest.asset_id, dest_value)];
    let variance = v.checked_sub(dest_value).ok_or_else(arithmetic)?;
    if !variance.is_zero() {
        let account = dest.variance_id.ok_or_else(|| {
            Error::validation(
                "Configure the destination warehouse's standard cost variance account.",
            )
        })?;
        entries.push((account, variance));
    }
    let mut out = Posting {
        unit: from,
        source: m.source(m.from_site, None),
        date: m.date,
        event: "transfer_out",
        method: &p.method,
        quantity: -m.qty,
        value: -v,
        source_value: -v,
        currency: currency_id,
        foreign: None,
        journal: p.journal_id,
        asset: p.asset_id,
        analytic: if variance.is_zero() {
            p.analytic_account_id
        } else {
            dest.analytic_account_id
        },
        counterpart: Some(dest.asset_id),
        grni: p.grni_id,
        voucher: None,
    };
    let id = out.publish(env, tx, prior, p, label, &entries).await?;
    for layer in result.allocations {
        out.consume(tx, id, &layer).await?;
    }
    let receive = Posting {
        unit: to,
        source: m.source(m.to_site, None),
        event: "transfer_in",
        quantity: m.qty,
        value: dest_value,
        source_value: v,
        asset: dest.asset_id,
        analytic: dest.analytic_account_id,
        counterpart: Some(p.asset_id),
        ..out
    };
    let receipt = receive.append(tx, target).await?;
    if layered(method) {
        receive.open_layer(tx, receipt).await?;
    }
    receive
        .allocation(
            tx,
            receipt,
            &costing::Layer {
                source_id: id,
                quantity: m.qty,
                value: v,
            },
            "transfer",
        )
        .await?;
    crate::adjustment::transfer_allowance(
        env,
        tx,
        from.company,
        from.book,
        from.product,
        from.site,
        to.site,
        m.date,
        id,
        receipt,
        m.qty,
        prior.value,
        v,
        inc,
        p,
        &dest,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_receipts_at_subcent_fx_absorb_only_their_cumulative_share() -> Result<()> {
        let mut amounts = Vec::new();
        for received in 0..4 {
            amounts.push(receipt_share(
                Decimal::from(4),
                Decimal::from(2),
                Decimal::from(received),
                Decimal::ONE,
                Decimal::from(4),
                Decimal::ONE,
            )?);
        }
        assert_eq!(
            amounts,
            [Decimal::ONE, Decimal::ZERO, Decimal::ONE, Decimal::ZERO]
        );
        Ok(())
    }
    #[test]
    fn ownership_boundaries_and_returns() {
        assert_eq!(
            flow("supplier", "internal", false, true).unwrap(),
            Some(Flow::Receipt)
        );
        assert_eq!(
            flow("internal", "customer", true, false).unwrap(),
            Some(Flow::Delivery)
        );
        assert_eq!(
            flow("customer", "internal", false, true).unwrap(),
            Some(Flow::CustomerReturn)
        );
        assert_eq!(
            flow("internal", "supplier", true, false).unwrap(),
            Some(Flow::VendorReturn)
        );
        assert_eq!(
            flow("internal", "internal", true, true).unwrap(),
            Some(Flow::Transfer)
        );
        assert_eq!(flow("supplier", "customer", false, false).unwrap(), None);
        assert!(flow("unexpected", "internal", false, true).is_err());
    }
}
