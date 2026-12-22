// SPDX-License-Identifier: MIT OR Apache-2.0
//! Order-to-cash golden suite: partial delivery, backorder, delivered-quantity
//! invoicing, partial payment and reconcile, return with credit note, service lines, tax,
//! discount rounding, foreign currency and a second warehouse, each against synthetic data built
//! inside the test database. Amounts follow the anchor examples (4 of 10 delivered, 150 each).

use erp_fields::Decimal;
use erp_orm::UserId;

use super::prices::dec;
use super::*;

// ---------------------------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------------------------

/// The template database (sale, stock and stock accounting installed) cloned for one case; the
/// same template as the delivery cases, so it is built once per run.
async fn stock_sales(pool_size: usize) -> (TestDb, Orm) {
    let db = TemplateDb::builder("erp-suite-sale:sale_stock_account:v1")
        .pool_size(pool_size)
        .clone_or_init(move |pool| async move {
            let system = system_for_pool(pool, true);
            let initialized = Box::pin(system.initialize(InitOptions::new()))
                .await
                .map_err(|e| e.to_string())?;
            if !initialized.post_commit.is_clean() {
                return Err(format!(
                    "initialize post_commit not clean: {:?}",
                    initialized.post_commit
                ));
            }
            let modules = ["sale", "stock_account"]
                .iter()
                .map(|name| ModuleName::new(*name).unwrap())
                .collect::<Vec<_>>();
            let installed = Box::pin(
                system.button_immediate_install(&system.system_env(Context::new()), &modules),
            )
            .await
            .map_err(|e| e.to_string())?;
            if !installed.post_commit.is_clean() {
                return Err(format!(
                    "install post_commit not clean: {:?}",
                    installed.post_commit
                ));
            }
            Ok::<(), String>(())
        })
        .await
        .unwrap();
    let system = system_with_stock(&db, true);
    let loaded = Box::pin(system.load()).await.unwrap();
    (db, loaded.orm)
}

struct Rig {
    db: TestDb,
    orm: Orm,
    tx: Transaction,
    world: World,
    env: erp_sdk::Env,
    salesperson: i64,
    location: i64,
    operation: i64,
}

/// A stock-enabled database with one customer, one sales journal and one bank journal, all in
/// the main company, and a salesperson. Everything runs in one fixture transaction.
async fn rig() -> Rig {
    let (db, orm) = stock_sales(8).await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    admin(&mut tx).await;
    let world = world(&mut tx).await;
    let env = tx.env().with_company(world.company).unwrap();
    let (_income, _journal) = super::lines::invoice_chart(&mut tx, &env, world.company).await;
    let salesperson = user(&mut tx, "golden-sales", "group_sale_salesman").await;
    let row = &tx
        .query(
            "SELECT lot_stock_id,out_type_id FROM stock_warehouse WHERE company_id=$1",
            &[&world.company],
        )
        .await
        .unwrap()[0];
    let (location, operation): (i64, i64) = (row.get(0), row.get(1));
    bank_journal(&mut tx, world.company).await;
    Rig {
        db,
        orm,
        tx,
        world,
        env,
        salesperson,
        location,
        operation,
    }
}

/// A bank journal with an outstanding account on its manual method lines, so a payment posts.
async fn bank_journal(tx: &mut Transaction, company: i64) {
    let env = tx.env().with_company(company).unwrap();
    let mut accounts = Vec::new();
    for (code, kind) in [("GLB101", "asset_cash"), ("GLB111", "asset_current")] {
        let account = env
            .records("account.account")
            .unwrap()
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("code", Cell::Str(code.into()))
                        .set_cell("name", Cell::Str(code.into()))
                        .set_cell("account_type", Cell::Str(kind.into())),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        accounts.push(account);
    }
    let journal = env
        .records("account.journal")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Golden bank".into()))
                    .set_cell("code", Cell::Str("GLBK".into()))
                    .set_cell("type", Cell::Str("bank".into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("default_account_id", Cell::Id(accounts[0])),
            ],
        )
        .await
        .unwrap();
    let lines = journal
        .related(tx, "payment_method_line_ids")
        .await
        .unwrap();
    lines
        .write(
            tx,
            RawVals::new().set_cell("payment_account_id", Cell::Id(accounts[1])),
        )
        .await
        .unwrap();
}

/// A storable goods product (or a service when `kind` is `service`) with the invoice `policy`,
/// the sales `price` and a cost of 100.
async fn item(r: &mut Rig, name: &str, kind: &str, policy: &str, price: &str) -> i64 {
    r.env
        .records("product.product")
        .unwrap()
        .create(
            &mut r.tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(name.into()))
                    .set_cell("type", Cell::Str(kind.into()))
                    .set_cell("invoice_policy", Cell::Str(policy.into()))
                    .set_cell("is_storable", Cell::Bool(kind == "consu"))
                    .set_cell("list_price", Cell::Decimal(dec(price)))
                    .set_cell("standard_price", Cell::Decimal(dec("100"))),
            ],
        )
        .await
        .unwrap()
        .ids()[0]
}

/// One order line: product, quantity, unit price, discount percent and sales taxes.
struct L<'a>(i64, &'a str, &'a str, &'a str, &'a [i64]);

