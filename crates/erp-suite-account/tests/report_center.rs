// SPDX-License-Identifier: MIT OR Apache-2.0
//! Discovery, opening and drilling use installed definitions as the current reader.
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration assertions")]

#[path = "../../erp-cli/tests/support/accounting.rs"]
mod accounting;

use accounting::*;
use erp_addon_reporting::{
    line::{LineId, Segment},
    runtime,
};
use erp_modules::{InitOptions, ModuleName};
use erp_orm::{ApiKeyId, BeginOptions, MethodAllow, ModelAllow, PrincipalBuilder, Scope};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use erp_sdk::{Command, Context, Orm, SUPERUSER_ID, UserId};
use erp_testkit::TestDb;

const MODEL: &str = "reporting.report";
const METHOD: &str = "discover_reports";

async fn find(env: &Env, tx: &mut Transaction, query: &str, area: &str) -> Json {
    let result = env
        .records(MODEL)
        .unwrap()
        .call::<_, Value>(tx, METHOD, (query.to_owned(), area.to_owned()))
        .await
        .unwrap();
    let Value::Json(result) = result else {
        panic!("Expected report metadata")
    };
    (*result).clone()
}

async fn delegate(orm: &Orm, user: UserId, models: &[&str]) -> Transaction {
    let mut session = orm.begin(user).await.unwrap();
    let principal = session.env().principal().clone();
    session.rollback().await.unwrap();
    let key = ApiKeyId::new(41).unwrap();
    let scope = Scope::builder(key, "Report discovery")
        .models(ModelAllow::named(models).unwrap())
        .methods(MethodAllow::named([METHOD]).unwrap())
        .read_only(true)
        .build()
        .unwrap();
    let actor = PrincipalBuilder::agent(user, key)
        .unwrap()
        .resolution(principal.resolution().as_ref().clone())
        .companies(principal.companies().allowed().to_vec())
        .scope(scope)
        .build()
        .unwrap();
    orm.begin_opts(BeginOptions::for_principal(actor))
        .await
        .unwrap()
}

#[test]
fn discover_and_open_reports_as_the_viewer_and_a_scoped_assistant() {
    big_stack(discovery);
}

