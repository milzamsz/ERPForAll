// SPDX-License-Identifier: MIT OR Apache-2.0
//! Full accounting evidence for a linked requisition, order, vendor bill and credit note.
use super::{create, installed, run};
use erp_sdk::prelude::*;
use erp_sdk::{Context, SUPERUSER_ID};

pub(super) async fn set_finance_features(tx: &mut Transaction, enabled: bool) {
    let env = tx.env();
    for group in [
        erp_addon_account::COST_CENTER_GROUP,
        erp_addon_account::ASSET_CIP_GROUP,
        erp_addon_account::BUDGET_AVC_GROUP,
    ] {
        erp_addon_base::ir_config_setting::toggle_group(&env, tx, group, enabled)
            .await
            .unwrap();
    }
}

async fn assigned(tx: &mut Transaction, lines: &[(i64, Decimal)], expected: (i64, i64, i64)) {
    for &(budget_line, share) in lines {
        let rows = tx.query("SELECT reserved_amount,committed_amount,practical_amount FROM account_budget_line WHERE id=$1", &[&budget_line]).await.unwrap();
        let actual: (Decimal, Decimal, Decimal) = (rows[0].get(0), rows[0].get(1), rows[0].get(2));
        assert_eq!(
            actual,
            (
                Decimal::from(expected.0) * share,
                Decimal::from(expected.1) * share,
                Decimal::from(expected.2) * share
            ),
            "budget line {budget_line}"
        );
    }
}

pub(super) async fn document(
    tx: &mut Transaction,
    records: &Records,
    method: &'static str,
    model: &str,
) -> Records {
    let Value::Json(action) = records.call::<(), Value>(tx, method, ()).await.unwrap() else {
        panic!("expected document action for {method}")
    };
    assert_eq!(action["res_model"], model);
    records
        .env()
        .records(model)
        .unwrap()
        .browse([action["res_id"].as_i64().unwrap()])
        .unwrap()
}

