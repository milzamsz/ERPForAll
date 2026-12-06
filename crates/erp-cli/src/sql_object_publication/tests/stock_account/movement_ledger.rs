// SPDX-License-Identifier: MIT OR Apache-2.0
//! Runs within the role-separated Stock Valuation integration fixture. The surrounding
//! fixture also verifies that installing the addon alone leaves stock movements operational.
use super::*;

pub(super) async fn exercise(orm: &Orm, company: i64, product: i64, manager: erp_orm::UserId) {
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
    // The journal is keyed by product category; give the fixture product one.
    tx.execute(
        "UPDATE product_template SET categ_id = (SELECT res_id FROM ir_model_data WHERE module='product' AND name='product_category_goods')
         WHERE id = (SELECT product_tmpl_id FROM product_product WHERE id = $1)",
        &[&product],
    )
    .await
    .unwrap();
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
    // The same two postings are carried into the valuation journal, one `initial` row each, in the book's method.
    let journal_rows = tx
        .query(
            "SELECT j.role, j.quantity_delta, j.booked_delta, j.method, j.policy, s.kind, s.origin_model
             FROM stk_value_journal j JOIN stk_value_source s ON s.id = j.source_id
             WHERE j.company_id = $1 AND j.product_id = $2 ORDER BY j.id",
            &[&company, &product],
        )
        .await
        .unwrap();
    assert_eq!(journal_rows.len(), 2);
    for (r, (q, v)) in journal_rows.iter().zip([(4, 100), (-3, -75)]) {
        assert_eq!(r.get::<_, String>(0), "initial");
        assert_eq!(r.get::<_, Decimal>(1), Decimal::from(q));
        assert_eq!(r.get::<_, Decimal>(2), Decimal::from(v));
        assert_eq!(r.get::<_, String>(3), "fifo");
        assert_eq!(r.get::<_, String>(4), "cost_scale_v1");
        assert_eq!(r.get::<_, String>(5), "Movement");
        assert_eq!(r.get::<_, String>(6), "stock.cost.distribution");
    }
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
    let card_env = env.with_user(manager);
    // The Stock Card reads those journal rows: 100 in, 75 out, 25 left for 4 received and 3 delivered.
    let report: i64 = tx
        .query(
            "SELECT res_id::int8 FROM ir_model_data WHERE module='stock_card' AND name='report_stock_card'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    let input = serde_json::json!({"report": report, "companies": [company], "unfold_all": true,
        "date": {"preset": "custom", "from": "2000-01-01", "to": "2100-01-01"},
        "provider": {"product_ids": [product]}});
    let opts = erp_addon_reporting::runtime::report_options(&card_env, &mut tx, report, &input)
        .await
        .unwrap()["options"]
        .clone();
    let answer = erp_addon_reporting::runtime::report_lines(&card_env, &mut tx, &opts)
        .await
        .unwrap();
    let cell = |line: &serde_json::Value, label: &str| -> Decimal {
        let at = opts["columns"]
            .as_array()
            .unwrap()
            .iter()
            .position(|c| c["label"] == label)
            .unwrap_or_else(|| panic!("no column {label}"));
        line["cells"][at]["value"]
            .as_str()
            .map_or(Decimal::ZERO, |v| v.parse().unwrap())
    };
    let top = &answer["lines"].as_array().unwrap()[0];
    for (label, want) in [("value_in", 100), ("value_out", 75), ("balance_value", 25)] {
        assert_eq!(cell(top, label), Decimal::from(want), "{label}: {top}");
    }
    // This fixture later exercises the legacy admission path with the same product.
    tx.rollback().await.unwrap();
}
