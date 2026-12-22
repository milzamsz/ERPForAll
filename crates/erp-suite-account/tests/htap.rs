// SPDX-License-Identifier: MIT OR Apache-2.0
//! Report reads and the next ordinary query can share a read-only transaction.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::expect_used,
    reason = "integration assertions"
)]
#[path = "../../erp-cli/tests/support/accounting.rs"]
mod accounting;

use accounting::*;
use erp_addon_reporting::{export, runtime};
use erp_modules::{InitOptions, ModuleName};
use erp_orm::BeginOptions;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use erp_sdk::{Context, SUPERUSER_ID};
use erp_testkit::TestDb;

#[test]
fn accounting_reports_select_projections_and_restore_the_transaction() {
    big_stack(check_routing);
}

async fn install_reports() -> (TestDb, erp_sdk::Orm, i64) {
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
    let client = db.client().await.unwrap();
    let ordinary = client
        .query_one(
            "SELECT to_regclass('erp_htap.account_move') IS NULL AND
                    to_regclass('erp_htap.account_move_line') IS NULL",
            &[],
        )
        .await
        .unwrap();
    assert!(ordinary.get::<_, bool>(0));
    let installed = Box::pin(sys.button_immediate_install(
        &installed.orm.env(SUPERUSER_ID, Context::new()),
        &[ModuleName::new("account_htap").unwrap()],
    ))
    .await
    .unwrap();
    for name in ["account_move", "account_move_line"] {
        let source = client
            .query_one(
                "SELECT relkind = 'r' AND EXISTS (
                    SELECT FROM pg_constraint WHERE conrelid=c.oid AND contype='p'
                    AND pg_get_constraintdef(oid)='PRIMARY KEY (id)')
                 FROM pg_class c WHERE c.relnamespace='public'::regnamespace
                 AND c.relname::text=$1",
                &[&name],
            )
            .await
            .unwrap();
        assert!(source.get::<_, bool>(0));
        let layout = client
            .query_one(
                "SELECT pg_get_partkeydef(c.oid), count(i.inhrelid)
                 FROM pg_class c JOIN pg_inherits i ON i.inhparent=c.oid
                 WHERE c.relnamespace='erp_htap'::regnamespace AND c.relname::text=$1
                 GROUP BY c.oid",
                &[&name],
            )
            .await
            .unwrap();
        assert_eq!(layout.get::<_, String>(0), "RANGE (date)");
        assert!(layout.get::<_, i64>(1) >= 15);
    }
    drop(client);
    let orm = installed.orm;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let company = main_company(&mut tx).await;
    tx.commit().await.unwrap();
    periods(&orm, company).await;
    (db, orm, company)
}

async fn draft_entry(tx: &mut Transaction, b: &Books, equity: i64) {
    use erp_sdk::{Command, ValueMap};
    let items = tx.env().records("account.move.line").unwrap();
    let meta = items
        .fields_get(
            tx,
            Some(&["entry_debit", "entry_credit"]),
            Some(&["readonly"]),
        )
        .await
        .unwrap();
    for field in ["entry_debit", "entry_credit"] {
        assert_eq!(meta[field]["readonly"], Value::Bool(false));
        let fields = ValueMap::from_iter(
            [
                "balance",
                "entry_debit",
                "entry_credit",
                "amount_currency",
                "currency_id",
            ]
            .map(|k| (k.to_owned(), Value::Map(Arc::new(ValueMap::new())))),
        );
        let spec = erp_orm::Spec::from_value(&Value::Map(Arc::new(fields))).unwrap();
        let result = items
            .onchange(
                tx,
                ValueMap::from_iter([(field.to_owned(), Value::Decimal(num("125")))]),
                vec![field.to_owned()],
                spec,
            )
            .await
            .unwrap();
        let Value::Map(response) = result else {
            panic!("invalid onchange response")
        };
        let Value::Map(changes) = &response["value"] else {
            panic!("missing onchange values")
        };
        let value = Value::Decimal(num(if field == "entry_debit" {
            "125"
        } else {
            "-125"
        }));
        assert_eq!(changes["balance"], value);
        assert_eq!(changes["amount_currency"], value);
    }
    let line = |account, field: &'static str| {
        Command::create(
            RawVals::new()
                .set_cell("account_id", Cell::Id(account))
                .set_cell(field, Cell::Decimal(num("125"))),
        )
    };
    let entry = moves(tx, b.company)
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("date", Cell::Date(d(2024, 2, 15)))
                    .set_commands(
                        "line_ids",
                        vec![line(b.bank, "entry_debit"), line(equity, "entry_credit")],
                    ),
            ],
        )
        .await
        .unwrap();
    let currency = entry.cell(tx, "currency_id").await.unwrap();
    let lines = entry.related(tx, "line_ids").await.unwrap();
    assert_eq!(lines.len(), 2);
    for row in lines.iter() {
        assert_eq!(row.cell(tx, "currency_id").await.unwrap(), currency);
        let balance = row.cell(tx, "balance").await.unwrap();
        assert_eq!(balance, row.cell(tx, "amount_currency").await.unwrap());
        let debit = row.cell(tx, "entry_debit").await.unwrap();
        let credit = row.cell(tx, "entry_credit").await.unwrap();
        assert_eq!(debit, row.cell(tx, "debit").await.unwrap());
        assert_eq!(credit, row.cell(tx, "credit").await.unwrap());
        assert!(debit == Cell::Decimal(num("125")) || credit == Cell::Decimal(num("125")));
    }
}

