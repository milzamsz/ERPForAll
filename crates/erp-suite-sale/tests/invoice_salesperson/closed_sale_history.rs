// SPDX-License-Identifier: MIT OR Apache-2.0
//! A closed, partially delivered sale restored from its original documents: one completed outgoing
//! transfer, two posted customer invoices in different periods and one item split across them.
use super::*;
use erp_sdk::ValueMap;

const NUMBER: &str = "Closed Sale History";
const ORDER_DATE: &str = "2020-03-10 09:15:00";
const PICKED: &str = "2020-03-12 08:00:00";
const FIRST_INVOICE: &str = "2020-03-20";
const SECOND_INVOICE: &str = "2020-04-02";

/// The documents a replay must leave untouched: stock and journal counts, sequence cursors, and the
/// receipt, invoice-item link, delivery link, closed sale and ledger line counts.
#[derive(Debug, PartialEq)]
struct Footprint {
    stock: [i64; 5],
    sequences: Vec<(String, Option<i64>)>,
    counts: [i64; 5],
}

fn object<const N: usize>(values: [(&str, Value); N]) -> Value {
    Value::Map(std::sync::Arc::new(
        values.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
    ))
}

fn call(evidence: ValueMap) -> (Value,) {
    (Value::Map(std::sync::Arc::new(evidence)),)
}

fn digest() -> String {
    "c".repeat(64)
}

async fn install(f: &Fixture) -> Orm {
    let system = build_system(f.db.pool().clone(), true);
    let modules =
        ["sale_stock", "trade_history_migration"].map(|name| ModuleName::new(name).unwrap());
    let installation = system
        .button_immediate_install(&system.system_env(Context::new()), &modules)
        .await
        .unwrap();
    assert!(installation.post_commit.is_clean());
    installation.orm
}

async fn alias(tx: &mut Transaction, name: &str, model: &str, id: i64) {
    tx.execute(
        "INSERT INTO ir_model_data(module,name,model,res_id,noupdate) VALUES('__import__',$1,$2,$3,true)",
        &[&name, &model, &id],
    )
    .await
    .unwrap();
}

async fn one_id(tx: &mut Transaction, sql: &str, first: i64, second: i64) -> i64 {
    tx.query(sql, &[&first, &second]).await.unwrap()[0].get(0)
}

async fn storable(tx: &mut Transaction, company: i64, name: &str, policy: &str) -> i64 {
    create(
        tx,
        company,
        "product.product",
        RawVals::new()
            .set_cell("name", text(name))
            .set_cell("type", text("consu"))
            .set_cell("is_storable", Cell::Bool(true))
            .set_cell("invoice_policy", text(policy)),
    )
    .await
}

/// A posted customer invoice of `(product, quantity)` lines at 10 each, dated `date`.
async fn posted_original(
    tx: &mut Transaction,
    f: &Fixture,
    reference: &str,
    date: &str,
    lines: &[(i64, i32)],
) -> i64 {
    let unit = xmlid(tx, "uom", "product_uom_unit").await;
    let invoice = create(
        tx,
        f.company,
        "account.move",
        RawVals::new()
            .set_cell("move_type", text("out_invoice"))
            .set_cell("ref", text(reference))
            .set_cell("partner_id", Cell::Id(f.customer))
            .set_cell(
                "invoice_date",
                Cell::Date(erp_fields::Date::parse_odoo(date).unwrap()),
            )
            .set_commands(
                "invoice_line_ids",
                lines
                    .iter()
                    .map(|&(product, qty)| {
                        Command::create(
                            RawVals::new()
                                .set_cell("product_id", Cell::Id(product))
                                .set_cell("name", text("Shelf"))
                                .set_cell("product_uom_id", Cell::Id(unit))
                                .set_cell("quantity", Cell::Decimal(Decimal::from(qty)))
                                .set_cell("price_unit", Cell::Decimal(Decimal::from(10))),
                        )
                    })
                    .collect::<Vec<_>>(),
            ),
    )
    .await;
    env_of(tx, f.company)
        .records("account.move")
        .unwrap()
        .browse([invoice])
        .unwrap()
        .call::<(), ()>(tx, "action_post", ())
        .await
        .unwrap();
    invoice
}

struct World {
    company: i64,
    customer: i64,
    currency: i64,
    order: i64,
    /// Sale lines of the first and second product.
    lines: [i64; 2],
    picking: i64,
    /// Transfer moves of the first and second product.
    moves: [i64; 2],
    invoices: Vec<i64>,
    /// Invoice items: the first product on the first invoice, the second product on the first
    /// invoice, and the first product on the second invoice.
    items: Vec<i64>,
}

