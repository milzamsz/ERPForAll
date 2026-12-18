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
        let quote = order(
            &mut setup,
            &buyer,
            RawVals::new().set_cell("require_signature", Cell::Bool(true)),
        )
        .await;
        let service = lines::product(&mut setup, "Consultation", "service", "order").await;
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
        assert_eq!(index["items"].as_array().unwrap().len(), 1);
        assert_eq!(index["items"][0]["id"], qid);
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
        let mut staff = orm.begin(SUPERUSER_ID).await.unwrap();
        let record = staff
            .env()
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
    });
}

#[test]
fn sale_approvals_guard_portal_signature_without_creating_a_customer_review() {
    quotation_workflow(false);
}

#[test]
fn sale_approvals_can_confirm_or_cancel_unmodified_quotations() {
    quotation_workflow(true);
}

fn quotation_workflow(automatic: bool) {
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
        let mut quotes = Vec::new();
        for discount in if automatic { [11, 10] } else { [9, 10] } {
            let quote = order(
                &mut setup,
                &buyer,
                RawVals::new()
                    .set_cell("user_id", Cell::Id(seller))
                    .set_cell("require_signature", Cell::Bool(!automatic)),
            )
            .await;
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
            act(&mut setup, &quote, "action_quotation_sent")
                .await
                .unwrap();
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
                        .set_cell("applies_when", field(r#"[["discount",">=",10]]"#))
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
        db.cleanup().await.unwrap();
    });
}