/// A draft order of the salesperson with the given lines; returns it with its line ids.
async fn quote(r: &mut Rig, lines: &[L<'_>], extra: RawVals) -> (Records, Vec<i64>) {
    let commands: Vec<Command> = lines
        .iter()
        .map(|L(product, qty, price, discount, taxes)| {
            Command::create(
                RawVals::new()
                    .set_cell("product_id", Cell::Id(*product))
                    .set_cell("product_uom_qty", Cell::Decimal(dec(qty)))
                    .set_cell("price_unit", Cell::Decimal(dec(price)))
                    .set_cell("discount", Cell::Decimal(dec(discount)))
                    .set_commands("tax_ids", [Command::set(taxes.iter().map(|t| id(*t)))]),
            )
        })
        .collect();
    let order = order(
        &mut r.tx,
        &r.world,
        extra
            .set_cell("user_id", Cell::Id(r.salesperson))
            .set_commands("order_line", commands),
    )
    .await;
    let order_id = order.ids()[0];
    let rows =
        r.tx.query(
            "SELECT id FROM sale_order_line WHERE order_id = $1 ORDER BY id",
            &[&order_id],
        )
        .await
        .unwrap();
    let ids = rows.iter().map(|row| row.get::<_, i64>(0)).collect();
    (order.with_env(r.env.clone()), ids)
}

fn rec(r: &Rig, model: &str, ids: i64) -> Records {
    r.env.records(model).unwrap().browse([ids]).unwrap()
}

async fn confirm(r: &mut Rig, order: &Records) {
    order
        .call::<(), ()>(&mut r.tx, "action_confirm", ())
        .await
        .unwrap();
}

/// Put `qty` of `product` on hand in the stock location `location`.
async fn on_hand(r: &mut Rig, product: i64, location: i64, qty: i64) {
    let company = r.world.company;
    let changed = r
        .tx
        .execute(
            "UPDATE stock_quant SET quantity=quantity+$4::int8 WHERE company_id=$1 AND product_id=$2 AND location_id=$3",
            &[&company, &product, &location, &qty],
        )
        .await
        .unwrap();
    if changed == 0 {
        r.tx.execute(
            "INSERT INTO stock_quant (company_id,product_id,location_id,quantity,reserved_quantity,in_date) VALUES ($1,$2,$3,$4::int8,0,now())",
            &[&company, &product, &location, &qty],
        )
        .await
        .unwrap();
    }
}

async fn quantity_at(r: &mut Rig, product: i64, location: i64) -> Decimal {
    r.tx.flush().await.unwrap();
    let rows = r
        .tx
        .query(
            "SELECT COALESCE(sum(quantity),0)::text FROM stock_quant WHERE product_id=$1 AND location_id=$2",
            &[&product, &location],
        )
        .await
        .unwrap();
    dec(&rows[0].get::<_, String>(0))
}

async fn backorder_policy(r: &mut Rig, policy: &str) {
    rec(r, "stock.picking.type", r.operation)
        .write(
            &mut r.tx,
            RawVals::new().set_cell("create_backorder", Cell::Str(policy.into())),
        )
        .await
        .unwrap();
}

/// The first transfer of the order.
async fn first_transfer(r: &mut Rig, order: i64) -> i64 {
    r.tx.query(
        "SELECT picking_id FROM sale_stock_delivery_link WHERE order_id=$1 ORDER BY picking_id LIMIT 1",
        &[&order],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// The backorder transfer of `picking`, if one exists.
async fn backorder_of(r: &mut Rig, picking: i64) -> Option<i64> {
    r.tx.query(
        "SELECT id FROM stock_picking WHERE backorder_id=$1 ORDER BY id",
        &[&picking],
    )
    .await
    .unwrap()
    .first()
    .map(|row| row.get(0))
}

/// Reserve and validate a transfer with the quantities the stock allows.
async fn validate(r: &mut Rig, picking: i64) {
    let transfer = rec(r, "stock.picking", picking);
    transfer
        .call::<(), ()>(&mut r.tx, "action_assign", ())
        .await
        .unwrap();
    transfer
        .call::<(), ()>(&mut r.tx, "button_validate", ())
        .await
        .unwrap();
}

/// Open demand (not done, not cancelled) of the order's transfers, in product units.
async fn open_demand(r: &mut Rig, order: i64) -> Decimal {
    r.tx.flush().await.unwrap();
    let rows =
        r.tx.query(
            "SELECT COALESCE(sum(m.product_uom_qty),0)::text FROM stock_move m \
             JOIN stock_picking p ON p.id=m.picking_id \
             JOIN sale_order x ON x.name=p.origin \
             WHERE x.id=$1 AND m.state NOT IN ('done','cancel')",
            &[&order],
        )
        .await
        .unwrap();
    dec(&rows[0].get::<_, String>(0))
}

async fn n(r: &mut Rig, records: &Records, field: &str) -> Decimal {
    match records.cell(&mut r.tx, field).await.unwrap() {
        Cell::Decimal(value) => value.normalize(),
        Cell::Int(value) => Decimal::from(value),
        other => panic!("{field} is {other:?}"),
    }
}

async fn s(r: &mut Rig, records: &Records, field: &str) -> String {
    match records.cell(&mut r.tx, field).await.unwrap() {
        Cell::Str(value) => value.to_string(),
        other => panic!("{field} is {other:?}"),
    }
}

/// The draft customer invoice of the order.
async fn invoice(r: &mut Rig, order: &Records) -> Records {
    let action: Value = order
        .call(&mut r.tx, "action_create_draft_invoice", ())
        .await
        .unwrap();
    let invoice = match action {
        Value::Map(map) => match map.get("res_id") {
            Some(Value::Int(id)) => *id,
            other => panic!("no res_id in {other:?}"),
        },
        Value::Json(json) => json["res_id"].as_i64().unwrap(),
        other => panic!("not a window action: {other:?}"),
    };
    rec(r, "account.move", invoice)
}

async fn post(r: &mut Rig, invoice: &Records) {
    invoice
        .call::<(), ()>(&mut r.tx, "action_post", ())
        .await
        .unwrap();
}

/// Register a customer payment of `amount` (all that is due when `None`) for `invoices`.
async fn pay(r: &mut Rig, invoices: &[&Records], amount: Option<&str>) -> erp_fields::Result<()> {
    let ids: Vec<RecId> = invoices.iter().flat_map(|i| i.ids()).map(id).collect();
    let dialog = r
        .env
        .records("account.payment.register")
        .unwrap()
        .create(
            &mut r.tx,
            vec![RawVals::new().set_commands("invoice_ids", [Command::set(ids)])],
        )
        .await
        .unwrap();
    if let Some(amount) = amount {
        dialog
            .write(
                &mut r.tx,
                RawVals::new().set_cell("amount", Cell::Decimal(dec(amount))),
            )
            .await
            .unwrap();
    }
    tx_call(r, dialog).await
}

async fn tx_call(r: &mut Rig, dialog: Records) -> erp_fields::Result<()> {
    r.tx.savepoint(async move |tx| {
        dialog
            .call::<(), Value>(tx, "action_create_payments", ())
            .await
            .map(|_| ())
    })
    .await
}

/// The sum of the balances of a journal entry's lines: zero for a balanced entry.
async fn entry_balance(r: &mut Rig, entry: &Records) -> Decimal {
    r.tx.flush().await.unwrap();
    let mv = entry.ids()[0];
    let rows =
        r.tx.query(
            "SELECT COALESCE(sum(balance),0)::text FROM account_move_line WHERE move_id=$1",
            &[&mv],
        )
        .await
        .unwrap();
    dec(&rows[0].get::<_, String>(0))
}

/// The balance of the entry's lines of one display type.
async fn lines_of(r: &mut Rig, entry: &Records, display: &str) -> Decimal {
    r.tx.flush().await.unwrap();
    let mv = entry.ids()[0];
    let rows = r
        .tx
        .query(
            "SELECT COALESCE(sum(balance),0)::text FROM account_move_line WHERE move_id=$1 AND display_type=$2",
            &[&mv, &display],
        )
        .await
        .unwrap();
    dec(&rows[0].get::<_, String>(0))
}

/// The open receivable of an invoice as the reconcile engine sees it: the open item's residual,
/// or the line balance while the line has no open item yet; a fully reconciled line is closed.
async fn open_item(r: &mut Rig, entry: &Records) -> Decimal {
    r.tx.flush().await.unwrap();
    let mv = entry.ids()[0];
    let rows = r
        .tx
        .query(
            "SELECT COALESCE(sum(CASE WHEN l.full_reconcile_id IS NOT NULL THEN 0 ELSE COALESCE(o.amount_residual,l.balance) END),0)::text \
             FROM account_move_line l LEFT JOIN account_open_item o ON o.line_id=l.id \
             WHERE l.move_id=$1 AND l.display_type='payment_term'",
            &[&mv],
        )
        .await
        .unwrap();
    dec(&rows[0].get::<_, String>(0))
}

/// The ledger balance of every receivable line of the customer: the AR the books show.
async fn customer_ar(r: &mut Rig) -> Decimal {
    r.tx.flush().await.unwrap();
    let customer = r.world.customer;
    let rows =
        r.tx.query(
            "SELECT COALESCE(sum(l.balance),0)::text FROM account_move_line l \
             JOIN account_account a ON a.id=l.account_id \
             JOIN account_move m ON m.id=l.move_id \
             WHERE l.partner_id=$1 AND a.account_type='asset_receivable' AND m.state='posted'",
            &[&customer],
        )
        .await
        .unwrap();
    dec(&rows[0].get::<_, String>(0))
}

/// The sum of the open items of the customer's posted receivable lines.
async fn customer_open_items(r: &mut Rig) -> Decimal {
    r.tx.flush().await.unwrap();
    let customer = r.world.customer;
    let rows =
        r.tx.query(
            "SELECT COALESCE(sum(CASE WHEN l.full_reconcile_id IS NOT NULL THEN 0 \
                     ELSE COALESCE(o.amount_residual,l.balance) END),0)::text \
             FROM account_move_line l \
             JOIN account_account a ON a.id=l.account_id \
             JOIN account_move m ON m.id=l.move_id \
             LEFT JOIN account_open_item o ON o.line_id=l.id \
             WHERE l.partner_id=$1 AND a.account_type='asset_receivable' AND m.state='posted'",
            &[&customer],
        )
        .await
        .unwrap();
    dec(&rows[0].get::<_, String>(0))
}

async fn finish(r: Rig) {
    let Rig {
        db, mut tx, orm, ..
    } = r;
    tx.rollback().await.unwrap();
    drop(orm);
    db.cleanup().await.unwrap();
}

// ---------------------------------------------------------------------------------------------
// Partial delivery, backorder, short close, delivered-quantity invoice (anchor amounts)
// ---------------------------------------------------------------------------------------------

/// 4 of 10 delivered and invoiced at 150, a backorder of 6, then 4 more delivered with the
/// remaining 2 closed: the order closes at 8 delivered and 8 invoiced.
#[test]
fn golden_partial_delivery_backorder_close_and_delivered_invoices() {
    run(async {
        let mut r = rig().await;
        let goods = item(&mut r, "Golden goods", "consu", "delivery", "150").await;
        let (order, lines) =
            quote(&mut r, &[L(goods, "10", "150", "0", &[])], RawVals::new()).await;
        let order_id = order.ids()[0];
        let line = rec(&r, "sale.order.line", lines[0]);
        let loc = r.location;
        on_hand(&mut r, goods, loc, 4).await;
        backorder_policy(&mut r, "always").await;
        confirm(&mut r, &order).await;
        assert_eq!(s(&mut r, &order, "state").await, "sale");
        assert_eq!(open_demand(&mut r, order_id).await, dec("10"));
        // confirming twice is refused and changes nothing (one-effect retry)
        let again = order.call::<(), ()>(&mut r.tx, "action_confirm", ()).await;
        assert!(again.is_err());
        assert_eq!(open_demand(&mut r, order_id).await, dec("10"));

        // deliver 4 of 10
        let first = first_transfer(&mut r, order_id).await;
        validate(&mut r, first).await;
        assert_eq!(n(&mut r, &line, "qty_delivered").await, dec("4"));
        assert_eq!(n(&mut r, &line, "qty_to_invoice").await, dec("4"));
        assert_eq!(quantity_at(&mut r, goods, loc).await, dec("0"));
        // the validated transfer cannot be validated again
        let replay = rec(&r, "stock.picking", first)
            .call::<(), ()>(&mut r.tx, "button_validate", ())
            .await;
        assert!(replay.is_err());
        assert_eq!(n(&mut r, &line, "qty_delivered").await, dec("4"));
        // the backorder keeps the remaining 6
        let backorder = backorder_of(&mut r, first).await.expect("a backorder of 6");
        assert_eq!(open_demand(&mut r, order_id).await, dec("6"));

        // invoice the delivered 4: Dr AR 600 / Cr revenue 600
        let first_invoice = invoice(&mut r, &order).await;
        assert_eq!(n(&mut r, &first_invoice, "amount_total").await, dec("600"));
        assert_eq!(n(&mut r, &line, "qty_invoiced").await, dec("4"));
        post(&mut r, &first_invoice).await;
        assert_eq!(s(&mut r, &first_invoice, "state").await, "posted");
        assert_eq!(entry_balance(&mut r, &first_invoice).await, dec("0"));
        assert_eq!(
            lines_of(&mut r, &first_invoice, "payment_term").await,
            dec("600")
        );
        assert_eq!(
            lines_of(&mut r, &first_invoice, "product").await,
            dec("-600")
        );
        assert_eq!(open_item(&mut r, &first_invoice).await, dec("600"));
        assert_eq!(s(&mut r, &first_invoice, "payment_state").await, "not_paid");
        // nothing is left to invoice until more is delivered (one-effect retry)
        let retry = order
            .call::<(), Value>(&mut r.tx, "action_create_draft_invoice", ())
            .await;
        assert!(retry.is_err());
        // posting the posted invoice again leaves one posted entry
        let _ = first_invoice
            .call::<(), ()>(&mut r.tx, "action_post", ())
            .await;
        assert_eq!(s(&mut r, &first_invoice, "state").await, "posted");
        assert_eq!(
            lines_of(&mut r, &first_invoice, "payment_term").await,
            dec("600")
        );

        // deliver 4 of the remaining 6 and close the remainder without a backorder
        let loc = r.location;
        on_hand(&mut r, goods, loc, 4).await;
        backorder_policy(&mut r, "never").await;
        validate(&mut r, backorder).await;
        assert_eq!(n(&mut r, &line, "qty_delivered").await, dec("8"));
        assert_eq!(n(&mut r, &line, "qty_to_invoice").await, dec("4"));
        assert_eq!(open_demand(&mut r, order_id).await, dec("0"));
        assert_eq!(backorder_of(&mut r, backorder).await, None);
        assert_eq!(quantity_at(&mut r, goods, loc).await, dec("0"));
        let second_invoice = invoice(&mut r, &order).await;
        assert_eq!(n(&mut r, &second_invoice, "amount_total").await, dec("600"));
        post(&mut r, &second_invoice).await;
        assert_eq!(n(&mut r, &line, "qty_invoiced").await, dec("8"));
        // the ordered quantity is brought down to what was delivered: the order closes
        line.write(
            &mut r.tx,
            RawVals::new().set_cell("product_uom_qty", Cell::Decimal(dec("8"))),
        )
        .await
        .unwrap();
        assert_eq!(n(&mut r, &line, "qty_to_invoice").await, dec("0"));
        assert_eq!(s(&mut r, &line, "invoice_status").await, "invoiced");
        assert_eq!(s(&mut r, &order, "invoice_status").await, "invoiced");
        // AR is the sum of the open items: two invoices of 600, nothing paid
        assert_eq!(customer_ar(&mut r).await, dec("1200"));
        finish(r).await;
    });
}

/// Reducing the ordered quantity after a partial delivery must shrink the
/// open delivery demand to what is still owed.
// Tracking: P2-C6.
#[test]
#[ignore = "BUG P2-C6: reducing the ordered quantity leaves the open delivery demand unchanged"]
fn golden_reducing_the_ordered_quantity_shrinks_the_open_delivery() {
    run(async {
        let mut r = rig().await;
        let goods = item(&mut r, "Golden goods", "consu", "delivery", "150").await;
        let (order, lines) =
            quote(&mut r, &[L(goods, "10", "150", "0", &[])], RawVals::new()).await;
        let order_id = order.ids()[0];
        let line = rec(&r, "sale.order.line", lines[0]);
        let loc = r.location;
        on_hand(&mut r, goods, loc, 4).await;
        backorder_policy(&mut r, "always").await;
        confirm(&mut r, &order).await;
        let first = first_transfer(&mut r, order_id).await;
        validate(&mut r, first).await;
        assert_eq!(open_demand(&mut r, order_id).await, dec("6"));
        line.write(
            &mut r.tx,
            RawVals::new().set_cell("product_uom_qty", Cell::Decimal(dec("8"))),
        )
        .await
        .unwrap();
        // 8 ordered, 4 delivered: 4 are still owed
        assert_eq!(open_demand(&mut r, order_id).await, dec("4"));
        finish(r).await;
    });
}

// ---------------------------------------------------------------------------------------------
// Payments and reconcile
// ---------------------------------------------------------------------------------------------

/// A posted 600 invoice paid 250 then 350: partial with a residual of 350, then paid and
/// reconciled; each payment entry balances and a retry makes no extra payment.
#[test]
fn golden_partial_payment_then_full_reconcile() {
    run(async {
        let mut r = rig().await;
        let goods = item(&mut r, "Golden goods", "consu", "order", "150").await;
        let (order, _) = quote(&mut r, &[L(goods, "4", "150", "0", &[])], RawVals::new()).await;
        let loc = r.location;
        on_hand(&mut r, goods, loc, 4).await;
        confirm(&mut r, &order).await;
        let bill = invoice(&mut r, &order).await;
        post(&mut r, &bill).await;
        assert_eq!(n(&mut r, &bill, "amount_residual").await, dec("600"));

        pay(&mut r, &[&bill], Some("250")).await.unwrap();
        assert_eq!(s(&mut r, &bill, "payment_state").await, "partial");
        assert_eq!(n(&mut r, &bill, "amount_residual").await, dec("350"));
        assert_eq!(open_item(&mut r, &bill).await, dec("350"));
        // AR in the books: 600 invoiced less 250 collected
        assert_eq!(customer_ar(&mut r).await, dec("350"));

        pay(&mut r, &[&bill], None).await.unwrap();
        assert_eq!(s(&mut r, &bill, "payment_state").await, "paid");
        assert_eq!(n(&mut r, &bill, "amount_residual").await, dec("0"));
        assert_eq!(open_item(&mut r, &bill).await, dec("0"));
        assert_eq!(customer_ar(&mut r).await, dec("0"));
        let payments =
            r.tx.query(
                "SELECT id::int8, amount::text FROM account_payment ORDER BY id",
                &[],
            )
            .await
            .unwrap();
        let amounts: Vec<Decimal> = payments
            .iter()
            .map(|p| dec(&p.get::<_, String>(1)))
            .collect();
        assert_eq!(amounts, vec![dec("250"), dec("350")]);
        for payment in &payments {
            let entry: i64 =
                r.tx.query(
                    "SELECT move_id::int8 FROM account_payment WHERE id=$1",
                    &[&payment.get::<_, i64>(0)],
                )
                .await
                .unwrap()[0]
                    .get(0);
            let entry = rec(&r, "account.move", entry);
            assert_eq!(entry_balance(&mut r, &entry).await, dec("0"));
        }
        let receivable_reconciled: i64 = r
            .tx
            .query(
                "SELECT count(*) FROM account_move_line WHERE move_id=$1 AND display_type='payment_term' AND full_reconcile_id IS NULL",
                &[&bill.ids()[0]],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(receivable_reconciled, 0);
        // a paid invoice takes no third payment
        let paid_ids = vec![id(bill.ids()[0])];
        let registers = r.env.records("account.payment.register").unwrap();
        let third =
            r.tx.savepoint(async move |tx| {
                registers
                    .create(
                        tx,
                        vec![RawVals::new().set_commands("invoice_ids", [Command::set(paid_ids)])],
                    )
                    .await
                    .map(|_| ())
            })
            .await;
        assert!(
            third.is_err(),
            "a paid invoice cannot be put in a payment dialog"
        );
        let count: i64 =
            r.tx.query("SELECT count(*) FROM account_payment", &[])
                .await
                .unwrap()[0]
                .get(0);
        assert_eq!(count, 2, "{third:?}");
        finish(r).await;
    });
}

// ---------------------------------------------------------------------------------------------
// Return and credit notes
// ---------------------------------------------------------------------------------------------

async fn credit_wizard(r: &mut Rig, invoice: &Records, method: &str) -> Records {
    let wizard = r
        .env
        .records("account.move.reversal")
        .unwrap()
        .create(
            &mut r.tx,
            vec![
                RawVals::new()
                    .set_cell("move_id", Cell::Id(invoice.ids()[0]))
                    .set_cell("refund_method", Cell::Str(method.into())),
            ],
        )
        .await
        .unwrap();
    let action: Value = wizard.call(&mut r.tx, "reverse_moves", ()).await.unwrap();
    let Value::Json(action) = action else {
        panic!("a reversal action");
    };
    rec(r, "account.move", action["res_id"].as_i64().unwrap())
}

/// Deliver 4, invoice 600, collect 250, take 1 back and credit 1 (150): the credit note settles
/// against the open balance together with one more payment of what remains.
#[test]
fn golden_return_one_with_a_credit_note_against_a_partly_paid_invoice() {
    run(async {
        let mut r = rig().await;
        let goods = item(&mut r, "Golden goods", "consu", "delivery", "150").await;
        let (order, lines) = quote(&mut r, &[L(goods, "4", "150", "0", &[])], RawVals::new()).await;
        let order_id = order.ids()[0];
        let line = rec(&r, "sale.order.line", lines[0]);
        let loc = r.location;
        on_hand(&mut r, goods, loc, 4).await;
        confirm(&mut r, &order).await;
        let transfer = first_transfer(&mut r, order_id).await;
        validate(&mut r, transfer).await;
        let bill = invoice(&mut r, &order).await;
        post(&mut r, &bill).await;
        pay(&mut r, &[&bill], Some("250")).await.unwrap();
        assert_eq!(n(&mut r, &bill, "amount_residual").await, dec("350"));

        // the customer returns 1 unit: stock and delivered quantity follow
        let delivery = rec(&r, "stock.picking", transfer);
        let action: Value = delivery.call(&mut r.tx, "action_return", ()).await.unwrap();
        let Value::Map(action) = action else {
            panic!("return action");
        };
        let Value::Int(return_id) = action["res_id"] else {
            panic!("return ID");
        };
        let returned = rec(&r, "stock.picking", return_id);
        let return_move = returned.related(&mut r.tx, "move_ids").await.unwrap();
        return_move
            .write(
                &mut r.tx,
                RawVals::new().set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE)),
            )
            .await
            .unwrap();
        validate(&mut r, return_id).await;
        assert_eq!(n(&mut r, &line, "qty_delivered").await, dec("3"));
        assert_eq!(quantity_at(&mut r, goods, loc).await, dec("1"));

        // the credit note for the one returned unit: a draft copy cut down to quantity 1
        let credit = credit_wizard(&mut r, &bill, "refund").await;
        assert_eq!(s(&mut r, &credit, "state").await, "draft");
        assert_eq!(s(&mut r, &credit, "move_type").await, "out_refund");
        let credit_lines = credit.related(&mut r.tx, "invoice_line_ids").await.unwrap();
        credit_lines
            .write(
                &mut r.tx,
                RawVals::new().set_cell("quantity", Cell::Decimal(Decimal::ONE)),
            )
            .await
            .unwrap();
        post(&mut r, &credit).await;
        assert_eq!(n(&mut r, &credit, "amount_total").await, dec("150"));
        assert_eq!(entry_balance(&mut r, &credit).await, dec("0"));
        assert_eq!(lines_of(&mut r, &credit, "payment_term").await, dec("-150"));
        assert_eq!(lines_of(&mut r, &credit, "product").await, dec("150"));
        assert_eq!(n(&mut r, &line, "qty_invoiced").await, dec("3"));
        assert_eq!(n(&mut r, &line, "qty_delivered").await, dec("3"));
        // the invoice is untouched by posting the credit note; both stay open
        assert_eq!(n(&mut r, &bill, "amount_residual").await, dec("350"));
        assert_eq!(customer_ar(&mut r).await, dec("200"));

        // settle what remains: 350 due on the invoice less the 150 credit
        pay(&mut r, &[&bill, &credit], None).await.unwrap();
        assert_eq!(s(&mut r, &bill, "payment_state").await, "paid");
        assert_eq!(s(&mut r, &credit, "payment_state").await, "paid");
        assert_eq!(customer_ar(&mut r).await, dec("0"));
        finish(r).await;
    });
}

/// A full refund (post and reconcile) of a partly paid invoice: the books stay balanced
/// and AR equals the invoice less the payment less the credit.
#[test]
fn golden_full_refund_of_a_partly_paid_invoice_keeps_ar_equal_to_open_items() {
    run(async {
        let mut r = rig().await;
        let goods = item(&mut r, "Golden goods", "consu", "order", "150").await;
        let (order, _) = quote(&mut r, &[L(goods, "4", "150", "0", &[])], RawVals::new()).await;
        let loc = r.location;
        on_hand(&mut r, goods, loc, 4).await;
        confirm(&mut r, &order).await;
        let bill = invoice(&mut r, &order).await;
        post(&mut r, &bill).await;
        pay(&mut r, &[&bill], Some("250")).await.unwrap();
        let credit = credit_wizard(&mut r, &bill, "cancel").await;
        assert_eq!(s(&mut r, &credit, "state").await, "posted");
        assert_eq!(s(&mut r, &credit, "move_type").await, "out_refund");
        assert_eq!(n(&mut r, &credit, "amount_total").await, dec("600"));
        assert_eq!(entry_balance(&mut r, &credit).await, dec("0"));
        // 600 invoiced, 250 collected, 600 credited: the customer is owed 250
        assert_eq!(customer_ar(&mut r).await, dec("-250"));
        assert_eq!(customer_open_items(&mut r).await, dec("-250"));
        // the invoice's own open balance is closed by the credit
        assert_eq!(n(&mut r, &bill, "amount_residual").await, dec("0"));
        finish(r).await;
    });
}

// ---------------------------------------------------------------------------------------------
// Service line
// ---------------------------------------------------------------------------------------------

/// A service line makes no transfer, is invoiced on its ordered quantity and settles like any
/// receivable; mixed with goods, only the goods line moves.
#[test]
fn golden_service_line_makes_no_transfer_and_invoices_the_ordered_quantity() {
    run(async {
        let mut r = rig().await;
        let service = item(&mut r, "Golden installation", "service", "order", "500").await;
        let goods = item(&mut r, "Golden goods", "consu", "order", "150").await;
        let (order, lines) =
            quote(&mut r, &[L(service, "2", "500", "0", &[])], RawVals::new()).await;
        let order_id = order.ids()[0];
        confirm(&mut r, &order).await;
        let transfers: i64 =
            r.tx.query(
                "SELECT count(*) FROM sale_stock_delivery_link WHERE order_id=$1",
                &[&order_id],
            )
            .await
            .unwrap()[0]
                .get(0);
        assert_eq!(transfers, 0);
        let line = rec(&r, "sale.order.line", lines[0]);
        assert_eq!(n(&mut r, &line, "qty_to_invoice").await, dec("2"));
        let bill = invoice(&mut r, &order).await;
        assert_eq!(n(&mut r, &bill, "amount_total").await, dec("1000"));
        post(&mut r, &bill).await;
        assert_eq!(entry_balance(&mut r, &bill).await, dec("0"));
        assert_eq!(lines_of(&mut r, &bill, "payment_term").await, dec("1000"));
        assert_eq!(lines_of(&mut r, &bill, "product").await, dec("-1000"));
        pay(&mut r, &[&bill], None).await.unwrap();
        assert_eq!(s(&mut r, &bill, "payment_state").await, "paid");
        assert_eq!(customer_ar(&mut r).await, dec("0"));

        // goods and service on one order: one transfer with one move
        let (mixed, _) = quote(
            &mut r,
            &[
                L(goods, "3", "150", "0", &[]),
                L(service, "1", "500", "0", &[]),
            ],
            RawVals::new(),
        )
        .await;
        confirm(&mut r, &mixed).await;
        let mixed_id = mixed.ids()[0];
        let moves: i64 = r
            .tx
            .query(
                "SELECT count(*) FROM stock_move m JOIN sale_stock_delivery_link l ON l.picking_id=m.picking_id WHERE l.order_id=$1",
                &[&mixed_id],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(moves, 1);
        assert_eq!(open_demand(&mut r, mixed_id).await, dec("3"));
        finish(r).await;
    });
}

// ---------------------------------------------------------------------------------------------
// Second warehouse
// ---------------------------------------------------------------------------------------------

/// An order for the second warehouse is delivered by that warehouse's operation type from its
/// own stock, and the first warehouse's stock is untouched.
#[test]
fn golden_delivery_from_the_second_warehouse() {
    run(async {
        let mut r = rig().await;
        let company = r.world.company;
        let second = r
            .env
            .records("stock.warehouse")
            .unwrap()
            .create(
                &mut r.tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Golden second warehouse".into()))
                        .set_cell("code", Cell::Str("GLW2".into()))
                        .set_cell("company_id", Cell::Id(company)),
                ],
            )
            .await
            .unwrap();
        let second_out = many2one(&mut r.tx, &second, "out_type_id").await.unwrap();
        let second_stock = many2one(&mut r.tx, &second, "lot_stock_id").await.unwrap();
        assert_ne!(second_stock, r.location);
        let goods = item(&mut r, "Golden goods", "consu", "delivery", "150").await;
        on_hand(&mut r, goods, second_stock, 3).await;
        let loc = r.location;
        on_hand(&mut r, goods, loc, 1).await;
        let (order, lines) = quote(
            &mut r,
            &[L(goods, "3", "150", "0", &[])],
            RawVals::new().set_cell("warehouse_id", Cell::Id(second.ids()[0])),
        )
        .await;
        let order_id = order.ids()[0];
        let line = rec(&r, "sale.order.line", lines[0]);
        confirm(&mut r, &order).await;
        let transfer = first_transfer(&mut r, order_id).await;
        let row = &r
            .tx
            .query(
                "SELECT picking_type_id, location_id FROM stock_picking WHERE id=$1",
                &[&transfer],
            )
            .await
            .unwrap()[0];
        assert_eq!(row.get::<_, i64>(0), second_out);
        assert_eq!(row.get::<_, i64>(1), second_stock);
        validate(&mut r, transfer).await;
        assert_eq!(n(&mut r, &line, "qty_delivered").await, dec("3"));
        assert_eq!(quantity_at(&mut r, goods, second_stock).await, dec("0"));
        assert_eq!(quantity_at(&mut r, goods, loc).await, dec("1"));
        let bill = invoice(&mut r, &order).await;
        assert_eq!(n(&mut r, &bill, "amount_total").await, dec("450"));
        finish(r).await;
    });
}

// ---------------------------------------------------------------------------------------------
// Tax, discount and rounding
// ---------------------------------------------------------------------------------------------

/// A sales tax with one repartition line per document kind on a liability account; `included`
/// makes its prices tax-included.
async fn sales_tax(r: &mut Rig, name: &str, percent: &str, included: bool) -> i64 {
    super::prices::company_country(&mut r.tx, r.world.company).await;
    let tax = super::prices::tax(&mut r.tx, r.world.company, name, percent).await;
    let company = r.world.company;
    let account = r
        .env
        .records("account.account")
        .unwrap()
        .create(
            &mut r.tx,
            vec![
                RawVals::new()
                    .set_cell(
                        "code",
                        Cell::Str(format!("GLT{}", percent.replace('.', "")).into()),
                    )
                    .set_cell("name", Cell::Str(format!("{name} payable").into()))
                    .set_cell("account_type", Cell::Str("liability_current".into())),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    if included {
        rec(r, "account.tax", tax)
            .write(
                &mut r.tx,
                RawVals::new().set_cell("price_include_override", Cell::Str("tax_included".into())),
            )
            .await
            .unwrap();
    }
    r.tx.flush().await.unwrap();
    for document in ["invoice", "refund"] {
        let updated = r
            .tx
            .execute(
                "UPDATE account_tax_repartition_line SET account_id=$3 WHERE tax_id=$1 AND document_type=$2 AND repartition_type='tax'",
                &[&tax, &document, &account],
            )
            .await
            .unwrap();
        if updated == 0 {
            r.tx.execute(
                "INSERT INTO account_tax_repartition_line (factor_percent, repartition_type, document_type, account_id, tax_id, company_id, sequence, use_in_tax_closing) VALUES (100, 'tax', $2::text, $3, $1, $4, 2, true)",
                &[&tax, &document, &account, &company],
            )
            .await
            .unwrap();
        }
        let bases: i64 = r
            .tx
            .query(
                "SELECT count(*) FROM account_tax_repartition_line WHERE tax_id=$1 AND document_type=$2 AND repartition_type='base'",
                &[&tax, &document],
            )
            .await
            .unwrap()[0]
            .get(0);
        if bases == 0 {
            r.tx.execute(
                "INSERT INTO account_tax_repartition_line (factor_percent, repartition_type, document_type, account_id, tax_id, company_id, sequence, use_in_tax_closing) VALUES (100, 'base', $2::text, NULL, $1, $3, 1, false)",
                &[&tax, &document, &company],
            )
            .await
            .unwrap();
        }
    }
    tax
}

/// An 11 % tax added on top: 2 x 100 gives 200 + 22 = 222 on the order and on the posted
/// invoice, with the tax booked to its own account.
#[test]
fn golden_tax_exclusive_order_and_invoice_totals_agree() {
    run(async {
        let mut r = rig().await;
        let tax = sales_tax(&mut r, "Golden VAT 11%", "11", false).await;
        let service = item(&mut r, "Golden consulting", "service", "order", "100").await;
        let (order, lines) = quote(
            &mut r,
            &[L(service, "2", "100", "0", &[tax])],
            RawVals::new(),
        )
        .await;
        let line = rec(&r, "sale.order.line", lines[0]);
        assert_eq!(n(&mut r, &line, "price_subtotal").await, dec("200"));
        assert_eq!(n(&mut r, &line, "price_tax").await, dec("22"));
        assert_eq!(n(&mut r, &order, "amount_untaxed").await, dec("200"));
        assert_eq!(n(&mut r, &order, "amount_tax").await, dec("22"));
        assert_eq!(n(&mut r, &order, "amount_total").await, dec("222"));
        confirm(&mut r, &order).await;
        let bill = invoice(&mut r, &order).await;
        post(&mut r, &bill).await;
        assert_eq!(n(&mut r, &bill, "amount_untaxed").await, dec("200"));
        assert_eq!(n(&mut r, &bill, "amount_tax").await, dec("22"));
        assert_eq!(n(&mut r, &bill, "amount_total").await, dec("222"));
        assert_eq!(entry_balance(&mut r, &bill).await, dec("0"));
        assert_eq!(lines_of(&mut r, &bill, "payment_term").await, dec("222"));
        assert_eq!(lines_of(&mut r, &bill, "product").await, dec("-200"));
        assert_eq!(lines_of(&mut r, &bill, "tax").await, dec("-22"));
        pay(&mut r, &[&bill], None).await.unwrap();
        assert_eq!(s(&mut r, &bill, "payment_state").await, "paid");
        finish(r).await;
    });
}

/// An 11 % tax inside the price: 2 x 100 stays 200 in total, split 180.18 + 19.82, the same on
/// the order and on the posted invoice.
#[test]
fn golden_tax_inclusive_order_and_invoice_totals_agree() {
    run(async {
        let mut r = rig().await;
        let tax = sales_tax(&mut r, "Golden VAT 11% incl", "11", true).await;
        let service = item(&mut r, "Golden consulting", "service", "order", "100").await;
        let (order, lines) = quote(
            &mut r,
            &[L(service, "2", "100", "0", &[tax])],
            RawVals::new(),
        )
        .await;
        let line = rec(&r, "sale.order.line", lines[0]);
        assert_eq!(n(&mut r, &line, "price_total").await, dec("200"));
        assert_eq!(n(&mut r, &line, "price_subtotal").await, dec("180.18"));
        assert_eq!(n(&mut r, &line, "price_tax").await, dec("19.82"));
        assert_eq!(n(&mut r, &order, "amount_total").await, dec("200"));
        confirm(&mut r, &order).await;
        let bill = invoice(&mut r, &order).await;
        post(&mut r, &bill).await;
        assert_eq!(n(&mut r, &bill, "amount_untaxed").await, dec("180.18"));
        assert_eq!(n(&mut r, &bill, "amount_tax").await, dec("19.82"));
        assert_eq!(n(&mut r, &bill, "amount_total").await, dec("200"));
        assert_eq!(entry_balance(&mut r, &bill).await, dec("0"));
        assert_eq!(lines_of(&mut r, &bill, "payment_term").await, dec("200"));
        finish(r).await;
    });
}

/// A pricelist rule (20 % off the 100 list price) and a line discount (5 %), rounded per line
/// half away from zero on the currency increment, flow unchanged from order to invoice.
#[test]
fn golden_pricelist_line_discount_and_per_line_rounding() {
    run(async {
        let mut r = rig().await;
        let tax = sales_tax(&mut r, "Golden VAT 11%", "11", false).await;
        let service = item(&mut r, "Golden consulting", "service", "order", "100").await;
        let small = item(&mut r, "Golden small part", "service", "order", "0.35").await;
        let company = r.world.company;
        let company_rec = rec(&r, "res.company", company);
        let currency = many2one(&mut r.tx, &company_rec, "currency_id")
            .await
            .unwrap();
        let pricelist = r
            .env
            .records("product.pricelist")
            .unwrap()
            .create(
                &mut r.tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Golden partners".into()))
                        .set_cell("currency_id", Cell::Id(currency)),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        r.env
            .records("product.pricelist.item")
            .unwrap()
            .create(
                &mut r.tx,
                vec![
                    RawVals::new()
                        .set_cell("pricelist_id", Cell::Id(pricelist))
                        .set_cell("applied_on", Cell::Str("0_product_variant".into()))
                        .set_cell("product_id", Cell::Id(service))
                        .set_cell("compute_price", Cell::Str("discount".into()))
                        .set_cell("price_discount", Cell::Decimal(dec("20"))),
                ],
            )
            .await
            .unwrap();
        let (order, lines) = {
            let commands = [
                Command::create(
                    RawVals::new()
                        .set_cell("product_id", Cell::Id(service))
                        .set_cell("product_uom_qty", Cell::Decimal(dec("3")))
                        .set_cell("discount", Cell::Decimal(dec("5")))
                        .set_commands("tax_ids", [Command::set([id(tax)])]),
                ),
                Command::create(
                    RawVals::new()
                        .set_cell("product_id", Cell::Id(small))
                        .set_cell("product_uom_qty", Cell::Decimal(dec("3")))
                        .set_cell("discount", Cell::Decimal(dec("50")))
                        .set_commands("tax_ids", [Command::set([id(tax)])]),
                ),
            ];
            let order = order(
                &mut r.tx,
                &r.world,
                RawVals::new()
                    .set_cell("user_id", Cell::Id(r.salesperson))
                    .set_cell("pricelist_id", Cell::Id(pricelist))
                    .set_commands("order_line", commands),
            )
            .await;
            let rows =
                r.tx.query(
                    "SELECT id FROM sale_order_line WHERE order_id=$1 ORDER BY id",
                    &[&order.ids()[0]],
                )
                .await
                .unwrap();
            let ids: Vec<i64> = rows.iter().map(|row| row.get(0)).collect();
            (order.with_env(r.env.clone()), ids)
        };
        let first = rec(&r, "sale.order.line", lines[0]);
        let second = rec(&r, "sale.order.line", lines[1]);
        // 100 less 20 % = 80; 3 x 80 less 5 % = 228.00, tax 25.08
        assert_eq!(n(&mut r, &first, "price_unit").await, dec("80"));
        assert_eq!(n(&mut r, &first, "price_subtotal").await, dec("228"));
        assert_eq!(n(&mut r, &first, "price_tax").await, dec("25.08"));
        // 3 x 0.35 = 1.05 less 50 % = 0.525 -> 0.53; tax 0.0583 -> 0.06
        assert_eq!(n(&mut r, &second, "price_unit").await, dec("0.35"));
        assert_eq!(n(&mut r, &second, "price_subtotal").await, dec("0.53"));
        assert_eq!(n(&mut r, &second, "price_tax").await, dec("0.06"));
        assert_eq!(n(&mut r, &order, "amount_untaxed").await, dec("228.53"));
        assert_eq!(n(&mut r, &order, "amount_tax").await, dec("25.14"));
        assert_eq!(n(&mut r, &order, "amount_total").await, dec("253.67"));
        confirm(&mut r, &order).await;
        let bill = invoice(&mut r, &order).await;
        assert_eq!(n(&mut r, &bill, "amount_untaxed").await, dec("228.53"));
        assert_eq!(n(&mut r, &bill, "amount_total").await, dec("253.67"));
        post(&mut r, &bill).await;
        assert_eq!(entry_balance(&mut r, &bill).await, dec("0"));
        assert_eq!(lines_of(&mut r, &bill, "payment_term").await, dec("253.67"));
        finish(r).await;
    });
}

// ---------------------------------------------------------------------------------------------
// Foreign-currency customer
// ---------------------------------------------------------------------------------------------

/// A foreign-currency customer invoice (100 at 0.9 per home unit, posted on the rate day) is
/// paid in full in that currency on the same rate: paid, and AR settles to zero at home.
#[test]
fn golden_foreign_currency_invoice_paid_at_the_document_rate() {
    run(async {
        let mut r = rig().await;
        let (_, foreign, pricelist) = super::prices::foreign_pricelist(&mut r.tx, &r.world).await;
        let service = item(&mut r, "Golden consulting", "service", "order", "100").await;
        let (order, _) = quote(
            &mut r,
            &[L(service, "1", "100", "0", &[])],
            RawVals::new().set_cell("pricelist_id", Cell::Id(pricelist)),
        )
        .await;
        assert_eq!(
            many2one(&mut r.tx, &order, "currency_id").await,
            Some(foreign)
        );
        confirm(&mut r, &order).await;
        let bill = invoice(&mut r, &order).await;
        bill.write(
            &mut r.tx,
            RawVals::new().set_cell(
                "invoice_date",
                Cell::Date(erp_fields::Date::from_ymd(2026, 1, 15).unwrap()),
            ),
        )
        .await
        .unwrap();
        post(&mut r, &bill).await;
        assert_eq!(
            many2one(&mut r.tx, &bill, "currency_id").await,
            Some(foreign)
        );
        assert_eq!(n(&mut r, &bill, "amount_total").await, dec("100"));
        assert_eq!(entry_balance(&mut r, &bill).await, dec("0"));
        pay(&mut r, &[&bill], None).await.unwrap();
        assert_eq!(s(&mut r, &bill, "payment_state").await, "paid");
        assert_eq!(n(&mut r, &bill, "amount_residual").await, dec("0"));
        finish(r).await;
    });
}

/// The same invoice paid after the rate moved (0.9 to 0.8 per home unit, the new rate dated the
/// day before the payment) is paid in the foreign currency and leaves no residual at home: the
/// difference is posted as a realised exchange gain or loss.
// Tracking: P2-C3, decided in P2-R1.
#[test]
fn golden_foreign_currency_invoice_paid_at_a_changed_rate_posts_the_exchange_difference() {
    run(async {
        let mut r = rig().await;
        let (_, foreign, pricelist) = super::prices::foreign_pricelist(&mut r.tx, &r.world).await;
        let company = r.world.company;
        let later = erp_fields::Date::from_ymd(2026, 6, 30).unwrap();
        // the latest rate on or before the payment date applies
        let rate_day = erp_fields::Date::from_ymd(2026, 6, 29).unwrap();
        let home = {
            let company_rec = rec(&r, "res.company", company);
            many2one(&mut r.tx, &company_rec, "currency_id")
                .await
                .unwrap()
        };
        for (currency, rate) in [(home, "1"), (foreign, "0.8")] {
            r.env
                .records("res.currency.rate")
                .unwrap()
                .create(
                    &mut r.tx,
                    vec![
                        RawVals::new()
                            .set_cell("name", Cell::Date(rate_day))
                            .set_cell("rate", Cell::Decimal(dec(rate)))
                            .set_cell("currency_id", Cell::Id(currency))
                            .set_cell("company_id", Cell::Id(company)),
                    ],
                )
                .await
                .unwrap();
        }
        // where the company books a realised difference
        let mut settings = RawVals::new();
        for (field, model, code, kind_field, kind) in [
            (
                "income_currency_exchange_account_id",
                "account.account",
                "GFX710",
                "account_type",
                "income_other",
            ),
            (
                "expense_currency_exchange_account_id",
                "account.account",
                "GFX720",
                "account_type",
                "expense",
            ),
            (
                "currency_exchange_journal_id",
                "account.journal",
                "GFXJ",
                "type",
                "general",
            ),
        ] {
            let mut vals = RawVals::new()
                .set_cell("code", Cell::Str(code.into()))
                .set_cell("name", Cell::Str(code.into()))
                .set_cell(kind_field, Cell::Str(kind.into()));
            if model == "account.journal" {
                vals = vals.set_cell("company_id", Cell::Id(company));
            }
            let created = r
                .env
                .records(model)
                .unwrap()
                .create(&mut r.tx, vec![vals])
                .await
                .unwrap()
                .ids()[0];
            settings = settings.set_cell(field, Cell::Id(created));
        }
        rec(&r, "res.company", company)
            .write(&mut r.tx, settings)
            .await
            .unwrap();
        let service = item(&mut r, "Golden consulting", "service", "order", "100").await;
        let (order, _) = quote(
            &mut r,
            &[L(service, "1", "100", "0", &[])],
            RawVals::new().set_cell("pricelist_id", Cell::Id(pricelist)),
        )
        .await;
        confirm(&mut r, &order).await;
        let bill = invoice(&mut r, &order).await;
        bill.write(
            &mut r.tx,
            RawVals::new().set_cell(
                "invoice_date",
                Cell::Date(erp_fields::Date::from_ymd(2026, 1, 15).unwrap()),
            ),
        )
        .await
        .unwrap();
        post(&mut r, &bill).await;
        let dialog = r
            .env
            .records("account.payment.register")
            .unwrap()
            .create(
                &mut r.tx,
                vec![
                    RawVals::new()
                        .set_commands("invoice_ids", [Command::set([id(bill.ids()[0])])])
                        .set_cell("payment_date", Cell::Date(later)),
                ],
            )
            .await
            .unwrap();
        tx_call(&mut r, dialog).await.unwrap();
        // the payment is collected at the new rate: 100 / 0.8 = 125.00 at home
        r.tx.flush().await.unwrap();
        let collected =
            r.tx.query(
                "SELECT COALESCE(sum(l.balance),0)::text FROM account_payment p \
                 JOIN account_move_line l ON l.move_id=p.move_id \
                 JOIN account_account a ON a.id=l.account_id \
                 WHERE a.account_type='asset_receivable'",
                &[],
            )
            .await
            .unwrap()[0]
                .get::<_, String>(0);
        assert_eq!(dec(&collected), dec("-125"));
        // the home-currency difference (125.00 collected against 111.11 invoiced) is booked to
        // the company's exchange gain or loss account
        let booked: i64 = r
            .tx
            .query(
                "SELECT count(*) FROM account_move_line l JOIN res_company c ON c.id=l.company_id \
                 WHERE l.account_id IN (c.income_currency_exchange_account_id, c.expense_currency_exchange_account_id)",
                &[],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert!(booked > 0, "no exchange difference entry was posted");
        // fully paid in the invoice currency, and nothing left open at home
        assert_eq!(s(&mut r, &bill, "payment_state").await, "paid");
        assert_eq!(customer_ar(&mut r).await, dec("0"));
        finish(r).await;
    });
}

// ---------------------------------------------------------------------------------------------
// Access
// ---------------------------------------------------------------------------------------------

async fn inventory_only_user(tx: &mut Transaction, login: &str) -> i64 {
    let company = xmlid(tx, "base", "main_company").await;
    let group = xmlid(tx, "stock", "group_stock_user").await;
    let contact = partner(tx, RawVals::new().set_cell("name", Cell::Str(login.into()))).await;
    tx.env()
        .records("res.users")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(login.into()))
                    .set_cell("login", Cell::Str(login.into()))
                    .set_cell("partner_id", Cell::Id(contact))
                    .set_cell("company_id", Cell::Id(company))
                    .set_commands("company_ids", [Command::set([id(company)])])
                    .set_commands("group_ids", [Command::set([id(group)])]),
            ],
        )
        .await
        .unwrap()
        .ids()[0]
}

/// A user without Sales rights (Inventory only) cannot create, confirm or invoice an order, and
/// a sales-only user cannot create the customer invoice; nothing changes for the real owner.
#[test]
fn golden_roles_without_sales_or_accounting_rights_are_refused() {
    run(async {
        let mut r = rig().await;
        let stocker = inventory_only_user(&mut r.tx, "golden-stocker").await;
        let goods = item(&mut r, "Golden goods", "consu", "order", "150").await;
        let (order, _) = quote(&mut r, &[L(goods, "4", "150", "0", &[])], RawVals::new()).await;
        let order_id = order.ids()[0];
        let customer = r.world.customer;
        let company = r.world.company;
        let salesperson = r.salesperson;
        r.tx.commit().await.unwrap();
        let Rig { db, orm, .. } = r;
        let secured = policy_orm(&db, &orm).await;

        // Inventory-only: no creating, no confirming
        let mut tx = secured.begin(UserId::new(stocker).unwrap()).await.unwrap();
        let created = tx
            .savepoint(async |tx| {
                tx.env()
                    .records("sale.order")?
                    .create(
                        tx,
                        vec![
                            RawVals::new()
                                .set_cell("partner_id", Cell::Id(customer))
                                .set_cell("company_id", Cell::Id(company)),
                        ],
                    )
                    .await
                    .map(|_| ())
            })
            .await
            .expect_err("an Inventory user cannot create a sales order");
        assert_eq!(created.kind(), ErrorKind::Access, "{created}");
        let theirs = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([order_id])
            .unwrap();
        let confirmed = tx
            .savepoint(async |tx| theirs.call::<(), ()>(tx, "action_confirm", ()).await)
            .await
            .expect_err("an Inventory user cannot confirm a sales order");
        assert_eq!(confirmed.kind(), ErrorKind::Access, "{confirmed}");
        tx.rollback().await.unwrap();

        // the salesperson confirms, but cannot create the accounting document
        let mut tx = secured
            .begin(UserId::new(salesperson).unwrap())
            .await
            .unwrap();
        let mine = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([order_id])
            .unwrap();
        mine.call::<(), ()>(&mut tx, "action_confirm", ())
            .await
            .unwrap();
        let denied = tx
            .savepoint(async |tx| {
                mine.call::<(), Value>(tx, "action_create_draft_invoice", ())
                    .await
            })
            .await
            .expect_err("a salesperson cannot create accounting documents");
        assert_eq!(denied.kind(), ErrorKind::Access, "{denied}");
        tx.commit().await.unwrap();

        // the refusals left no invoice behind and the order confirmed once
        let mut tx = secured.begin(SUPERUSER_ID).await.unwrap();
        let invoices: i64 = tx
            .query(
                "SELECT count(*) FROM account_move \
                 WHERE invoice_origin IS NOT NULL AND move_type='out_invoice'",
                &[],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(invoices, 0);
        let order = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([order_id])
            .unwrap();
        assert_eq!(text(&mut tx, &order, "state").await, "sale");
        tx.rollback().await.unwrap();
        drop(secured);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}
