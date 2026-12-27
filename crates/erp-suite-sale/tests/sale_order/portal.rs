// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_fields::Value;
use erp_orm::{Operation, UserId};

async fn portal_user(tx: &mut Transaction, world: &World, login: &str) -> i64 {
    let group = xmlid(tx, "base", "group_portal").await;
    tx.env()
        .records("res.users")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(login.into()))
                    .set_cell("login", Cell::Str(login.into()))
                    .set_cell("partner_id", Cell::Id(world.customer))
                    .set_cell("company_id", Cell::Id(world.company))
                    .set_commands("company_ids", [Command::set([id(world.company)])])
                    .set_commands("group_ids", [Command::set([id(group)])]),
            ],
        )
        .await
        .unwrap()
        .int()
        .unwrap()
}

#[test]
fn portal_customer_reviews_and_signs_only_their_sent_quotation_once() {
    run(async {
        let (db, installed) = cloned_sale().await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut setup).await;
        let buyer = world(&mut setup).await;
        let other = world(&mut setup).await;
        let uid = portal_user(&mut setup, &buyer, "Demo Buyer").await;
        let draft = new_order(&mut setup, &buyer).await;
        let unrelated = new_order(&mut setup, &other).await;
        let service = lines::product(&mut setup, "Consultation", "service", "order").await;
        let signed_offer = RawVals::new().set_cell("require_signature", Cell::Bool(true));
        // the coupon takes more than its percentage of the goods
        let stale = order(&mut setup, &buyer, signed_offer.clone()).await;
        let goods = lines::product_line(&mut setup, &stale, service, 1).await;
        let price = |value: i32| {
            RawVals::new().set_cell(
                "price_unit",
                Cell::Decimal(erp_fields::Decimal::from(value)),
            )
        };
        goods.write(&mut setup, price(100)).await.unwrap();
        discounts::promotion(&mut setup, "TEN", "percent", "10", "0").await;
        discounts::redeem(&mut setup, &stale, "TEN").await.unwrap();
        goods.write(&mut setup, price(50)).await.unwrap();
        act(&mut setup, &stale, "action_quotation_sent")
            .await
            .unwrap();
        let stale = stale.int().unwrap();
        let quote = order(&mut setup, &buyer, signed_offer).await;
        lines::product_line(&mut setup, &quote, service, 1).await;
        let seller = user(&mut setup, "seller", "group_sale_manager").await;
        let qid = quote.int().unwrap();
        let action = xmlid(&mut setup, "sale", "portal_quotations_action").await;
        act(&mut setup, &quote, "action_quotation_sent")
            .await
            .unwrap();
        act(&mut setup, &unrelated, "action_quotation_sent")
            .await
            .unwrap();
        setup.commit().await.unwrap();
        drop(setup);

        let orm = policy_orm(&db, &installed).await;
        let mut sending = orm.begin(UserId::new(seller).unwrap()).await.unwrap();
        let quote = sending
            .env()
            .with_company(buyer.company)
            .unwrap()
            .records("sale.order")
            .unwrap()
            .browse([qid])
            .unwrap();
        let composer: Value = quote
            .call(&mut sending, "action_prepare_quotation_email", ())
            .await
            .unwrap();
        let Value::Json(composer) = composer else {
            panic!("expected quotation composer")
        };
        let wizard = sending
            .env()
            .records("sale.quotation.send")
            .unwrap()
            .browse([composer["res_id"].as_i64().unwrap()])
            .unwrap();
        assert!(text(&mut sending, &wizard, "body").await.contains(&format!(
            "https://erp.example.test/erp/action-{action}?cids={}&active_id={qid}",
            buyer.company
        )));
        sending.commit().await.unwrap();
        drop(sending);

        // The offer ends with the day of the company, wherever the database server stands.
        for (zone, expired) in [("Pacific/Kiritimati", true), ("Pacific/Pago_Pago", false)] {
            let mut office = orm.begin(SUPERUSER_ID).await.unwrap();
            office
                .execute(
                    "UPDATE sale_order SET validity_date=(now() AT TIME ZONE 'Pacific/Pago_Pago')::date WHERE id=$1",
                    &[&qid],
                )
                .await
                .unwrap();
            office
                .execute(
                    "UPDATE res_company SET tz=$2 WHERE id=$1",
                    &[&buyer.company, &zone],
                )
                .await
                .unwrap();
            office.commit().await.unwrap();
            let mut tx = orm.begin(UserId::new(uid).unwrap()).await.unwrap();
            let orders = tx
                .env()
                .with_company(buyer.company)
                .unwrap()
                .records("sale.order")
                .unwrap();
            let Value::Json(offer) = orders
                .call::<_, Value>(&mut tx, "portal_quotation", (qid,))
                .await
                .unwrap()
            else {
                panic!("expected quote")
            };
            assert_eq!(offer["expired"], expired, "{zone}");
            if expired {
                let revision = offer["revision"].as_str().unwrap().to_owned();
                let refused = orders
                    .call::<_, ()>(&mut tx, "portal_accept_quotation", (qid, revision, true))
                    .await
                    .unwrap_err();
                assert!(
                    refused.message().contains("Contact your salesperson"),
                    "{refused:?}"
                );
            }
        }

        let mut tx = orm.begin(UserId::new(uid).unwrap()).await.unwrap();
        let orders = tx
            .env()
            .with_company(buyer.company)
            .unwrap()
            .records("sale.order")
            .unwrap();
        assert!(
            orders
                .browse([qid])
                .unwrap()
                .check_access(&mut tx, Operation::Write)
                .await
                .is_err()
        );
        let Value::Json(index) = orders
            .call::<_, Value>(&mut tx, "portal_quotations", (0i64,))
            .await
            .unwrap()
        else {
            panic!("expected list")
        };
        assert_eq!(index["items"].as_array().unwrap().len(), 2);
        assert_eq!(index["items"][0]["id"], qid);
        assert_eq!(index["items"][1]["id"], stale);
        for hidden in [draft.int().unwrap(), unrelated.int().unwrap()] {
            assert!(
                orders
                    .call::<_, Value>(&mut tx, "portal_quotation", (hidden,))
                    .await
                    .is_err()
            );
            assert!(
                orders
                    .call::<_, ()>(
                        &mut tx,
                        "portal_accept_quotation",
                        (hidden, String::new(), true)
                    )
                    .await
                    .is_err()
            );
        }
        // the customer cannot do what the salesperson is told about a coupon
        let Value::Json(offer) = orders
            .call::<_, Value>(&mut tx, "portal_quotation", (stale,))
            .await
            .unwrap()
        else {
            panic!("expected quote")
        };
        let revision = offer["revision"].as_str().unwrap().to_owned();
        refused(
            orders
                .call::<_, ()>(&mut tx, "portal_accept_quotation", (stale, revision, true))
                .await,
            ErrorKind::UserError,
            "This quotation cannot be confirmed online. Contact your salesperson.",
        );
        let Value::Json(detail) = orders
            .call::<_, Value>(&mut tx, "portal_quotation", (qid,))
            .await
            .unwrap()
        else {
            panic!("expected quote")
        };
        assert_eq!(detail["lines"].as_array().unwrap().len(), 1);
        let revision = detail["revision"].as_str().unwrap().to_owned();
        assert!(
            orders
                .call::<_, ()>(
                    &mut tx,
                    "portal_accept_quotation",
                    (qid, revision.clone(), false)
                )
                .await
                .is_err()
        );
        assert!(
            orders
                .call::<_, ()>(
                    &mut tx,
                    "portal_accept_quotation",
                    (qid, "changed".to_owned(), true)
                )
                .await
                .is_err()
        );
        orders
            .call::<_, ()>(
                &mut tx,
                "portal_accept_quotation",
                (qid, revision.clone(), true),
            )
            .await
            .unwrap();
        let Value::Json(signed) = orders
            .call::<_, Value>(&mut tx, "portal_quotation", (qid,))
            .await
            .unwrap()
        else {
            panic!("expected accepted quote")
        };
        assert_eq!(signed["state"], "sale");
        assert_eq!(signed["signed_by"], "Demo Buyer");
        assert!(signed["signed_on"].is_string());
        tx.commit().await.unwrap();
        drop(tx);
        let mut again = orm.begin(UserId::new(uid).unwrap()).await.unwrap();
        again
            .env()
            .with_company(buyer.company)
            .unwrap()
            .records("sale.order")
            .unwrap()
            .call::<_, ()>(&mut again, "portal_accept_quotation", (qid, revision, true))
            .await
            .unwrap();
        again.commit().await.unwrap();
        drop(again);
        let mut staff = orm.begin(UserId::new(seller).unwrap()).await.unwrap();
        let record = staff
            .env()
            .with_company(buyer.company)
            .unwrap()
            .records("sale.order")
            .unwrap()
            .browse([qid])
            .unwrap();
        assert_eq!(text(&mut staff, &record, "signed_by").await, "Demo Buyer");
        assert_eq!(text(&mut staff, &record, "state").await, "sale");
        let signed_on: Option<String> = staff
            .query(
                "SELECT to_jsonb(signed_on)#>>'{}' FROM sale_order WHERE id=$1",
                &[&qid],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(signed_on.as_deref(), signed["signed_on"].as_str());

        act(&mut staff, &record, "action_cancel").await.unwrap();
        act(&mut staff, &record, "action_draft").await.unwrap();
        for field in ["signed_on", "signed_by"] {
            assert_eq!(record.cell(&mut staff, field).await.unwrap(), Cell::Null);
        }
        let items = record.related(&mut staff, "order_line").await.unwrap();
        items.write(&mut staff, price(250)).await.unwrap();
        act(&mut staff, &record, "action_confirm").await.unwrap();
        staff.commit().await.unwrap();
        drop(staff);

        let mut customer = orm.begin(UserId::new(uid).unwrap()).await.unwrap();
        let Value::Json(index) = customer
            .env()
            .with_company(buyer.company)
            .unwrap()
            .records("sale.order")
            .unwrap()
            .call::<_, Value>(&mut customer, "portal_quotations", (0i64,))
            .await
            .unwrap()
        else {
            panic!("expected list")
        };
        assert!(
            index["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item["id"] != qid)
        );
    });
}

#[test]
fn sale_approvals_guard_portal_signature_without_creating_a_customer_review() {
    quotation_workflow(false, false);
}

#[test]
fn sale_approvals_can_confirm_or_cancel_unmodified_quotations() {
    quotation_workflow(true, false);
}

#[test]
fn sale_approvals_can_review_a_price_typed_below_the_pricelist() {
    quotation_workflow(false, true);
}

fn quotation_workflow(automatic: bool, price_reduction: bool) {
    run(async move {
        let db = TestDb::builder().pool_size(8).create().await.unwrap();
        let system = system_with_stock(&db, true);
        let initialized = Box::pin(system.initialize(InitOptions::new()))
            .await
            .unwrap();
        let installed = Box::pin(system.button_immediate_install(
            &initialized.orm.env(SUPERUSER_ID, Context::new()),
            &[ModuleName::new("sale_approvals").unwrap()],
        ))
        .await
        .unwrap();
        assert!(installed.post_commit.is_clean());
        assert!(installed.orm.registry().model("purchase.order").is_none());
        let mut setup = erp_testkit::begin_audited_fixture(&installed.orm, SUPERUSER_ID)
            .await
            .unwrap();
        let buyer = world(&mut setup).await;
        let admin = report_access::admin(&mut setup, buyer.company).await;
        let customer = portal_user(&mut setup, &buyer, "Signature customer").await;
        let seller = user(&mut setup, "seller", "group_sale_manager").await;
        let reviewer = user(&mut setup, "reviewer", "group_sale_manager").await;
        let service = lines::product(&mut setup, "Consultation", "service", "order").await;
        if price_reduction {
            let product = setup
                .env()
                .records("product.product")
                .unwrap()
                .browse([service])
                .unwrap();
            product
                .write(
                    &mut setup,
                    RawVals::new().set_cell("list_price", Cell::Decimal(100.into())),
                )
                .await
                .unwrap();
        }
        let mut quotes = Vec::new();
        for discount in if automatic {
            vec![11, 10]
        } else {
            vec![9, 10, 10]
        } {
            let quote = order(
                &mut setup,
                &buyer,
                RawVals::new()
                    .set_cell("user_id", Cell::Id(seller))
                    .set_cell("require_signature", Cell::Bool(!automatic)),
            )
            .await;
            if price_reduction && quotes.len() == 1 {
                // Import the lower price directly, without an onchange or technical price.
                setup
                    .env()
                    .records("sale.order.line")
                    .unwrap()
                    .create(
                        &mut setup,
                        vec![
                            RawVals::new()
                                .set_cell("order_id", Cell::Id(quote.int().unwrap()))
                                .set_cell("product_id", Cell::Id(service))
                                .set_cell("product_uom_qty", Cell::Decimal(1.into()))
                                .set_cell("price_unit", Cell::Decimal(50.into())),
                        ],
                    )
                    .await
                    .unwrap();
            } else {
                let line = lines::product_line(&mut setup, &quote, service, 1).await;
                line.write(
                    &mut setup,
                    RawVals::new()
                        .set_cell("price_unit", Cell::Decimal(erp_fields::Decimal::from(100)))
                        .set_cell(
                            "discount",
                            Cell::Decimal(erp_fields::Decimal::from(discount)),
                        ),
                )
                .await
                .unwrap();
            }
            // The third quotation is reviewed as a draft and sent afterwards.
            if quotes.len() < 2 {
                act(&mut setup, &quote, "action_quotation_sent")
                    .await
                    .unwrap();
            }
            quotes.push(quote.int().unwrap());
        }
        let ordinary = quotes[0];
        let guarded = quotes[1];
        setup.commit().await.unwrap();
        drop(setup);
        let orm = policy_orm(&db, &installed.orm).await;
        let start = async |uid: i64| {
            erp_testkit::begin_audited_fixture_with(
                &orm,
                erp_orm::BeginOptions::new(UserId::new(uid).unwrap())
                    .context(Context::new().with_company_id(buyer.company)),
            )
            .await
            .unwrap()
        };
        let mut tx = start(admin).await;
        let field = |value: &str| Cell::Str(value.into());
        tx.env()
            .records("ir.approval.policy")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", field("Review substantial discounts"))
                        .set_cell("principal_kind", field("user"))
                        .set_cell("company_id", Cell::Id(buyer.company))
                        .set_cell("effect", field("write"))
                        .set_cell("outcome", field("approve"))
                        .set_cell("model", field("sale.order"))
                        .set_cell("method", field("action_confirm"))
                        .set_cell("review_mode", field("workflow"))
                        .set_cell("auto_execute", Cell::Bool(automatic))
                        .set_cell("auto_cancel", Cell::Bool(automatic))
                        .set_cell(
                            "applies_when",
                            field(if price_reduction {
                                r#"[["price_reduction",">=",10]]"#
                            } else {
                                r#"[["discount",">=",10]]"#
                            }),
                        )
                        .set_cell(
                            "review_steps",
                            Cell::Json(std::sync::Arc::new(
                                serde_json::json!([{"name":"Sales", "user_ids":[reviewer]}]),
                            )),
                        ),
                ],
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        if automatic {
            for (approve, id) in [(true, guarded), (false, ordinary)] {
                let mut tx = start(seller).await;
                let quote = tx
                    .env()
                    .records("sale.order")
                    .unwrap()
                    .browse([id])
                    .unwrap();
                act(&mut tx, &quote, "action_confirm").await.unwrap();
                assert_eq!(text(&mut tx, &quote, "state").await, "sent");
                tx.commit().await.unwrap();
                drop(tx);
                let mut tx = start(reviewer).await;
                let quote = tx
                    .env()
                    .records("sale.order")
                    .unwrap()
                    .browse([id])
                    .unwrap();
                let filter = erp_sdk::Domain::field("approval_request_ids.to_review")
                    .unwrap()
                    .eq(true);
                assert_eq!(quote.search(&mut tx, &filter).await.unwrap().ids(), [id]);
                erp_addon_approvals::documents::decide(&mut tx, &quote, approve, "Checked")
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
                drop(tx);
                super::purchase_approvals::run_automatic_action(&orm).await;
                let mut tx = start(seller).await;
                let quote = tx
                    .env()
                    .records("sale.order")
                    .unwrap()
                    .browse([id])
                    .unwrap();
                assert_eq!(
                    text(&mut tx, &quote, "state").await,
                    if approve { "sale" } else { "cancel" }
                );
                tx.rollback().await.unwrap();
            }
            db.cleanup().await.unwrap();
            return;
        }
        let accept = async |tx: &mut Transaction, id: i64| {
            let orders = tx.env().records("sale.order").unwrap();
            let Value::Json(detail) = orders
                .call::<_, Value>(tx, "portal_quotation", (id,))
                .await
                .unwrap()
            else {
                panic!("missing portal offer")
            };
            let revision = detail["revision"].as_str().unwrap().to_owned();
            orders
                .call::<_, ()>(tx, "portal_accept_quotation", (id, revision, true))
                .await
        };

        let mut tx = start(customer).await;
        accept(&mut tx, ordinary).await.unwrap();
        assert!(accept(&mut tx, guarded).await.is_err());
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = start(seller).await;
        let quote = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([guarded])
            .unwrap();
        assert_eq!(quote.cell(&mut tx, "signed_on").await.unwrap(), Cell::Null);
        // The order accepted below the threshold cannot be raised past it afterwards.
        let confirmed = quote.browse([ordinary]).unwrap();
        let line = confirmed.related(&mut tx, "order_line").await.unwrap();
        let number = |n: i64| Cell::Decimal(n.into());
        let discount = |n| RawVals::new().set_cell("discount", number(n));
        let approved = confirmed.cell(&mut tx, "amount_total").await.unwrap();
        if price_reduction {
            // At 98 with the existing 9% discount the effective cut is 10.82%.
            refused(
                write(
                    &mut tx,
                    &line,
                    RawVals::new().set_cell("price_unit", number(98)),
                )
                .await,
                ErrorKind::UserError,
                "needs another review",
            );
            assert_eq!(line.cell(&mut tx, "price_unit").await.unwrap(), number(100));
        }
        for _ in 0..2 {
            refused(
                write(&mut tx, &line, discount(50)).await,
                ErrorKind::UserError,
                "needs another review",
            );
            assert_eq!(
                confirmed.cell(&mut tx, "amount_total").await.unwrap(),
                approved
            );
            assert_eq!(line.cell(&mut tx, "discount").await.unwrap(), number(9));
        }
        let extra = discount(10)
            .set_cell("product_id", Cell::Id(service))
            .set_cell("price_unit", number(100));
        refused(
            write(
                &mut tx,
                &confirmed,
                RawVals::new().set_commands("order_line", [Command::create(extra)]),
            )
            .await,
            ErrorKind::UserError,
            "needs another review",
        );
        assert_eq!(
            confirmed
                .related(&mut tx, "order_line")
                .await
                .unwrap()
                .ids(),
            line.ids()
        );
        write(&mut tx, &line, discount(5)).await.unwrap();
        assert_eq!(line.cell(&mut tx, "discount").await.unwrap(), number(5));
        assert!(
            tx.query(
                "SELECT 1 FROM ir_approval_request WHERE target_model='sale.order'",
                &[]
            )
            .await
            .unwrap()
            .is_empty()
        );
        act(&mut tx, &quote, "action_confirm").await.unwrap();
        assert_eq!(text(&mut tx, &quote, "state").await, "sent");
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = start(customer).await;
        assert!(accept(&mut tx, guarded).await.is_err());
        tx.rollback().await.unwrap();
        drop(tx);

        let mut tx = start(reviewer).await;
        let quote = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([guarded])
            .unwrap();
        erp_addon_approvals::documents::decide(&mut tx, &quote, true, "")
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        if price_reduction {
            // A different reference price invalidates the approval even if the same rule matches.
            let mut tx = start(customer).await;
            let product = tx
                .env()
                .sudo(true)
                .records("product.product")
                .unwrap()
                .browse([service])
                .unwrap();
            product
                .write(
                    &mut tx,
                    RawVals::new().set_cell("list_price", Cell::Decimal(120.into())),
                )
                .await
                .unwrap();
            assert!(accept(&mut tx, guarded).await.is_err());
            tx.rollback().await.unwrap();
        }
        let mut tx = start(customer).await;
        accept(&mut tx, guarded).await.unwrap();
        accept(&mut tx, guarded).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(seller).await;
        let quote = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([guarded])
            .unwrap();
        assert_eq!(text(&mut tx, &quote, "state").await, "sale");
        assert_eq!(
            text(&mut tx, &quote, "signed_by").await,
            "Signature customer"
        );
        assert_eq!(tx.query("SELECT id FROM ir_approval_request WHERE target_model='sale.order' AND state='executed'
            AND document_id=$1 AND requester_id=$2",&[&guarded,&seller]).await.unwrap().len(),1);
        tx.rollback().await.unwrap();
        drop(tx);

        // Sending the approved offer does not change it, and the customer signs only a sent one.
        let draft = quotes[2];
        let offer = |tx: &Transaction| {
            tx.env()
                .records("sale.order")
                .unwrap()
                .browse([draft])
                .unwrap()
        };
        let mut tx = start(seller).await;
        let quote = offer(&tx);
        act(&mut tx, &quote, "action_confirm").await.unwrap();
        assert_eq!(text(&mut tx, &quote, "state").await, "draft");
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(reviewer).await;
        let quote = offer(&tx);
        assert!(flag(&mut tx, &quote, "can_withdraw_review").await);
        erp_addon_approvals::documents::decide(&mut tx, &quote, true, "")
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(seller).await;
        let quote = offer(&tx);
        act(&mut tx, &quote, "action_quotation_sent").await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(customer).await;
        accept(&mut tx, draft).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(seller).await;
        let quote = offer(&tx);
        assert_eq!(text(&mut tx, &quote, "state").await, "sale");
        assert_eq!(
            tx.query(
                "SELECT id FROM ir_approval_request WHERE target_model='sale.order'
                   AND state='executed' AND document_id=$1 AND requester_id=$2",
                &[&draft, &seller]
            )
            .await
            .unwrap()
            .len(),
            1
        );
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn quotation_email_names_the_currency_in_the_customers_number_format() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut setup = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut setup).await;
        let buyer = world(&mut setup).await;
        let order_id = new_order(&mut setup, &buyer).await.int().unwrap();
        setup
            .execute("UPDATE res_lang SET active=true WHERE code='id_ID'", &[])
            .await
            .unwrap();
        setup.commit().await.unwrap();
        drop(setup);
        for (currency, language, amount, expected) in [
            ("USD", Some("en_US"), "1234567.5", "$ 1,234,567.50"),
            ("IDR", Some("id_ID"), "11100000", "Rp 11.100.000,00"),
            ("KRW", Some("en_US"), "50000", "\u{20a9} 50,000"),
            ("EUR", None, "1234.5", "1,234.50 \u{20ac}"),
        ] {
            let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
                .await
                .unwrap();
            tx.execute(
                "UPDATE res_partner SET lang=$2::text WHERE id=$1::bigint",
                &[&buyer.customer, &language],
            )
            .await
            .unwrap();
            tx.execute(
                "UPDATE sale_order SET amount_total=$2::text::numeric,
                        currency_id=(SELECT id FROM res_currency WHERE name=$3::text)
                  WHERE id=$1::bigint",
                &[&order_id, &amount, &currency],
            )
            .await
            .unwrap();
            let Value::Json(composer) = tx
                .env()
                .with_company(buyer.company)
                .unwrap()
                .records("sale.order")
                .unwrap()
                .browse([order_id])
                .unwrap()
                .call::<_, Value>(&mut tx, "action_prepare_quotation_email", ())
                .await
                .unwrap()
            else {
                panic!("expected quotation composer")
            };
            let wizard = tx
                .env()
                .records("sale.quotation.send")
                .unwrap()
                .browse([composer["res_id"].as_i64().unwrap()])
                .unwrap();
            let body = text(&mut tx, &wizard, "body").await;
            assert!(
                body.contains(&expected.replace(' ', "\u{a0}")),
                "{expected}: {body}"
            );
            tx.rollback().await.unwrap();
        }
    });
}