/// The same domain feeds the on-screen grouping, its drill and the native journal list export.
async fn check_journal_groups(
    tx: &mut Transaction,
    bill: &Records,
    expense: i64,
    department: i64,
    value: i64,
    item: i64,
    native: bool,
) {
    use serde_json::json;
    let items = bill.env().records("account.move.line").unwrap();
    let base = json!([
        ["move_id", "=", bill.ids()[0]],
        ["account_id", "=", expense]
    ]);
    let Value::Json(result) = items
        .call::<_, Value>(
            tx,
            "ledger_dimension_groups",
            (base.to_string(), department),
        )
        .await
        .unwrap()
    else {
        panic!("Expected a Journal Items summary")
    };
    let groups = result["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    let group = &groups[0];
    let id = group["id"].as_i64().unwrap();
    assert_eq!(id, if native { value } else { 0 });
    assert_eq!(
        group["debit"].as_str().unwrap().parse::<Decimal>().unwrap(),
        240.into()
    );
    let mut drill = result["domain"].as_array().unwrap().clone();
    drill.push(if native {
        json!([
            "dimension_set_id",
            "any",
            [[
                "member_ids",
                "any",
                [["plan_id", "=", department], ["account_id", "=", id]]
            ]]
        ])
    } else {
        json!([
            "dimension_set_id",
            "not any",
            [["member_ids", "any", [["plan_id", "=", department]]]]
        ])
    });
    let selected = items
        .search(tx, &Domain::from_json(&json!(drill)).unwrap())
        .await
        .unwrap();
    assert_eq!(selected.len(), if native { 2 } else { 1 });
    assert_eq!(group["count"].as_u64().unwrap(), selected.len() as u64);
    assert_eq!(selected.ids().contains(&item), !native);
    let journal = bill.related(tx, "posting_line_ids").await.unwrap().ids();
    assert_eq!(journal.contains(&item), !native);
    assert!(selected.ids().iter().all(|id| journal.contains(id)));
    let labels = selected.cells(tx, "ledger_dimension_label").await.unwrap();
    for cell in labels {
        let Cell::Str(label) = cell else {
            panic!("Expected an exportable dimension label")
        };
        if native {
            assert!(label.contains("Workshop"));
        } else {
            assert_eq!(label.as_ref(), "No ledger dimensions");
        }
    }
}

#[test]
fn partial_invoice_post_reset_repost_credit_and_order_edit_keep_the_source_amounts_distinct() {
    procurement_to_ledger(false, false);
}

#[test]
fn parallel_department_and_project_follow_requisition_through_budget_bill_and_credit() {
    procurement_to_ledger(true, false);
}

#[test]
fn posted_dimension_sets_keep_partial_billing_and_budget_commitments_once() {
    procurement_to_ledger(true, true);
}

#[test]
fn finance_reader_opens_the_operational_and_capital_analytic_forms() {
    run(async {
        let (db, orm, reader) = installed().await;
        let mut setup = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let env = setup.env();
        let company = setup.query("SELECT res_id::int8 FROM ir_model_data WHERE module='base' AND name='main_company'", &[]).await.unwrap()[0].get::<_, i64>(0);
        let internal = setup
            .query(
                "SELECT res_id::int8 FROM ir_model_data WHERE module='base' AND name='group_user'",
                &[],
            )
            .await
            .unwrap()[0]
            .get::<_, i64>(0);
        let user = create(
            &mut setup,
            &env,
            "res.users",
            RawVals::new()
                .set_cell("name", Cell::Str("Internal employee".into()))
                .set_cell("login", Cell::Str("form-coverage-employee".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_commands(
                    "company_ids",
                    [Command::set([RecId::from_real(company).unwrap()])],
                )
                .set_commands(
                    "group_ids",
                    [Command::set([RecId::from_real(internal).unwrap()])],
                ),
        )
        .await;
        let employee = erp_sdk::UserId::new(user.ids()[0]).unwrap();
        setup.commit().await.unwrap();
        drop(setup);

        let operational = [
            ("purchase.request.line", "analytic_distribution"),
            ("purchase.order.line", "analytic_distribution"),
            ("sale.order.line", "analytic_distribution"),
        ];
        let capital = [
            ("account.budget.line", "dimension_account_ids"),
            ("account.asset", "analytic_distribution"),
            ("account.asset.settlement.rule", "analytic_distribution"),
            ("account.asset.settlement", "component_ids"),
        ];
        for enabled in [false, true, false] {
            let mut settings = erp_testkit::begin_audited_fixture_with(
                &orm,
                erp_orm::BeginOptions::new(reader).context(Context::new().with_company_id(company)),
            )
            .await
            .unwrap();
            set_finance_features(&mut settings, enabled).await;
            settings.commit().await.unwrap();
            drop(settings);

            let mut view_tx = orm
                .begin_with(reader, Context::new().with_company_id(company))
                .await
                .unwrap();
            let env = view_tx.env();
            assert_eq!(
                view_tx
                    .has_group(&env, erp_addon_account::COST_CENTER_GROUP)
                    .await
                    .unwrap(),
                enabled
            );
            for &(model, field) in operational.iter().chain(capital.iter().filter(|_| enabled)) {
                let form = vec![Value::list([Value::False, Value::str("form")])];
                let Value::Json(compiled) = env
                    .records(model)
                    .unwrap()
                    .call(
                        &mut view_tx,
                        "get_views",
                        (form, 1_u64, None::<erp_fields::ValueMap>),
                    )
                    .await
                    .unwrap_or_else(|err| panic!("get_views {model}: {err}"))
                else {
                    panic!("{model} must return a compiled form");
                };
                let visible = compiled["views"].as_array().unwrap().iter().any(|view| {
                    view["nodes"].as_array().unwrap().iter().any(|node| {
                        node["kind"] == "field"
                            && node["field"]["model"] == model
                            && node["field"]["name"] == field
                    })
                });
                assert_eq!(
                    visible, enabled,
                    "{model}.{field} with finance features enabled={enabled}"
                );
            }
            view_tx.rollback().await.unwrap();
            drop(view_tx);

            let mut employee_tx = orm
                .begin_with(employee, Context::new().with_company_id(company))
                .await
                .unwrap();
            let employee_env = employee_tx.env();
            assert_eq!(
                employee_env
                    .records("account.asset")
                    .unwrap()
                    .check_access(&mut employee_tx, erp_sdk::Operation::Read)
                    .await
                    .unwrap_err()
                    .kind(),
                erp_fields::ErrorKind::Access
            );
            assert_eq!(
                erp_addon_base::ir_config_setting::toggle_group(
                    &employee_env,
                    &mut employee_tx,
                    erp_addon_account::COST_CENTER_GROUP,
                    !enabled
                )
                .await
                .unwrap_err()
                .kind(),
                erp_fields::ErrorKind::Access
            );
            employee_tx.rollback().await.unwrap();
            drop(employee_tx);
        }
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

async fn check_budget_projection(
    tx: &mut Transaction,
    bill: &Records,
    monitored: &[(i64, Decimal)],
    change: i64,
    open: i64,
) {
    let Value::Json(preview) = bill
        .call::<_, Value>(tx, "preview_budget_impact", ())
        .await
        .unwrap()
    else {
        panic!("Expected budget preview")
    };
    let rows = preview["rows"].as_array().unwrap();
    assert_eq!(rows.len(), monitored.len());
    for &(line, share) in monitored {
        let row = rows.iter().find(|r| r["line_id"] == line).unwrap();
        let amount = |field: &str| row[field].as_str().unwrap().parse::<Decimal>().unwrap();
        assert_eq!(amount("actual_change"), Decimal::from(change) * share);
        assert_eq!(amount("commitment_change"), -Decimal::from(change) * share);
        assert_eq!(amount("projected_committed"), Decimal::from(open) * share);
        assert_eq!(amount("change"), Decimal::ZERO);
    }
}

fn procurement_to_ledger(parallel: bool, native: bool) {
    run(async move {
        let (_db, orm, _) = installed().await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let company:i64=tx.query("SELECT res_id::int8 FROM ir_model_data WHERE module='base' AND name='main_company'",&[]).await.unwrap()[0].get(0);
        set_finance_features(&mut tx, true).await;
        let env = tx.env().with_company(company).unwrap();
        let today = erp_addon_base::company_calendar::business_date(&mut tx, company)
            .await
            .unwrap();
        let unit:i64=tx.query("SELECT res_id::int8 FROM ir_model_data WHERE module='uom' AND name='product_uom_unit'",&[]).await.unwrap()[0].get(0);
        let text = |s: &str| Cell::Str(s.into());
        let dec = |n: i64| Cell::Decimal(n.into());
        let mut expense = 0;
        for (code, kind) in [("PR2100", "liability_payable"), ("PR6100", "expense")] {
            let acc = create(
                &mut tx,
                &env,
                "account.account",
                RawVals::new()
                    .set_cell("name", text(code))
                    .set_cell("code", text(code))
                    .set_cell("account_type", text(kind)),
            )
            .await;
            if kind == "expense" {
                expense = acc.ids()[0];
            }
        }
        let _journal = create(
            &mut tx,
            &env,
            "account.journal",
            RawVals::new()
                .set_cell("name", text("Procurement bills"))
                .set_cell("code", text("PRB"))
                .set_cell("type", text("purchase"))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("default_account_id", Cell::Id(expense)),
        )
        .await;
        env.records("res.company")
            .unwrap()
            .browse([company])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("allow_posted_reset", Cell::Bool(true))
                    .set_cell("native_bill_dimensions", Cell::Bool(native)),
            )
            .await
            .unwrap();
        let vendor = create(
            &mut tx,
            &env,
            "res.partner",
            RawVals::new().set_cell("name", text("Budget supplier")),
        )
        .await;
        let service = create(
            &mut tx,
            &env,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Budgeted service"))
                .set_cell("type", text("service"))
                .set_cell("uom_id", Cell::Id(unit)),
        )
        .await;
        let plan = create(
            &mut tx,
            &env,
            "account.analytic.plan",
            RawVals::new().set_cell("name", text("Departments")),
        )
        .await;
        let center = create(
            &mut tx,
            &env,
            "account.analytic.account",
            RawVals::new()
                .set_cell("name", text("Workshop"))
                .set_cell("code", text("PRCC"))
                .set_cell("plan_id", Cell::Id(plan.ids()[0]))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await;
        let project = create(
            &mut tx,
            &env,
            "account.analytic.plan",
            RawVals::new().set_cell("name", text("Contract projects")),
        )
        .await;
        let assignment = create(
            &mut tx,
            &env,
            "account.analytic.account",
            RawVals::new()
                .set_cell("name", text("Workshop installation"))
                .set_cell("plan_id", Cell::Id(project.ids()[0]))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await;
        let c = center.ids()[0];
        let a = assignment.ids()[0];
        let key = format!("{},{}", c.min(a), c.max(a));
        let distribution = if parallel {
            let other = create(
                &mut tx,
                &env,
                "account.analytic.account",
                RawVals::new()
                    .set_cell("name", text("Workshop maintenance"))
                    .set_cell("plan_id", Cell::Id(project.ids()[0]))
                    .set_cell("company_id", Cell::Id(company)),
            )
            .await
            .ids()[0];
            let second_key = format!("{},{}", c.min(other), c.max(other));
            Cell::Json(Arc::new(serde_json::json!({(key):60,(second_key):40})))
        } else {
            Cell::Null
        };
        let budget = create(
            &mut tx,
            &env,
            "account.budget",
            RawVals::new()
                .set_cell("name", text("Workshop operations"))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("date_from", Cell::Date(Date::from_ymd(2000, 1, 1).unwrap()))
                .set_cell("date_to", Cell::Date(Date::from_ymd(2099, 12, 31).unwrap())),
        )
        .await;
        let budget_line = create(
            &mut tx,
            &env,
            "account.budget.line",
            RawVals::new()
                .set_cell("name", text("Service charges"))
                .set_cell("budget_id", Cell::Id(budget.ids()[0]))
                .set_cell(
                    "account_id",
                    if parallel {
                        Cell::Null
                    } else {
                        Cell::Id(expense)
                    },
                )
                .set_cell("analytic_account_id", Cell::Id(center.ids()[0]))
                .set_cell("date_from", Cell::Date(Date::from_ymd(2000, 1, 1).unwrap()))
                .set_cell("date_to", Cell::Date(Date::from_ymd(2099, 12, 31).unwrap()))
                .set_cell("planned_amount", dec(2000)),
        )
        .await
        .ids()[0];
        let mut monitored = vec![(budget_line, Decimal::ONE)];
        if parallel {
            let project_budget = create(
                &mut tx,
                &env,
                "account.budget.line",
                RawVals::new()
                    .set_cell("name", text("Installation allocation"))
                    .set_cell("budget_id", Cell::Id(budget.ids()[0]))
                    .set_cell("analytic_account_id", Cell::Id(a))
                    .set_cell("date_from", Cell::Date(Date::from_ymd(2000, 1, 1).unwrap()))
                    .set_cell("date_to", Cell::Date(Date::from_ymd(2099, 12, 31).unwrap()))
                    .set_cell("planned_amount", dec(1200)),
            )
            .await;
            monitored.push((project_budget.ids()[0], Decimal::new(6, 1)));
        }
        budget
            .call::<(), ()>(&mut tx, "action_budget_validate", ())
            .await
            .unwrap();
        let request = create(
            &mut tx,
            &env,
            "purchase.request",
            RawVals::new().set_cell("vendor_id", Cell::Id(vendor.ids()[0])),
        )
        .await;
        let requested_line = create(
            &mut tx,
            &env,
            "purchase.request.line",
            RawVals::new()
                .set_cell("request_id", Cell::Id(request.ids()[0]))
                .set_cell("budget_line_id", Cell::Id(budget_line))
                .set_cell("product_id", Cell::Id(service.ids()[0]))
                .set_cell("analytic_distribution", distribution.clone())
                .set_cell(
                    "analytic_account_id",
                    if parallel { Cell::Null } else { Cell::Id(c) },
                )
                .set_cell("price_unit", dec(100))
                .set_cell("product_qty", dec(10)),
        )
        .await;
        set_finance_features(&mut tx, false).await;
        let (field, replacement) = if parallel {
            (
                "analytic_distribution",
                Cell::Json(Arc::new(serde_json::json!({(a.to_string()):100}))),
            )
        } else {
            ("analytic_account_id", Cell::Id(a))
        };
        let original = requested_line.cell(&mut tx, field).await.unwrap();
        let err = tx
            .savepoint(async |tx| {
                requested_line
                    .write(tx, RawVals::new().set_cell(field, replacement))
                    .await
            })
            .await
            .unwrap_err();
        assert!(err.message().contains("Controlling"), "{err}");
        // Ordinary edits still work on a request that predates deactivation.
        requested_line
            .write(&mut tx, RawVals::new().set_cell("price_unit", dec(100)))
            .await
            .unwrap();
        assert_eq!(requested_line.cell(&mut tx, field).await.unwrap(), original);
        requested_line
            .write(&mut tx, RawVals::new().set_cell(field, Cell::Null))
            .await
            .unwrap();
        set_finance_features(&mut tx, true).await;
        // Selecting a budget does not waive its dimensions. A failed approval
        // must leave the request editable and the budget untouched.
        let mismatch = tx
            .savepoint(async |tx| {
                request.call::<(), ()>(tx, "action_submit", ()).await?;
                request.call::<(), Value>(tx, "action_approve", ()).await
            })
            .await
            .unwrap_err();
        assert!(
            mismatch
                .message()
                .contains("selected budget line did not reserve funds"),
            "{mismatch}"
        );
        assigned(&mut tx, &monitored, (0, 0, 0)).await;
        requested_line
            .write(&mut tx, RawVals::new().set_cell(field, original))
            .await
            .unwrap();
        request
            .call::<(), ()>(&mut tx, "action_submit", ())
            .await
            .unwrap();
        request
            .call::<(), Value>(&mut tx, "action_approve", ())
            .await
            .unwrap();
        assigned(&mut tx, &monitored, (1000, 0, 0)).await;
        let wizard = document(
            &mut tx,
            &request,
            "action_create_rfq",
            "purchase.request.rfq",
        )
        .await;
        let po = document(&mut tx, &wizard, "action_confirm", "purchase.order").await;
        let po_line_id: i64 = tx
            .query(
                "SELECT id FROM purchase_order_line WHERE order_id=$1",
                &[&po.ids()[0]],
            )
            .await
            .unwrap()[0]
            .get(0);
        let purchase_lines = env.records("purchase.order.line").unwrap();
        let layout = purchase_lines
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("order_id", Cell::Id(po.ids()[0]))
                        .set_cell("display_type", text("line_section"))
                        .set_cell("sequence", Cell::Int(1))
                        .set_cell("name", text("Workshop materials")),
                    RawVals::new()
                        .set_cell("order_id", Cell::Id(po.ids()[0]))
                        .set_cell("display_type", text("line_note"))
                        .set_cell("sequence", Cell::Int(20))
                        .set_cell("name", text("Include the packing list")),
                ],
            )
            .await
            .unwrap();
        assert_eq!(
            purchase_lines
                .search(&mut tx, &Domain::field("order_id").unwrap().eq(po.ids()[0]))
                .await
                .unwrap()
                .ids(),
            [layout.ids()[0], po_line_id, layout.ids()[1]]
        );
        assert_eq!(
            layout.cells(&mut tx, "qty_received_method").await.unwrap(),
            vec![Cell::Null; 2]
        );
        for field in ["product_qty", "price_total", "qty_received", "qty_invoiced"] {
            assert_eq!(
                layout.cells(&mut tx, field).await.unwrap(),
                vec![Cell::Decimal(Decimal::ZERO); 2],
                "{field}"
            );
        }
        let attempt = tx
            .savepoint(async |tx| {
                layout
                    .write(
                        tx,
                        RawVals::new().set_cell("product_qty", Cell::Decimal(Decimal::ONE)),
                    )
                    .await
            })
            .await;
        assert!(attempt.is_err(), "a note cannot purchase one unit");
        let po_line = env
            .records("purchase.order.line")
            .unwrap()
            .browse([po_line_id])
            .unwrap();
        assert_eq!(
            po_line
                .cell(&mut tx, "analytic_distribution")
                .await
                .unwrap(),
            distribution
        );
        if parallel {
            let error = tx
                .savepoint(async |tx| {
                    po_line
                        .write(
                            tx,
                            RawVals::new()
                                .set_cell("analytic_distribution", Cell::Null)
                                .set_cell("analytic_account_id", Cell::Id(c)),
                        )
                        .await?;
                    po.call::<(), ()>(tx, "button_confirm", ()).await
                })
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("must match the approved purchase request"),
                "{error}"
            );
        }
        po_line
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("product_qty", dec(4))
                    .set_cell("price_unit", dec(120)),
            )
            .await
            .unwrap();
        po.call::<(), ()>(&mut tx, "button_confirm", ())
            .await
            .unwrap();
        assigned(&mut tx, &monitored, (600, 480, 0)).await;
        let bill = document(&mut tx, &po, "action_create_vendor_bill", "account.move").await;
        let item:i64=tx.query("SELECT bill_line_id::int8 FROM purchase_direct_bill_line WHERE purchase_line_id=$1 AND bill_id=$2",&[&po_line_id,&bill.ids()[0]]).await.unwrap()[0].get(0);
        assert_eq!(
            bill.related(&mut tx, "invoice_line_ids")
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            layout.cells(&mut tx, "qty_to_invoice").await.unwrap(),
            vec![Cell::Decimal(Decimal::ZERO); 2]
        );
        let billed = env
            .records("account.move.line")
            .unwrap()
            .browse([item])
            .unwrap();
        assert_eq!(
            billed.cell(&mut tx, "analytic_distribution").await.unwrap(),
            distribution
        );
        billed
            .write(&mut tx, RawVals::new().set_cell("quantity", dec(2)))
            .await
            .unwrap();
        bill.write(
            &mut tx,
            RawVals::new().set_cell("invoice_date", Cell::Date(today)),
        )
        .await
        .unwrap();
        if native {
            let Value::Json(preview) = bill
                .call::<_, Value>(&mut tx, "preview_bill_journal", ())
                .await
                .unwrap()
            else {
                panic!("expected preview")
            };
            let rows = preview["rows"].as_array().unwrap();
            let as_money = |r: &serde_json::Value, field: &str| {
                r[field].as_str().unwrap().parse::<Decimal>().unwrap()
            };
            assert_eq!(as_money(&preview, "total_debit"), Decimal::from(240));
            assert_eq!(as_money(&preview, "total_credit"), Decimal::from(240));
            assert_eq!(as_money(&preview, "difference"), Decimal::ZERO);
            let mut splits: Vec<_> = rows
                .iter()
                .filter(|r| r["dimensions"] != "")
                .map(|r| as_money(r, "debit"))
                .collect();
            splits.sort_unstable();
            assert_eq!(splits, [Decimal::from(96), Decimal::from(144)]);
            assert_eq!(
                rows.iter().map(|r| as_money(r, "credit")).sum::<Decimal>(),
                Decimal::from(240)
            );
            assert_eq!(
                tx.query(
                    "SELECT count(*) FROM account_move_line WHERE bill_source_line_id=$1",
                    &[&item]
                )
                .await
                .unwrap()[0]
                    .get::<_, i64>(0),
                0
            );
        }
        if !parallel {
            let internal: i64 = tx
                .query(
                    "SELECT res_id FROM ir_model_data WHERE module='base' AND name='group_user'",
                    &[],
                )
                .await
                .unwrap()[0]
                .get(0);
            let employee = create(
                &mut tx,
                &env,
                "res.users",
                RawVals::new()
                    .set_cell("name", text("Internal user"))
                    .set_cell("login", text("budget-preview-employee"))
                    .set_cell("company_id", Cell::Id(company))
                    .set_commands(
                        "company_ids",
                        [Command::set([RecId::from_real(company).unwrap()])],
                    )
                    .set_commands(
                        "group_ids",
                        [Command::set([RecId::from_real(internal).unwrap()])],
                    ),
            )
            .await;
            let denied = bill
                .with_user(employee.ids()[0])
                .call::<_, Value>(&mut tx, "preview_budget_impact", ())
                .await
                .unwrap_err();
            assert_eq!(denied.kind(), erp_fields::ErrorKind::Access);
        }
        check_budget_projection(&mut tx, &bill, &monitored, 240, 240).await;
        assigned(&mut tx, &monitored, (600, 480, 0)).await;
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assigned(&mut tx, &monitored, (600, 240, 240)).await;
        check_journal_groups(&mut tx, &bill, expense, plan.ids()[0], c, item, native).await;
        if native {
            let lines = tx
                .query(
                    "SELECT l.bill_commercial_only,l.balance,l.quantity,
                    (SELECT count(*) FROM purchase_direct_bill_line s WHERE s.bill_line_id=l.id)
                 FROM account_move_line l WHERE l.id=$1",
                    &[&item],
                )
                .await
                .unwrap();
            assert!(lines[0].get::<_, bool>(0));
            assert_eq!(lines[0].get::<_, Decimal>(1), Decimal::ZERO);
            assert_eq!(lines[0].get::<_, Decimal>(2), Decimal::from(2));
            assert_eq!(lines[0].get::<_, i64>(3), 1);
            let posted=tx.query("SELECT balance, (SELECT count(*) FROM account_dimension_member WHERE set_id=l.dimension_set_id)
                FROM account_move_line l WHERE bill_source_line_id=$1 ORDER BY balance", &[&item]).await.unwrap();
            assert_eq!(
                posted
                    .iter()
                    .map(|r| (r.get(0), r.get(1)))
                    .collect::<Vec<(Decimal, i64)>>(),
                [(Decimal::from(96), 2), (Decimal::from(144), 2)]
            );
        }
        let rows = tx.query("SELECT a.amount, (SELECT COUNT(*) FROM account_analytic_line_dimension d WHERE d.line_id=a.id)
            FROM account_analytic_line a JOIN account_move_line l ON l.id=a.move_line_id WHERE a.active AND (l.id=$1 OR l.bill_source_line_id=$1) ORDER BY a.amount", &[&item]).await.unwrap();
        let facts: Vec<(Decimal, i64)> = rows.iter().map(|row| (row.get(0), row.get(1))).collect();
        if parallel {
            assert_eq!(facts, [(Decimal::from(-144), 2), (Decimal::from(-96), 2)]);
        } else {
            assert_eq!(facts, [(Decimal::from(-240), 1)]);
        }
        bill.call::<(), ()>(&mut tx, "button_draft", ())
            .await
            .unwrap();
        assigned(&mut tx, &monitored, (600, 480, 0)).await;
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        po_line
            .write(&mut tx, RawVals::new().set_cell("product_qty", dec(5)))
            .await
            .unwrap();
        assigned(&mut tx, &monitored, (500, 360, 240)).await;
        let Value::Map(action) = bill
            .call::<(), Value>(&mut tx, "action_reverse", ())
            .await
            .unwrap()
        else {
            panic!("Expected credit note window action");
        };
        let Some(Value::Int(reverse_id)) = action.get("res_id") else {
            panic!("Expected credit note ID");
        };
        let reverse_id = *reverse_id;
        let credit = env
            .records("account.move")
            .unwrap()
            .browse([reverse_id])
            .unwrap();
        check_budget_projection(&mut tx, &credit, &monitored, -240, 600).await;
        assigned(&mut tx, &monitored, (500, 360, 240)).await;
        credit
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assigned(&mut tx, &monitored, (500, 600, 0)).await;
        if native {
            let totals=tx.query("SELECT l.dimension_set_id,SUM(l.balance),COUNT(*)
                FROM account_move_line l WHERE l.move_id=ANY($1::bigint[]) AND l.dimension_set_id IS NOT NULL
                GROUP BY l.dimension_set_id", &[&vec![bill.ids()[0],reverse_id]]).await.unwrap();
            assert_eq!(totals.len(), 2);
            for r in totals {
                assert_eq!(r.get::<_, Decimal>(1), Decimal::ZERO);
                assert_eq!(r.get::<_, i64>(2), 2);
            }
        }
        tx.rollback().await.unwrap();
    });
}
