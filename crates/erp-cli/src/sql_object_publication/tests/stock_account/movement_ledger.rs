// SPDX-License-Identifier: MIT OR Apache-2.0
//! Runs within the role-separated Stock Valuation integration fixture. The surrounding
//! fixture also verifies that installing the addon alone leaves stock movements operational.
use super::*;
use serde_json::Value as Json;

/// The value of the column `label` on a report line; `None` when the caller has no such column.
fn value<'a>(options: &Json, line: &'a Json, label: &str) -> Option<&'a Json> {
    let at = options["columns"]
        .as_array()
        .unwrap()
        .iter()
        .position(|column| column["label"] == label)?;
    Some(&line["cells"][at]["value"])
}

/// That value as an amount; an empty cell counts as zero.
fn amount(options: &Json, line: &Json, label: &str) -> Option<Decimal> {
    value(options, line, label)
        .map(|value| value.as_str().map_or(Decimal::ZERO, |v| v.parse().unwrap()))
}

/// The Stock Card as `caller` reads it over `days` with the `extra` options: the options it answers,
/// then the lines from the product's own line on.
async fn stock_card(
    tx: &mut Transaction,
    caller: &erp_orm::Env,
    report: i64,
    product: i64,
    days: &(String, String),
    extra: Json,
) -> (Json, Vec<Json>) {
    let company = caller.company_id().unwrap().unwrap();
    let mut input = serde_json::json!({"report": report, "companies": [company],
        "date": {"preset": "custom", "from": days.0, "to": days.1}});
    for (key, value) in extra.as_object().unwrap() {
        input[key] = value.clone();
    }
    let options = erp_addon_reporting::runtime::report_options(caller, tx, report, &input)
        .await
        .unwrap()["options"]
        .clone();
    let answer = erp_addon_reporting::runtime::report_lines(caller, tx, &options)
        .await
        .unwrap();
    let lines = answer["lines"].as_array().unwrap();
    let suffix = format!("product_id~product.product~{product}");
    let top = lines
        .iter()
        .position(|line| line["id"].as_str().unwrap().ends_with(&suffix))
        .unwrap_or_else(|| panic!("no Stock Card line for product {product}"));
    (options, lines[top..].to_vec())
}

/// The move rows among the lines of one product.
fn moves_of(lines: &[Json]) -> Vec<&Json> {
    lines
        .iter()
        .filter(|line| line["kind"] == "detail")
        .collect()
}

