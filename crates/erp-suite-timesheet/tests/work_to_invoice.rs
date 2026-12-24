// SPDX-License-Identifier: MIT OR Apache-2.0
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "disposable installed database fixtures"
)]
#[path = "work_to_invoice/history_delivery.rs"]
mod history_delivery;
mod support;
use erp_fields::{Cell, Decimal, ErrorKind, RecId, Value};
use erp_orm::{Command, Context, RawVals, Records, SUPERUSER_ID, Transaction};

async fn assert_nothing_to_invoice(tx: &mut Transaction, order: &Records) {
    let error = order
        .call::<_, Value>(tx, "action_create_draft_invoice", ())
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("no remaining quantities"),
        "{error}"
    );
}

/// Restore an old zero-billed balance twice, using the registered Sales upgrade.
async fn test_invoice_balance_upgrade(orm: &erp_orm::Orm, entry_id: i64) {
    let mut repair = orm.begin(SUPERUSER_ID).await.unwrap();
    let hours_line = repair
        .query(
            "SELECT sale_line_id::bigint FROM sale_timesheet_release WHERE entry_id=$1",
            &[&entry_id],
        )
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    repair
        .execute(
            "UPDATE sale_order_line SET qty_invoiced=0, qty_to_invoice=2 WHERE id=$1",
            &[&hours_line],
        )
        .await
        .unwrap();
    let migration = erp_modules::MIGRATIONS
        .iter()
        .find(|step| {
            step.addon() == "sale"
                && step.version() == "1.17.1"
                && step.name() == "reconcile_invoiced_quantities"
        })
        .unwrap();
    let previous = erp_modules::migrations::parse_migration_folder_version("1.16.2").unwrap();
    let hours_sale = repair
        .env()
        .records("sale.order.line")
        .unwrap()
        .browse([hours_line])
        .unwrap();
    for _ in 0..2 {
        (migration.run())(&mut repair, &previous).await.unwrap();
        assert_eq!(
            hours_sale.cell(&mut repair, "qty_invoiced").await.unwrap(),
            Cell::Decimal(Decimal::from(2))
        );
        assert_eq!(
            hours_sale
                .cell(&mut repair, "qty_to_invoice")
                .await
                .unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
    }
    repair.commit().await.unwrap();
}

async fn xid(tx: &mut Transaction, module: &str, name: &str) -> i64 {
    tx.query(
        "SELECT res_id::bigint FROM ir_model_data WHERE module=$1 AND name=$2",
        &[&module, &name],
    )
    .await
    .unwrap()[0]
        .get(0)
}
async fn create(tx: &mut Transaction, model: &str, vals: RawVals) -> Records {
    tx.env()
        .records(model)
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
}
/// Compile each view with the human web contract and its real user's access rules.
async fn form(tx: &mut Transaction, model: &str, view: Value, kind: &str, control: &str) {
    let r = tx.env().records(model).unwrap();
    let views = vec![Value::list([view, Value::str(kind)])];
    let Value::Json(result) = r
        .call(
            tx,
            "get_views",
            (views, 1_u64, None::<erp_fields::ValueMap>),
        )
        .await
        .unwrap_or_else(|e| panic!("get_views {model} {kind}: {e}"))
    else {
        panic!("expected a compiled view");
    };
    assert!(
        result.to_string().contains(control),
        "{model} {kind} has no {control}"
    );
}
async fn user(tx: &mut Transaction, company: i64, name: &str, roles: &[i64]) -> i64 {
    let contact = create(
        tx,
        "res.partner",
        RawVals::new()
            .set_cell("name", Cell::Str(name.into()))
            .set_cell("company_id", Cell::Id(company)),
    )
    .await;
    create(
        tx,
        "res.users",
        RawVals::new()
            .set_cell("login", Cell::Str(name.into()))
            .set_cell("partner_id", Cell::Id(contact.int().unwrap()))
            .set_cell("name", Cell::Str(name.into()))
            .set_cell("company_id", Cell::Id(company))
            .set_commands(
                "company_ids",
                [Command::set([RecId::from_real(company).unwrap()])],
            )
            .set_commands(
                "group_ids",
                [Command::set(
                    roles.iter().map(|g| RecId::from_real(*g).unwrap()),
                )],
            ),
    )
    .await
    .int()
    .unwrap()
}
async fn assigned_timesheet_review(
    orm: &erp_orm::Orm,
    employee: i64,
    week_id: i64,
    entry_id: i64,
    draft_entry: i64,
    reviewer: i64,
    owner: i64,
) {
    let actor = |id| orm.begin(erp_orm::UserId::new(id).unwrap());
    let week = |tx: &Transaction| {
        tx.env()
            .records("hr.timesheet.week")
            .unwrap()
            .browse([week_id])
            .unwrap()
    };
    let mut tx = actor(reviewer).await.unwrap();
    let pending = week(&tx);
    assert_eq!(
        pending.cell(&mut tx, "pending_reviewer_id").await.unwrap(),
        Cell::Id(reviewer)
    );
    let entries = tx.env().records("hr.timesheet.entry").unwrap();
    let entry = entries.browse([entry_id]).unwrap();
    assert_eq!(
        entry.cell(&mut tx, "minutes").await.unwrap(),
        Cell::Int(120)
    );
    assert!(entry.cell(&mut tx, "hourly_cost").await.is_err());
    assert!(entry.cell(&mut tx, "labour_cost").await.is_err());
    assert!(
        entries
            .browse([draft_entry])
            .unwrap()
            .cell(&mut tx, "name")
            .await
            .is_err()
    );
    let Value::Json(grid) = tx
        .env()
        .records("hr.timesheet.week")
        .unwrap()
        .call(&mut tx, "weekly", (String::new(), week_id))
        .await
        .unwrap()
    else {
        panic!("expected weekly grid")
    };
    assert_eq!(grid["manager"], true);
    assert!(grid["entries"][0].get("hourly_cost").is_none());
    let action = pending
        .call::<_, Value>(&mut tx, "action_approval_history", ())
        .await
        .unwrap();
    let action = erp_fields::convert::value_to_json(&action).unwrap();
    let receipt_id = action["res_id"].as_i64().unwrap();
    let receipt = tx
        .env()
        .records("approval.request.view")
        .unwrap()
        .browse([receipt_id])
        .unwrap();
    let step = receipt.value(&mut tx, "current_step").await.unwrap();
    let digest = receipt.value(&mut tx, "payload_sha256").await.unwrap();
    receipt
        .with_env(
            receipt
                .env()
                .with_context([("approval_step", step), ("approval_digest", digest)]),
        )
        .call::<_, ()>(
            &mut tx,
            "action_deny_document",
            ("Correct the work notes".to_owned(),),
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = actor(reviewer).await.unwrap();
    assert!(week(&tx).cell(&mut tx, "state").await.is_err());
    tx.rollback().await.unwrap();
    drop(tx);
    let mut tx = actor(owner).await.unwrap();
    let pending = week(&tx);
    assert_eq!(
        pending.cell(&mut tx, "pending_reviewer_id").await.unwrap(),
        Cell::Null
    );
    pending
        .call::<_, ()>(&mut tx, "decide", ("submit".to_owned(), String::new()))
        .await
        .unwrap();
    assert_eq!(
        pending.cell(&mut tx, "pending_reviewer_id").await.unwrap(),
        Cell::Id(reviewer)
    );
    tx.commit().await.unwrap();
    drop(tx);

    // Removing the override moves the new request back to the direct manager.
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    tx.env()
        .records("hr.employee")
        .unwrap()
        .browse([employee])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("timesheet_reviewer_id", Cell::Null),
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = actor(reviewer).await.unwrap();
    assert!(
        week(&tx)
            .call::<_, ()>(&mut tx, "decide", ("approve".to_owned(), String::new()))
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
}

#[test]
fn weekly_requires_an_employee_for_time_entries_but_not_for_setup() {
    support::run(|| async {
        let (db, installed) = support::installed(&["hr_timesheet"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        support::ensure_admin(&mut tx, company).await;
        let internal = xid(&mut tx, "base", "group_user").await;
        let uid = user(&mut tx, company, "time-onboarding", &[internal]).await;
        tx.commit().await.unwrap();
        drop(tx);

        let orm = support::policy_orm(&db, &installed).await;
        let mut tx = orm.begin(erp_orm::UserId::new(uid).unwrap()).await.unwrap();
        let weeks = tx.env().records("hr.timesheet.week").unwrap();
        let Value::Json(setup) = weeks
            .call(&mut tx, "weekly", (String::new(), 0_i64))
            .await
            .unwrap()
        else {
            panic!("expected timesheet setup");
        };
        assert_eq!(
            *setup,
            erp_sdk::serde_json::json!({"state":"employee_required","employee_id":null})
        );
        let log = (
            "2020-02-05".to_owned(),
            "internal".to_owned(),
            0_i64,
            "Onboarding".to_owned(),
            30_i64,
            false,
        );
        let error = tx
            .env()
            .records("hr.timesheet.entry")
            .unwrap()
            .call::<_, i64>(&mut tx, "log_work", log)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UserError);
        assert!(error.to_string().contains("active employee"));

        let other_company = tx.env().with_company(company + 1).unwrap();
        let refused = weeks
            .with_env(other_company)
            .call::<_, Value>(&mut tx, "weekly", (String::new(), 0_i64))
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Access);
        tx.rollback().await.unwrap();
    });
}

#[test]
fn ticket_hours_are_reviewed_privately_valued_and_invoiced_once() {
    support::run(|| async {
        let (db, installed) = support::installed(
            &[
                "sale_timesheet",
                "helpdesk_timesheet",
                "sale_expense",
                "hr_leave_timesheet",
            ],
            true,
        )
        .await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let c = xid(&mut tx, "base", "main_company").await;
        support::ensure_admin(&mut tx, c).await;
        {
            use erp_addon_base::ir_config_setting::{read_values, write_values};
            use erp_sdk::views::wire::{SettingsScope, WireId};
            let env = tx.env().with_company(c).unwrap();
            let scope = || SettingsScope::Company {
                company_id: WireId::try_from(u64::try_from(c).unwrap()).unwrap(),
            };
            let key = "approvals.timesheets";
            let current = read_values(&env, &mut tx, scope(), vec![key.into()])
                .await
                .unwrap();
            let revision = erp_sdk::serde_json::json!(current)["revision"]
                .as_str()
                .unwrap()
                .to_owned();
            write_values(
                &env,
                &mut tx,
                scope(),
                revision,
                vec![(key.into(), erp_fields::Value::Bool(true))],
            )
            .await
            .unwrap();
        }
        // Releasing the cost allocation uses the accounting controlling feature.
        let internal = xid(&mut tx, "base", "group_user").await;
        let controlling = xid(&mut tx, "account", "group_cost_center_controlling").await;
        tx.env()
            .records("res.groups")
            .unwrap()
            .browse([internal])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "implied_ids",
                    [Command::link(RecId::from_real(controlling).unwrap())],
                ),
            )
            .await
            .unwrap();
        let project_group = xid(&mut tx, "project", "group_project_user").await;
        let agent_group = xid(&mut tx, "helpdesk", "group_helpdesk_agent").await;
        let seller = xid(&mut tx, "sales_team", "group_sale_manager").await;
        let finance = xid(&mut tx, "account", "group_account_user").await;
        let cost_analyst = xid(&mut tx, "hr_timesheet", "group_cost").await;
        let representative = xid(&mut tx, "sales_team", "group_sale_salesman").await;
        let other_rep = user(&mut tx, c, "unrelated-sales-rep", &[representative]).await;
        let user_id = user(&mut tx, c, "time-worker", &[project_group, agent_group]).await;
        let reviewer = user(&mut tx, c, "weekly-reviewer", &[internal]).await;
        let lead_id = user(
            &mut tx,
            c,
            "time-lead",
            &[project_group, agent_group, seller, finance, cost_analyst],
        )
        .await;
        let office = xid(&mut tx, "hr_leave", "office_schedule").await;
        create(
            &mut tx,
            "hr.leave.holiday",
            RawVals::new()
                .set_cell("name", Cell::Str("Office holiday".into()))
                .set_cell("company_id", Cell::Id(c))
                .set_cell(
                    "day",
                    Cell::Date(erp_fields::Date::from_ymd(2020, 2, 4).unwrap()),
                ),
        )
        .await;
        let employee = |uid, name: &'static str| {
            RawVals::new()
                .set_cell("name", Cell::Str(name.into()))
                .set_cell("company_id", Cell::Id(c))
                .set_cell("user_id", Cell::Id(uid))
                .set_cell("work_schedule_id", Cell::Id(office))
                .set_cell("tz", Cell::Str("Asia/Jakarta".into()))
        };
        let lead = create(&mut tx, "hr.employee", employee(lead_id, "Review manager")).await;
        let worker = create(
            &mut tx,
            "hr.employee",
            employee(user_id, "Support engineer")
                .set_cell("parent_id", Cell::Id(lead.int().unwrap()))
                .set_cell("hourly_cost", Cell::Decimal(Decimal::new(4201, 2))),
        )
        .await;
        let customer = xid(&mut tx, "base", "partner_demo_griya_persada").await;
        let department = xid(&mut tx, "analytic", "analytic_account_internal").await;
        let second = xid(&mut tx, "account", "demo_cc_sales").await;
        let service = xid(&mut tx, "analytic", "analytic_account_services").await;
        let key = |a: i64| format!("{},{}", a.min(service), a.max(service));
        let distribution = erp_sdk::serde_json::json!({(key(department)):60,(key(second)):40});
        let allocation = Cell::Json(std::sync::Arc::new(distribution.clone()));
        let project = create(
            &mut tx,
            "project.project",
            RawVals::new()
                .set_cell("name", Cell::Str("Support project".into()))
                .set_cell("analytic_distribution", allocation.clone())
                .set_cell("company_id", Cell::Id(c))
                .set_cell("partner_id", Cell::Id(customer)),
        )
        .await;
        let pid = project.int().unwrap();
        let currency = tx
            .env()
            .records("res.company")
            .unwrap()
            .browse([c])
            .unwrap()
            .cell(&mut tx, "currency_id")
            .await
            .unwrap();
        let other_company = create(
            &mut tx,
            "res.company",
            RawVals::new()
                .set_cell("name", Cell::Str("Other analytics company".into()))
                .set_cell("currency_id", currency),
        )
        .await;
        let plan = xid(&mut tx, "analytic", "analytic_plan_departments").await;
        let foreign = create(
            &mut tx,
            "account.analytic.account",
            RawVals::new()
                .set_cell("name", Cell::Str("Other department".into()))
                .set_cell("company_id", Cell::Id(other_company.int().unwrap()))
                .set_cell("plan_id", Cell::Id(plan)),
        )
        .await;
        let bad = Cell::Json(std::sync::Arc::new(
            erp_sdk::serde_json::json!({(key(foreign.int().unwrap())):100}),
        ));
        assert!(
            tx.savepoint(async |tx| project
                .write(tx, RawVals::new().set_cell("analytic_distribution", bad))
                .await)
                .await
                .is_err()
        );
        assert_eq!(
            project
                .cell(&mut tx, "analytic_distribution")
                .await
                .unwrap(),
            allocation
        );
        let task = create(
            &mut tx,
            "project.task",
            RawVals::new()
                .set_cell("name", Cell::Str("Resolve incident".into()))
                .set_cell("project_id", Cell::Id(pid)),
        )
        .await;
        let team = xid(&mut tx, "helpdesk", "team_support").await;
        let ticket = create(
            &mut tx,
            "helpdesk.ticket",
            RawVals::new()
                .set_cell("name", Cell::Str("Incident".into()))
                .set_cell("partner_id", Cell::Id(customer))
                .set_cell("team_id", Cell::Id(team))
                .set_cell("followup_task_id", Cell::Id(task.int().unwrap())),
        )
        .await;
        let ticket_id = ticket.int().unwrap();
        let template_id = xid(&mut tx, "product", "product_demo_konsultasi").await;
        let template = tx
            .env()
            .records("product.template")
            .unwrap()
            .browse([template_id])
            .unwrap();
        template
            .write(
                &mut tx,
                RawVals::new().set_cell("invoice_policy", Cell::Str("delivery".into())),
            )
            .await
            .unwrap();
        let product:i64=tx.query("SELECT id::bigint FROM product_product WHERE product_tmpl_id=$1 ORDER BY id LIMIT 1",&[&template_id]).await.unwrap()[0].get(0);
        let order = create(
            &mut tx,
            "sale.order",
            RawVals::new()
                .set_cell("user_id", Cell::Id(lead_id))
                .set_cell("partner_id", Cell::Id(customer))
                .set_cell("company_id", Cell::Id(c)),
        )
        .await;
        let oid = order.int().unwrap();
        let rate = create(
            &mut tx,
            "sale.order.line",
            RawVals::new()
                .set_cell("order_id", Cell::Id(oid))
                .set_cell("product_id", Cell::Id(product))
                .set_cell("product_uom_qty", Cell::Decimal(Decimal::from(20)))
                .set_cell("price_unit", Cell::Decimal(Decimal::from(90))),
        )
        .await;
        order
            .call::<_, ()>(&mut tx, "action_confirm", ())
            .await
            .unwrap();
        create(
            &mut tx,
            "sale.timesheet.contract",
            RawVals::new()
                .set_cell("company_id", Cell::Id(c))
                .set_cell("project_id", Cell::Id(pid))
                .set_cell("rate_line_id", Cell::Id(rate.int().unwrap())),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);
        let orm = support::policy_orm(&db, &installed).await;
        let mut tx = orm
            .begin(erp_orm::UserId::new(user_id).unwrap())
            .await
            .unwrap();
        for (model, control) in [
            ("hr.timesheet.week", "action_review"),
            ("hr.timesheet.review", "actor_id"),
            ("hr.timesheet.entry", "minutes"),
            ("hr.timesheet.entry", "analytic_distribution"),
            ("helpdesk.ticket", "action_log_time"),
            ("project.project", "action_log_time"),
            ("project.task", "action_log_time"),
        ] {
            form(&mut tx, model, Value::False, "form", control).await;
        }
        let entries = tx.env().records("hr.timesheet.entry").unwrap();
        let args = (
            "2020-02-05".to_string(),
            "helpdesk.ticket".to_string(),
            ticket_id,
            "Repair customer installation".to_string(),
            120_i64,
            true,
        );
        let id: i64 = entries.call(&mut tx, "log_work", args).await.unwrap();
        let entry = entries.browse([id]).unwrap();
        assert_eq!(
            entry.cell(&mut tx, "task_id").await.unwrap(),
            Cell::Id(task.int().unwrap())
        );
        assert_eq!(
            entry.cell(&mut tx, "analytic_distribution").await.unwrap(),
            allocation
        );
        assert!(entry.cell(&mut tx, "hourly_cost").await.is_err());
        let week = entry.related(&mut tx, "week_id").await.unwrap();
        let wid = week.int().unwrap();
        let model = tx.env().records("hr.timesheet.week").unwrap();
        let Value::Json(grid) = model
            .call(&mut tx, "weekly", ("2020-02-05".to_owned(), 0_i64))
            .await
            .unwrap()
        else {
            panic!("expected weekly grid");
        };
        assert_eq!(grid["start"], "2020-02-03");
        assert_eq!(grid["entries"][0]["minutes"], 120);
        let Value::Json(capacity) = model
            .call(&mut tx, "weekly_capacity", ("2020-02-03".to_owned(), wid))
            .await
            .unwrap()
        else {
            panic!("expected daily capacity")
        };
        assert_eq!(capacity.as_array().unwrap().len(), 7);
        assert_eq!(capacity[1]["holiday_minutes"], 480);
        assert_eq!(capacity[1]["available_minutes"], 0);

        assert!(grid["entries"][0].get("hourly_cost").is_none());
        let Value::Json(present) = model
            .call(&mut tx, "weekly", (String::new(), 0_i64))
            .await
            .unwrap()
        else {
            panic!("expected weekly grid");
        };
        let today = present["date"].as_str().unwrap().to_owned();
        let timer_args = || {
            (
                today.clone(),
                "internal".to_owned(),
                0_i64,
                "Incident handover".to_owned(),
                0_i64,
                false,
            )
        };
        let timer_id: i64 = entries
            .call(&mut tx, "log_work", timer_args())
            .await
            .unwrap();
        assert!(
            entries
                .call::<_, i64>(&mut tx, "log_work", timer_args())
                .await
                .is_err()
        );
        let timer = entries.browse([timer_id]).unwrap();
        timer
            .call::<_, ()>(&mut tx, "stop_timer", ())
            .await
            .unwrap();
        timer
            .call::<_, ()>(&mut tx, "stop_timer", ())
            .await
            .unwrap();
        assert!(matches!(timer.cell(&mut tx,"minutes").await.unwrap(),Cell::Int(x) if x>0));
        assert!(
            week.call::<_, ()>(&mut tx, "decide", ("approve".to_owned(), String::new()))
                .await
                .is_err()
        );
        week.call::<_, ()>(&mut tx, "decide", ("submit".to_owned(), String::new()))
            .await
            .unwrap();
        assert!(
            entry
                .call::<_, ()>(&mut tx, "edit_entry", ("More hours".to_owned(), 250_i64))
                .await
                .is_err()
        );
        tx.commit().await.unwrap();
        drop(tx);
        // HR changes the pending audience without replacing the receipt.
        let mut maintenance = orm
            .begin_with(SUPERUSER_ID, Context::new().with_company_id(c))
            .await
            .unwrap();
        let employee = maintenance
            .env()
            .records("hr.employee")
            .unwrap()
            .browse([worker.int().unwrap()])
            .unwrap();
        let mut receipt = None;
        for (field, assignee, expected) in [
            ("parent_id", Cell::Null, None),
            ("parent_id", Cell::Id(lead.int().unwrap()), Some(lead_id)),
            ("timesheet_reviewer_id", Cell::Id(reviewer), Some(reviewer)),
        ] {
            employee
                .write(&mut maintenance, RawVals::new().set_cell(field, assignee))
                .await
                .unwrap();
            let reviewers = maintenance.query(
                "SELECT r.id, s.viewer_id FROM ir_approval_request r
                 LEFT JOIN approval_request_scope s ON s.request_id=r.id AND s.to_review
                 WHERE r.target_model='hr.timesheet.week' AND r.document_id=$1 AND r.state='pending'",
                 &[&wid],
            ).await.unwrap();
            assert_eq!(reviewers.len(), 1);
            let current: i64 = reviewers[0].get(0);
            assert_eq!(*receipt.get_or_insert(current), current);
            assert_eq!(reviewers[0].get::<_, Option<i64>>(1), expected);
        }
        maintenance.commit().await.unwrap();
        drop(maintenance);
        assigned_timesheet_review(
            &orm,
            worker.int().unwrap(),
            wid,
            id,
            timer_id,
            reviewer,
            user_id,
        )
        .await;
        let mut tx = orm
            .begin(erp_orm::UserId::new(lead_id).unwrap())
            .await
            .unwrap();

        for (model, control) in [
            ("sale.timesheet.contract", "rate_line_id"),
            ("sale.timesheet.release", "entry_id"),
            ("sale.order.line", "timesheet_release_ids"),
        ] {
            form(&mut tx, model, Value::False, "form", control).await;
        }
        form(
            &mut tx,
            "hr.timesheet.cost.share",
            Value::False,
            "pivot",
            "labour_cost",
        )
        .await;
        let billing_form = xid(&mut tx, "sale_timesheet", "time_entry_sales_form").await;
        form(
            &mut tx,
            "hr.timesheet.entry",
            Value::Int(billing_form),
            "form",
            "action_release_hours",
        )
        .await;
        let lead_entries = tx.env().records("hr.timesheet.entry").unwrap();
        let lead_log: i64 = lead_entries
            .call(
                &mut tx,
                "log_work",
                (
                    "2020-02-05".to_owned(),
                    "internal".to_owned(),
                    0_i64,
                    "Team review".to_owned(),
                    15_i64,
                    false,
                ),
            )
            .await
            .unwrap();
        let orphan_week = lead_entries
            .browse([lead_log])
            .unwrap()
            .related(&mut tx, "week_id")
            .await
            .unwrap();
        assert!(
            orphan_week
                .call::<_, ()>(&mut tx, "decide", ("submit".to_owned(), String::new()))
                .await
                .is_err()
        );
        let week = tx
            .env()
            .records("hr.timesheet.week")
            .unwrap()
            .browse([wid])
            .unwrap();
        assert_eq!(
            week.cell(&mut tx, "approval_visible").await.unwrap(),
            Cell::Bool(true)
        );
        week.call::<_, ()>(&mut tx, "decide", ("approve".to_owned(), String::new()))
            .await
            .unwrap();
        let signed = tx
            .query(
                "SELECT d.reviewer_id FROM ir_approval_request r
             JOIN ir_approval_decision d ON d.request_id=r.id
             WHERE r.target_model='hr.timesheet.week' AND r.document_id=$1 AND r.state='approved'",
                &[&wid],
            )
            .await
            .unwrap();
        assert_eq!(signed.len(), 1);
        assert_eq!(signed[0].get::<_, i64>(0), lead_id);
        let entry = tx
            .env()
            .records("hr.timesheet.entry")
            .unwrap()
            .browse([id])
            .unwrap();
        let _: Value = entry
            .call(&mut tx, "action_release_hours", ())
            .await
            .unwrap();
        let _: Value = entry
            .call(&mut tx, "action_release_hours", ())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm
            .begin(erp_orm::UserId::new(other_rep).unwrap())
            .await
            .unwrap();
        let other_entry = tx
            .env()
            .records("hr.timesheet.entry")
            .unwrap()
            .browse([id])
            .unwrap();
        assert!(other_entry.cell(&mut tx, "name").await.is_err());
        drop(tx);
        let mut tx = orm
            .begin_with(SUPERUSER_ID, Context::new().with_company_id(c))
            .await
            .unwrap();
        let entry = tx
            .env()
            .records("hr.timesheet.entry")
            .unwrap()
            .browse([id])
            .unwrap();
        assert_eq!(
            entry.cell(&mut tx, "labour_cost").await.unwrap(),
            Cell::Decimal(Decimal::new(8402, 2))
        );
        let cost_shares = tx.query("SELECT id, minutes, labour_cost FROM hr_timesheet_cost_share WHERE entry_id=$1 ORDER BY minutes", &[&id]).await.unwrap();
        assert_eq!(
            cost_shares
                .iter()
                .map(|row| row.get::<_, i32>(1))
                .collect::<Vec<_>>(),
            [48, 72]
        );
        assert_eq!(
            cost_shares
                .iter()
                .map(|row| row.get::<_, Decimal>(2))
                .collect::<Vec<_>>(),
            [Decimal::new(3361, 2), Decimal::new(5041, 2)]
        );
        let private_cost: i64 = cost_shares[0].get(0);
        let charge_id = release_expense(&mut tx, c, worker.int().unwrap(), pid, &allocation).await;
        let private_fact:i64 = tx.query("SELECT f.id FROM sale_expense_charge c JOIN hr_expense_posting p ON p.expense_id=c.expense_id JOIN account_analytic_line f ON f.move_line_id=p.item_id WHERE c.id=$1 ORDER BY f.id LIMIT 1", &[&charge_id]).await.unwrap()[0].get(0);
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm
            .begin_with(
                erp_orm::UserId::new(lead_id).unwrap(),
                Context::new().with_company_id(c),
            )
            .await
            .unwrap();
        let order = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([oid])
            .unwrap();
        let entry = tx
            .env()
            .records("hr.timesheet.entry")
            .unwrap()
            .browse([id])
            .unwrap();
        let expense_line = bill_expense(&mut tx, charge_id, oid, product).await;
        order
            .call::<_, Value>(&mut tx, "action_create_draft_invoice", ())
            .await
            .unwrap();
        assert_nothing_to_invoice(&mut tx, &order).await;
        let items=tx.query("SELECT i.quantity,i.price_unit FROM sale_timesheet_release r JOIN sale_invoice_item x ON x.sale_line_id=r.sale_line_id JOIN account_move_line i ON i.id=x.invoice_item_id WHERE r.entry_id=$1",&[&id]).await.unwrap();
        assert_eq!(items.len(), 1);
        let invoice_lines=tx.query("SELECT v.move_id::bigint,v.quantity,v.price_unit,v.analytic_distribution FROM account_move_line v JOIN sale_invoice_item it ON it.invoice_item_id=v.id WHERE it.sale_line_id=$1 OR it.sale_line_id IN (SELECT sale_line_id FROM sale_timesheet_release WHERE entry_id=$2) ORDER BY v.price_unit",&[&expense_line,&id]).await.unwrap();
        assert_eq!(invoice_lines.len(), 2);
        for line in &invoice_lines {
            assert_eq!(line.get::<_, erp_sdk::serde_json::Value>(3), distribution);
        }
        let re_open = tx
            .env()
            .records("sale.expense.charge")
            .unwrap()
            .browse([charge_id])
            .unwrap();
        let Value::Map(action) = re_open.call(&mut tx, "action_invoice", ()).await.unwrap() else {
            panic!("expected invoice action");
        };
        assert_eq!(
            action.get("res_id"),
            Some(&Value::Int(invoice_lines[0].get(0)))
        );

        assert_eq!(
            invoice_lines[0].get::<_, i64>(0),
            invoice_lines[1].get::<_, i64>(0)
        );
        assert_eq!(invoice_lines[0].get::<_, Decimal>(1), Decimal::ONE);
        assert_eq!(invoice_lines[0].get::<_, Decimal>(2), Decimal::from(25));
        assert_eq!(items[0].get::<_, Decimal>(0), Decimal::from(2));
        assert_eq!(items[0].get::<_, Decimal>(1), Decimal::from(90));
        assert_eq!(
            worker.int().unwrap(),
            entry
                .related(&mut tx, "employee_id")
                .await
                .unwrap()
                .int()
                .unwrap()
        );
        let initial_draft = invoice_lines[0].get::<_, i64>(0);
        tx.commit().await.unwrap();
        drop(tx);

        // A fresh transaction must see the first invoice. Cancelling its draft reopens
        // exactly the two released hours and the one expense for a replacement invoice.
        let mut tx = orm
            .begin_with(
                erp_orm::UserId::new(lead_id).unwrap(),
                Context::new().with_company_id(c),
            )
            .await
            .unwrap();
        let order = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([oid])
            .unwrap();
        assert_nothing_to_invoice(&mut tx, &order).await;
        tx.env()
            .records("account.move")
            .unwrap()
            .browse([initial_draft])
            .unwrap()
            .call::<_, ()>(&mut tx, "button_cancel", ())
            .await
            .unwrap();
        order
            .call::<_, Value>(&mut tx, "action_create_draft_invoice", ())
            .await
            .unwrap();
        assert_nothing_to_invoice(&mut tx, &order).await;
        let reopened = tx.query(
            "SELECT l.sale_line_id, i.quantity, m.id FROM sale_invoice_item l
             JOIN account_move_line i ON i.id=l.invoice_item_id JOIN account_move m ON m.id=i.move_id
             JOIN sale_order_line s ON s.id=l.sale_line_id
             WHERE s.order_id=$1 AND m.state='draft' ORDER BY i.price_unit",
            &[&oid],
        ).await.unwrap();
        assert_eq!(reopened.len(), 2);
        assert_eq!(reopened[0].get::<_, i64>(0), expense_line);
        assert_eq!(reopened[0].get::<_, Decimal>(1), Decimal::ONE);
        assert_eq!(reopened[1].get::<_, Decimal>(1), Decimal::from(2));
        let replacement = reopened[0].get::<_, i64>(2);
        assert_ne!(replacement, initial_draft);
        assert_eq!(reopened[1].get::<_, i64>(2), replacement);
        tx.commit().await.unwrap();
        drop(tx);
        test_invoice_balance_upgrade(&orm, id).await;
        let mut tx = orm
            .begin(erp_orm::UserId::new(user_id).unwrap())
            .await
            .unwrap();
        assert!(
            tx.env()
                .records("hr.timesheet.cost.share")
                .unwrap()
                .browse([private_cost])
                .unwrap()
                .cell(&mut tx, "labour_cost")
                .await
                .is_err()
        );
        assert!(
            tx.env()
                .records("account.analytic.line")
                .unwrap()
                .browse([private_fact])
                .unwrap()
                .cell(&mut tx, "name")
                .await
                .is_err()
        );
        let original = tx
            .env()
            .records("hr.timesheet.entry")
            .unwrap()
            .browse([id])
            .unwrap();
        let correction_args = |minutes: i64| {
            (
                "2020-02-12".to_owned(),
                minutes,
                "Correct recorded duration".to_owned(),
            )
        };
        assert!(
            original
                .call::<_, i64>(&mut tx, "correct_entry", correction_args(-121))
                .await
                .is_err()
        );
        let adjustment: i64 = original
            .call(&mut tx, "correct_entry", correction_args(-30))
            .await
            .unwrap();
        assert!(
            original
                .call::<_, i64>(&mut tx, "correct_entry", correction_args(-91))
                .await
                .is_err()
        );
        let adjusted = tx
            .env()
            .records("hr.timesheet.entry")
            .unwrap()
            .browse([adjustment])
            .unwrap();
        assert_eq!(
            adjusted.cell(&mut tx, "minutes").await.unwrap(),
            Cell::Int(-30)
        );
        assert_eq!(
            adjusted.cell(&mut tx, "ticket_id").await.unwrap(),
            Cell::Id(ticket_id)
        );
        assert_eq!(
            original.cell(&mut tx, "minutes").await.unwrap(),
            Cell::Int(120)
        );
        let correction_week = adjusted.related(&mut tx, "week_id").await.unwrap();
        let correction_week_id = correction_week.int().unwrap();
        correction_week
            .call::<_, ()>(&mut tx, "decide", ("submit".to_owned(), String::new()))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm
            .begin_with(
                erp_orm::UserId::new(lead_id).unwrap(),
                Context::new().with_company_id(c),
            )
            .await
            .unwrap();
        let correction_week = tx
            .env()
            .records("hr.timesheet.week")
            .unwrap()
            .browse([correction_week_id])
            .unwrap();
        correction_week
            .call::<_, ()>(&mut tx, "decide", ("approve".to_owned(), String::new()))
            .await
            .unwrap();
        let adjustment = tx
            .env()
            .records("hr.timesheet.entry")
            .unwrap()
            .browse([adjustment])
            .unwrap();
        adjustment
            .call::<_, Value>(&mut tx, "action_release_hours", ())
            .await
            .unwrap();
        let order = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([oid])
            .unwrap();
        order
            .call::<_, Value>(&mut tx, "action_create_draft_invoice", ())
            .await
            .unwrap();
        let credit=tx.query("SELECT m.move_type, i.quantity, i.price_unit, e.labour_cost, i.analytic_distribution, e.analytic_distribution FROM sale_timesheet_release r
            JOIN hr_timesheet_entry e ON e.id=r.entry_id
            JOIN sale_invoice_item s ON s.sale_line_id=r.sale_line_id
            JOIN account_move_line i ON i.id=s.invoice_item_id JOIN account_move m ON m.id=i.move_id
            WHERE r.entry_id=$1",&[&adjustment.int().unwrap()]).await.unwrap();
        assert_eq!(credit.len(), 1);
        let shares = tx.query("SELECT minutes, labour_cost FROM hr_timesheet_cost_share WHERE entry_id=$1 ORDER BY minutes", &[&adjustment.int().unwrap()]).await.unwrap();
        assert_eq!(
            shares
                .iter()
                .map(|r| r.get::<_, i32>(0))
                .collect::<Vec<_>>(),
            [-18, -12]
        );
        assert_eq!(
            shares
                .iter()
                .map(|r| r.get::<_, Decimal>(1))
                .sum::<Decimal>(),
            Decimal::from(-21)
        );
        assert_eq!(
            credit[0].get::<_, erp_sdk::serde_json::Value>(4),
            distribution
        );
        assert_eq!(
            credit[0].get::<_, erp_sdk::serde_json::Value>(5),
            distribution
        );
        assert_nothing_to_invoice(&mut tx, &order).await;
        assert_eq!(credit[0].get::<_, String>(0), "out_refund");
        assert_eq!(credit[0].get::<_, Decimal>(1), Decimal::new(5, 1));
        assert_eq!(credit[0].get::<_, Decimal>(2), Decimal::from(90));
        // The remaining 90 minutes round to 63.02. Reversing a standalone
        // half-hour at 42.01 would instead take one cent too much.
        assert_eq!(credit[0].get::<_, Decimal>(3), Decimal::from(-21));
    });
}
async fn release_expense(
    tx: &mut Transaction,
    company: i64,
    person: i64,
    project: i64,
    allocation: &Cell,
) -> i64 {
    let company_record = tx
        .env()
        .records("res.company")
        .unwrap()
        .browse([company])
        .unwrap();
    let currency = company_record
        .related(tx, "currency_id")
        .await
        .unwrap()
        .int()
        .unwrap();
    let journal = xid(tx, "account", "journal_demo_general").await;
    let account = xid(tx, "account", "account_demo_purchases").await;
    let payable = xid(tx, "account", "account_demo_payable").await;
    let clearing = xid(tx, "account", "account_demo_bank").await;
    let category = create(
        tx,
        "hr.expense.category",
        RawVals::new()
            .set_cell("name", Cell::Str("Travel receipts".into()))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("journal_id", Cell::Id(journal))
            .set_cell("account_id", Cell::Id(account))
            .set_cell("payable_id", Cell::Id(payable))
            .set_cell("clearing_id", Cell::Id(clearing))
            .set_cell("requires_receipt", Cell::Bool(false)),
    )
    .await;
    let claim = create(
        tx,
        "hr.expense",
        RawVals::new()
            .set_cell("name", Cell::Str("Customer visit receipt".into()))
            .set_cell("analytic_distribution", allocation.clone())
            .set_cell("date", Cell::Date(erp_fields::Date::today()))
            .set_cell("employee_id", Cell::Id(person))
            .set_cell("currency_id", Cell::Id(currency))
            .set_cell("amount_total", Cell::Decimal(Decimal::from(25)))
            .set_cell("category_id", Cell::Id(category.int().unwrap()))
            .set_cell("paid_by", Cell::Str("company".into()))
            .set_cell("project_id", Cell::Id(project))
            .set_cell("billable", Cell::Bool(true)),
    )
    .await;
    claim.call::<_, ()>(tx, "action_submit", ()).await.unwrap();
    claim.call::<_, ()>(tx, "action_approve", ()).await.unwrap();
    claim.call::<_, Value>(tx, "action_post", ()).await.unwrap();
    let expense_shares = tx.query("SELECT actual, dimensions FROM hr_expense_posting_share WHERE expense_id=$1 ORDER BY actual", &[&claim.int().unwrap()]).await.unwrap();
    assert_eq!(
        expense_shares
            .iter()
            .map(|row| row.get::<_, Decimal>(0))
            .collect::<Vec<_>>(),
        [Decimal::from(10), Decimal::from(15)]
    );
    assert!(
        expense_shares
            .iter()
            .all(|row| row.get::<_, String>(1).contains("Client Services"))
    );
    let facts = tx.query("SELECT a.amount,(SELECT COUNT(*) FROM account_analytic_line_dimension d WHERE d.line_id=a.id)
        FROM hr_expense_posting x JOIN account_analytic_line a ON a.move_line_id=x.item_id WHERE x.expense_id=$1 ORDER BY a.amount",
        &[&claim.int().unwrap()]).await.unwrap();
    assert_eq!(
        facts
            .iter()
            .map(|f| (f.get::<_, Decimal>(0), f.get::<_, i64>(1)))
            .collect::<Vec<_>>(),
        [(Decimal::from(-15), 2), (Decimal::from(-10), 2)]
    );
    claim
        .call::<_, Value>(tx, "action_release_to_sales", ())
        .await
        .unwrap();
    tx.query(
        "SELECT id FROM sale_expense_charge WHERE expense_id=$1",
        &[&claim.int().unwrap()],
    )
    .await
    .unwrap()[0]
        .get(0)
}
async fn bill_expense(tx: &mut Transaction, id: i64, order: i64, product: i64) -> i64 {
    let charge = tx
        .env()
        .records("sale.expense.charge")
        .unwrap()
        .browse([id])
        .unwrap();
    charge
        .write(
            tx,
            RawVals::new()
                .set_cell("order_id", Cell::Id(order))
                .set_cell("product_id", Cell::Id(product)),
        )
        .await
        .unwrap();
    for _ in 0..2 {
        charge
            .call::<_, Value>(tx, "action_add_to_order", ())
            .await
            .unwrap();
    }
    charge
        .related(tx, "sale_line_id")
        .await
        .unwrap()
        .int()
        .unwrap()
}

#[test]
fn historical_time_preserves_signed_hours_without_revaluing_or_billing() {
    support::run(|| async {
        let (db, installed) = support::installed(&["sale_timesheet"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        support::ensure_admin(&mut tx, company).await;
        let staff_group = xid(&mut tx, "base", "group_user").await;
        let reader = user(&mut tx, company, "history-worker", &[staff_group]).await;
        let manager = xid(&mut tx, "hr", "group_hr_manager").await;
        let importer = user(&mut tx, company, "time-importer", &[manager]).await;
        let project = create(
            &mut tx,
            "project.project",
            RawVals::new()
                .set_cell("name", Cell::Str("Separate project audience".into()))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await
        .int()
        .unwrap();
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
                .set_cell("name", Cell::Str("Separate time employer".into()))
                .set_cell("currency_id", currency),
        )
        .await;
        let foreign_employee = create(
            &mut tx,
            "hr.employee",
            RawVals::new()
                .set_cell("name", Cell::Str("Another employer's worker".into()))
                .set_cell("company_id", Cell::Id(other.int().unwrap())),
        )
        .await
        .int()
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let orm = support::policy_orm(&db, &installed).await;
        let ctx = Context::new().with_company_id(company);
        let mut tx = orm
            .begin_with(erp_orm::UserId::new(importer).unwrap(), ctx.clone())
            .await
            .unwrap();
        let history = tx.env().records("hr.timesheet.history").unwrap();
        let row = |source_key: &'static str, hours: Decimal| {
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("name", Cell::Str("Original activity".into()))
                .set_cell("source_system", Cell::Str("fixture".into()))
                .set_cell("source_key", Cell::Str(source_key.into()))
                .set_cell("source_employee", Cell::Str("E1".into()))
                .set_cell(
                    "work_date",
                    Cell::Date(erp_fields::Date::from_ymd(2022, 2, 1).unwrap()),
                )
                .set_cell("hours", Cell::Decimal(hours))
                .set_cell("review_status", Cell::Str("approved".into()))
                .set_cell("billing_status", Cell::Str("invoiced".into()))
                .set_cell("evidence", Cell::Str("{\"reviewer\":\"A1\"}".into()))
        };
        let entries = history
            .create(
                &mut tx,
                vec![
                    row("work", Decimal::new(75125, 4)),
                    row("correction", Decimal::new(-25, 2))
                        .set_cell("source_correction", Cell::Str("work".into())),
                    row("note", Decimal::ZERO),
                ],
            )
            .await
            .unwrap();
        let original = history.browse([entries.ids()[0]]).unwrap();
        assert!(
            tx.savepoint(async |tx| history
                .create(
                    tx,
                    vec![
                        row("unreadable-project", Decimal::ONE)
                            .set_cell("project_id", Cell::Id(project))
                    ]
                )
                .await)
                .await
                .is_err()
        );
        assert_eq!(
            original.cell(&mut tx, "hours").await.unwrap(),
            Cell::Decimal(Decimal::new(75125, 4))
        );
        assert!(
            tx.savepoint(async |tx| history
                .create(
                    tx,
                    vec![
                        row("wrong-employer", Decimal::ONE)
                            .set_cell("employee_id", Cell::Id(foreign_employee))
                    ]
                )
                .await)
                .await
                .is_err()
        );
        let correction = history.browse([entries.ids()[1]]).unwrap();
        assert_eq!(
            correction.cell(&mut tx, "hours").await.unwrap(),
            Cell::Decimal(Decimal::new(-25, 2))
        );
        assert!(
            tx.savepoint(async |tx| history.create(tx, vec![row("work", Decimal::ONE)]).await)
                .await
                .is_err()
        );
        assert!(
            tx.savepoint(async |tx| correction
                .write(
                    tx,
                    RawVals::new().set_cell("hours", Cell::Decimal(Decimal::ZERO))
                )
                .await)
                .await
                .is_err()
        );
        assert!(
            tx.savepoint(async |tx| correction.unlink(tx).await)
                .await
                .is_err()
        );
        let emitted: i64 = tx.query("SELECT (SELECT count(*) FROM hr_timesheet_entry) + (SELECT count(*) FROM hr_timesheet_cost_share) + (SELECT count(*) FROM sale_timesheet_release)",&[]).await.unwrap()[0].get(0);
        assert_eq!(emitted, 0);
        let id = correction.int().unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut ordinary = orm
            .begin_with(erp_orm::UserId::new(reader).unwrap(), ctx)
            .await
            .unwrap();
        let restricted = ordinary
            .env()
            .records("hr.timesheet.history")
            .unwrap()
            .browse([id])
            .unwrap();
        assert!(restricted.cell(&mut ordinary, "evidence").await.is_err());
    });
}