/// A completed short outgoing transfer, two posted invoices and a draft historical order whose
/// lines are the original documents' import identities.
async fn world(f: &Fixture, tx: &mut Transaction) -> World {
    staged(f, tx, false).await
}

async fn staged(f: &Fixture, tx: &mut Transaction, open: bool) -> World {
    let env = env_of(tx, f.company);
    let Cell::Id(currency) = env
        .records("res.company")
        .unwrap()
        .browse([f.company])
        .unwrap()
        .cell(tx, "currency_id")
        .await
        .unwrap()
    else {
        panic!("missing currency")
    };
    let unit = xmlid(tx, "uom", "product_uom_unit").await;
    let customers = xmlid(tx, "stock", "stock_location_customers").await;
    let rows = tx
        .query(
            "SELECT id::bigint, lot_stock_id::bigint, out_type_id::bigint FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
            &[&f.company],
        )
        .await
        .unwrap();
    let (warehouse, stock, out_type): (i64, i64, i64) =
        (rows[0].get(0), rows[0].get(1), rows[0].get(2));
    let shelf_a = storable(tx, f.company, "Shelf A", "order").await;
    let shelf_b = storable(
        tx,
        f.company,
        "Shelf B",
        if open { "delivery" } else { "order" },
    )
    .await;
    // Two of four A and one of two B are on hand, so the transfer completes short.
    tx.execute(
        "INSERT INTO stock_quant (company_id,product_id,location_id,quantity,reserved_quantity,in_date) VALUES ($1,$2,$3,2,0,now())",
        &[&f.company, &shelf_a, &stock],
    )
    .await
    .unwrap();
    tx.execute(
        "INSERT INTO stock_quant (company_id,product_id,location_id,quantity,reserved_quantity,in_date) VALUES ($1,$2,$3,1,0,now())",
        &[&f.company, &shelf_b, &stock],
    )
    .await
    .unwrap();
    env.records("stock.picking.type")
        .unwrap()
        .browse([out_type])
        .unwrap()
        .write(
            tx,
            RawVals::new().set_cell("create_backorder", Cell::Str("never".into())),
        )
        .await
        .unwrap();

    let stamp = erp_fields::DateTime::parse_odoo(PICKED).unwrap();
    let move_for = |product: i64, qty: i32| {
        Command::create(
            RawVals::new()
                .set_cell("company_id", Cell::Id(f.company))
                .set_cell("product_id", Cell::Id(product))
                .set_cell("uom_id", Cell::Id(unit))
                .set_cell("product_uom_qty", Cell::Decimal(Decimal::from(qty)))
                .set_cell("location_id", Cell::Id(stock))
                .set_cell("location_dest_id", Cell::Id(customers))
                .set_cell("date", Cell::DateTime(stamp)),
        )
    };
    let picking = create(
        tx,
        f.company,
        "stock.picking",
        RawVals::new()
            .set_cell("company_id", Cell::Id(f.company))
            .set_cell("partner_id", Cell::Id(f.customer))
            .set_cell("name", text("Closed Sale Delivery"))
            .set_cell("origin", text(NUMBER))
            .set_cell("picking_type_id", Cell::Id(out_type))
            .set_cell("location_id", Cell::Id(stock))
            .set_cell("location_dest_id", Cell::Id(customers))
            .set_cell("scheduled_date", Cell::DateTime(stamp))
            .set_commands("move_ids", [move_for(shelf_a, 4), move_for(shelf_b, 2)]),
    )
    .await;
    let outgoing = env
        .records("stock.picking")
        .unwrap()
        .browse([picking])
        .unwrap();
    outgoing
        .call::<(), ()>(tx, "action_assign", ())
        .await
        .unwrap();
    let move_a = one_id(
        tx,
        "SELECT id::bigint FROM stock_move WHERE picking_id=$1 AND product_id=$2",
        picking,
        shelf_a,
    )
    .await;
    let move_b = one_id(
        tx,
        "SELECT id::bigint FROM stock_move WHERE picking_id=$1 AND product_id=$2",
        picking,
        shelf_b,
    )
    .await;
    outgoing
        .call::<(), ()>(tx, "button_validate", ())
        .await
        .unwrap();

    let first_lines = if open {
        [(shelf_a, 2), (shelf_b, 1)]
    } else {
        [(shelf_a, 1), (shelf_b, 2)]
    };
    let first = posted_original(tx, f, "Original Invoice March", FIRST_INVOICE, &first_lines).await;
    let order = create(
        tx,
        f.company,
        "sale.order",
        RawVals::new()
            .set_cell("partner_id", Cell::Id(f.customer))
            .set_cell("name", text(NUMBER))
            .set_cell("warehouse_id", Cell::Id(warehouse))
            .set_cell(
                "date_order",
                Cell::DateTime(erp_fields::DateTime::parse_odoo(ORDER_DATE).unwrap()),
            )
            .set_commands(
                "order_line",
                [(shelf_a, 4), (shelf_b, 2)].map(|(product, qty)| {
                    Command::create(
                        RawVals::new()
                            .set_cell("product_id", Cell::Id(product))
                            .set_cell("product_uom_id", Cell::Id(unit))
                            .set_cell("name", text("Shelf"))
                            .set_cell("product_uom_qty", Cell::Decimal(Decimal::from(qty)))
                            .set_cell("price_unit", Cell::Decimal(Decimal::from(10))),
                    )
                }),
            ),
    )
    .await;
    let line_a = one_id(
        tx,
        "SELECT id::bigint FROM sale_order_line WHERE order_id=$1 AND product_id=$2",
        order,
        shelf_a,
    )
    .await;
    let line_b = one_id(
        tx,
        "SELECT id::bigint FROM sale_order_line WHERE order_id=$1 AND product_id=$2",
        order,
        shelf_b,
    )
    .await;
    let item_a1 = one_id(
        tx,
        "SELECT id::bigint FROM account_move_line WHERE move_id=$1 AND product_id=$2",
        first,
        shelf_a,
    )
    .await;
    let item_b1 = one_id(
        tx,
        "SELECT id::bigint FROM account_move_line WHERE move_id=$1 AND product_id=$2",
        first,
        shelf_b,
    )
    .await;
    let mut invoices = vec![first];
    let mut items = vec![item_a1, item_b1];
    if !open {
        let second = posted_original(
            tx,
            f,
            "Original Invoice April",
            SECOND_INVOICE,
            &[(shelf_a, 3)],
        )
        .await;

        let item_a2 = one_id(
            tx,
            "SELECT id::bigint FROM account_move_line WHERE move_id=$1 AND product_id=$2",
            second,
            shelf_a,
        )
        .await;

        invoices.push(second);
        items.push(item_a2);
        alias(tx, "inv2", "account.move", second).await;
        alias(tx, "i3", "account.move.line", item_a2).await;
    }
    alias(tx, "order", "sale.order", order).await;
    alias(tx, "s1", "sale.order.line", line_a).await;
    alias(tx, "s2", "sale.order.line", line_b).await;
    alias(tx, "picking", "stock.picking", picking).await;
    alias(tx, "m1", "stock.move", move_a).await;
    alias(tx, "m2", "stock.move", move_b).await;
    alias(tx, "inv1", "account.move", first).await;
    alias(tx, "i1", "account.move.line", item_a1).await;
    alias(tx, "i2", "account.move.line", item_b1).await;

    World {
        company: f.company,
        customer: f.customer,
        currency,
        order,
        lines: [line_a, line_b],
        picking,
        moves: [move_a, move_b],
        invoices,
        items,
    }
}