pub(super) async fn exercise(orm: &Orm, company: i64, product: i64, manager: i64, clerk: i64) {
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let env = tx.env().with_company(company).unwrap();
    let account = |code: &str, kind: &str| {
        RawVals::new()
            .set_cell("name", Cell::Str(code.into()))
            .set_cell("code", Cell::Str(code.into()))
            .set_cell("account_type", Cell::Str(kind.into()))
    };
    let asset = create(
        &mut tx,
        company,
        "account.account",
        account("VAL1200", "asset_current"),
    )
    .await;
    let grni = create(
        &mut tx,
        company,
        "account.account",
        account("VAL2100", "liability_current"),
    )
    .await;
    let expense = create(
        &mut tx,
        company,
        "account.account",
        account("VAL6100", "expense_direct_cost"),
    )
    .await;
    let adjustment = create(
        &mut tx,
        company,
        "account.account",
        account("VAL6200", "expense"),
    )
    .await;
    let variance = create(
        &mut tx,
        company,
        "account.account",
        account("VAL6300", "expense_direct_cost"),
    )
    .await;
    let journal = create(
        &mut tx,
        company,
        "account.journal",
        RawVals::new()
            .set_cell("name", Cell::Str("Inventory test journal".into()))
            .set_cell("type", Cell::Str("general".into()))
            .set_cell("code", Cell::Str("IVAL".into()))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("default_account_id", Cell::Id(asset)),
    )
    .await;
    let today = erp_addon_base::company_calendar::business_date(&mut tx, company)
        .await
        .unwrap();
    let b = create(
        &mut tx,
        company,
        "stock.posting.book",
        RawVals::new()
            .set_cell("name", Cell::Str("FIFO inventory control".into()))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("effective_from", Cell::Date(today))
            .set_cell("method", Cell::Str("fifo".into()))
            .set_cell("asset_id", Cell::Id(asset))
            .set_cell("grni_id", Cell::Id(grni))
            .set_cell("cogs_id", Cell::Id(expense))
            .set_cell("adjustment_id", Cell::Id(adjustment))
            .set_cell("variance_id", Cell::Id(variance))
            .set_cell("journal_id", Cell::Id(journal)),
    )
    .await;
    // Before publication a cost adjustment is refused. A separate transaction keeps the refused
    // draft out of this one, which publishes the book next.
    let mut early = orm.begin(SUPERUSER_ID).await.unwrap();
    let early_env = early.env().with_company(company).unwrap();
    let draft = early_env
        .records("stock.cost.adjustment")
        .unwrap()
        .create(
            &mut early,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Unconfigured costing".into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("product_id", Cell::Id(product))
                    .set_cell("kind", Cell::Str("period_close".into()))
                    .set_cell("date", Cell::Date(today))
                    .set_cell(
                        "reason",
                        Cell::Str("Direct API request before publication".into()),
                    ),
            ],
        )
        .await;
    assert!(
        draft
            .unwrap_err()
            .to_string()
            .contains("Publish a primary inventory posting book")
    );
    early.rollback().await.unwrap();
    env.records("stock.posting.book")
        .unwrap()
        .browse([b])
        .unwrap()
        .call::<(), ()>(&mut tx, "action_publish", ())
        .await
        .unwrap();
    env.records("product.product")
        .unwrap()
        .browse([product])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("standard_price", Cell::Decimal(Decimal::from(25))),
        )
        .await
        .unwrap();
    let routes=tx.query("SELECT i.id,w.lot_stock_id,o.id,o.default_location_dest_id,
             (SELECT res_id FROM ir_model_data WHERE module='stock' AND name='stock_location_inventory')
             FROM stock_warehouse w JOIN stock_picking_type i ON i.warehouse_id=w.id AND i.code='incoming'
             JOIN stock_picking_type o ON o.warehouse_id=w.id AND o.code='outgoing' WHERE w.company_id=$1 ORDER BY w.id LIMIT 1",&[&company]).await.unwrap();
    let r = &routes[0];
    let (incoming, store, outgoing, customer, inventory): (i64, i64, i64, i64, i64) =
        (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4));
    let gained = create_transfer(
        &mut tx,
        company,
        incoming,
        inventory,
        store,
        product,
        Decimal::from(4),
    )
    .await;
    validate_picking(&mut tx, company, gained).await.unwrap();
    let delivered = create_transfer(
        &mut tx,
        company,
        outgoing,
        store,
        customer,
        product,
        Decimal::from(3),
    )
    .await;
    validate_picking(&mut tx, company, delivered).await.unwrap();
    // Replay or re-validation of a completed transfer must not produce a second voucher.
    assert!(validate_picking(&mut tx, company, delivered).await.is_err());
    let rows=tx.query("SELECT d.event,d.quantity,d.value,m.state,m.date=d.recognition_date,
             (SELECT SUM(l.balance) FROM account_move_line l WHERE l.move_id=m.id),
             (SELECT SUM(l.balance) FROM account_move_line l WHERE l.move_id=m.id AND l.account_id=$2)
             FROM stock_cost_distribution d JOIN account_move m ON m.id=d.account_move_id
             WHERE d.book_id=$1 ORDER BY d.id", &[&b,&asset]).await.unwrap();
    assert_eq!(rows.len(), 2);
    for (r, (event, q, v)) in rows
        .iter()
        .zip([("inventory_gain", 4, 100), ("delivery", -3, -75)])
    {
        assert_eq!(r.get::<_, String>(0), event);
        assert_eq!(r.get::<_, Decimal>(1), Decimal::from(q));
        assert_eq!(r.get::<_, Decimal>(2), Decimal::from(v));
        assert_eq!(r.get::<_, String>(3), "posted");
        assert!(r.get::<_, bool>(4));
        assert_eq!(r.get::<_, Decimal>(5), Decimal::ZERO);
        assert_eq!(r.get::<_, Decimal>(6), Decimal::from(v));
    }
    let bundle = tx
        .new_record(
            &env.records("stock.bundle.order").unwrap(),
            RawVals::new().set_cell("company_id", Cell::Id(company)),
            None,
            None,
        )
        .await
        .unwrap();
    bundle
        .call::<_, ()>(
            &mut tx,
            "_check_bundle_value",
            (vec![product], vec![Decimal::from(-1)]),
        )
        .await
        .unwrap();
    let pool = tx
        .query(
            "SELECT p.quantity,p.value,l.quantity,l.value,a.value FROM stock_cost_pool p
        JOIN stock_cost_open_layer l ON l.book_id=p.book_id AND l.product_id=p.product_id
        JOIN stock_cost_allocation a ON a.source_id=l.source_id AND a.kind='consumption'
        WHERE p.book_id=$1",
            &[&b],
        )
        .await
        .unwrap();
    assert_eq!(pool.len(), 1);
    for (i, n) in [1, 25, 1, 25, 75].into_iter().enumerate() {
        assert_eq!(pool[0].get::<_, Decimal>(i), Decimal::from(n));
    }
    // The Stock Card shows a stock manager what those two moves were worth, from this ledger and
    // under the request login. The period reaches a day each way: the moves are stamped in UTC.
    let report: i64 = tx
        .query(
            "SELECT res_id FROM ir_model_data WHERE module='stock_card' AND name='report_stock_card'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    let day = |offset: i32| erp_sdk::prelude::Date::from_days(today.days() + offset).to_string();
    let days = (day(-1), day(1));
    let as_manager = env.with_user(manager);
    let unfolded = serde_json::json!({"unfold_all": true});
    let (options, card) = stock_card(
        &mut tx,
        &as_manager,
        report,
        product,
        &days,
        unfolded.clone(),
    )
    .await;
    let worth = |line: &Json, label: &str| amount(&options, line, label).unwrap();
    assert_eq!(worth(&card[0], "value_in"), Decimal::from(100));
    assert_eq!(worth(&card[0], "value_out"), Decimal::from(75));
    assert_eq!(worth(&card[0], "balance_value"), Decimal::from(25));
    let moves = moves_of(&card);
    assert_eq!(moves.len(), 2);
    assert_eq!(worth(moves[0], "value_in"), Decimal::from(100));
    assert_eq!(worth(moves[0], "unit_cost"), Decimal::from(25));
    assert_eq!(worth(moves[0], "balance_value"), Decimal::from(100));
    assert_eq!(worth(moves[1], "value_out"), Decimal::from(75));
    assert_eq!(worth(moves[1], "unit_cost"), Decimal::from(25));
    assert_eq!(worth(moves[1], "balance_value"), Decimal::from(25));
    // A stock user outside the managers reads the same card without a value column.
    let as_clerk = env.with_user(clerk);
    let (plain, card) = stock_card(&mut tx, &as_clerk, report, product, &days, unfolded).await;
    assert_eq!(amount(&plain, &card[0], "qty_in"), Some(Decimal::from(4)));
    assert_eq!(moves_of(&card).len(), 2);
    for label in erp_addon_stock_card::values::VALUE_LABELS {
        assert_eq!(amount(&plain, &card[0], label), None, "{label}");
    }
    // One location is not something the ledger values: the card keeps its quantities and leaves the
    // value columns empty.
    let within = serde_json::json!({"unfold_all": true, "provider": {"location_id": store}});
    let (scoped, card) = stock_card(&mut tx, &as_manager, report, product, &days, within).await;
    assert_eq!(amount(&scoped, &card[0], "qty_in"), Some(Decimal::from(4)));
    assert_eq!(value(&scoped, &card[0], "balance_value"), Some(&Json::Null));
    // Ten more gains of one unit make a second page of ten rows: it starts from the worth the first
    // page left.
    let mut gains = Vec::new();
    for _ in 0..10 {
        gains.push(
            create_transfer(
                &mut tx,
                company,
                incoming,
                inventory,
                store,
                product,
                Decimal::ONE,
            )
            .await,
        );
    }
    validate_batch(&mut tx, company, &gains).await.unwrap();
    env.records("reporting.report")
        .unwrap()
        .browse([report])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("load_more_limit", Cell::Int(10)),
        )
        .await
        .unwrap();
    let folded = serde_json::json!({});
    let (paged, card) = stock_card(&mut tx, &as_manager, report, product, &days, folded).await;
    assert_eq!(worth(&card[0], "balance_value"), Decimal::from(275));
    let line = card[0]["id"].as_str().unwrap();
    let mut pages = Vec::new();
    for offset in [0, 10] {
        let page =
            erp_addon_reporting::runtime::report_expand(&as_manager, &mut tx, &paged, line, offset)
                .await
                .unwrap();
        pages.push(page["lines"].as_array().unwrap().clone());
    }
    let (first, second) = (moves_of(&pages[0]), moves_of(&pages[1]));
    assert_eq!((first.len(), second.len()), (10, 2));
    assert_eq!(worth(first[9], "balance_value"), Decimal::from(225));
    assert_eq!(worth(second[0], "value_in"), Decimal::from(25));
    assert_eq!(worth(second[0], "balance_value"), Decimal::from(250));
    assert_eq!(worth(second[1], "balance_value"), Decimal::from(275));
    let per_id:i64=tx.query("SELECT id FROM account_fiscal_period WHERE company_id=$1 AND kind='regular' AND $2 BETWEEN date_from AND date_to",&[&company,&today]).await.unwrap()[0].get(0);
    let period = env
        .records("account.fiscal.period")
        .unwrap()
        .browse([per_id])
        .unwrap();
    period
        .call::<_, ()>(&mut tx, "_check_subledger_close", ())
        .await
        .unwrap();
    // A close must not strand an adjustment a second accountant still has to approve.
    let request = create(
        &mut tx,
        company,
        "stock.cost.adjustment",
        RawVals::new()
            .set_cell("name", Cell::Str("Count settlement review".into()))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("product_id", Cell::Id(product))
            .set_cell("kind", Cell::Str("period_close".into()))
            .set_cell("date", Cell::Date(today))
            .set_cell(
                "reason",
                Cell::Str("Counted quantities reconciled to the delivery.".into()),
            ),
    )
    .await;
    let request = env
        .records("stock.cost.adjustment")
        .unwrap()
        .browse([request])
        .unwrap();
    request
        .call::<_, ()>(&mut tx, "action_submit", ())
        .await
        .unwrap();
    assert!(
        period
            .call::<_, ()>(&mut tx, "_check_subledger_close", ())
            .await
            .unwrap_err()
            .to_string()
            .contains("submitted inventory cost adjustments")
    );
    request
        .call::<_, ()>(&mut tx, "action_withdraw", ())
        .await
        .unwrap();
    period
        .call::<_, ()>(&mut tx, "_check_subledger_close", ())
        .await
        .unwrap();
    // This fixture later exercises the legacy admission path with the same product.
    tx.rollback().await.unwrap();
}
