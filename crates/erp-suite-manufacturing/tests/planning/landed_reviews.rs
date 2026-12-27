// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_addon_account::fiscal::{
    calendar::FiscalYearEnd, ensure_periods_with, settings::FiscalCalendar,
};
use erp_fields::Decimal;
use erp_orm::{BeginOptions, Context};

fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}

async fn product(tx: &mut Transaction, name: &str, stock: bool) -> i64 {
    create(
        tx,
        "product.product",
        RawVals::new()
            .set_cell("name", Cell::Str(name.into()))
            .set_cell(
                "type",
                Cell::Str(if stock { "consu" } else { "service" }.into()),
            )
            .set_cell("is_storable", Cell::Bool(stock)),
    )
    .await
    .int()
    .unwrap()
}

async fn inbox(tx: &mut Transaction, model: &str, source: i64) -> Records {
    let requests = tx
        .query(
            "SELECT id,payload FROM ir_approval_request
         WHERE target_model=$1 AND document_id=$2 AND state='pending'",
            &[&model, &source],
        )
        .await
        .unwrap();
    assert_eq!(requests.len(), 1);
    let id: i64 = requests[0].get(0);
    let digest: String = requests[0].get(1);
    tx.env()
        .records("approval.request.view")
        .unwrap()
        .browse([id])
        .unwrap()
        .with_context([
            ("approval_step", Value::Int(1)),
            ("approval_digest", Value::str(&digest)),
        ])
}