async fn discovery() {
    let db = TestDb::builder().pool_size(8).create().await.unwrap();
    let sys = system(&db, None);
    let init = Box::pin(sys.initialize(InitOptions::new().with_skip_auto_install(true)))
        .await
        .unwrap();
    let installed = Box::pin(sys.button_immediate_install(
        &init.orm.env(SUPERUSER_ID, Context::new()),
        &[ModuleName::new("account_reporting").unwrap()],
    ))
    .await
    .unwrap();
    let mut tx = erp_testkit::begin_audited_fixture(&installed.orm, SUPERUSER_ID)
        .await
        .unwrap();
    let env = tx.env();
    let main = main_company(&mut tx).await;
    let other = other_company(&mut tx, main).await;
    let aged = xml_id(&mut tx, "account_reporting", "report_aged_receivable").await;
    let avc = xml_id(&mut tx, "account_reporting", "report_budget_avc").await;
    let custom = xml_id(&mut tx, "reporting", "report_partner_country").await;
    let admin = xml_id(&mut tx, "base", "group_system").await;
    user(&mut tx, "reports.admin", main, &[admin]).await;
    let access = xml_id(&mut tx, "account", "group_account_readonly").await;
    let viewer = user(&mut tx, "reports.viewer", main, &[access]).await;
    let restricted = user(&mut tx, "reports.staff", main, &[]).await;
    env.records("res.users")
        .unwrap()
        .browse([viewer])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_commands("company_ids", vec![Command::link(rec(other))]),
        )
        .await
        .unwrap();
    env.records(MODEL)
        .unwrap()
        .browse([custom])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new()
                .set_cell("name", text("Custom address book"))
                .set_cell("date_default", text("last_month")),
        )
        .await
        .unwrap();
    erp_addon_base::ir_config_setting::toggle_group(
        &env,
        &mut tx,
        erp_addon_account::BUDGET_AVC_GROUP,
        true,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    // A site-specific title and period on an existing definition survive the new client action.
    let upgraded = Box::pin(sys.button_immediate_upgrade(
        &installed.orm.env(SUPERUSER_ID, Context::new()),
        &[
            ModuleName::new("reporting").unwrap(),
            ModuleName::new("account_reporting").unwrap(),
        ],
    ))
    .await
    .unwrap();
    periods(&upgraded.orm, main).await;
    let mut setup = upgraded.orm.begin(SUPERUSER_ID).await.unwrap();
    let b = books(&mut setup, main).await;
    let deposit = account(&mut setup, main, "211900", "liability_current").await;
    let line = |account, price| {
        Command::create(
            RawVals::new()
                .set_cell("name", text("Order"))
                .set_cell("account_id", Cell::Id(account))
                .set_cell("quantity", Cell::Decimal(Decimal::ONE))
                .set_cell("price_unit", Cell::Decimal(num(price))),
        )
    };
    for (month, lines) in [
        (1, vec![line(deposit, "30")]),
        (2, vec![line(b.income, "100"), line(deposit, "-30")]),
    ] {
        let invoice = moves(&setup, main)
            .create(
                &mut setup,
                vec![
                    RawVals::new()
                        .set_cell("move_type", text("out_invoice"))
                        .set_cell("partner_id", Cell::Id(b.customer))
                        .set_cell("invoice_date", Cell::Date(d(2024, month, 1)))
                        .set_commands("invoice_line_ids", lines),
                ],
            )
            .await
            .unwrap();
        invoice
            .call::<_, ()>(&mut setup, "action_post", ())
            .await
            .unwrap();
    }
    setup.commit().await.unwrap();
    let orm = policy_orm(&db, &upgraded.orm).await;
    orm.exposure()
        .assistant_offered(orm.registry().model_id(MODEL).unwrap(), METHOD)
        .unwrap();
    let viewer = UserId::new(viewer).unwrap();
    let mut tx = orm.begin(viewer).await.unwrap();
    let env = tx.env();
    // Revenue follows income accounts, excluding both the deposit and its final deduction.
    for (date, amount, count) in [("2024-01-01", "0", 0), ("2024-02-01", "100", 1)] {
        let result = env
            .with_company(main)
            .unwrap()
            .records("account.move")
            .unwrap()
            .call::<_, Value>(
                &mut tx,
                "revenue_by_product_category",
                (date.to_owned(), date.to_owned()),
            )
            .await
            .unwrap();
        let Value::Json(report) = result else {
            panic!("Expected revenue totals")
        };
        assert_eq!(num(report["total"].as_str().unwrap()), num(amount));
        assert_eq!(report["line_count"], count);
    }
    let customized = find(&env, &mut tx, "Custom address book", "").await;
    assert_eq!(customized["reports"][0]["id"], custom);
    assert_eq!(customized["reports"][0]["guide"], Json::Null);
    let custom_options = runtime::report_options(&env, &mut tx, custom, &json!({}))
        .await
        .unwrap();
    assert_eq!(custom_options["options"]["date"]["preset"], "last_month");
    let ui = find(
        &env,
        &mut tx,
        "Which customers owe us money today?",
        "Accounting",
    )
    .await;
    assert_eq!(ui["company_id"], main);
    let report = &ui["reports"][0];
    assert_eq!(report["id"], aged);
    let periods = report["periods"].as_array().unwrap();
    assert!(periods.contains(&json!("today")) && periods.contains(&json!("last_month")));
    assert_eq!(report["current_only"], false);
    assert!(
        report["guide"]["dates"]
            .as_str()
            .unwrap()
            .contains("Historical balances")
    );
    assert!(report["last_refresh"].is_null());
    assert_eq!(
        find(&env, &mut tx, "aged receivable", "").await["reports"][0],
        *report
    );
    assert_eq!(
        find(&env, &mut tx, "outstanding receivables", "").await["reports"][0],
        *report
    );
    assert_eq!(
        find(&env, &mut tx, "aged receivable", "Budgeting").await["reports"],
        json!([])
    );
    let budget = find(&env, &mut tx, "available funds", "Budgeting").await;
    assert_eq!(budget["reports"][0]["id"], avc);
    let metrics = budget["reports"][0]["guide"]["metrics"].as_array().unwrap();
    for label in ["released", "committed", "actual", "available"] {
        assert!(
            metrics
                .iter()
                .any(|m| m["label"] == label && m["unit"] == "Company currency")
        );
    }
    let options = json!({"report":avc,"companies":[main],"date":{"preset":"last_year"}});
    let lines = runtime::report_lines(&env, &mut tx, &options)
        .await
        .unwrap();
    assert_eq!(lines["options"]["date"]["preset"], "last_year");

    let switched = env.with_context([("allowed_company_ids", Value::list([Value::Int(other)]))]);
    assert_eq!(
        find(&switched, &mut tx, "aged", "Accounting").await["company_id"],
        other
    );
    let options = json!({"report":aged,"companies":[other],"date":{"preset":"today"}});
    let line = LineId::root(aged)
        .child(Segment::group("partner_id", "res.partner", "0"))
        .to_string();
    let action = runtime::report_drill(&switched, &mut tx, &options, &line, &json!({"cell":2}))
        .await
        .unwrap();
    assert_eq!(action["res_model"], "account.move.line");
    let domain = action["domain"].as_array().unwrap();
    assert!(domain.contains(&json!(["company_id", "=", other])));
    assert!(action["domain"].to_string().contains("date_maturity"));
    tx.rollback().await.unwrap();

    let mut tx = delegate(&orm, viewer, &[MODEL, "account.move.line", "res.partner"]).await;
    let scoped = find(&tx.env(), &mut tx, "", "").await;
    assert_eq!(scoped["reports"], ui["reports"]);
    assert_eq!(scoped["areas"], json!(["Accounting"]));
    tx.rollback().await.unwrap();
    let mut tx = delegate(&orm, viewer, &[MODEL]).await;
    let empty = find(&tx.env(), &mut tx, "", "").await;
    assert_eq!(empty["reports"], json!([]));
    assert_eq!(empty["areas"], json!([]));
    tx.rollback().await.unwrap();
    let mut tx = orm.begin(UserId::new(restricted).unwrap()).await.unwrap();
    let hidden = find(&tx.env(), &mut tx, "", "").await;
    assert_eq!(hidden["areas"], json!([]));
    assert!(!hidden.to_string().contains("Aged Receivable"));
    assert!(!hidden.to_string().contains("Budget Availability"));
    assert!(
        runtime::report_drill(&tx.env(), &mut tx, &options, &line, &json!({"cell":2}))
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();

    let mut tx = erp_testkit::begin_audited_fixture(&upgraded.orm, SUPERUSER_ID)
        .await
        .unwrap();
    let total = xml_id(&mut tx, "account_reporting", "aged_ar_col_6").await;
    tx.env()
        .records("reporting.report.column")
        .unwrap()
        .browse([total])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("groups", text("base.group_system")),
        )
        .await
        .unwrap();
    erp_addon_base::ir_config_setting::toggle_group(
        &tx.env(),
        &mut tx,
        erp_addon_account::BUDGET_AVC_GROUP,
        false,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut tx = orm.begin(viewer).await.unwrap();
    let filtered = find(&tx.env(), &mut tx, "", "").await;
    assert_eq!(filtered["areas"], json!([]));
    assert!(!filtered.to_string().contains("outstanding receivables"));
    assert!(!filtered.to_string().contains("Budget Availability"));
    assert!(
        runtime::report_options(&tx.env(), &mut tx, avc, &json!({}))
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
}
