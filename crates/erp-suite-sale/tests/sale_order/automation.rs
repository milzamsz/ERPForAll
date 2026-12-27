// SPDX-License-Identifier: MIT OR Apache-2.0
//! Reviewed Luau selection, with the actual policy, scheduler and job worker.
use super::*;
use erp_addon_base::{
    ir_actions::ActionId,
    server_action::{RunRequest, run_server_action},
};
use erp_fields::RealId;
use erp_orm::{BeginOptions, UserId};

const MODEL: &str = "sale.quotation.automation";
const SCRIPT: &str =
    "local ids = {} for _, q in ipairs(records) do table.insert(ids, q.id) end return ids";
const JOB: &str = "base.reviewed_server_action";

struct Fixture {
    orm: Orm,
    author: i64,
    reviewer: i64,
    executor: i64,
    company: i64,
    order_model: i64,
    quote: i64,
}
impl Fixture {
    async fn new(db: &TestDb) -> Self {
        let system = system_with_stock(db, true);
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
        let mut tx = erp_testkit::begin_audited_fixture(&installed.orm, SUPERUSER_ID)
            .await
            .unwrap();
        let buyer = world(&mut tx).await;
        let company = buyer.company;
        // The worker runs in UTC; choose a company whose local date is different.
        tx.execute(
            "UPDATE res_company SET tz=CASE WHEN extract(hour FROM now() AT TIME ZONE 'UTC')>=10
                THEN 'Pacific/Kiritimati' ELSE 'Pacific/Pago_Pago' END WHERE id=$1",
            &[&company],
        )
        .await
        .unwrap();
        let author = report_access::user(
            &mut tx,
            "followup-author",
            company,
            &[
                ("base", "group_system"),
                ("sales_team", "group_sale_manager"),
            ],
        )
        .await;
        let reviewer = user(&mut tx, "followup-reviewer", "group_sale_manager").await;
        let executor = user(&mut tx, "followup-executor", "group_sale_salesman").await;
        let order_model = xmlid(&mut tx, "sale", "model_sale_order").await;
        let order = order(
            &mut tx,
            &buyer,
            RawVals::new().set_cell("user_id", Cell::Id(executor)),
        )
        .await;
        let service = lines::product(&mut tx, "Consultation", "service", "order").await;
        lines::product_line(&mut tx, &order, service, 1).await;
        act(&mut tx, &order, "action_quotation_sent").await.unwrap();
        let quote = order.int().unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        Self {
            orm: policy_orm(db, &installed.orm).await,
            author,
            reviewer,
            executor,
            company,
            order_model,
            quote,
        }
    }

    async fn start(&self, user: i64) -> Transaction {
        erp_testkit::begin_audited_fixture_with(
            &self.orm,
            BeginOptions::new(UserId::new(user).unwrap())
                .context(Context::new().with_company_id(self.company)),
        )
        .await
        .unwrap()
    }

