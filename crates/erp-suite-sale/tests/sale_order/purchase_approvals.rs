// SPDX-License-Identifier: MIT OR Apache-2.0
//! Purchasing and Finance can sign in either surface, but only the buyer's normal
//! confirmation creates the receipt. Exercise the real module, ACL and stock dispatch.

use super::*;
use erp_addon_base::ir_config_setting::{read_values, write_values};
use erp_addon_purchase::settings::{AMOUNT_SETTING, APPROVAL_SETTING};
use erp_fields::Decimal;
use erp_orm::UserId;
use erp_sdk::views::wire::{SettingsScope, WireId};
use serde_json::json;

const ORDERS: &str = "purchase.order";

fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}

struct Buyers {
    company: i64,
    manager: i64,
    finance: i64,
    buyer: i64,
    admin: i64,
    product: i64,
    vendor: i64,
    unit: i64,
}

impl Buyers {
    async fn start(&self, orm: &Orm, user: i64) -> Transaction {
        erp_testkit::begin_audited_fixture_with(
            orm,
            erp_orm::BeginOptions::new(UserId::new(user).unwrap())
                .context(Context::new().with_company_id(self.company)),
        )
        .await
        .unwrap()
    }

    async fn create(tx: &mut Transaction) -> Self {
        let company = xmlid(tx, "base", "main_company").await;
        let admin = report_access::admin(tx, company).await;
        let buyer = report_access::user(
            tx,
            "review-buyer",
            company,
            &[("purchase", "group_purchase_user")],
        )
        .await;
        let manager = report_access::user(
            tx,
            "review-manager",
            company,
            &[("purchase", "group_purchase_manager")],
        )
        .await;
        let finance = report_access::user(
            tx,
            "review-finance",
            company,
            &[("account", "group_account_readonly")],
        )
        .await;
        let unit = xmlid(tx, "uom", "product_uom_unit").await;
        let vendor = partner(tx, RawVals::new().set_cell("name", text("Review vendor"))).await;
        let product = tx
            .env()
            .with_company(company)
            .unwrap()
            .records("product.product")
            .unwrap()
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text("Review stock item"))
                        .set_cell("uom_id", Cell::Id(unit)),
                ],
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        Self {
            company,
            manager,
            finance,
            buyer,
            admin,
            product,
            vendor,
            unit,
        }
    }

    async fn second_company(&self, tx: &mut Transaction) -> Self {
        let currency: i64 = tx
            .query(
                "SELECT currency_id FROM res_company WHERE id=$1",
                &[&self.company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let company = tx
            .env()
            .records("res.company")
            .unwrap()
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text("Independent purchasing company"))
                        .set_cell("currency_id", Cell::Id(currency)),
                ],
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        let buyer = report_access::user(
            tx,
            "second-company-buyer",
            company,
            &[("purchase", "group_purchase_user")],
        )
        .await;
        Self {
            company,
            buyer,
            ..*self
        }
    }

    async fn confirm_without_workflow(&self, orm: &Orm) {
        let order = self.new_order(orm, 100_000_000).await;
        self.confirm(orm, self.buyer, order, "purchase").await;
        let mut tx = self.start(orm, self.buyer).await;
        assert!(
            !erp_addon_purchase_approvals::review_requests(&mut tx, self.company)
                .await
                .unwrap()
        );
        let receipts = tx
            .query(
                "SELECT 1 FROM ir_approval_request
                 WHERE target_model='purchase.order' AND document_id=$1",
                &[&order],
            )
            .await
            .unwrap();
        assert!(receipts.is_empty());
        tx.rollback().await.unwrap();
    }

    async fn settings(&self, orm: &Orm) {
        self.native(orm, "two_step", 50_000_000.0).await;
    }

    async fn native(&self, orm: &Orm, approval: &str, amount: f64) {
        let mut tx = self.start(orm, self.admin).await;
        let env = tx.env();
        let scope = || SettingsScope::Company {
            company_id: WireId::try_from(u64::try_from(self.company).unwrap()).unwrap(),
        };
        let values = read_values(&env, &mut tx, scope(), vec![APPROVAL_SETTING.into()])
            .await
            .unwrap();
        let revision = json!(values)["revision"].as_str().unwrap().to_owned();
        write_values(
            &env,
            &mut tx,
            scope(),
            revision,
            vec![
                (APPROVAL_SETTING.into(), Value::str(approval)),
                (AMOUNT_SETTING.into(), Value::Float(amount)),
                (
                    "purchase_approvals.review_requests".into(),
                    Value::Bool(true),
                ),
            ],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    async fn publish(&self, orm: &Orm, mode: &str) -> i64 {
        self.publish_when(orm, mode, "").await
    }

    async fn publish_when(&self, orm: &Orm, mode: &str, condition: &str) -> i64 {
        let mut stages = vec![json!({"name":"Finance", "user_ids":[self.finance]})];
        if mode == "workflow" {
            let mut tx = self.start(orm, self.admin).await;
            let manager = xmlid(&mut tx, "purchase", "group_purchase_manager").await;
            tx.rollback().await.unwrap();
            stages.insert(0, json!({"name":"Purchasing", "group_ids":[manager]}));
        }
        self.publish_plan(orm, mode, stages, condition).await
    }

    async fn publish_steps(&self, orm: &Orm, mode: &str, stages: Vec<serde_json::Value>) -> i64 {
        self.publish_plan(orm, mode, stages, "").await
    }

    async fn publish_plan(
        &self,
        orm: &Orm,
        mode: &str,
        stages: Vec<serde_json::Value>,
        condition: &str,
    ) -> i64 {
        let mut tx = self.start(orm, self.admin).await;
        let revision = tx
            .env()
            .records("ir.approval.policy")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text("Purchase order confirmation"))
                        .set_cell("principal_kind", text("user"))
                        .set_cell("effect", text("write"))
                        .set_cell("outcome", text("approve"))
                        .set_cell("company_id", Cell::Id(self.company))
                        .set_cell("model", text(ORDERS))
                        .set_cell("method", text("button_confirm"))
                        .set_cell("requester_authority", text("own"))
                        .set_cell("applies_when", text(condition))
                        .set_cell("review_mode", text(mode))
                        .set_cell("auto_execute", Cell::Bool(mode == "additional"))
                        .set_cell("auto_cancel", Cell::Bool(mode == "additional"))
                        .set_cell(
                            "review_steps",
                            Cell::Json(std::sync::Arc::new(json!(stages))),
                        ),
                ],
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        tx.commit().await.unwrap();
        revision
    }

    async fn archive(&self, orm: &Orm, revision: i64) {
        let mut tx = self.start(orm, self.admin).await;
        tx.env()
            .records("ir.approval.policy")
            .unwrap()
            .browse([revision])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("active", Cell::Bool(false)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    async fn new_order(&self, orm: &Orm, amount: i64) -> i64 {
        let mut tx = self.start(orm, self.buyer).await;
        let line = RawVals::new()
            .set_cell("product_id", Cell::Id(self.product))
            .set_cell("uom_id", Cell::Id(self.unit))
            .set_cell("product_qty", Cell::Decimal(Decimal::ONE))
            .set_cell("price_unit", Cell::Decimal(Decimal::from(amount)));
        let order = tx
            .env()
            .records(ORDERS)
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("partner_id", Cell::Id(self.vendor))
                        .set_commands("order_line", [Command::create(line)]),
                ],
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        order.int().unwrap()
    }

    async fn confirm(&self, orm: &Orm, user: i64, order: i64, state: &str) {
        let mut tx = self.start(orm, user).await;
        let po = tx.env().records(ORDERS).unwrap().browse([order]).unwrap();
        po.call::<_, ()>(&mut tx, "button_confirm", ())
            .await
            .unwrap();
        assert_eq!(po.cell(&mut tx, "state").await.unwrap(), text(state));
        tx.commit().await.unwrap();
    }

    async fn sign(&self, orm: &Orm, user: i64, order: i64, inbox: bool) {
        let mut tx = self.start(orm, user).await;
        let po = tx.env().records(ORDERS).unwrap().browse([order]).unwrap();
        let filter = erp_sdk::Domain::field("approval_request_ids.to_review")
            .unwrap()
            .eq(true);
        assert!(
            po.search(&mut tx, &filter)
                .await
                .unwrap()
                .ids()
                .contains(&order)
        );
        let receipt = inbox_request(&mut tx, &po).await;
        let stages = receipt.related(&mut tx, "stage_ids").await.unwrap();
        assert!(
            stages
                .cells(&mut tx, "approvers")
                .await
                .unwrap()
                .iter()
                .all(|label| matches!(label, Cell::Str(s) if !s.is_empty()))
        );
        if inbox {
            receipt
                .call::<_, ()>(&mut tx, "action_approve", ())
                .await
                .unwrap();
        } else {
            let token = po.value(&mut tx, "review_token").await.unwrap();
            assert_eq!(
                po.cell(&mut tx, "can_review_order").await.unwrap(),
                Cell::Bool(true)
            );
            let po = po.with_env(po.env().with_context([("purchase_review_token", token)]));
            po.call::<_, ()>(&mut tx, "action_approve_stage", ())
                .await
                .unwrap();
        }
        assert!(
            !po.search(&mut tx, &filter)
                .await
                .unwrap()
                .ids()
                .contains(&order)
        );
        tx.commit().await.unwrap();
    }

    async fn verify(&self, orm: &Orm, order: i64, signatures: i64) {
        let mut tx = self.start(orm, self.buyer).await;
        let rows = tx.query(
            "SELECT count(DISTINCT r.id),count(d.id),count(DISTINCT l.picking_id),bool_and(r.state='executed')
             FROM ir_approval_request r LEFT JOIN ir_approval_decision d ON d.request_id=r.id
             LEFT JOIN purchase_stock_receipt_link l ON l.order_id=r.document_id
             WHERE r.target_model='purchase.order' AND r.document_id=$1",
            &[&order]).await.unwrap();
        let row = &rows[0];
        assert_eq!(row.get::<_, i64>(0), 1);
        assert_eq!(row.get::<_, i64>(1), signatures);
        assert_eq!(row.get::<_, i64>(2), 1);
        assert!(row.get::<_, bool>(3));
        let po = tx.env().records(ORDERS).unwrap().browse([order]).unwrap();
        assert!(
            po.call::<_, ()>(&mut tx, "button_confirm", ())
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
    }
}

async fn inbox_request(tx: &mut Transaction, source: &Records) -> Records {
    let action = source
        .call::<_, Value>(tx, "action_approval_history", ())
        .await
        .unwrap();
    let id = erp_fields::convert::value_to_json(&action).unwrap()["res_id"]
        .as_i64()
        .unwrap();
    let receipt = tx
        .env()
        .records("approval.request.view")
        .unwrap()
        .browse([id])
        .unwrap();
    let step = receipt.value(tx, "current_step").await.unwrap();
    let digest = receipt.value(tx, "payload_sha256").await.unwrap();
    receipt.with_env(
        receipt
            .env()
            .with_context([("approval_step", step), ("approval_digest", digest)]),
    )
}

#[test]
fn one_submission_and_receipt_for_both_review_surfaces() {
    run(async {
        let db = TestDb::builder().pool_size(8).create().await.unwrap();
        let system = system_with_stock(&db, true);
        let initialized =
            Box::pin(system.initialize(InitOptions::new().with_skip_auto_install(true)))
                .await
                .unwrap();
        let env = initialized.orm.env(SUPERUSER_ID, Context::new());
        let native = Box::pin(
            system.button_immediate_install(&env, &[ModuleName::new("purchase_stock").unwrap()]),
        )
        .await
        .unwrap();
        assert!(native.orm.registry().model("approval.workflow").is_none());
        let mut tx = erp_testkit::begin_audited_fixture(&native.orm, SUPERUSER_ID)
            .await
            .unwrap();
        let people = Buyers::create(&mut tx).await;
        let second = people.second_company(&mut tx).await;
        tx.commit().await.unwrap();
        drop(tx);
        let installed = Box::pin(system.button_immediate_install(
            &system.system_env(Context::new()),
            &[ModuleName::new("purchase_approvals").unwrap()],
        ))
        .await
        .unwrap();
        assert!(installed.post_commit.is_clean());
        assert!(installed.orm.registry().model("sale.order").is_none());
        let orm = policy_orm(&db, &installed.orm).await;
        request_form_with_approvals(&people, &orm).await;
        people.settings(&orm).await;
        requests_in_both_surfaces(&people, &orm).await;
        let native_order = people.new_order(&orm, 100_000_000).await;
        people
            .confirm(&orm, people.buyer, native_order, "to approve")
            .await;
        order_dashboard_with_approvals(&people, &orm).await;
        let revision = people.publish(&orm, "workflow").await;
        second.confirm_without_workflow(&orm).await;
        changed_order_requires_a_new_submission(&people, &orm).await;
        // An in-flight native order is completed using its original action.
        let mut tx = people.start(&orm, people.manager).await;
        let waiting = tx
            .env()
            .records(ORDERS)
            .unwrap()
            .browse([native_order])
            .unwrap();
        waiting
            .call::<_, ()>(&mut tx, "button_approve", ())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        for (price, first_inbox) in [
            (49_999_999, false),
            (50_000_000, true),
            (100_000_000, false),
        ] {
            let po = people.new_order(&orm, price).await;
            people.confirm(&orm, people.buyer, po, "draft").await;
            people.confirm(&orm, people.buyer, po, "draft").await;
            people.sign(&orm, people.manager, po, first_inbox).await;
            people.sign(&orm, people.finance, po, !first_inbox).await;
            people.confirm(&orm, people.buyer, po, "purchase").await;
            people.verify(&orm, po, 2).await;
        }
        let po = people.new_order(&orm, 100_000_000).await;
        people.confirm(&orm, people.manager, po, "draft").await;
        people.sign(&orm, people.finance, po, true).await;
        people.confirm(&orm, people.manager, po, "purchase").await;
        people.verify(&orm, po, 1).await;

        people.archive(&orm, revision).await;
        orders_in_a_two_step_workflow(&people, &orm).await;
        let revision = people.publish(&orm, "additional").await;
        let po = people.new_order(&orm, 100_000_000).await;
        people.confirm(&orm, people.buyer, po, "draft").await;
        people.sign(&orm, people.finance, po, false).await;
        people.confirm(&orm, people.buyer, po, "draft").await;
        people.sign(&orm, people.manager, po, true).await;
        run_automatic_action(&orm).await;
        people.verify(&orm, po, 2).await;
        rejected_and_stale_documents(&people, &orm).await;
        requester_access_and_manual_retry(&people, &orm).await;
        people.archive(&orm, revision).await;
        a_raise_does_not_outlive_its_review(&people, &second, &orm).await;
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

pub(super) async fn run_automatic_action(orm: &Orm) {
    let runner = erp_orm::jobs::JobRunner::builder(
        orm.clone(),
        erp_security::jobs::SecurityJobPrincipalResolver,
    )
    .exclude_elevated()
    .build()
    .unwrap();
    let jobs = runner.claim(8).await.unwrap();
    let mut ran = 0;
    for job in jobs {
        if job.kind().name == "base.approval_action" {
            runner.run_claimed(job).await.unwrap();
            ran += 1;
        }
    }
    assert_eq!(ran, 1);
}

async fn requester_access_and_manual_retry(people: &Buyers, orm: &Orm) {
    async fn active(orm: &Orm, uid: i64, value: bool) {
        let mut tx = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
            .await
            .unwrap();
        tx.env()
            .records("res.users")
            .unwrap()
            .browse([uid])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("active", Cell::Bool(value)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let id = people.new_order(orm, 100_000_000).await;
    active(orm, people.finance, false).await;
    let mut tx = people.start(orm, people.buyer).await;
    let source = tx.env().records(ORDERS).unwrap().browse([id]).unwrap();
    let refused = source
        .call::<_, ()>(&mut tx, "button_confirm", ())
        .await
        .unwrap_err();
    assert!(refused.message().contains("inactive account"), "{refused}");
    tx.rollback().await.unwrap();
    drop(tx);
    active(orm, people.finance, true).await;
    people.confirm(orm, people.buyer, id, "draft").await;
    people.sign(orm, people.finance, id, true).await;
    people.sign(orm, people.manager, id, false).await;
    active(orm, people.buyer, false).await;
    run_automatic_action(orm).await;
    let mut tx = people.start(orm, people.manager).await;
    let source = tx.env().records(ORDERS).unwrap().browse([id]).unwrap();
    let receipt = inbox_request(&mut tx, &source).await;
    assert_eq!(source.cell(&mut tx, "state").await.unwrap(), text("draft"));
    assert_eq!(
        receipt.cell(&mut tx, "state").await.unwrap(),
        text("approved")
    );
    let status = receipt.cell(&mut tx, "automatic_action").await.unwrap();
    assert!(
        matches!(&status, Cell::Str(s) if s.contains("access")),
        "{status:?}"
    );
    tx.rollback().await.unwrap();
    drop(tx);
    active(orm, people.buyer, true).await;
    people.confirm(orm, people.buyer, id, "purchase").await;
    people.verify(orm, id, 2).await;
}

async fn rejected_and_stale_documents(people: &Buyers, orm: &Orm) {
    for (approved, edit, resubmit) in [
        (false, false, false),
        (false, true, false),
        (true, true, false),
        (false, false, true),
    ] {
        let id = people.new_order(orm, 100_000_000).await;
        people.confirm(orm, people.buyer, id, "draft").await;
        if approved {
            people.sign(orm, people.finance, id, true).await;
            people.sign(orm, people.manager, id, false).await;
        } else {
            let mut tx = people.start(orm, people.finance).await;
            let source = tx.env().records(ORDERS).unwrap().browse([id]).unwrap();
            let receipt = inbox_request(&mut tx, &source).await;
            receipt
                .call::<_, ()>(
                    &mut tx,
                    "action_deny_document",
                    ("Please revise.".to_owned(),),
                )
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        if edit {
            let mut tx = people.start(orm, people.buyer).await;
            let source = tx.env().records(ORDERS).unwrap().browse([id]).unwrap();
            source
                .write(
                    &mut tx,
                    RawVals::new().set_cell("partner_ref", text("Edited")),
                )
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        if resubmit {
            people.confirm(orm, people.buyer, id, "draft").await;
        }
        run_automatic_action(orm).await;
        let mut tx = people.start(orm, people.buyer).await;
        let source = tx.env().records(ORDERS).unwrap().browse([id]).unwrap();
        let receipt = inbox_request(&mut tx, &source).await;
        if resubmit {
            assert_eq!(
                receipt.cell(&mut tx, "state").await.unwrap(),
                text("pending")
            );
            assert_eq!(source.cell(&mut tx, "state").await.unwrap(), text("draft"));
            tx.rollback().await.unwrap();
            continue;
        }
        assert_eq!(
            receipt.cell(&mut tx, "state").await.unwrap(),
            text(if approved { "approved" } else { "denied" })
        );
        let result = receipt.cell(&mut tx, "automatic_action").await.unwrap();
        assert!(
            matches!(&result,Cell::Str(message) if if edit {message.starts_with("Failed.")} else {message.as_ref()=="Completed"}),
            "{result:?}"
        );
        assert_eq!(
            source.cell(&mut tx, "state").await.unwrap(),
            text(if edit { "draft" } else { "cancel" })
        );
        tx.rollback().await.unwrap();
    }
}

/// Nobody signs twice, so a signature must not use up the only reviewer of a later step.
/// Sending the unchanged RFQ keeps its review.
/// Archiving the workflow returns the waiting orders to their requesters.
/// So does a manager while a requester is away.
async fn orders_in_a_two_step_workflow(people: &Buyers, orm: &Orm) {
    let revision = people
        .publish_steps(
            orm,
            "workflow",
            vec![
                json!({"name":"Purchasing", "user_ids":[people.manager, people.finance]}),
                json!({"name":"Finance", "user_ids":[people.finance]}),
            ],
        )
        .await;
    let id = people.new_order(orm, 100).await;
    people.confirm(orm, people.buyer, id, "draft").await;
    let order = |tx: &Transaction, id: i64| tx.env().records(ORDERS).unwrap().browse([id]).unwrap();
    let mut tx = people.start(orm, people.finance).await;
    let source = order(&tx, id);
    let receipt = inbox_request(&mut tx, &source).await;
    let error = receipt
        .call::<_, ()>(&mut tx, "action_approve", ())
        .await
        .unwrap_err();
    assert!(
        error.message().contains("needed for a later step"),
        "{error}"
    );
    tx.rollback().await.unwrap();
    drop(tx);
    people.sign(orm, people.manager, id, true).await;
    let mut tx = people.start(orm, people.buyer).await;
    let source = order(&tx, id);
    source
        .call::<_, ()>(&mut tx, "_mark_rfqs_as_sent", ())
        .await
        .unwrap();
    assert_eq!(source.cell(&mut tx, "state").await.unwrap(), text("sent"));
    tx.commit().await.unwrap();
    drop(tx);
    people.sign(orm, people.finance, id, false).await;
    people.confirm(orm, people.buyer, id, "purchase").await;
    people.verify(orm, id, 2).await;

    let id = people.new_order(orm, 100).await;
    people.confirm(orm, people.buyer, id, "draft").await;
    let mut tx = people.start(orm, people.admin).await;
    let source = order(&tx, id);
    let error = source
        .call::<_, ()>(&mut tx, "button_confirm", ())
        .await
        .unwrap_err();
    assert!(
        error
            .message()
            .contains("Another user submitted this review"),
        "{error}"
    );
    tx.rollback().await.unwrap();
    drop(tx);
    let mut tx = people.start(orm, people.admin).await;
    let source = order(&tx, id);
    assert_eq!(
        source.cell(&mut tx, "can_withdraw_order").await.unwrap(),
        Cell::Bool(true)
    );
    assert_eq!(
        source.cell(&mut tx, "review_status").await.unwrap(),
        Cell::Null
    );
    let token = source.value(&mut tx, "review_token").await.unwrap();
    source
        .with_env(
            source
                .env()
                .with_context([("purchase_review_token", token)]),
        )
        .call::<_, ()>(&mut tx, "action_withdraw_approval", ())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    people.confirm(orm, people.buyer, id, "draft").await;
    people.archive(orm, revision).await;
    let mut tx = people.start(orm, people.admin).await;
    let rows = tx
        .query(
            "SELECT state,decider_id,cancellation_reason FROM ir_approval_request
             WHERE target_model='purchase.order' AND document_id=$1 ORDER BY id",
            &[&id],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    for (row, reason) in rows
        .iter()
        .zip(["Withdrawn by a manager", "Workflow replaced or archived"])
    {
        assert_eq!(row.get::<_, &str>(0), "cancelled");
        assert_eq!(row.get::<_, i64>(1), people.admin);
        assert_eq!(row.get::<_, &str>(2), reason);
    }
    tx.rollback().await.unwrap();
    drop(tx);
    // No workflow is left, so the order follows the ordinary purchase rules again.
    people.confirm(orm, people.buyer, id, "purchase").await;
}

async fn changed_order_requires_a_new_submission(people: &Buyers, orm: &Orm) {
    let id = people.new_order(orm, 100_000_000).await;
    people.confirm(orm, people.buyer, id, "draft").await;
    people.sign(orm, people.manager, id, false).await;
    people.sign(orm, people.finance, id, true).await;
    let mut tx = people.start(orm, people.buyer).await;
    let po = tx.env().records(ORDERS).unwrap().browse([id]).unwrap();
    po.write(
        &mut tx,
        RawVals::new().set_cell("partner_ref", text("Revised")),
    )
    .await
    .unwrap();
    let error = po
        .call::<_, ()>(&mut tx, "button_confirm", ())
        .await
        .unwrap_err();
    assert!(error.message().contains("Withdraw"), "{error}");
    let token = po.value(&mut tx, "review_token").await.unwrap();
    po.with_env(po.env().with_context([("purchase_review_token", token)]))
        .call::<_, ()>(&mut tx, "action_withdraw_approval", ())
        .await
        .unwrap();
    po.call::<_, ()>(&mut tx, "button_confirm", ())
        .await
        .unwrap();
    assert_eq!(po.cell(&mut tx, "state").await.unwrap(), text("draft"));
    let rows = tx
        .query(
            "SELECT state FROM ir_approval_request
             WHERE target_model='purchase.order' AND document_id=$1 ORDER BY id",
            &[&id],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].get::<_, &str>(0), "cancelled");
    assert_eq!(rows[1].get::<_, &str>(0), "pending");
    tx.commit().await.unwrap();
    drop(tx);
    people.sign(orm, people.manager, id, true).await;
    people.sign(orm, people.finance, id, false).await;
    people.confirm(orm, people.buyer, id, "purchase").await;
}

/// The dashboard counts orders awaiting native approval even when the workflow
/// bridge adds a separate search filter for the current user's assignments.
async fn order_dashboard_with_approvals(people: &Buyers, orm: &Orm) {
    use erp_orm::rpc::{Exposure, RpcArgs};
    use erp_sdk::ValueMap;
    use erp_views::wire::ViewNode;

    let mut tx = people.start(orm, people.manager).await;
    let action = xmlid(&mut tx, "purchase", "purchase_overview_action").await;
    let list = xmlid(&mut tx, "purchase", "purchase_overview_list").await;
    let search = xmlid(&mut tx, "purchase", "purchase_order_search").await;
    let views = erp_addon_web::metadata_test_support::test_get_views(
        &tx.env(),
        &mut tx,
        ORDERS,
        vec![
            Value::list([Value::Int(list), Value::str("list")]),
            Value::list([Value::Int(search), Value::str("search")]),
        ],
        32 * 1024 * 1024,
    )
    .await
    .unwrap();
    let nodes = || views.views.iter().flat_map(|view| &view.nodes);
    assert!(nodes().any(|node| {
        matches!(node, ViewNode::SearchFilter { name, .. } if name == "to_review")
    }));
    let revision = nodes()
        .find_map(|node| match node {
            ViewNode::Dashboard { revision, .. } => Some(revision.clone()),
            _ => None,
        })
        .unwrap();
    let orders = tx.env().records(ORDERS).unwrap();
    let Exposure::Exposed(read) = tx
        .exposure()
        .get(orders.model_id(), "erp_read_dashboard")
        .unwrap()
        .clone()
    else {
        panic!("erp_read_dashboard is exposed")
    };
    let result = read
        .call(
            &mut tx,
            orders,
            RpcArgs::new(ValueMap::from_iter([
                ("action_id".into(), Value::Int(action)),
                ("view_id".into(), Value::Int(list)),
                ("revision".into(), Value::str(revision)),
                ("period".into(), Value::str("")),
                ("domain_scope".into(), Value::list([])),
            ])),
        )
        .await
        .unwrap();
    let answer = erp_fields::convert::value_to_json(&result).unwrap();
    let count = answer["values"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == "to_approve")
        .unwrap();
    assert_eq!(count["domain"], json!([["state", "=", "to approve"]]));
    assert_eq!(count["value"], "1");
    tx.rollback().await.unwrap();
}

/// The installed approval view inherits the request form at the old vendor field.
/// Its review controls must still resolve without offering vendor selection on the request.
async fn request_form_with_approvals(people: &Buyers, orm: &Orm) {
    use erp_sdk::expr::{EvalContext, eval_ast, wire::ValidatedAst};

    let mut tx = people.start(orm, people.buyer).await;
    let result = erp_addon_web::metadata_test_support::test_get_views(
        &tx.env(),
        &mut tx,
        "purchase.request",
        vec![Value::list([Value::False, Value::str("form")])],
        32 * 1024 * 1024,
    )
    .await
    .unwrap();
    let payload = serde_json::to_value(result).unwrap();
    let nodes = payload["views"][0]["nodes"].as_array().unwrap();
    assert!(
        nodes
            .iter()
            .any(|node| node["field"]["name"] == "has_review")
    );
    for vendor in nodes
        .iter()
        .filter(|node| node["field"]["name"] == "vendor_id")
    {
        let condition = ValidatedAst::from_json(
            &serde_json::to_vec(&vendor["modifiers"]["invisible"]).unwrap(),
        )
        .unwrap();
        assert!(
            eval_ast(condition.as_expr(), &EvalContext::standard())
                .unwrap()
                .is_truthy()
        );
    }
    tx.rollback().await.unwrap();
}

async fn requests_in_both_surfaces(people: &Buyers, orm: &Orm) {
    for from_inbox in [false, true] {
        let mut tx = people.start(orm, people.buyer).await;
        let request = tx
            .env()
            .records("purchase.request")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("vendor_id", Cell::Id(people.vendor))],
            )
            .await
            .unwrap();
        let id = request.int().unwrap();
        tx.env()
            .records("purchase.request.line")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("request_id", Cell::Id(id))
                        .set_cell("product_id", Cell::Id(people.product))
                        .set_cell("price_unit", Cell::Decimal(Decimal::from(50)))
                        .set_cell("product_qty", Cell::Decimal(Decimal::ONE)),
                ],
            )
            .await
            .unwrap();
        request
            .call::<_, ()>(&mut tx, "action_submit", ())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = people.start(orm, people.manager).await;
        let request = tx
            .env()
            .records("purchase.request")
            .unwrap()
            .browse([id])
            .unwrap();
        let receipt = inbox_request(&mut tx, &request).await;
        if from_inbox {
            receipt
                .call::<_, ()>(&mut tx, "action_approve", ())
                .await
                .unwrap();
        } else {
            request
                .call::<_, Value>(&mut tx, "action_approve", ())
                .await
                .unwrap();
        }
        assert_eq!(
            request.cell(&mut tx, "state").await.unwrap(),
            text("approved")
        );
        assert_eq!(
            receipt.cell(&mut tx, "state").await.unwrap(),
            text("approved")
        );
        tx.commit().await.unwrap();
    }
}

/// Change an order as its buyer; a refusal leaves its total as it was.
async fn change(
    people: &Buyers,
    orm: &Orm,
    order: i64,
    edit: impl AsyncFnOnce(&mut Transaction, &Records) -> erp_sdk::Result<()>,
) -> erp_sdk::Result<()> {
    let mut tx = people.start(orm, people.buyer).await;
    let po = tx.env().records(ORDERS).unwrap().browse([order]).unwrap();
    let before = po.cell(&mut tx, "amount_total").await.unwrap();
    let result = edit(&mut tx, &po).await;
    if result.is_ok() {
        tx.commit().await.unwrap();
        return result;
    }
    tx.rollback().await.unwrap();
    drop(tx);
    let mut tx = people.start(orm, people.buyer).await;
    let po = tx.env().records(ORDERS).unwrap().browse([order]).unwrap();
    assert_eq!(po.cell(&mut tx, "amount_total").await.unwrap(), before);
    tx.rollback().await.unwrap();
    result
}

async fn price(people: &Buyers, orm: &Orm, order: i64, amount: i64) -> erp_sdk::Result<()> {
    change(people, orm, order, async |tx, po| {
        let line = po.related(tx, "order_line").await?;
        let price = Cell::Decimal(Decimal::from(amount));
        line.browse([line.ids()[0]])?
            .write(tx, RawVals::new().set_cell("price_unit", price))
            .await
    })
    .await
}

fn refused(result: erp_sdk::Result<()>, reason: &str) {
    let error = result.unwrap_err();
    assert!(error.message().contains(reason), "{error}");
}

/// The review belongs to the amount and the vendor it saw. A higher figure on a confirmed order,
/// or on one that waits for the manager, does not slip past the workflow that would review it.
async fn a_raise_does_not_outlive_its_review(people: &Buyers, second: &Buyers, orm: &Orm) {
    let mut tx = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    let watched = partner(
        &mut tx,
        RawVals::new().set_cell("name", text("Watched vendor")),
    )
    .await;
    tx.commit().await.unwrap();
    drop(tx);
    let condition = json!([
        "|",
        ["company_amount", ">=", 50_000_000],
        ["partner_id", "=", watched]
    ]);
    people
        .publish_when(orm, "workflow", &condition.to_string())
        .await;
    let item = |amount: i64| {
        RawVals::new()
            .set_cell("product_id", Cell::Id(people.product))
            .set_cell("uom_id", Cell::Id(people.unit))
            .set_cell("product_qty", Cell::Decimal(Decimal::ONE))
            .set_cell("price_unit", Cell::Decimal(Decimal::from(amount)))
    };
    // one step: nobody but the workflow looks at the amount
    people.native(orm, "one_step", 5_000_000.0).await;
    let reviewed = people.new_order(orm, 100_000_000).await;
    people.confirm(orm, people.buyer, reviewed, "draft").await;
    people.sign(orm, people.manager, reviewed, false).await;
    people.sign(orm, people.finance, reviewed, true).await;
    people
        .confirm(orm, people.buyer, reviewed, "purchase")
        .await;
    let again = "is confirmed, and its higher total needs another review";
    refused(price(people, orm, reviewed, 600_000_000).await, again);
    price(people, orm, reviewed, 90_000_000).await.unwrap();
    let small = people.new_order(orm, 10_000_000).await;
    people.confirm(orm, people.buyer, small, "purchase").await;
    price(people, orm, small, 40_000_000).await.unwrap();
    refused(price(people, orm, small, 60_000_000).await, again);
    let added = change(people, orm, small, async |tx, po| {
        let line = [Command::create(item(20_000_000))];
        po.write(tx, RawVals::new().set_commands("order_line", line))
            .await
    });
    refused(added.await, again);
    // the company without a workflow keeps its one step
    let other = second.new_order(orm, 10_000_000).await;
    second.confirm(orm, second.buyer, other, "purchase").await;
    price(second, orm, other, 600_000_000).await.unwrap();

    // two steps: the manager alone may not approve what the workflow has to see
    people.native(orm, "two_step", 5_000_000.0).await;
    let waiting = people.new_order(orm, 60_000_000).await;
    change(people, orm, waiting, async |tx, po| {
        let line = [Command::create(item(-20_000_000))];
        po.write(tx, RawVals::new().set_commands("order_line", line))
            .await
    })
    .await
    .unwrap();
    people
        .confirm(orm, people.buyer, waiting, "to approve")
        .await;
    let again = "waits for its approval, and this change needs the review workflow";
    refused(price(people, orm, waiting, 80_000_000).await, again);
    let removed = change(people, orm, waiting, async |tx, po| {
        let lines = po.related(tx, "order_line").await?;
        lines.browse([lines.ids()[1]])?.unlink(tx).await
    });
    refused(removed.await, again);
    let vendor = change(people, orm, waiting, async |tx, po| {
        po.write(tx, RawVals::new().set_cell("partner_id", Cell::Id(watched)))
            .await
    });
    refused(vendor.await, again);
    price(people, orm, waiting, 65_000_000).await.unwrap();
    let mut tx = people.start(orm, people.manager).await;
    let po = tx.env().records(ORDERS).unwrap().browse([waiting]).unwrap();
    po.call::<_, ()>(&mut tx, "button_approve", ())
        .await
        .unwrap();
    assert_eq!(po.cell(&mut tx, "state").await.unwrap(), text("purchase"));
    assert_eq!(
        po.cell(&mut tx, "amount_untaxed").await.unwrap(),
        Cell::Decimal(Decimal::from(45_000_000))
    );
    tx.commit().await.unwrap();
}