fn projected(tx: &Transaction) -> bool {
    tx.captured()
        .iter()
        .any(|s| s.contains("pg_catalog,erp_htap,public"))
}

async fn check_report_paths(tx: &mut Transaction, company: i64, trial: i64) {
    let env = tx.env();
    let activity = xml_id(tx, "account_reporting", "report_posted_journal_activity").await;
    let cash = xml_id(tx, "account_reporting", "report_cash_flow").await;
    let period = json!({"preset":"custom","from":"2024-02-01","to":"2024-02-29"});
    // Both reports share the definition provider. Switch back and forth in one
    // transaction, including options, interactive calls and an export.
    for report in [activity, cash, activity] {
        let input = json!({"report":report, "companies":[company], "date":period});
        tx.capture_statements(true);
        let resolved = runtime::report_options(&env, tx, report, &input)
            .await
            .unwrap();
        assert_eq!(projected(tx), report == activity);
        let options = &resolved["options"];
        tx.capture_statements(true);
        let result = runtime::report_lines(&env, tx, options).await.unwrap();
        assert_eq!(projected(tx), report == activity);
        let payload = json!({"report":report,"options":options,"format":"xlsx"});
        tx.capture_statements(true);
        export::prepare(tx, payload.to_string().as_bytes())
            .await
            .unwrap();
        assert_eq!(projected(tx), report == activity);
        if report == activity {
            let root = result["lines"][0]["id"].as_str().unwrap();
            tx.capture_statements(true);
            let groups = runtime::report_expand(&env, tx, options, root, 0)
                .await
                .unwrap();
            assert!(projected(tx));
            let journal = groups["lines"][0]["id"].as_str().unwrap();
            tx.capture_statements(true);
            let action = runtime::report_drill(&env, tx, options, journal, &json!({"cell":0}))
                .await
                .unwrap();
            assert!(projected(tx));
            assert_eq!(action["res_model"], "account.move.line");
        }
    }
    tx.capture_statements(true);
    let compared = json!({"report":trial, "companies":[company], "date": period,
        "comparison":{"mode":"previous_period","periods":1,"order":"descending"}});
    let result = runtime::report_lines(&env, tx, &compared).await.unwrap();
    assert!(!projected(tx));
    assert_eq!(result["options"]["comparison"]["mode"], "previous_period");
    tx.capture_statements(false);
}