    async fn submit(&self, code: &str) -> i64 {
        let mut tx = self.start(self.author).await;
        let source = tx
            .env()
            .records(MODEL)
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Contoh".into()))
                        .set_cell("company_id", Cell::Id(self.company))
                        .set_cell("reviewer_id", Cell::Id(self.reviewer))
                        .set_cell("executor_id", Cell::Id(self.executor))
                        .set_cell("code", Cell::Str(code.into())),
                ],
            )
            .await
            .unwrap();
        act(&mut tx, &source, "action_submit").await.unwrap();
        assert!(act(&mut tx, &source, "action_approve").await.is_err());
        let revision = source.int().unwrap();
        tx.commit().await.unwrap();
        revision
    }

    async fn approve(&self, revision: i64) {
        let mut tx = self.start(self.reviewer).await;
        let source = tx.env().records(MODEL).unwrap().browse([revision]).unwrap();
        act(&mut tx, &source, "action_approve").await.unwrap();
        assert_eq!(text(&mut tx, &source, "state").await, "approved");
        tx.commit().await.unwrap();
    }

    fn action(&self, revision: i64) -> RawVals {
        RawVals::new()
            .set_cell("name", Cell::Str("Follow up".into()))
            .set_cell("state", Cell::Str("sale_followup".into()))
            .set_cell("model_id", Cell::Id(self.order_model))
            .set_cell("followup_revision_id", Cell::Id(revision))
    }

    async fn install_action(&self, revision: i64) -> i64 {
        let mut tx = self.start(self.author).await;
        let action = tx
            .env()
            .records("ir.actions.server")
            .unwrap()
            .create(&mut tx, vec![self.action(revision)])
            .await
            .unwrap();
        tx.commit().await.unwrap();
        action.int().unwrap()
    }

    async fn queue(&self, action: i64) {
        let mut tx = self.start(self.author).await;
        let ids = [RealId::new(self.quote).unwrap()];
        let request = RunRequest::new(ActionId::new(action).unwrap(), "sale.order", &ids);
        let env = tx.env();
        run_server_action(&mut tx, &env, &request).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn change_executor(&self, values: RawVals) {
        let mut tx = erp_testkit::begin_audited_fixture(&self.orm, SUPERUSER_ID)
            .await
            .unwrap();
        tx.env()
            .records("res.users")
            .unwrap()
            .browse([self.executor])
            .unwrap()
            .write(&mut tx, values)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    async fn worker(&self, kind: &str) {
        let runner = erp_orm::jobs::JobRunner::builder(
            self.orm.clone(),
            erp_security::jobs::SecurityJobPrincipalResolver,
        )
        .exclude_elevated()
        .build()
        .unwrap();
        let mut ran = false;
        for job in runner.claim(32).await.unwrap() {
            if job.kind().name == kind {
                runner.run_claimed(job).await.unwrap();
                ran = true;
            }
        }
        assert!(ran, "no job of kind {kind}");
    }

    async fn verify(&self, revision: i64, expected: &str, activities: i64) {
        let mut tx = self.start(self.author).await;
        let rows = tx
            .query(
                "SELECT outcome,correlation FROM sale_quotation_automation_run
            WHERE revision_id=$1 AND quotation IS NULL ORDER BY id DESC LIMIT 1",
                &[&revision],
            )
            .await
            .unwrap();
        let outcome: &str = rows[0].get(0);
        assert!(
            outcome.starts_with(expected),
            "unexpected outcome {outcome}"
        );
        assert!(rows[0].get::<_, Option<&str>>(1).is_some());
        let count: i64 = tx
            .query(
                "SELECT count(*) FROM mail_activity WHERE res_model='sale.order'
            AND res_id=$1 AND user_id=$2 AND create_uid=$2 AND summary='Follow up quotation'",
                &[&self.quote, &self.executor],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(count, activities);
        if activities > 0 {
            let correct: bool=tx.query(
                "SELECT bool_and(a.date_deadline=((a.create_date AT TIME ZONE 'UTC') AT TIME ZONE c.tz)::date)
                   FROM mail_activity a JOIN res_company c ON c.id=$3
                   WHERE a.res_model='sale.order' AND a.res_id=$1 AND a.user_id=$2 AND a.summary='Follow up quotation'",
                &[&self.quote,&self.executor,&self.company],
            ).await.unwrap()[0].get(0);
            assert!(correct, "the deadline follows the quotation company's day");
        }
        tx.rollback().await.unwrap();
    }
}

#[test]
fn quotation_followup_form_and_run_history_render_for_a_manager() {
    run(async {
        let db = TestDb::builder().pool_size(8).create().await.unwrap();
        let f = Fixture::new(&db).await;
        let mut tx = f.start(f.author).await;
        // The one2many client requests both child views, even for an empty run history.
        for (model, kinds) in [
            (MODEL, &["form"][..]),
            ("sale.quotation.automation.run", &["list", "form"]),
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
            if model != MODEL {
                for view in &views.views {
                    let root = serde_json::to_value(&view.nodes[view.root as usize]).unwrap();
                    for action in ["create", "edit", "delete"] {
                        assert_eq!(root[action], false, "{model}: {action}");
                    }
                }
            }
        }
        tx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    });
}

#[test]
fn manual_and_scheduled_followups_share_one_immutable_review_and_effect() {
    run(async {
        let db = TestDb::builder().pool_size(8).create().await.unwrap();
        let f = Fixture::new(&db).await;
        let revision = f.submit(SCRIPT).await;
        let mut tx = f.start(f.author).await;
        let action = tx.env().records("ir.actions.server").unwrap();
        assert!(
            action
                .create(&mut tx, vec![f.action(revision)])
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.approve(revision).await;
        let mut tx = f.start(f.author).await;
        let source = tx.env().records(MODEL).unwrap().browse([revision]).unwrap();
        for (key, value) in [
            ("code", Cell::Str("return {}".into())),
            ("executor_id", Cell::Id(f.author)),
            ("company_id", Cell::Id(f.company)),
            ("state", Cell::Str("draft".into())),
        ] {
            assert!(
                tx.savepoint(async |tx| source
                    .write(tx, RawVals::new().set_cell(key, value))
                    .await)
                    .await
                    .is_err()
            );
        }
        let crons = tx.env().records("ir.cron").unwrap();
        assert!(
            tx.savepoint(async |tx| crons
                .create(
                    tx,
                    vec![f.action(revision).set_cell("user_id", Cell::Id(f.executor))]
                )
                .await)
                .await
                .is_err()
        );
        let cron = crons
            .create(&mut tx, vec![f.action(revision)])
            .await
            .unwrap();
        assert_eq!(many2one(&mut tx, &cron, "user_id").await, Some(f.author));
        tx.commit().await.unwrap();
        drop(tx);
        f.worker("base.cron").await;
        f.worker(JOB).await;
        f.verify(revision, "Completed", 1).await;
        let action = f.install_action(revision).await;
        f.queue(action).await;
        f.worker(JOB).await;
        f.verify(revision, "No new eligible", 1).await;
        let mut tx = f.start(f.author).await;
        let rows = tx
            .query(
                "SELECT a.decider_id,a.requester_id,r.executor_id,e.company_id
            FROM sale_quotation_automation r JOIN ir_approval_request a ON a.document_id=r.id
            JOIN sale_quotation_automation_run e ON e.revision_id=r.id
            WHERE a.target_model=$1 AND r.id=$2 AND e.quotation=$3",
                &[&MODEL, &revision, &f.quote],
            )
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (
                rows[0].get::<_, i64>(0),
                rows[0].get::<_, i64>(1),
                rows[0].get::<_, i64>(2),
                rows[0].get::<_, i64>(3)
            ),
            (f.reviewer, f.author, f.executor, f.company)
        );
        tx.rollback().await.unwrap();
        drop(tx);
        drop(f);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn queued_work_rechecks_scope_and_accounts_and_has_no_nested_authority() {
    run(async {
        let db = TestDb::builder().pool_size(8).create().await.unwrap();
        let f = Fixture::new(&db).await;
        for code in [
            "return env.write('account.journal', {1}, {})",
            "return env.call('account.payment', 'action_approve', {1})",
            "return env.call('ir.actions.server', 'run', {1})",
            "return {999999999}",
        ] {
            let revision = f.submit(code).await;
            f.approve(revision).await;
            let action = f.install_action(revision).await;
            f.queue(action).await;
            f.worker(JOB).await;
            f.verify(revision, "Denied", 0).await;
        }
        let first = f.submit(SCRIPT).await;
        let second = f.submit(SCRIPT).await;
        f.approve(first).await;
        f.approve(second).await;
        let action = f.install_action(first).await;
        f.queue(action).await;
        let mut tx = f.start(f.author).await;
        tx.env()
            .records("ir.actions.server")
            .unwrap()
            .browse([action])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("followup_revision_id", Cell::Id(second)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        f.worker(JOB).await;
        f.verify(first, "Denied", 0).await;
        f.queue(action).await;
        let mut tx = f.start(f.author).await;
        let source = tx.env().records(MODEL).unwrap().browse([second]).unwrap();
        act(&mut tx, &source, "action_revoke").await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        f.worker(JOB).await;
        f.verify(second, "Denied", 0).await;
        let old_action = f.install_action(first).await;
        f.queue(old_action).await;
        let mut tx = erp_testkit::begin_audited_fixture(&f.orm, SUPERUSER_ID)
            .await
            .unwrap();
        let currency: i64 = tx
            .query(
                "SELECT currency_id FROM res_company WHERE id=$1",
                &[&f.company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let other = tx
            .env()
            .records("res.company")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Contoh 2".into()))
                        .set_cell("currency_id", Cell::Id(currency)),
                ],
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let switch = |company| {
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_commands("company_ids", [Command::set([id(company)])])
        };
        f.change_executor(switch(other)).await;
        f.worker(JOB).await;
        f.verify(first, "Denied", 0).await;
        f.change_executor(switch(f.company)).await;
        f.queue(old_action).await;
        f.change_executor(RawVals::new().set_cell("active", Cell::Bool(false)))
            .await;
        f.worker(JOB).await;
        f.verify(first, "Denied", 0).await;
        drop(f);
        db.cleanup().await.unwrap();
    });
}