#[derive(Clone, Copy)]
enum Edit {
    Sound,
    MissingMove,
    ChangedMove,
    ChangedInvoice,
    SwappedParents,
    Overflow,
    Company(i64),
}

/// The wire evidence `contract.py` passes to `restore_invoiced_sale`, with one optional edit.
fn evidence(w: &World, edit: Edit) -> ValueMap {
    let move_name = if matches!(edit, Edit::MissingMove) {
        "__import__.m_missing"
    } else {
        "__import__.m1"
    };
    let first_move = if matches!(edit, Edit::ChangedMove) {
        w.moves[1]
    } else {
        w.moves[0]
    };
    let second_invoice = if matches!(edit, Edit::ChangedInvoice) {
        w.invoices[0]
    } else {
        w.invoices[1]
    };
    let company = if let Edit::Company(id) = edit {
        id
    } else {
        w.company
    };
    let (first_parent, second_parent) = if matches!(edit, Edit::SwappedParents) {
        ("__import__.inv2", "__import__.inv1")
    } else {
        ("__import__.inv1", "__import__.inv2")
    };
    let second_quantity = if matches!(edit, Edit::Overflow) {
        "79228162514264337593543950335"
    } else {
        "3"
    };
    let line_a = object([
        ("external_id", Value::str("__import__.s1")),
        ("sale_line_id", Value::Int(w.lines[0])),
        ("ordered", Value::str("4")),
        ("delivered", Value::str("2")),
        ("invoiced", Value::str("4")),
        (
            "moves",
            Value::list(vec![object([
                ("external_id", Value::str(move_name)),
                ("move_id", Value::Int(first_move)),
                ("quantity", Value::str("2")),
            ])]),
        ),
        (
            "invoice_items",
            Value::list(vec![
                object([
                    ("external_id", Value::str("__import__.i1")),
                    ("invoice_external_id", Value::str(first_parent)),
                    ("item_id", Value::Int(w.items[0])),
                    ("quantity", Value::str("1")),
                ]),
                object([
                    ("external_id", Value::str("__import__.i3")),
                    ("invoice_external_id", Value::str(second_parent)),
                    ("item_id", Value::Int(w.items[2])),
                    ("quantity", Value::str(second_quantity)),
                ]),
            ]),
        ),
    ]);
    let line_b = object([
        ("external_id", Value::str("__import__.s2")),
        ("sale_line_id", Value::Int(w.lines[1])),
        ("ordered", Value::str("2")),
        ("delivered", Value::str("1")),
        ("invoiced", Value::str("2")),
        (
            "moves",
            Value::list(vec![object([
                ("external_id", Value::str("__import__.m2")),
                ("move_id", Value::Int(w.moves[1])),
                ("quantity", Value::str("1")),
            ])]),
        ),
        (
            "invoice_items",
            Value::list(vec![object([
                ("external_id", Value::str("__import__.i2")),
                ("invoice_external_id", Value::str("__import__.inv1")),
                ("item_id", Value::Int(w.items[1])),
                ("quantity", Value::str("2")),
            ])]),
        ),
    ]);
    ValueMap::from([
        ("model".into(), Value::str("sale.order")),
        ("state".into(), Value::str("done")),
        ("source_has_stock_moves".into(), Value::Bool(true)),
        ("order_id".into(), Value::Int(w.order)),
        ("company_id".into(), Value::Int(company)),
        ("partner_id".into(), Value::Int(w.customer)),
        ("currency_id".into(), Value::Int(w.currency)),
        ("external_id".into(), Value::str("__import__.order")),
        ("number".into(), Value::str(NUMBER)),
        ("order_date".into(), Value::str(ORDER_DATE)),
        ("amount_total".into(), Value::str("60")),
        ("line_count".into(), Value::Int(2)),
        ("lines".into(), Value::list(vec![line_a, line_b])),
        (
            "transfers".into(),
            Value::list(vec![object([
                ("external_id", Value::str("__import__.picking")),
                ("picking_id", Value::Int(w.picking)),
            ])]),
        ),
        (
            "invoices".into(),
            Value::list(vec![
                object([
                    ("external_id", Value::str("__import__.inv1")),
                    ("move_id", Value::Int(w.invoices[0])),
                    ("invoice_date", Value::str(FIRST_INVOICE)),
                ]),
                object([
                    ("external_id", Value::str("__import__.inv2")),
                    ("move_id", Value::Int(second_invoice)),
                    ("invoice_date", Value::str(SECOND_INVOICE)),
                ]),
            ]),
        ),
        ("digest".into(), Value::str(digest())),
    ])
}