async fn check_routing() {
    let (db, orm, company) = install_reports().await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let b = books(&mut tx, company).await;
    let equity = account(&mut tx, company, "301900", "equity").await;
    draft_entry(&mut tx, &b, equity).await;
    posted_entry(&mut tx, &b, b.bank, equity, None, "100", d(2024, 1, 31)).await;
    posted_entry(&mut tx, &b, b.bank, equity, None, "25", d(2024, 2, 29)).await;
    let bs = xml_id(&mut tx, "account_reporting", "report_balance_sheet").await;
    let tb = xml_id(&mut tx, "account_reporting", "report_ledger_trial_balance").await;
    let admin = xml_id(&mut tx, "base", "group_system").await;
    user(&mut tx, "htap.admin", company, &[admin]).await;
    let group = xml_id(&mut tx, "account", "group_account_readonly").await;
    let reader = user(&mut tx, "htap.reader", company, &[group]).await;
    let outsider = user(&mut tx, "htap.outsider", company, &[]).await;
    tx.install_audit_schema().await.unwrap();
    tx.commit().await.unwrap();
    let orm = policy_orm(&db, &orm).await;
    let mut tx = orm
        .begin_opts(
            BeginOptions::new(erp_orm::UserId::new(reader).unwrap())
                .read_only("reporting.report.erp_report_lines"),
        )
        .await
        .unwrap();
    let env = tx.env();
    tx.capture_statements(true);
    pivot(&mut tx).await;
    assert!(projected(&tx));
    tx.capture_statements(true);
    invoice_pivot(&mut tx, "draft").await;
    assert!(!projected(&tx));
    check_report_paths(&mut tx, company, tb).await;
    tx.capture_statements(true);
    let sheet = erp_addon_reporting::runtime::report_lines(
        &env,
        &mut tx,
        &json!({"report":bs,"companies":[company],"date":{"preset":"custom","to":"2024-02-29"}}),
    )
    .await
    .unwrap();
    assert!(projected(&tx));
    tx.capture_statements(false);
    let assets = sheet["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "Assets")
        .unwrap();
    assert_eq!(
        num(assets["cells"][0]["value"].as_str().unwrap()),
        num("125")
    );
    tx.capture_statements(true);
    let trial = erp_addon_reporting::runtime::report_lines(&env, &mut tx,
        &json!({"report":tb,"companies":[company],"date":{"preset":"custom","from":"2024-02-01","to":"2024-02-29"}})
    ).await.unwrap();
    assert!(projected(&tx));
    tx.capture_statements(false);
    let total = trial["lines"].as_array().unwrap().last().unwrap();
    assert_eq!(total["kind"], "total");
    for index in [1, 2] {
        assert_eq!(
            num(total["cells"][index]["value"].as_str().unwrap()),
            num("25")
        );
    }
    let original_jit: String = tx
        .query("SELECT current_setting('jit')", &[])
        .await
        .unwrap()[0]
        .get(0);
    for reject in [false, true] {
        let result = erp_addon_reporting::storage::read(&env, &mut tx, async |tx| {
            let rows = tx
                .query(
                    "SELECT 1 WHERE current_setting('jit') = 'off' AND 'account_move'::regclass = 'erp_htap.account_move'::regclass
                AND 'account_move_line'::regclass = 'erp_htap.account_move_line'::regclass",
                    &[],
                )
                .await?;
            assert_eq!(rows.len(), 1);
            if reject {
                return Err(Error::validation("report rejected"));
            }
            Ok(())
        })
        .await;
        assert_eq!(result.is_err(), reject);
        let restored_jit: String = tx
            .query("SELECT current_setting('jit')", &[])
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(original_jit, restored_jit);
        assert_eq!(tx.query("SELECT 1 WHERE 'account_move_line'::regclass = 'public.account_move_line'::regclass", &[]).await.unwrap().len(), 1);
    }
    assert!(
        tx.query("SELECT set_config('search_path','public',false)", &[])
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    drop(tx);
    drop(env);
    let mut tx = orm
        .begin(erp_orm::UserId::new(outsider).unwrap())
        .await
        .unwrap();
    tx.capture_statements(true);
    let result = runtime::report_lines(&tx.env(), &mut tx, &sheet["options"]).await;
    assert_eq!(result.unwrap_err().kind(), erp_sdk::ErrorKind::Access);
    assert!(!projected(&tx), "admit the viewer before selecting storage");
    tx.rollback().await.unwrap();
    drop(tx);
    drop(orm);
    db.cleanup().await.unwrap();
}

async fn pivot(tx: &mut Transaction) -> Vec<Vec<Value>> {
    invoice_pivot(tx, "posted").await
}

async fn invoice_pivot(tx: &mut Transaction, state: &str) -> Vec<Vec<Value>> {
    let domain = Domain::from_json(&json!([
        [
            "move_type",
            "in",
            [
                "out_invoice",
                "out_refund",
                "in_invoice",
                "in_refund",
                "out_receipt",
                "in_receipt"
            ]
        ],
        ["state", "=", state]
    ]))
    .unwrap();
    tx.env()
        .records("account.move")
        .unwrap()
        .formatted_read_grouping_sets(
            tx,
            erp_sdk::web::FormattedReadGroupingSets {
                domain,
                grouping_sets: vec![
                    vec![],
                    vec!["partner_id".into()],
                    vec!["move_type".into()],
                    vec!["partner_id".into(), "move_type".into()],
                ],
                aggregates: [
                    "amount_untaxed:sum",
                    "amount_tax:sum",
                    "amount_total:sum",
                    "amount_residual:sum",
                    "__count",
                ]
                .map(String::from)
                .to_vec(),
                order: None,
            },
        )
        .await
        .unwrap()
}

#[path = "htap/benchmark.rs"]
mod benchmark;