#[test]
fn method_change_keeps_the_opening_balance_and_requires_a_fresh_decision_after_denial() {
    run(|| async {
        let (db, initial) = installed(&["valuation", "approvals"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        ensure_admin(&mut tx, company).await;
        let managers = xid(&mut tx, "account", "group_account_manager").await;
        let preparer = staff(&mut tx, company, managers, "transition-preparer").await;
        let manager = staff(&mut tx, company, managers, "transition-reviewer").await;
        let item = product(&mut tx, "Inventory opening", true).await;
        let previous = Date::from_ymd(2024, 1, 31).unwrap();
        let boundary = Date::from_ymd(2024, 2, 1).unwrap();
        book(&mut tx, company, previous, "average").await;
        let ledger: i64 = tx
            .query(
                "SELECT id FROM stock_posting_book WHERE company_id=$1 AND published",
                &[&company],
            )
            .await
            .unwrap()[0]
            .get(0);
        create(
            &mut tx,
            "stock.posting.rule",
            RawVals::new()
                .set_cell("name", Cell::Str("Periodic valuation".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("book_id", Cell::Id(ledger))
                .set_cell("variant_id", Cell::Id(item))
                .set_cell("effective_from", Cell::Date(boundary))
                .set_cell("method", Cell::Str("periodic_average".into()))
                .set_cell(
                    "reason",
                    Cell::Str("Use monthly averaging for this component".into()),
                ),
        )
        .await
        .call::<_, ()>(&mut tx, "action_publish", ())
        .await
        .unwrap();
        enable(&mut tx, company, "approvals.cost_transitions").await;
        tx.commit().await.unwrap();
        drop(tx);
        ensure_periods_with(
            &initial,
            BeginOptions::new(SUPERUSER_ID),
            &FiscalCalendar::new(FiscalYearEnd::new(31, 12).unwrap(), 12).unwrap(),
            company,
            previous,
            boundary,
        )
        .await
        .unwrap();

        // Fixture for a previously reconciled pool in a locked prior month.
        let mut tx = initial.begin(SUPERUSER_ID).await.unwrap();
        assert_eq!(
            tx.execute(
                "UPDATE account_fiscal_period SET stock_lock_status='stock_locked'
             WHERE company_id=$1 AND kind='regular' AND date_to=$2",
                &[&company, &previous],
            )
            .await
            .unwrap(),
            1
        );
        tx.execute(
            "INSERT INTO stock_cost_pool(company_id,book_id,product_id,asset_account_id,method,quantity,value,last_date)
             SELECT company_id,id,$2,asset_id,method,4,100,$3 FROM stock_posting_book WHERE id=$1",
            &[&ledger,&item,&previous],
        ).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let orm = policy_orm(&db, &initial).await;
        let mut tx = orm.begin(UserId::new(preparer).unwrap()).await.unwrap();
        let change = create(
            &mut tx,
            "stock.posting.transition",
            RawVals::new()
                .set_cell("name", Cell::Str("February carry".into()))
                .set_cell("book_id", Cell::Id(ledger))
                .set_cell("product_id", Cell::Id(item))
                .set_cell("date", Cell::Date(boundary))
                .set_cell("reason", Cell::Str("Four units reconcile to 100".into())),
        )
        .await;
        let id = change.int().unwrap();
        change
            .call::<_, ()>(&mut tx, "action_submit", ())
            .await
            .unwrap();
        assert!(
            change
                .call::<_, ()>(&mut tx, "action_approve", ())
                .await
                .is_err()
        );
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm.begin(UserId::new(manager).unwrap()).await.unwrap();
        let denied = inbox(&mut tx, "stock.posting.transition", id).await;
        denied
            .call::<_, ()>(
                &mut tx,
                "action_deny_document",
                ("Confirm the closing balance".to_owned(),),
            )
            .await
            .unwrap();
        let source = tx
            .env()
            .records("stock.posting.transition")
            .unwrap()
            .browse([id])
            .unwrap();
        assert!(
            source
                .call::<_, ()>(&mut tx, "action_approve", ())
                .await
                .is_err()
        );
        source
            .call::<_, ()>(&mut tx, "action_withdraw", ())
            .await
            .unwrap();
        assert_eq!(source.cell(&mut tx, "state").await.unwrap(), text("draft"));
        assert_eq!(
            source.cell(&mut tx, "submitted_by").await.unwrap(),
            Cell::Null
        );
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm.begin(UserId::new(preparer).unwrap()).await.unwrap();
        let source = tx
            .env()
            .records("stock.posting.transition")
            .unwrap()
            .browse([id])
            .unwrap();
        source
            .call::<_, ()>(&mut tx, "action_submit", ())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm.begin(UserId::new(manager).unwrap()).await.unwrap();
        let review = inbox(&mut tx, "stock.posting.transition", id).await;
        assert_ne!(review.int().unwrap(), denied.int().unwrap());
        review
            .call::<_, ()>(&mut tx, "action_approve", ())
            .await
            .unwrap();
        let result=tx.query(
            "SELECT r.state,d.approved FROM stock_posting_transition t
             JOIN stock_cost_pool p ON p.book_id=t.book_id AND p.product_id=t.product_id
             JOIN ir_approval_request r ON r.target_model='stock.posting.transition' AND r.document_id=t.id
             JOIN ir_approval_decision d ON d.request_id=r.id AND d.reviewer_id=t.approved_by
             WHERE t.id=$1 AND t.state='approved' AND t.submitted_by=$2 AND t.approved_by=$3
               AND t.old_method='average' AND p.method='periodic_average' AND p.last_date=t.date
               AND p.quantity=4 AND p.value=100 ORDER BY r.id",
            &[&id,&preparer,&manager],
        ).await.unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].get::<_, String>(0), "denied");
        assert!(!result[0].get::<_, bool>(1));
        assert_eq!(result[1].get::<_, String>(0), "approved");
        assert!(result[1].get::<_, bool>(1));
        tx.commit().await.unwrap();
    });
}

async fn foreign_currency(tx: &mut Transaction, company: i64) -> i64 {
    let home: i64 = tx
        .query(
            "SELECT currency_id FROM res_company WHERE id=$1",
            &[&company],
        )
        .await
        .unwrap()[0]
        .get(0);
    let eur = xid(tx, "base", "EUR").await;
    let foreign = if home == eur {
        xid(tx, "base", "USD").await
    } else {
        eur
    };
    tx.env()
        .records("res.currency")
        .unwrap()
        .browse([foreign])
        .unwrap()
        .write(tx, RawVals::new().set_cell("active", Cell::Bool(true)))
        .await
        .unwrap();
    // The PO freezes the rate strictly before its order date.
    for (id, rate) in [(home, Decimal::ONE), (foreign, Decimal::new(5, 1))] {
        create(
            tx,
            "res.currency.rate",
            RawVals::new()
                .set_cell("currency_id", Cell::Id(id))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("name", Cell::Date(Date::from_ymd(2000, 1, 1).unwrap()))
                .set_cell("rate", Cell::Decimal(rate)),
        )
        .await;
    }
    foreign
}

async fn purchase_receipt(tx: &mut Transaction, company: i64, item: i64) -> Records {
    priced_receipt(tx, company, item, None, 25).await
}

async fn priced_receipt(
    tx: &mut Transaction,
    company: i64,
    item: i64,
    currency: Option<i64>,
    unit_price: i64,
) -> Records {
    priced_quantity(tx, company, item, currency, unit_price, 4).await
}

async fn priced_quantity(
    tx: &mut Transaction,
    company: i64,
    item: i64,
    currency: Option<i64>,
    unit_price: i64,
    quantity: i64,
) -> Records {
    let vendor = create(
        tx,
        "res.partner",
        RawVals::new().set_cell("name", Cell::Str("Components supplier".into())),
    )
    .await;
    let mut values = RawVals::new()
        .set_cell("company_id", Cell::Id(company))
        .set_cell("partner_id", Cell::Id(vendor.int().unwrap()))
        .set_commands(
            "order_line",
            [Command::Create(
                RawVals::new()
                    .set_cell("product_id", Cell::Id(item))
                    .set_cell("product_qty", Cell::Decimal(quantity.into()))
                    .set_cell("price_unit", Cell::Decimal(unit_price.into())),
            )],
        );
    if let Some(id) = currency {
        values.insert("currency_id".into(), Cell::Id(id));
    }
    let order = create(tx, "purchase.order", values).await;
    let order = order.with_env(tx.env().with_company(company).unwrap());
    order.call::<_, ()>(tx, "button_confirm", ()).await.unwrap();
    order.related(tx, "direct_receipt_id").await.unwrap()
}

/// A receipt books its value at once. When a posting workflow covers that entry, the refusal names
/// the workflow and not the accounting period.
#[test]
fn a_posting_workflow_that_covers_stock_entries_is_named_when_it_stops_a_receipt() {
    run(|| async {
        let (db, initial) =
            installed(&["valuation", "purchase_stock", "account_approvals"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        ensure_admin(&mut tx, company).await;
        let system = xid(&mut tx, "base", "group_system").await;
        let receiver = staff(&mut tx, company, system, "goods-receiver").await;
        let managers = xid(&mut tx, "account", "group_account_manager").await;
        let reviewer = staff(&mut tx, company, managers, "posting-reviewer").await;
        let item = product(&mut tx, "Incoming component", true).await;
        let today = erp_addon_base::company_calendar::business_date(&mut tx, company)
            .await
            .unwrap();
        book(&mut tx, company, today, "average").await;
        create(
            &mut tx,
            "ir.approval.policy",
            RawVals::new()
                .set_cell("name", text("Large amounts"))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("principal_kind", text("user"))
                .set_cell("effect", text("write"))
                .set_cell("model", text("account.move"))
                .set_cell("method", text("action_post"))
                .set_cell("outcome", text("approve"))
                .set_cell("review_mode", text("workflow"))
                .set_cell("applies_when", text(r#"[["company_amount",">=",100]]"#))
                .set_cell(
                    "review_steps",
                    Cell::Json(std::sync::Arc::new(
                        json!([{"name":"Accounting","user_ids":[reviewer]}]),
                    )),
                ),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);
        let orm = policy_orm(&db, &initial).await;
        let start = async || {
            orm.begin_with(
                UserId::new(receiver).unwrap(),
                Context::new().with_company_id(company),
            )
            .await
            .unwrap()
        };
        let mut tx = start().await;
        let transfer = purchase_receipt(&mut tx, company, item).await;
        let receipt = transfer.int().unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = start().await;
        let transfer = tx
            .env()
            .records("stock.picking")
            .unwrap()
            .browse([receipt])
            .unwrap();
        let refused = tx
            .savepoint(async |tx| transfer.call::<_, ()>(tx, "button_validate", ()).await)
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("approval workflow")
                && !refused.message().contains("accounting date"),
            "{refused}"
        );
        assert_ne!(transfer.cell(&mut tx, "state").await.unwrap(), text("done"));
        tx.rollback().await.unwrap();
        drop(tx);
        // The administrator limits the workflow by document type, as the message says.
        let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
            .await
            .unwrap();
        tx.execute(
            "UPDATE ir_approval_policy SET applies_when=$2 WHERE company_id=$1",
            &[
                &company,
                &r#"[["move_type","=","in_invoice"],["company_amount",">=",100]]"#,
            ],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start().await;
        let transfer = tx
            .env()
            .records("stock.picking")
            .unwrap()
            .browse([receipt])
            .unwrap();
        transfer
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        assert_eq!(transfer.cell(&mut tx, "state").await.unwrap(), text("done"));
        tx.commit().await.unwrap();
    });
}

#[test]
fn specific_cost_requires_an_identifier_and_follows_the_received_lot_on_delivery() {
    run(|| async {
        let (db, initial) = installed(&["valuation", "purchase_stock"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        ensure_admin(&mut tx, company).await;
        let system = xid(&mut tx, "base", "group_system").await;
        let receiver = staff(&mut tx, company, system, "lot-receiver").await;
        let lots = xid(&mut tx, "stock", "group_production_lot").await;
        let internal = xid(&mut tx, "base", "group_user").await;
        tx.env()
            .records("res.groups")
            .unwrap()
            .browse([internal])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "implied_ids",
                    [Command::link(RecId::from_real(lots).unwrap())],
                ),
            )
            .await
            .unwrap();
        let today = erp_addon_base::company_calendar::business_date(&mut tx, company)
            .await
            .unwrap();
        book(&mut tx, company, today, "specific").await;
        let item = product(&mut tx, "Untracked component", true).await;
        let tracked = product(&mut tx, "Tracked component", true).await;
        tx.env()
            .records("product.product")
            .unwrap()
            .browse([tracked])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("tracking", Cell::Str("lot".into())),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let orm = policy_orm(&db, &initial).await;
        let mut tx = orm
            .begin_with(
                UserId::new(receiver).unwrap(),
                Context::new().with_company_id(company),
            )
            .await
            .unwrap();
        let receipt = purchase_receipt(&mut tx, company, item).await;
        let error = receipt
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("lot or serial"), "{error}");
        assert_ne!(
            receipt.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("done".into())
        );
        let posted = tx
            .query(
                "SELECT EXISTS (SELECT FROM stock_quant WHERE product_id=$1 AND quantity<>0)
                    OR EXISTS (SELECT FROM stock_cost_distribution WHERE product_id=$1)
                    OR EXISTS (SELECT FROM stock_cost_open_layer WHERE product_id=$1)",
                &[&item],
            )
            .await
            .unwrap();
        assert!(!posted[0].get::<_, bool>(0));

        let incoming = purchase_receipt(&mut tx, company, tracked).await;
        let line = incoming.related(&mut tx, "move_line_ids").await.unwrap();
        line.write(
            &mut tx,
            RawVals::new().set_cell("lot_name", Cell::Str("COMP-001".into())),
        )
        .await
        .unwrap();
        incoming
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let lot = line
            .related(&mut tx, "lot_id")
            .await
            .unwrap()
            .int()
            .unwrap();

        let source = incoming.related(&mut tx, "location_dest_id").await.unwrap();
        let delivery_type = source
            .related(&mut tx, "warehouse_id")
            .await
            .unwrap()
            .cell(&mut tx, "out_type_id")
            .await
            .unwrap();
        let customer = xid(&mut tx, "stock", "stock_location_customers").await;
        let delivery = create(
            &mut tx,
            "stock.picking",
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("picking_type_id", delivery_type)
                .set_cell("location_id", Cell::Id(source.int().unwrap()))
                .set_cell("location_dest_id", Cell::Id(customer))
                .set_commands(
                    "move_ids",
                    [Command::Create(
                        RawVals::new()
                            .set_cell("product_id", Cell::Id(tracked))
                            .set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE)),
                    )],
                ),
        )
        .await;
        delivery
            .call::<_, ()>(&mut tx, "action_assign", ())
            .await
            .unwrap();
        delivery
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let remaining = tx
            .query(
                "SELECT quantity,value FROM stock_cost_open_layer WHERE product_id=$1 AND lot_id=$2",
                &[&tracked, &lot],
            )
            .await
            .unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].get::<_, Decimal>(0), Decimal::from(3));
        assert_eq!(remaining[0].get::<_, Decimal>(1), Decimal::from(75));
    });
}

#[test]
fn product_cost_uses_the_current_company_pool_and_preserves_the_manual_fallback() {
    run(|| async {
        let (_db, initial) = installed(&["valuation"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        ensure_admin(&mut tx, company).await;
        let today = erp_addon_base::company_calendar::business_date(&mut tx, company)
            .await
            .unwrap();
        book(&mut tx, company, today, "fifo").await;
        let layered = product(&mut tx, "Layered component", true).await;
        let empty = product(&mut tx, "Depleted component", true).await;
        let free = product(&mut tx, "Donated component", true).await;
        let standard = product(&mut tx, "Standard component", true).await;
        let variants = tx
            .env()
            .with_company(company)
            .unwrap()
            .records("product.product")
            .unwrap()
            .browse([empty, standard, layered, free])
            .unwrap();
        variants
            .write(
                &mut tx,
                RawVals::new().set_cell("standard_price", Cell::Decimal(5.into())),
            )
            .await
            .unwrap();
        let costs: Vec<Decimal> = variants
            .call(&mut tx, "_get_standard_price", ())
            .await
            .unwrap();
        assert_eq!(costs, [Decimal::from(5); 4]);

        // A primary balance of ten FIFO units after a bill adjustment, a depleted pool,
        // a free receipt and a standard-valued pool. A real zero is a cost, not a fallback.
        tx.execute(
            "INSERT INTO stock_cost_pool(company_id,book_id,product_id,asset_account_id,method,quantity,value,last_date)
             SELECT b.company_id,b.id,x.product,b.asset_id,x.method,x.qty,x.value,b.effective_from
             FROM stock_posting_book b CROSS JOIN (VALUES
               ($2::bigint,'fifo',10,250),($3::bigint,'fifo',0,0),
               ($4::bigint,'average',1,0),($5::bigint,'standard',4,64)
             ) x(product,method,qty,value) WHERE b.company_id=$1 AND b.published AND b.purpose='primary'",
            &[&company, &layered, &empty, &free, &standard],
        ).await.unwrap();
        let costs: Vec<Decimal> = variants
            .call(&mut tx, "_get_standard_price", ())
            .await
            .unwrap();
        assert_eq!(costs, [5, 16, 25, 0].map(Decimal::from));
        let item = variants.browse([layered]).unwrap();
        assert_eq!(
            item.cell(&mut tx, "standard_price").await.unwrap(),
            Cell::Decimal(5.into())
        );
        let currency = tx
            .env()
            .records("res.company")
            .unwrap()
            .browse([company])
            .unwrap()
            .cell(&mut tx, "currency_id")
            .await
            .unwrap();
        let other = create(
            &mut tx,
            "res.company",
            RawVals::new()
                .set_cell("name", Cell::Str("Second inventory company".into()))
                .set_cell("currency_id", currency),
        )
        .await
        .int()
        .unwrap();
        let elsewhere = tx
            .env()
            .with_company(other)
            .unwrap()
            .records("product.product")
            .unwrap()
            .browse([layered])
            .unwrap();
        assert_eq!(
            elsewhere.cell(&mut tx, "inventory_cost").await.unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
        assert_eq!(
            item.cell(&mut tx, "inventory_cost").await.unwrap(),
            Cell::Decimal(25.into())
        );
    });
}

#[test]
fn landed_cost_form_and_all_line_views_render_before_the_first_receipt() {
    run(|| async {
        let (db, initial) = installed(&["stock_landed_costs"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        ensure_admin(&mut tx, company).await;
        let group = xid(&mut tx, "stock", "group_stock_manager").await;
        let manager = staff(&mut tx, company, group, "warehouse-manager").await;
        tx.commit().await.unwrap();
        drop(tx);
        let orm = policy_orm(&db, &initial).await;
        let mut tx = orm
            .begin_with(
                UserId::new(manager).unwrap(),
                Context::new().with_company_id(company),
            )
            .await
            .unwrap();
        // The client requests both views for every one2many before loading any lines.
        for (model, kinds) in [
            ("stock.landed.cost", &["form"][..]),
            ("stock.landed.cost.lines", &["list", "form"]),
            ("stock.landed.receipt", &["list", "form"]),
            ("stock.valuation.adjustment.lines", &["list", "form"]),
        ] {
            let views = erp_addon_web::metadata_test_support::test_get_views(
                &tx.env(),
                &mut tx,
                model,
                kinds
                    .iter()
                    .map(|&kind| Value::list([Value::False, Value::str(kind)]))
                    .collect(),
                32 * 1024 * 1024,
            )
            .await
            .unwrap_or_else(|error| panic!("{model}: {error}"));
            assert_eq!(views.views.len(), kinds.len(), "{model}");
            if model == "stock.landed.receipt" {
                for view in &views.views {
                    let root = json!(view.nodes[view.root as usize]);
                    for action in ["create", "edit", "delete"] {
                        assert_eq!(root[action], false, "{model}: {action}");
                    }
                }
            }
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn landed_charges_close_only_after_shared_approval_and_withdrawal_retires_the_old_request() {
    run(|| async {
        let (db, initial) =
            installed(&["valuation", "stock_landed_costs", "approvals"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        ensure_admin(&mut tx, company).await;
        let managers = xid(&mut tx, "account", "group_account_manager").await;
        let system = xid(&mut tx, "base", "group_system").await;
        let receiver = staff(&mut tx, company, system, "purchasing-officer").await;
        let warehouse = xid(&mut tx, "stock", "group_stock_manager").await;
        let preparer = staff(&mut tx, company, managers, "freight-preparer").await;
        let manager = staff(&mut tx, company, managers, "freight-reviewer").await;
        tx.env()
            .records("res.users")
            .unwrap()
            .browse([preparer, manager])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "group_ids",
                    [Command::link(RecId::from_real(warehouse).unwrap())],
                ),
            )
            .await
            .unwrap();
        let item = product(&mut tx, "Incoming component", true).await;
        let freight = product(&mut tx, "Shipping", false).await;
        let foreign = foreign_currency(&mut tx, company).await;
        let today = erp_addon_base::company_calendar::business_date(&mut tx, company)
            .await
            .unwrap();
        book(&mut tx, company, today, "average").await;
        enable(&mut tx, company, "approvals.cost_adjustments").await;
        let offset: i64 = tx
            .query(
                "SELECT adjustment_id FROM stock_posting_book WHERE company_id=$1 AND published",
                &[&company],
            )
            .await
            .unwrap()[0]
            .get(0);
        tx.commit().await.unwrap();
        drop(tx);
        let orm = policy_orm(&db, &initial).await;
        let mut tx = orm
            .begin_with(
                UserId::new(receiver).unwrap(),
                Context::new().with_company_id(company),
            )
            .await
            .unwrap();
        let transfer = purchase_receipt(&mut tx, company, item).await;
        transfer
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let receipt = transfer.int().unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm.begin(UserId::new(preparer).unwrap()).await.unwrap();
        let doc = create(
            &mut tx,
            "stock.landed.cost",
            RawVals::new()
                .set_cell("name", Cell::Str("Inbound shipping".into()))
                .set_cell("date", Cell::Date(today))
                .set_cell("company_id", Cell::Id(company))
                .set_commands(
                    "picking_ids",
                    [Command::link(RecId::from_real(receipt).unwrap())],
                )
                .set_commands(
                    "cost_lines",
                    [Command::Create(
                        RawVals::new()
                            .set_cell("name", Cell::Str("Freight".into()))
                            .set_cell("product_id", Cell::Id(freight))
                            .set_cell("account_id", Cell::Id(offset))
                            .set_cell("price_unit", Cell::Decimal(12.into())),
                    )],
                ),
        )
        .await;
        let id = doc.int().unwrap();
        let before: i64 = tx
            .query("SELECT COUNT(*) FROM stock_cost_distribution", &[])
            .await
            .unwrap()[0]
            .get(0);
        doc.call::<_, ()>(&mut tx, "compute_landed_cost", ())
            .await
            .unwrap();
        let summary = tx.query("SELECT s.before_cost, s.landed, s.after_cost, lc.allocation_estimate,
                (SELECT SUM(source_value) FROM stock_cost_distribution WHERE event='receipt' AND product_id=s.product_id AND company_id=s.company_id),
                (SELECT COUNT(*) FROM stock_cost_distribution),
                (SELECT COUNT(*) FROM stock_cost_adjustment WHERE landed_document_id=s.cost_id)
            FROM stock_landed_receipt s JOIN stock_landed_cost lc ON lc.id=s.cost_id
            WHERE s.cost_id=$1 AND s.picking_id=$2", &[&id,&receipt]).await.unwrap();
        assert_eq!(summary.len(), 1);
        let line = &summary[0];
        let basis: Decimal = line.get(4);
        assert_eq!(line.get::<_, Decimal>(0), basis);
        assert_eq!(line.get::<_, Decimal>(1), Decimal::from(12));
        assert_eq!(line.get::<_, Decimal>(2), basis + Decimal::from(12));
        assert!(line.get::<_, String>(3).contains("Inventory 12"));
        assert_eq!(line.get::<_, i64>(5), before);
        assert_eq!(line.get::<_, i64>(6), 0);
        doc.call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        assert_eq!(
            doc.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("awaiting_cost".into())
        );
        let first: i64 = tx
            .query(
                "SELECT id FROM stock_cost_adjustment WHERE landed_document_id=$1",
                &[&id],
            )
            .await
            .unwrap()[0]
            .get(0);
        let retired = inbox(&mut tx, "stock.cost.adjustment", first)
            .await
            .int()
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm.begin(UserId::new(manager).unwrap()).await.unwrap();
        let doc = tx
            .env()
            .records("stock.landed.cost")
            .unwrap()
            .browse([id])
            .unwrap();
        doc.call::<_, ()>(&mut tx, "action_withdraw_costs", ())
            .await
            .unwrap();
        assert_eq!(
            doc.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("draft".into())
        );
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm.begin(UserId::new(preparer).unwrap()).await.unwrap();
        let doc = tx
            .env()
            .records("stock.landed.cost")
            .unwrap()
            .browse([id])
            .unwrap();
        doc.call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        assert_eq!(
            tx.query(
                "SELECT FROM ir_approval_request WHERE id=$1 AND state='cancelled' AND decider_id=$2",
                &[&retired,&manager]
            )
            .await
            .unwrap()
            .len(),
            1
        );
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm.begin(UserId::new(manager).unwrap()).await.unwrap();
        let current: i64 = tx
            .query(
                "SELECT id FROM stock_cost_adjustment WHERE landed_document_id=$1",
                &[&id],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_ne!(first, current);
        let variant = tx
            .env()
            .with_company(company)
            .unwrap()
            .records("product.product")
            .unwrap()
            .browse([item])
            .unwrap();
        let template = variant.related(&mut tx, "product_tmpl_id").await.unwrap();
        assert_eq!(
            variant.cell(&mut tx, "inventory_cost").await.unwrap(),
            Cell::Decimal(25.into())
        );
        assert_eq!(
            template.cell(&mut tx, "standard_price").await.unwrap(),
            Cell::Decimal(25.into())
        );
        let review = inbox(&mut tx, "stock.cost.adjustment", current).await;
        review
            .call::<_, ()>(&mut tx, "action_approve", ())
            .await
            .unwrap();
        tx.env()
            .records("stock.cost.adjustment")
            .unwrap()
            .browse([current])
            .unwrap()
            .call::<_, ()>(&mut tx, "action_approve", ())
            .await
            .unwrap();
        let posted=tx.query(
            "SELECT 1 FROM stock_landed_cost l
             JOIN stock_cost_adjustment a ON a.landed_document_id=l.id
             JOIN stock_cost_distribution v ON v.adjustment_id=a.id
             JOIN account_move m ON m.id=a.account_move_id AND m.id=l.account_move_id
             JOIN ir_approval_request r ON r.target_model='stock.cost.adjustment' AND r.document_id=a.id
             JOIN ir_approval_decision d ON d.request_id=r.id AND d.reviewer_id=a.approved_by
             WHERE l.id=$1 AND l.state='done' AND a.state='posted' AND m.state='posted'
               AND a.submitted_by=$2 AND a.approved_by=$3 AND d.approved AND v.value=12",
             &[&id,&preparer,&manager],
        ).await.unwrap();
        assert_eq!(posted.len(), 1);
        // The same transaction must see the approved freight in both product views.
        assert_eq!(
            variant.cell(&mut tx, "inventory_cost").await.unwrap(),
            Cell::Decimal(28.into())
        );
        assert_eq!(
            template.cell(&mut tx, "standard_price").await.unwrap(),
            Cell::Decimal(28.into())
        );
        tx.commit().await.unwrap();
        drop(tx);

        // The first transfer now includes posted freight. The second contains
        // the same four units at 100 in the order currency, or 200 in the book.
        let mut tx = orm
            .begin_with(
                UserId::new(receiver).unwrap(),
                Context::new().with_company_id(company),
            )
            .await
            .unwrap();
        let imported = priced_receipt(&mut tx, company, item, Some(foreign), 25).await;
        imported
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let second = imported.int().unwrap();
        let source = tx
            .query(
                "SELECT d.transaction_currency_id,d.transaction_amount,d.source_value
                 FROM stock_cost_distribution d JOIN stock_move m ON m.id=d.move_id
                 WHERE m.picking_id=$1 AND d.event='receipt' AND d.product_id=$2",
                &[&second, &item],
            )
            .await
            .unwrap();
        assert_eq!(source.len(), 1);
        assert_eq!(source[0].get::<_, i64>(0), foreign);
        assert_eq!(source[0].get::<_, Decimal>(1), Decimal::from(100));
        assert_eq!(source[0].get::<_, Decimal>(2), Decimal::from(200));
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm.begin(UserId::new(preparer).unwrap()).await.unwrap();
        let charges = [
            ("Duty", "by_current_cost_price", 78),
            ("Handling", "by_quantity", 16),
        ]
        .map(|(name, method, amount)| {
            Command::Create(
                RawVals::new()
                    .set_cell("name", Cell::Str(name.into()))
                    .set_cell("product_id", Cell::Id(freight))
                    .set_cell("account_id", Cell::Id(offset))
                    .set_cell("split_method", Cell::Str(method.into()))
                    .set_cell("price_unit", Cell::Decimal(Decimal::from(amount))),
            )
        });
        let followup = create(
            &mut tx,
            "stock.landed.cost",
            RawVals::new()
                .set_cell("name", Cell::Str("Duty and handling".into()))
                .set_cell("date", Cell::Date(today))
                .set_cell("company_id", Cell::Id(company))
                .set_commands(
                    "picking_ids",
                    [receipt, second].map(|id| Command::link(RecId::from_real(id).unwrap())),
                )
                .set_commands("cost_lines", charges),
        )
        .await;
        let followup_id = followup.int().unwrap();
        // Repeating Compute replaces its own rows and leaves the first document intact.
        for _ in 0..2 {
            followup
                .call::<_, ()>(&mut tx, "compute_landed_cost", ())
                .await
                .unwrap();
            let rows = tx
                .query(
                    "SELECT picking_id,quantity,before_cost,landed,after_cost,before_unit,
                            after_unit,(SELECT COUNT(*) FROM stock_valuation_adjustment_lines a
                                        WHERE a.cost_id=s.cost_id)
                     FROM stock_landed_receipt s WHERE cost_id=$1 AND product_id=$2
                     ORDER BY picking_id",
                    &[&followup_id, &item],
                )
                .await
                .unwrap();
            assert_eq!(rows.len(), 2);
            // 78 × 112/312 = 28 and 78 × 200/312 = 50. Handling adds 8 each.
            for (row, (picking, basis, extra)) in
                rows.iter().zip([(receipt, 112, 36), (second, 200, 58)])
            {
                assert_eq!(row.get::<_, i64>(0), picking);
                assert_eq!(row.get::<_, Decimal>(1), Decimal::from(4));
                assert_eq!(row.get::<_, Decimal>(2), Decimal::from(basis));
                assert_eq!(row.get::<_, Decimal>(3), Decimal::from(extra));
                assert_eq!(row.get::<_, Decimal>(4), Decimal::from(basis + extra));
                assert_eq!(
                    row.get::<_, Decimal>(5),
                    Decimal::from(basis) / Decimal::from(4)
                );
                assert_eq!(
                    row.get::<_, Decimal>(6),
                    Decimal::from(basis + extra) / Decimal::from(4)
                );
                assert_eq!(row.get::<_, i64>(7), 4);
            }
            let check = tx
                .query(
                    "SELECT l.allocation_estimate,l.summary_stale,
                            (SELECT COUNT(*) FROM stock_cost_adjustment a
                             WHERE a.landed_document_id=l.id),
                            (SELECT SUM(landed) FROM stock_landed_receipt WHERE cost_id=$2)
                     FROM stock_landed_cost l WHERE l.id=$1",
                    &[&followup_id, &id],
                )
                .await
                .unwrap();
            assert!(check[0].get::<_, String>(0).contains("Total · Cost 94"));
            assert!(!check[0].get::<_, bool>(1));
            assert_eq!(check[0].get::<_, i64>(2), 0);
            assert_eq!(check[0].get::<_, Decimal>(3), Decimal::from(12));
        }
        let handling: i64 = tx
            .query(
                "SELECT id FROM stock_landed_cost_lines
                 WHERE cost_id=$1 AND split_method='by_quantity'",
                &[&followup_id],
            )
            .await
            .unwrap()[0]
            .get(0);
        tx.env()
            .records("stock.landed.cost.lines")
            .unwrap()
            .browse([handling])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("price_unit", Cell::Decimal(20.into())),
            )
            .await
            .unwrap();
        assert_eq!(
            followup.cell(&mut tx, "summary_stale").await.unwrap(),
            Cell::Bool(true)
        );
        let pending = tx
            .query(
                "SELECT allocation_estimate IS NULL,
                     (SELECT SUM(landed) FROM stock_landed_receipt WHERE cost_id=$1)
                 FROM stock_landed_cost WHERE id=$1",
                &[&followup_id],
            )
            .await
            .unwrap();
        assert!(pending[0].get::<_, bool>(0));
        assert_eq!(pending[0].get::<_, Decimal>(1), Decimal::from(94));
        followup
            .call::<_, ()>(&mut tx, "compute_landed_cost", ())
            .await
            .unwrap();
        assert_eq!(
            followup.cell(&mut tx, "summary_stale").await.unwrap(),
            Cell::Bool(false)
        );
        let total: Decimal = tx
            .query(
                "SELECT SUM(landed) FROM stock_landed_receipt WHERE cost_id=$1",
                &[&followup_id],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(total, Decimal::from(98));
    });
}

async fn relocate(orm: &erp_orm::Orm, company: i64, zone: &str) -> Date {
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    tx.env()
        .records("res.company")
        .unwrap()
        .browse([company])
        .unwrap()
        .write(&mut tx, RawVals::new().set_cell("tz", text(zone)))
        .await
        .unwrap();
    tx.flush().await.unwrap();
    let day = erp_addon_base::company_calendar::business_date(&mut tx, company)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    day
}

#[test]
fn a_partly_approved_landed_cost_can_be_withdrawn_resubmitted_and_completed_later() {
    run(|| async {
        let (db, initial) =
            installed(&["valuation", "stock_landed_costs", "approvals"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        ensure_admin(&mut tx, company).await;
        let managers = xid(&mut tx, "account", "group_account_manager").await;
        let system = xid(&mut tx, "base", "group_system").await;
        let warehouse = xid(&mut tx, "stock", "group_stock_manager").await;
        let receiver = staff(&mut tx, company, system, "container-receiver").await;
        let clerk = staff(&mut tx, company, warehouse, "container-clerk").await;
        let manager = staff(&mut tx, company, managers, "container-reviewer").await;
        let first = product(&mut tx, "First component", true).await;
        let second = product(&mut tx, "Second component", true).await;
        let wrapping = create(
            &mut tx,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Wrapping"))
                .set_cell("type", text("consu"))
                .set_cell("is_storable", Cell::Bool(false)),
        )
        .await
        .int()
        .unwrap();
        let freight = product(&mut tx, "Container freight", false).await;
        tx.commit().await.unwrap();
        drop(tx);
        let today = relocate(&initial, company, "Pacific/Pago_Pago").await;
        let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
            .await
            .unwrap();
        book(&mut tx, company, today, "average").await;
        enable(&mut tx, company, "approvals.cost_adjustments").await;
        let offset: i64 = tx
            .query(
                "SELECT adjustment_id FROM stock_posting_book WHERE company_id=$1 AND published",
                &[&company],
            )
            .await
            .unwrap()[0]
            .get(0);
        tx.commit().await.unwrap();
        drop(tx);
        let orm = policy_orm(&db, &initial).await;
        let at_receiver = || Context::new().with_company_id(company);
        let mut tx = orm
            .begin_with(UserId::new(receiver).unwrap(), at_receiver())
            .await
            .unwrap();
        let vendor = create(
            &mut tx,
            "res.partner",
            RawVals::new().set_cell("name", text("Container supplier")),
        )
        .await;
        let mut receipts = Vec::new();
        for goods in [&[first, second, wrapping][..], &[wrapping]] {
            let order = create(
                &mut tx,
                "purchase.order",
                RawVals::new()
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("partner_id", Cell::Id(vendor.int().unwrap()))
                    .set_commands(
                        "order_line",
                        goods.iter().map(|&item| {
                            Command::Create(
                                RawVals::new()
                                    .set_cell("product_id", Cell::Id(item))
                                    .set_cell("product_qty", Cell::Decimal(4.into()))
                                    .set_cell("price_unit", Cell::Decimal(25.into())),
                            )
                        }),
                    ),
            )
            .await;
            order
                .call::<_, ()>(&mut tx, "button_confirm", ())
                .await
                .unwrap();
            let receipt = order.related(&mut tx, "direct_receipt_id").await.unwrap();
            receipt
                .call::<_, ()>(&mut tx, "button_validate", ())
                .await
                .unwrap();
            receipts.push(receipt);
        }
        tx.commit().await.unwrap();
        drop(tx);

        let charge = |receipt: &Records| {
            RawVals::new()
                .set_cell("name", text("Container"))
                .set_cell("company_id", Cell::Id(company))
                .set_commands(
                    "picking_ids",
                    [Command::link(
                        RecId::from_real(receipt.int().unwrap()).unwrap(),
                    )],
                )
                .set_commands(
                    "cost_lines",
                    [Command::Create(
                        RawVals::new()
                            .set_cell("name", text("Freight"))
                            .set_cell("product_id", Cell::Id(freight))
                            .set_cell("account_id", Cell::Id(offset))
                            .set_cell("split_method", text("by_quantity"))
                            .set_cell("price_unit", Cell::Decimal(12.into())),
                    )],
                )
        };
        let mut tx = orm.begin(UserId::new(clerk).unwrap()).await.unwrap();
        let untracked = create(&mut tx, "stock.landed.cost", charge(&receipts[1])).await;
        let refused = tx
            .savepoint(async |tx| untracked.call::<_, ()>(tx, "compute_landed_cost", ()).await)
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("track inventory"), "{refused}");
        let costs = tx
            .env()
            .with_company(company)
            .unwrap()
            .records("stock.landed.cost")
            .unwrap()
            .with_context([("tz", Value::str("Pacific/Kiritimati"))]);
        let defaults: erp_sdk::ValueMap = costs
            .call(&mut tx, "default_get", (vec!["date".to_owned()],))
            .await
            .unwrap();
        assert_eq!(defaults.get("date"), Some(&Value::Date(today)));
        let doc = costs
            .create(&mut tx, vec![charge(&receipts[0])])
            .await
            .unwrap();
        assert_eq!(doc.cell(&mut tx, "date").await.unwrap(), Cell::Date(today));
        let id = doc.int().unwrap();
        let ahead = Date::from_days(today.days() + 1);
        doc.write(&mut tx, RawVals::new().set_cell("date", Cell::Date(ahead)))
            .await
            .unwrap();
        let refused = tx
            .savepoint(async |tx| doc.call::<_, ()>(tx, "button_validate", ()).await)
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("still ahead"), "{refused}");
        doc.write(&mut tx, RawVals::new().set_cell("date", Cell::Date(today)))
            .await
            .unwrap();
        doc.call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        // The wrapping carries nothing, so the tracked goods share the whole charge.
        let mut requests = Vec::new();
        for item in [first, second] {
            let rows = tx
                .query(
                    "SELECT id,amount FROM stock_cost_adjustment
                     WHERE landed_document_id=$1 AND product_id=$2 AND state='submitted'",
                    &[&id, &item],
                )
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].get::<_, Decimal>(1), Decimal::from(6));
            requests.push(rows[0].get::<_, i64>(0));
        }
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm.begin(UserId::new(manager).unwrap()).await.unwrap();
        inbox(&mut tx, "stock.cost.adjustment", requests[0])
            .await
            .call::<_, ()>(&mut tx, "action_approve", ())
            .await
            .unwrap();
        inbox(&mut tx, "stock.cost.adjustment", requests[1])
            .await
            .call::<_, ()>(
                &mut tx,
                "action_deny_document",
                ("Check the freight invoice".to_owned(),),
            )
            .await
            .unwrap();
        let adjustments = tx
            .env()
            .records("stock.cost.adjustment")
            .unwrap()
            .browse(requests.clone())
            .unwrap();
        for state in ["posted", "submitted"].iter().zip(&requests) {
            assert_eq!(
                adjustments
                    .browse([*state.1])
                    .unwrap()
                    .cell(&mut tx, "state")
                    .await
                    .unwrap(),
                text(state.0)
            );
        }
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm.begin(UserId::new(clerk).unwrap()).await.unwrap();
        let doc = tx
            .env()
            .records("stock.landed.cost")
            .unwrap()
            .browse([id])
            .unwrap();
        let nothing = tx
            .savepoint(async |tx| doc.call::<_, ()>(tx, "action_submit_costs", ()).await)
            .await
            .unwrap_err();
        assert!(nothing.to_string().contains("No withdrawn"), "{nothing}");
        doc.call::<_, ()>(&mut tx, "action_withdraw_costs", ())
            .await
            .unwrap();
        assert_eq!(
            doc.cell(&mut tx, "state").await.unwrap(),
            text("awaiting_cost")
        );
        assert_eq!(
            doc.cell(&mut tx, "withdrawn_costs").await.unwrap(),
            Cell::Bool(true)
        );
        let again = tx
            .savepoint(async |tx| doc.call::<_, ()>(tx, "action_withdraw_costs", ()).await)
            .await
            .unwrap_err();
        assert!(again.to_string().contains("No pending"), "{again}");
        tx.commit().await.unwrap();
        drop(tx);

        // The share stays with its document: a manager cannot change or submit it alone.
        let mut tx = orm.begin(UserId::new(manager).unwrap()).await.unwrap();
        let share = tx
            .env()
            .records("stock.cost.adjustment")
            .unwrap()
            .browse([requests[1]])
            .unwrap();
        assert_eq!(share.cell(&mut tx, "state").await.unwrap(), text("draft"));
        assert_eq!(
            share.cell(&mut tx, "from_landed_cost").await.unwrap(),
            Cell::Bool(true)
        );
        for refused in [
            tx.savepoint(async |tx| {
                share
                    .write(
                        tx,
                        RawVals::new().set_cell("amount", Cell::Decimal(60.into())),
                    )
                    .await
            })
            .await,
            tx.savepoint(async |tx| share.call::<_, ()>(tx, "action_submit", ()).await)
                .await,
        ] {
            let refused = refused.unwrap_err();
            assert!(
                refused.to_string().contains("Submit Cost Requests"),
                "{refused}"
            );
        }
        drop(tx);

        let mut tx = orm.begin(UserId::new(clerk).unwrap()).await.unwrap();
        let doc = tx
            .env()
            .records("stock.landed.cost")
            .unwrap()
            .browse([id])
            .unwrap();
        doc.call::<_, ()>(&mut tx, "action_submit_costs", ())
            .await
            .unwrap();
        assert_eq!(
            doc.cell(&mut tx, "withdrawn_costs").await.unwrap(),
            Cell::Bool(false)
        );
        tx.commit().await.unwrap();
        drop(tx);

        // Half of the second component leaves on a later day, before the new decision.
        let later = relocate(&initial, company, "Pacific/Kiritimati").await;
        assert!(later > today);
        let mut tx = orm
            .begin_with(UserId::new(receiver).unwrap(), at_receiver())
            .await
            .unwrap();
        let receipt = tx
            .env()
            .records("stock.picking")
            .unwrap()
            .browse(receipts[0].ids())
            .unwrap();
        let source = receipt.related(&mut tx, "location_dest_id").await.unwrap();
        let delivery_type = source
            .related(&mut tx, "warehouse_id")
            .await
            .unwrap()
            .cell(&mut tx, "out_type_id")
            .await
            .unwrap();
        let customer = xid(&mut tx, "stock", "stock_location_customers").await;
        let delivery = create(
            &mut tx,
            "stock.picking",
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("picking_type_id", delivery_type)
                .set_cell("location_id", Cell::Id(source.int().unwrap()))
                .set_cell("location_dest_id", Cell::Id(customer))
                .set_commands(
                    "move_ids",
                    [Command::Create(
                        RawVals::new()
                            .set_cell("product_id", Cell::Id(second))
                            .set_cell("product_uom_qty", Cell::Decimal(Decimal::TWO)),
                    )],
                ),
        )
        .await;
        delivery
            .call::<_, ()>(&mut tx, "action_assign", ())
            .await
            .unwrap();
        delivery
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm.begin(UserId::new(manager).unwrap()).await.unwrap();
        inbox(&mut tx, "stock.cost.adjustment", requests[1])
            .await
            .call::<_, ()>(&mut tx, "action_approve", ())
            .await
            .unwrap();
        let posted = tx
            .query(
                "SELECT m.date,a.date,a.submitted_by,a.approved_by,l.state,p.value
                 FROM stock_cost_adjustment a JOIN account_move m ON m.id=a.account_move_id
                 JOIN stock_landed_cost l ON l.id=a.landed_document_id
                 JOIN stock_cost_pool p ON p.book_id=a.book_id AND p.product_id=a.product_id
                 WHERE l.id=$1 AND a.state='posted' AND m.state='posted' ORDER BY a.id",
                &[&id],
            )
            .await
            .unwrap();
        assert_eq!(posted.len(), 2);
        // Four units at 25 with 6 of freight; two of the second component left with their share.
        for (row, (day, value)) in posted.iter().zip([(today, 106), (later, 53)]) {
            assert_eq!(row.get::<_, Date>(0), day);
            assert_eq!(row.get::<_, Date>(1), day);
            assert_eq!(row.get::<_, i64>(2), clerk);
            assert_eq!(row.get::<_, i64>(3), manager);
            assert_eq!(row.get::<_, String>(4), "done");
            assert_eq!(row.get::<_, Decimal>(5), Decimal::from(value));
        }
    });
}

#[test]
fn unvalued_transfer_with_no_move_price_uses_the_company_product_cost() {
    run(|| async {
        let (_db, orm) = installed(&["stock_landed_costs"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        ensure_admin(&mut tx, company).await;
        let today = erp_addon_base::company_calendar::business_date(&mut tx, company)
            .await
            .unwrap();
        let item = product(&mut tx, "Free samples", true).await;
        let freight = product(&mut tx, "Sample freight", false).await;
        let transfer = priced_receipt(&mut tx, company, item, None, 0).await;
        transfer
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let picking = transfer.int().unwrap();
        let variant = tx
            .env()
            .with_company(company)
            .unwrap()
            .records("product.product")
            .unwrap()
            .browse([item])
            .unwrap();
        variant
            .write(
                &mut tx,
                RawVals::new().set_cell("standard_price", Cell::Decimal(19.into())),
            )
            .await
            .unwrap();
        let document = create(
            &mut tx,
            "stock.landed.cost",
            RawVals::new()
                .set_cell("name", Cell::Str("Samples without a posting book".into()))
                .set_cell("date", Cell::Date(today))
                .set_cell("company_id", Cell::Id(company))
                .set_commands(
                    "picking_ids",
                    [Command::link(RecId::from_real(picking).unwrap())],
                )
                .set_commands(
                    "cost_lines",
                    [Command::Create(
                        RawVals::new()
                            .set_cell("name", Cell::Str("Freight".into()))
                            .set_cell("product_id", Cell::Id(freight))
                            .set_cell("price_unit", Cell::Decimal(8.into())),
                    )],
                ),
        )
        .await;
        document
            .call::<_, ()>(&mut tx, "compute_landed_cost", ())
            .await
            .unwrap();
        let rows = tx
            .query(
                "SELECT s.quantity,s.before_cost,s.landed,s.after_cost,s.before_unit,
                        s.after_unit,c.allocation_estimate IS NULL,COALESCE(m.price_unit,0)
                 FROM stock_landed_receipt s JOIN stock_landed_cost c ON c.id=s.cost_id
                 JOIN stock_move m ON m.picking_id=s.picking_id AND m.product_id=s.product_id
                 WHERE s.cost_id=$1 AND s.picking_id=$2 AND s.product_id=$3",
                &[&document.int().unwrap(), &picking, &item],
            )
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        for (index, expected) in [4, 76, 8, 84, 19, 21].into_iter().enumerate() {
            assert_eq!(row.get::<_, Decimal>(index), Decimal::from(expected));
        }
        assert!(row.get::<_, bool>(6));
        assert_eq!(row.get::<_, Decimal>(7), Decimal::ZERO);
        assert_eq!(
            variant.cell(&mut tx, "standard_price").await.unwrap(),
            Cell::Decimal(19.into())
        );
    });
}

#[test]
fn whole_currency_freight_can_add_a_fraction_to_the_unit_price() {
    run(|| async {
        let (_db, orm) = installed(&["stock_landed_costs"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        ensure_admin(&mut tx, company).await;
        let env = tx.env().with_company(company).unwrap();
        env.records("res.company")
            .unwrap()
            .browse([company])
            .unwrap()
            .related(&mut tx, "currency_id")
            .await
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("rounding", Cell::Decimal(Decimal::ONE)),
            )
            .await
            .unwrap();
        let item = product(&mut tx, "Fasteners", true).await;
        let freight = product(&mut tx, "Freight", false).await;
        let transfer = priced_quantity(&mut tx, company, item, None, 45, 1_000_000).await;
        transfer
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let variant = env
            .records("product.product")
            .unwrap()
            .browse([item])
            .unwrap();
        variant
            .write(
                &mut tx,
                RawVals::new().set_cell("standard_price", Cell::Decimal(45.into())),
            )
            .await
            .unwrap();
        let document = create(
            &mut tx,
            "stock.landed.cost",
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_commands(
                    "picking_ids",
                    [Command::link(
                        RecId::from_real(transfer.int().unwrap()).unwrap(),
                    )],
                )
                .set_commands(
                    "cost_lines",
                    [Command::Create(
                        RawVals::new()
                            .set_cell("name", text("Freight"))
                            .set_cell("product_id", Cell::Id(freight))
                            .set_cell("price_unit", Cell::Decimal(Decimal::ONE)),
                    )],
                ),
        )
        .await;
        let error = document
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap_err();
        assert!(error.message().contains("Product Price"), "{error}");
        assert_eq!(
            document.cell(&mut tx, "state").await.unwrap(),
            text("draft")
        );
        assert_eq!(
            variant.cell(&mut tx, "standard_price").await.unwrap(),
            Cell::Decimal(45.into())
        );
        document
            .related(&mut tx, "cost_lines")
            .await
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("price_unit", Cell::Decimal(400_000.into())),
            )
            .await
            .unwrap();
        document
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        assert_eq!(document.cell(&mut tx, "state").await.unwrap(), text("done"));
        assert_eq!(
            variant.cell(&mut tx, "standard_price").await.unwrap(),
            Cell::Decimal(Decimal::new(454, 1))
        );
    });
}