async fn footprint(tx: &mut Transaction) -> Footprint {
    let rows = tx
        .query(
            "SELECT (SELECT count(*) FROM trade_history_receipt),(SELECT count(*) FROM sale_invoice_item),(SELECT count(*) FROM sale_stock_delivery_move_link),(SELECT count(*) FROM sale_order WHERE state='sale'),(SELECT count(*) FROM account_move_line)",
            &[],
        )
        .await
        .unwrap();
    let row = &rows[0];
    Footprint {
        stock: super::invoiced_history::stock_outputs(tx).await,
        sequences: super::invoiced_history::sequence_cursors(tx).await,
        counts: std::array::from_fn(|i| row.get(i)),
    }
}

#[test]
fn closed_sale_history_restores_original_links_once_and_replays_stably() {
    run(async {
        let f = setup().await;
        let orm = install(&f).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company);
        let w = world(&f, &mut tx).await;
        let import = env.records("trade.history.receipt").unwrap();
        let order = env
            .records("sale.order")
            .unwrap()
            .browse([w.order])
            .unwrap();
        let lines = env
            .records("sale.order.line")
            .unwrap()
            .browse(w.lines)
            .unwrap();
        let invoices = env
            .records("account.move")
            .unwrap()
            .browse(w.invoices.iter().copied())
            .unwrap();
        let picking = env
            .records("stock.picking")
            .unwrap()
            .browse([w.picking])
            .unwrap();
        let moves = env.records("stock.move").unwrap().browse(w.moves).unwrap();
        let items = env
            .records("account.move.line")
            .unwrap()
            .browse(w.items.iter().copied())
            .unwrap();
        // Warm the inverse caches before linking these already posted documents.
        assert_eq!(
            picking.cell(&mut tx, "sale_order_id").await.unwrap(),
            Cell::Null
        );
        assert_eq!(
            invoices.cells(&mut tx, "sale_order_count").await.unwrap(),
            [Cell::Int(0), Cell::Int(0)]
        );
        assert_eq!(
            items.cells(&mut tx, "sale_line_id").await.unwrap(),
            vec![Cell::Null; 3]
        );
        assert_eq!(order.cell(&mut tx, "state").await.unwrap(), text("draft"));
        let before = footprint(&mut tx).await;

        let receipt = import
            .call::<_, i64>(
                &mut tx,
                "restore_invoiced_sale",
                call(evidence(&w, Edit::Sound)),
            )
            .await
            .unwrap();
        let after = footprint(&mut tx).await;
        assert_eq!(
            after.stock, before.stock,
            "restore creates no stock or journal documents"
        );
        assert_eq!(
            after.sequences, before.sequences,
            "restore consumes no sequence"
        );
        assert_eq!(
            after.counts[0],
            before.counts[0] + 1,
            "one receipt is stored"
        );

        assert_eq!(order.cell(&mut tx, "state").await.unwrap(), text("sale"));
        assert_eq!(
            order.cell(&mut tx, "locked").await.unwrap(),
            Cell::Bool(true)
        );
        assert_eq!(
            order.cell(&mut tx, "amount_untaxed").await.unwrap(),
            Cell::Decimal(Decimal::from(60))
        );
        assert_eq!(
            invoices.cells(&mut tx, "amount_untaxed").await.unwrap(),
            [
                Cell::Decimal(Decimal::from(30)),
                Cell::Decimal(Decimal::from(30))
            ]
        );
        assert_eq!(
            order.cell(&mut tx, "date_order").await.unwrap(),
            Cell::DateTime(erp_fields::DateTime::parse_odoo(ORDER_DATE).unwrap())
        );
        assert_eq!(
            lines.cells(&mut tx, "product_uom_qty").await.unwrap(),
            [
                Cell::Decimal(Decimal::from(4)),
                Cell::Decimal(Decimal::from(2))
            ]
        );
        assert_eq!(
            lines.cells(&mut tx, "qty_delivered").await.unwrap(),
            [
                Cell::Decimal(Decimal::from(2)),
                Cell::Decimal(Decimal::from(1))
            ]
        );
        assert_eq!(
            lines.cells(&mut tx, "qty_invoiced").await.unwrap(),
            [
                Cell::Decimal(Decimal::from(4)),
                Cell::Decimal(Decimal::from(2))
            ]
        );
        assert_eq!(
            lines.cells(&mut tx, "qty_to_invoice").await.unwrap(),
            vec![Cell::Decimal(Decimal::ZERO); 2]
        );
        assert_eq!(
            lines.cells(&mut tx, "invoice_status").await.unwrap(),
            vec![text("invoiced"); 2]
        );
        assert_eq!(
            order.cell(&mut tx, "invoice_status").await.unwrap(),
            text("invoiced")
        );
        assert_eq!(
            order.cell(&mut tx, "invoice_count").await.unwrap(),
            Cell::Int(2)
        );
        assert_eq!(
            order.cell(&mut tx, "direct_delivery_id").await.unwrap(),
            Cell::Id(w.picking)
        );
        assert_eq!(
            picking.cell(&mut tx, "sale_order_id").await.unwrap(),
            Cell::Id(w.order)
        );
        assert_eq!(
            invoices.cells(&mut tx, "sale_order_count").await.unwrap(),
            [Cell::Int(1), Cell::Int(1)]
        );
        assert_eq!(
            items.cells(&mut tx, "sale_line_id").await.unwrap(),
            [
                Cell::Id(w.lines[0]),
                Cell::Id(w.lines[1]),
                Cell::Id(w.lines[0])
            ]
        );
        assert_eq!(
            invoices.cells(&mut tx, "state").await.unwrap(),
            [text("posted"), text("posted")]
        );
        assert_eq!(
            invoices.cells(&mut tx, "invoice_date").await.unwrap(),
            [
                Cell::Date(erp_fields::Date::parse_odoo(FIRST_INVOICE).unwrap()),
                Cell::Date(erp_fields::Date::parse_odoo(SECOND_INVOICE).unwrap()),
            ]
        );
        assert_eq!(picking.cell(&mut tx, "state").await.unwrap(), text("done"));
        assert_eq!(
            moves.cells(&mut tx, "quantity").await.unwrap(),
            [
                Cell::Decimal(Decimal::from(2)),
                Cell::Decimal(Decimal::from(1))
            ]
        );

        let mut delivery_links: Vec<(i64, i64)> = tx
            .query(
                "SELECT sale_line_id::bigint, move_id::bigint FROM sale_stock_delivery_move_link",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        delivery_links.sort_unstable();
        let mut expected_deliveries = vec![(w.lines[0], w.moves[0]), (w.lines[1], w.moves[1])];
        expected_deliveries.sort_unstable();
        assert_eq!(delivery_links, expected_deliveries);

        let mut item_links: Vec<(i64, i64)> = tx
            .query(
                "SELECT sale_line_id::bigint, invoice_item_id::bigint FROM sale_invoice_item",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        item_links.sort_unstable();
        let mut expected_items = vec![
            (w.lines[0], w.items[0]),
            (w.lines[0], w.items[2]),
            (w.lines[1], w.items[1]),
        ];
        expected_items.sort_unstable();
        assert_eq!(item_links, expected_items);

        let rows = tx
            .query(
                "SELECT name::text, source_digest::text, source_state::text, order_record_id::bigint, order_model::text, company_id::bigint, invoice_id IS NULL FROM trade_history_receipt WHERE id=$1",
                &[&receipt],
            )
            .await
            .unwrap();
        let row = &rows[0];
        let stored: (String, String, String, i64, String, i64, bool) = (
            row.get(0),
            row.get(1),
            row.get(2),
            row.get(3),
            row.get(4),
            row.get(5),
            row.get(6),
        );
        assert_eq!(
            stored,
            (
                "__import__.order".to_owned(),
                digest(),
                "done".to_owned(),
                w.order,
                "sale.order".to_owned(),
                w.company,
                true,
            )
        );

        assert_eq!(
            import
                .call::<_, i64>(
                    &mut tx,
                    "restore_invoiced_sale",
                    call(evidence(&w, Edit::Sound)),
                )
                .await
                .unwrap(),
            receipt,
            "a replay returns the same receipt"
        );
        assert_eq!(
            footprint(&mut tx).await,
            after,
            "a replay leaves every count unchanged"
        );

        import
            .call::<_, i64>(
                &mut tx,
                "restore_invoiced_sale",
                call(evidence(&w, Edit::SwappedParents)),
            )
            .await
            .expect_err("replay cannot swap two invoice items between periods");
        assert_eq!(footprint(&mut tx).await, after);

        let mut changed = evidence(&w, Edit::Sound);
        changed.insert("digest".into(), Value::str("d".repeat(64)));
        import
            .call::<_, i64>(&mut tx, "restore_invoiced_sale", call(changed))
            .await
            .expect_err("a changed source digest must be refused");
        assert_eq!(footprint(&mut tx).await, after);
        tx.rollback().await.unwrap();
    });
}

#[test]
fn closed_sale_history_refuses_missing_or_changed_identities_without_mutation() {
    run(async {
        let f = setup().await;
        let orm = install(&f).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company);
        let w = world(&f, &mut tx).await;
        let import = env.records("trade.history.receipt").unwrap();
        let order = env
            .records("sale.order")
            .unwrap()
            .browse([w.order])
            .unwrap();
        let before = footprint(&mut tx).await;

        for (edit, refusal) in [
            (
                Edit::MissingMove,
                "a move identity without an import alias was admitted",
            ),
            (
                Edit::ChangedMove,
                "a move identity bound to another move was admitted",
            ),
            (
                Edit::ChangedInvoice,
                "an invoice identity bound to another invoice was admitted",
            ),
            (
                Edit::SwappedParents,
                "invoice items traded periods despite matching the same header set",
            ),
            (
                Edit::Overflow,
                "invoice quantities exceeded the decimal range",
            ),
        ] {
            import
                .call::<_, i64>(&mut tx, "restore_invoiced_sale", call(evidence(&w, edit)))
                .await
                .expect_err(refusal);
            assert_eq!(order.cell(&mut tx, "state").await.unwrap(), text("draft"));
            assert_eq!(footprint(&mut tx).await, before);
        }
        // Two of four and one of two units are delivered: an order that is still open.
        for (route, with_stock) in [
            ("restore_invoiced_sale", true),
            ("restore_fulfilled_sale", true),
            ("restore_service_order", true),
            ("restore_service_order", false),
        ] {
            let mut open = evidence(&w, Edit::Sound);
            open.insert("state".into(), Value::str("sale"));
            open.insert("source_has_stock_moves".into(), Value::Bool(with_stock));
            let refused = import
                .call::<_, i64>(&mut tx, route, call(open))
                .await
                .unwrap_err();
            assert!(
                refused
                    .message()
                    .contains("import a new order with only the quantity still to deliver"),
                "{route}: {refused}"
            );
            assert_eq!(order.cell(&mut tx, "state").await.unwrap(), text("draft"));
            assert_eq!(footprint(&mut tx).await, before);
        }

        let line = env
            .records("sale.order.line")
            .unwrap()
            .browse([w.lines[0]])
            .unwrap();
        let manual = |qty| RawVals::new().set_cell("qty_delivered", Cell::Decimal(qty));
        line.write(&mut tx, manual(Decimal::ONE)).await.unwrap();
        import
            .call::<_, i64>(
                &mut tx,
                "restore_invoiced_sale",
                call(evidence(&w, Edit::Sound)),
            )
            .await
            .expect_err("restoring a shipment must not replace manual delivery");
        assert_eq!(
            line.cell(&mut tx, "qty_delivered").await.unwrap(),
            Cell::Decimal(Decimal::ONE)
        );
        assert_eq!(footprint(&mut tx).await, before);
        line.write(&mut tx, manual(Decimal::ZERO)).await.unwrap();
        import
            .call::<_, i64>(
                &mut tx,
                "restore_invoiced_sale",
                call(evidence(&w, Edit::Sound)),
            )
            .await
            .unwrap();
        assert_eq!(order.cell(&mut tx, "state").await.unwrap(), text("sale"));
        tx.rollback().await.unwrap();
    });
}

#[test]
fn closed_sale_history_refuses_a_foreign_company_without_mutation() {
    run(async {
        let f = setup().await;
        let orm = install(&f).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company);
        let w = world(&f, &mut tx).await;
        let import = env.records("trade.history.receipt").unwrap();
        let order = env
            .records("sale.order")
            .unwrap()
            .browse([w.order])
            .unwrap();
        let before = footprint(&mut tx).await;

        let denied = import
            .call::<_, i64>(
                &mut tx,
                "restore_invoiced_sale",
                call(evidence(&w, Edit::Company(f.company + 900))),
            )
            .await
            .unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::Access);
        assert_eq!(order.cell(&mut tx, "state").await.unwrap(), text("draft"));
        assert_eq!(footprint(&mut tx).await, before);
        tx.rollback().await.unwrap();
    });
}

fn open_evidence(w: &World, policy: &str) -> ValueMap {
    let lines = [("4", "2", policy), ("2", "1", "delivery")]
        .into_iter()
        .enumerate()
        .map(|(index, (ordered, done, policy))| {
            let n = index + 1;
            object([
                ("external_id", Value::str(format!("__import__.s{n}"))),
                ("sale_line_id", Value::Int(w.lines[index])),
                ("ordered", Value::str(ordered)),
                ("delivered", Value::str(done)),
                ("invoiced", Value::str(done)),
                ("invoice_policy", Value::str(policy)),
                (
                    "moves",
                    Value::list([object([
                        ("external_id", Value::str(format!("__import__.m{n}"))),
                        ("move_id", Value::Int(w.moves[index])),
                        ("quantity", Value::str(done)),
                    ])]),
                ),
                (
                    "invoice_items",
                    Value::list([object([
                        ("external_id", Value::str(format!("__import__.i{n}"))),
                        ("invoice_external_id", Value::str("__import__.inv1")),
                        ("item_id", Value::Int(w.items[index])),
                        ("quantity", Value::str(done)),
                    ])]),
                ),
            ])
        });
    ValueMap::from([
        ("model".into(), Value::str("sale.order")),
        ("state".into(), Value::str("sale")),
        ("source_has_stock_moves".into(), Value::Bool(true)),
        ("order_id".into(), Value::Int(w.order)),
        ("company_id".into(), Value::Int(w.company)),
        ("partner_id".into(), Value::Int(w.customer)),
        ("currency_id".into(), Value::Int(w.currency)),
        ("external_id".into(), Value::str("__import__.order")),
        ("number".into(), Value::str(NUMBER)),
        ("order_date".into(), Value::str(ORDER_DATE)),
        ("amount_total".into(), Value::str("60")),
        ("line_count".into(), Value::Int(2)),
        ("lines".into(), Value::list(lines)),
        (
            "transfers".into(),
            Value::list([object([
                ("external_id", Value::str("__import__.picking")),
                ("picking_id", Value::Int(w.picking)),
            ])]),
        ),
        (
            "invoices".into(),
            Value::list([object([
                ("external_id", Value::str("__import__.inv1")),
                ("move_id", Value::Int(w.invoices[0])),
                ("invoice_date", Value::str(FIRST_INVOICE)),
            ])]),
        ),
        ("digest".into(), Value::str(digest())),
    ])
}

#[test]
fn open_sale_history_keeps_policy_and_resumes_only_the_remaining_delivery() {
    run(async {
        let f = setup().await;
        let orm = install(&f).await;
        let mut seed = orm.begin(SUPERUSER_ID).await.unwrap();
        let w = staged(&f, &mut seed, true).await;
        seed.commit().await.unwrap();
        drop(seed);
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company);
        let import = env.records("trade.history.receipt").unwrap();
        let order = env
            .records("sale.order")
            .unwrap()
            .browse([w.order])
            .unwrap();
        let lines = env
            .records("sale.order.line")
            .unwrap()
            .browse(w.lines)
            .unwrap();
        let before = footprint(&mut tx).await;
        let mut missing = open_evidence(&w, "order");
        missing.insert("invoices".into(), Value::list([]));
        for invalid in [
            missing,
            open_evidence(&w, ""),
            open_evidence(&w, "delivery"),
        ] {
            assert!(
                import
                    .call::<_, i64>(&mut tx, "restore_invoiced_sale", call(invalid))
                    .await
                    .is_err()
            );
            assert_eq!(footprint(&mut tx).await, before);
        }
        let resume = async |tx: &mut Transaction| {
            import
                .call::<_, i64>(
                    tx,
                    "restore_invoiced_sale",
                    call(open_evidence(&w, "order")),
                )
                .await
                .unwrap()
        };
        let receipt = resume(&mut tx).await;
        let after = footprint(&mut tx).await;
        assert_eq!(after.stock, before.stock);
        assert_eq!(after.sequences, before.sequences);
        assert_eq!(after.counts[4], before.counts[4]);
        assert_eq!(resume(&mut tx).await, receipt);
        assert_eq!(footprint(&mut tx).await, after);
        assert_eq!(
            order.cell(&mut tx, "locked").await.unwrap(),
            Cell::Bool(false)
        );
        let units = |n: i64| Cell::Decimal(Decimal::from(n));
        for field in ["qty_delivered", "qty_invoiced"] {
            assert_eq!(
                lines.cells(&mut tx, field).await.unwrap(),
                [units(2), units(1)]
            );
        }
        assert_eq!(
            lines.cells(&mut tx, "qty_to_invoice").await.unwrap(),
            [units(2), units(0)]
        );
        assert_eq!(
            order.cell(&mut tx, "delivery_missing").await.unwrap(),
            Cell::Bool(true)
        );
        order
            .call::<_, ()>(&mut tx, "action_create_delivery", ())
            .await
            .unwrap();
        assert!(
            order
                .call::<_, ()>(&mut tx, "action_create_delivery", ())
                .await
                .is_err()
        );
        let moves=tx.query(
            "SELECT backorder_root_move_id,product_uom_qty FROM stock_move
              WHERE backorder_root_move_id=ANY($1) AND state NOT IN ('done','cancel') ORDER BY backorder_root_move_id",
            &[&w.moves.as_slice()],
        ).await.unwrap();
        assert_eq!(moves.len(), 2);
        let actual: std::collections::BTreeMap<i64, Decimal> =
            moves.iter().map(|row| (row.get(0), row.get(1))).collect();
        assert_eq!(
            actual,
            std::collections::BTreeMap::from([
                (w.moves[0], Decimal::TWO),
                (w.moves[1], Decimal::ONE)
            ])
        );
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        f.db.cleanup().await.unwrap();
    });
}
