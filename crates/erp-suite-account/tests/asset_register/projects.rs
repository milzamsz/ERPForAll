// SPDX-License-Identifier: MIT OR Apache-2.0
//! Projects under construction: which cost they collect, and how it leaves them.
use super::*;
use erp_sdk::{ValueMap, web::Spec};

/// The status, the cost and the open cost of a project.
async fn cost(tx: &mut Transaction, project: &Records) -> (String, Decimal, Decimal) {
    tx.invalidate_model("account.asset", None).await.unwrap();
    (
        string(project, tx, "state").await,
        decimal(project, tx, "cip_accumulated_amount").await,
        decimal(project, tx, "cip_unsettled_amount").await,
    )
}

fn model(tx: &Transaction, company: i64, name: &str) -> Records {
    tx.env()
        .with_company(company)
        .unwrap()
        .records(name)
        .unwrap()
}

/// A confirmed project whose cost goes to a new asset of `class`.
async fn project(
    tx: &mut Transaction,
    company: i64,
    l: &Ledger,
    name: &str,
    class: i64,
) -> (Records, Records) {
    let project = model(tx, company, "account.asset")
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("asset_type", text("cip"))
                    .set_cell("acquisition_date", Cell::Date(d(2024, 1, 1)))
                    .set_cell("journal_id", Cell::Id(l.journal))
                    .set_cell("account_asset_id", Cell::Id(l.cip))
                    .set_cell("company_id", Cell::Id(company)),
            ],
        )
        .await
        .unwrap();
    project
        .call::<(), ()>(tx, "action_validate", ())
        .await
        .unwrap();
    let rule = model(tx, company, "account.asset.settlement.rule")
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("asset_id", Cell::Id(project.int().unwrap()))
                    .set_cell("name", text(name))
                    .set_cell("receiver_type", text("new_asset"))
                    .set_cell("target_category_id", Cell::Id(class)),
            ],
        )
        .await
        .unwrap();
    (project, rule)
}

/// A draft settlement of everything open.
async fn settlement(tx: &mut Transaction, company: i64, project: &Records, date: Date) -> Records {
    model(tx, company, "account.asset.settlement")
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Capitalization"))
                    .set_cell("cip_asset_id", Cell::Id(project.int().unwrap()))
                    .set_cell("settlement_date", Cell::Date(date)),
            ],
        )
        .await
        .unwrap()
}

async fn settled(tx: &mut Transaction, company: i64, project: &Records, date: Date) -> Records {
    let settlement = settlement(tx, company, project, date).await;
    settlement
        .call::<(), ()>(tx, "action_post_settlement", ())
        .await
        .unwrap();
    settlement
}

/// The asset that a settlement of `project` created.
async fn created(tx: &mut Transaction, company: i64, project: &Records) -> Records {
    let id: i64 = tx
        .query(
            "SELECT id::int8 FROM account_asset WHERE source_cip_id = $1",
            &[&project.int().unwrap()],
        )
        .await
        .unwrap()[0]
        .get(0);
    model(tx, company, "account.asset").browse([id]).unwrap()
}

#[test]
fn a_settled_project_takes_the_costs_and_credits_that_come_later() {
    big_stack(later_costs);
}

async fn later_costs() {
    let fx = installed().await;
    let company = fx.company;
    let mut tx = erp_testkit::begin_audited_fixture(&fx.orm, SUPERUSER_ID)
        .await
        .unwrap();
    tx.execute(
        "UPDATE res_company SET allow_posted_reset = true WHERE id = $1",
        &[&company],
    )
    .await
    .unwrap();
    let l = ledger_accounts(&mut tx, company).await;
    let building = category(&mut tx, company, &l, "CLS-BLDG", "normal").await;
    let (hall, rule) = project(&mut tx, company, &l, "New hall", building).await;
    let hall_id = hall.int().unwrap();
    let book = async |tx: &mut Transaction, date: Date, value: &str| {
        let back = (-num(value)).to_string();
        let items = [(l.cip, value), (l.bank, back.as_str())];
        entry(tx, company, l.journal, date, &items, Some(hall_id), true).await
    };
    let is =
        |state: &str, collected: &str, open: &str| (state.to_owned(), num(collected), num(open));
    book(&mut tx, d(2024, 3, 10), "100").await;
    settled(&mut tx, company, &hall, d(2024, 4, 1)).await;
    let asset = created(&mut tx, company, &hall).await;
    assert_eq!(cost(&mut tx, &hall).await, is("settled", "100", "0"));

    // a late bill opens the project again, and taking it back settles the project again
    let late = book(&mut tx, d(2024, 5, 10), "20").await;
    assert_eq!(cost(&mut tx, &hall).await, is("cip", "120", "20"));
    late.call::<(), ()>(&mut tx, "button_draft", ())
        .await
        .unwrap();
    assert_eq!(cost(&mut tx, &hall).await, is("settled", "100", "0"));
    late.call::<(), ()>(&mut tx, "action_post", ())
        .await
        .unwrap();

    // from now on the project settles into the asset it created
    rule.write(
        &mut tx,
        RawVals::new()
            .set_cell("receiver_type", text("existing_asset"))
            .set_cell("target_asset_id", Cell::Id(asset.int().unwrap())),
    )
    .await
    .unwrap();
    let second = settlement(&mut tx, company, &hall, d(2024, 5, 31)).await;
    tx.commit().await.unwrap();
    drop(tx);

    // a cost that is posted while somebody settles is not left out: the settlement runs again
    let mut one = fx.orm.begin(SUPERUSER_ID).await.unwrap();
    let mut two = fx.orm.begin(SUPERUSER_ID).await.unwrap();
    two.query("SELECT 1 FROM account_asset", &[]).await.unwrap();
    book(&mut one, d(2024, 5, 20), "5").await;
    one.commit().await.unwrap();
    drop(one);
    let second_id = second.int().unwrap();
    let again = |tx: &Transaction| {
        model(tx, company, "account.asset.settlement")
            .browse([second_id])
            .unwrap()
    };
    let refused = again(&two)
        .call::<(), ()>(&mut two, "action_post_settlement", ())
        .await
        .unwrap_err();
    assert_eq!(refused.sqlstate(), Some("40001"), "{refused}");
    two.rollback().await.unwrap();
    drop(two);

    let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
    let again = again(&tx);
    let hall = model(&tx, company, "account.asset")
        .browse([hall_id])
        .unwrap();
    let asset = model(&tx, company, "account.asset")
        .browse([asset.int().unwrap()])
        .unwrap();
    again
        .call::<(), ()>(&mut tx, "action_post_settlement", ())
        .await
        .unwrap();
    assert_eq!(cost(&mut tx, &hall).await, is("settled", "125", "0"));
    // value of the asset, its board, the fixed assets of the ledger and the account of the project
    let books = async |tx: &mut Transaction| {
        let board = installments(tx, asset.int().unwrap()).await;
        (
            decimal(&asset, tx, "original_value").await,
            board.iter().map(|line| line.1).sum::<Decimal>(),
            balance_of(tx, l.fixed).await,
            balance_of(tx, l.cip).await,
        )
    };
    let both = |value: &str, open: &str| (num(value), num(value), num(value), num(open));
    assert_eq!(books(&mut tx).await, both("125", "0"));

    // a credit lowers the asset; it is settled in full and never makes a new asset
    book(&mut tx, d(2024, 6, 10), "-45").await;
    assert_eq!(cost(&mut tx, &hall).await, is("cip", "80", "-45"));
    assert_eq!(decimal(&hall, &mut tx, "value_residual").await, num("-45"));
    let credit = settlement(&mut tx, company, &hall, d(2024, 6, 30)).await;
    let rule = model(&tx, company, "account.asset.settlement.rule")
        .browse([rule.int().unwrap()])
        .unwrap();
    for (record, field, value, expected) in [
        (
            &credit,
            "settlement_mode",
            "partial",
            "Full Final Settlement",
        ),
        (
            &rule,
            "receiver_type",
            "new_asset",
            "cannot create a new asset",
        ),
    ] {
        let error = tx
            .savepoint(async |tx| {
                record
                    .write(tx, RawVals::new().set_cell(field, text(value)))
                    .await?;
                credit
                    .call::<(), ()>(tx, "action_post_settlement", ())
                    .await
            })
            .await
            .unwrap_err();
        assert!(error.message().contains(expected), "{error}");
    }
    credit
        .call::<(), ()>(&mut tx, "action_post_settlement", ())
        .await
        .unwrap();
    assert_eq!(cost(&mut tx, &hall).await, is("settled", "80", "0"));
    assert_eq!(books(&mut tx).await, both("80", "0"));
    credit
        .call::<(), ()>(&mut tx, "action_reverse_settlement", ())
        .await
        .unwrap();
    assert_eq!(cost(&mut tx, &hall).await, is("cip", "80", "-45"));
    assert_eq!(books(&mut tx).await, both("125", "-45"));

    // more than the asset has left is refused
    book(&mut tx, d(2024, 6, 11), "-90").await;
    let credit = settlement(&mut tx, company, &hall, d(2024, 6, 30)).await;
    let error = tx
        .savepoint(async |tx| {
            credit
                .call::<(), ()>(tx, "action_post_settlement", ())
                .await
        })
        .await
        .unwrap_err();
    assert!(error.message().contains("left to depreciate"), "{error}");
    assert_eq!(books(&mut tx).await, both("125", "-135"));

    // Retry the same settlement after the matching costs arrive. Its total now equals
    // the first credit, but the second credit and offsetting cost must also settle.
    book(&mut tx, d(2024, 6, 12), "90").await;
    credit
        .call::<(), ()>(&mut tx, "action_post_settlement", ())
        .await
        .unwrap();
    assert_eq!(books(&mut tx).await, both("80", "0"));
    let portions: i64 = tx
        .query(
            "SELECT COUNT(*) FROM account_asset_settlement_component WHERE settlement_id=$1",
            &[&credit.ids()[0]],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(portions, 3);
    credit
        .call::<(), ()>(&mut tx, "action_reverse_settlement", ())
        .await
        .unwrap();
    assert_eq!(books(&mut tx).await, both("125", "-45"));
    tx.rollback().await.unwrap();
}

#[test]
fn a_settlement_takes_the_costs_up_to_its_date() {
    big_stack(dated_settlement);
}

async fn dated_settlement() {
    let fx = installed().await;
    let company = fx.company;
    let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
    let l = ledger_accounts(&mut tx, company).await;
    let building = category(&mut tx, company, &l, "CLS-BLDG", "normal").await;
    let (hall, _) = project(&mut tx, company, &l, "New hall", building).await;
    for (date, value, back) in [
        (d(2024, 3, 10), "100", "-100"),
        (d(2024, 3, 12), "-10", "10"),
        (d(2024, 4, 10), "20", "-20"),
    ] {
        let items = [(l.cip, value), (l.bank, back)];
        let hall = Some(hall.int().unwrap());
        entry(&mut tx, company, l.journal, date, &items, hall, true).await;
    }
    let on_account = async |tx: &mut Transaction, to: Date| -> Decimal {
        tx.query(
            "SELECT COALESCE(sum(balance), 0) FROM account_move_line \
             WHERE parent_state = 'posted' AND account_id = $1 AND date <= $2",
            &[&l.cip, &to],
        )
        .await
        .unwrap()[0]
            .get(0)
    };

    let early = settlement(&mut tx, company, &hall, d(2024, 3, 9)).await;
    let error = tx
        .savepoint(async |tx| early.call::<(), ()>(tx, "action_post_settlement", ()).await)
        .await
        .unwrap_err();
    assert!(error.message().contains("up to 2024-03-09"), "{error}");

    // the books of March are closed without the cost of April
    let march = settled(&mut tx, company, &hall, d(2024, 3, 31)).await;
    assert_eq!(decimal(&march, &mut tx, "total_settled").await, num("90"));
    assert_eq!(
        on_account(&mut tx, d(2024, 3, 31)).await,
        Decimal::ZERO,
        "the account of the project at the end of March"
    );
    let open = ("cip".to_owned(), num("110"), num("20"));
    assert_eq!(cost(&mut tx, &hall).await, open);

    let april = settled(&mut tx, company, &hall, d(2024, 4, 30)).await;
    assert_eq!(decimal(&april, &mut tx, "total_settled").await, num("20"));
    let done = ("settled".to_owned(), num("110"), Decimal::ZERO);
    assert_eq!(cost(&mut tx, &hall).await, done);
    assert_eq!(on_account(&mut tx, d(2024, 4, 30)).await, Decimal::ZERO);
    tx.rollback().await.unwrap();
}

#[test]
fn the_lines_of_bills_and_entries_name_their_project() {
    big_stack(project_field);
}

async fn project_field() {
    let fx = installed().await;
    let company = fx.company;
    for enabled in [false, true] {
        let mut tx = erp_testkit::begin_audited_fixture(&fx.orm, SUPERUSER_ID)
            .await
            .unwrap();
        let env = tx.env();
        let group = erp_addon_account::ASSET_CIP_GROUP;
        erp_addon_base::ir_config_setting::toggle_group(&env, &mut tx, group, enabled)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
        for (name, kind) in [
            ("view_invoice_line_list", "list"),
            ("view_invoice_line_form", "form"),
            ("view_move_line_lines", "list"),
            ("view_move_line_form", "form"),
        ] {
            let view = xml_id(&mut tx, "account", name).await;
            let views = vec![Value::list([Value::Int(view), Value::str(kind)])];
            let Value::Json(compiled) = model(&tx, company, "account.move.line")
                .call::<_, Value>(&mut tx, "get_views", (views, 1_u64, None::<ValueMap>))
                .await
                .unwrap()
            else {
                panic!("{name} is compiled");
            };
            let nodes = compiled["views"][0]["nodes"].as_array().unwrap();
            let shown = nodes
                .iter()
                .any(|node| node["kind"] == "field" && node["field"]["name"] == "asset_id");
            assert_eq!(shown, enabled, "{name}");
        }
        tx.rollback().await.unwrap();
    }

    // choosing the project fills its account
    let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
    let l = ledger_accounts(&mut tx, company).await;
    let building = category(&mut tx, company, &l, "CLS-BLDG", "normal").await;
    let (hall, _) = project(&mut tx, company, &l, "New hall", building).await;
    let answer = model(&tx, company, "account.move.line")
        .onchange(
            &mut tx,
            ValueMap::from([
                ("asset_id".into(), Value::Int(hall.int().unwrap())),
                ("account_id".into(), Value::Int(l.bank)),
            ]),
            vec!["asset_id".into()],
            Spec::new().field("asset_id").field("account_id"),
        )
        .await
        .unwrap();
    let proposed = answer.dict().unwrap().get("value").unwrap();
    assert_eq!(
        proposed.dict().unwrap().get("account_id").unwrap(),
        Value::Int(l.cip)
    );
    tx.rollback().await.unwrap();
}

#[test]
fn tax_that_nobody_gives_back_is_cost_of_the_project() {
    big_stack(taxed_bill);
}

async fn taxed_bill() {
    let fx = installed().await;
    let company = fx.company;
    let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
    let l = ledger_accounts(&mut tx, company).await;
    let b = books(&mut tx, company).await;
    let building = category(&mut tx, company, &l, "CLS-BLDG", "normal").await;
    let input_tax = account(&mut tx, company, "115000", "asset_current").await;
    let country = xml_id(&mut tx, "base", "fr").await;
    let group = model(&tx, company, "account.tax.group")
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("VAT"))
                    .set_cell("country_id", Cell::Id(country)),
            ],
        )
        .await
        .unwrap()
        .int()
        .unwrap();
    let mut taxes = Vec::new();
    for (name, on) in [("Not recoverable", None), ("Recoverable", Some(input_tax))] {
        let tax = model(&tx, company, "account.tax")
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text(name))
                        .set_cell("type_tax_use", text("purchase"))
                        .set_cell("amount", Cell::Decimal(num("11")))
                        .set_cell("country_id", Cell::Id(country))
                        .set_cell("tax_group_id", Cell::Id(group)),
                ],
            )
            .await
            .unwrap();
        if let Some(on) = on {
            let shares = tax
                .related(&mut tx, "repartition_line_ids")
                .await
                .unwrap()
                .filtered_domain(
                    &mut tx,
                    &Domain::condition("repartition_type", Operator::Eq, "tax").unwrap(),
                )
                .await
                .unwrap();
            shares
                .write(&mut tx, RawVals::new().set_cell("account_id", Cell::Id(on)))
                .await
                .unwrap();
        }
        taxes.push(tax.int().unwrap());
    }
    let (hall, _) = project(&mut tx, company, &l, "New hall", building).await;
    let (yard, _) = project(&mut tx, company, &l, "Yard", building).await;
    let (hall_id, yard_id) = (hall.int().unwrap(), yard.int().unwrap());

    // both taxes on the first item, the one that stays on the second and on an ordinary expense
    let item = |project: Option<i64>, taxes: &[i64], price: &str| {
        Command::create(
            RawVals::new()
                .set_cell("name", text("Construction"))
                .set_cell("quantity", Cell::Decimal(num("1")))
                .set_cell("price_unit", Cell::Decimal(num(price)))
                .set_cell("account_id", Cell::Id(project.map_or(b.expense, |_| l.cip)))
                .set_cell("asset_id", project.map_or(Cell::Null, Cell::Id))
                .set_commands(
                    "tax_ids",
                    vec![Command::Set(taxes.iter().map(|id| rec(*id)).collect())],
                ),
        )
    };
    let bill = moves(&tx, company)
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", text("in_invoice"))
                    .set_cell("partner_id", Cell::Id(b.vendor))
                    .set_cell("invoice_date", Cell::Date(d(2024, 3, 10)))
                    .set_cell("date", Cell::Date(d(2024, 3, 10)))
                    .set_commands(
                        "invoice_line_ids",
                        vec![
                            item(Some(hall_id), &taxes, "100"),
                            item(None, &taxes[..1], "200"),
                            item(None, &taxes[..1], "400"),
                        ],
                    ),
            ],
        )
        .await
        .unwrap();
    // the project of an item can change while the bill is a draft
    let second = bill
        .related(&mut tx, "invoice_line_ids")
        .await
        .unwrap()
        .filtered_domain(
            &mut tx,
            &Domain::condition("price_unit", Operator::Eq, 200).unwrap(),
        )
        .await
        .unwrap();
    second
        .write(
            &mut tx,
            RawVals::new()
                .set_cell("account_id", Cell::Id(l.cip))
                .set_cell("asset_id", Cell::Id(yard_id)),
        )
        .await
        .unwrap();
    bill.call::<(), ()>(&mut tx, "action_post", ())
        .await
        .unwrap();

    let under_construction = |cost: &str| ("cip".to_owned(), num(cost), num(cost));
    assert_eq!(cost(&mut tx, &hall).await, under_construction("111"));
    assert_eq!(cost(&mut tx, &yard).await, under_construction("222"));
    assert_eq!(balance_of(&mut tx, l.cip).await, num("333"));
    assert_eq!(balance_of(&mut tx, input_tax).await, num("11"));
    assert_eq!(balance_of(&mut tx, b.expense).await, num("444"));

    // nothing stays behind on the account of the projects
    settled(&mut tx, company, &hall, d(2024, 4, 1)).await;
    assert_eq!(balance_of(&mut tx, l.cip).await, num("222"));
    let asset = created(&mut tx, company, &hall).await;
    assert_eq!(decimal(&asset, &mut tx, "original_value").await, num("111"));

    // the credit note takes the tax back with the cost
    let credit = model(&tx, company, "account.move.reversal")
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("move_id", Cell::Id(bill.int().unwrap()))
                    .set_cell("refund_method", text("cancel"))
                    .set_cell("date", Cell::Date(d(2024, 4, 5))),
            ],
        )
        .await
        .unwrap();
    credit
        .call::<_, Value>(&mut tx, "reverse_moves", ())
        .await
        .unwrap();
    let zero = Decimal::ZERO;
    assert_eq!(cost(&mut tx, &yard).await, ("cip".to_owned(), zero, zero));
    assert_eq!(
        cost(&mut tx, &hall).await,
        ("cip".to_owned(), zero, num("-111"))
    );
    assert_eq!(balance_of(&mut tx, l.cip).await, num("-111"));
    tx.rollback().await.unwrap();
}

#[test]
fn land_takes_project_costs_and_disposal_without_depreciation_accounts() {
    big_stack(land);
}

async fn land() {
    let fx = installed().await;
    let company = fx.company;
    let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
    let l = ledger_accounts(&mut tx, company).await;
    let class = category(&mut tx, company, &l, "LAND", "normal").await;
    model(&tx, company, "account.asset.category")
        .browse([class])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new()
                .set_cell("method", text("none"))
                .set_cell("account_depreciation_id", Cell::Null)
                .set_cell("account_depreciation_expense_id", Cell::Null)
                .set_cell("account_disposal_gain_loss_id", Cell::Id(l.expense)),
        )
        .await
        .unwrap();
    let (site, rule) = project(&mut tx, company, &l, "Site", class).await;
    rule.write(
        &mut tx,
        RawVals::new().set_cell("auto_confirm_asset", Cell::Bool(true)),
    )
    .await
    .unwrap();
    let site_id = site.int().unwrap();
    entry(
        &mut tx,
        company,
        l.journal,
        d(2024, 1, 1),
        &[(l.cip, "1000"), (l.bank, "-1000")],
        Some(site_id),
        true,
    )
    .await;
    settled(&mut tx, company, &site, d(2024, 1, 31)).await;
    let parcel = created(&mut tx, company, &site).await;
    let id = parcel.int().unwrap();
    assert_eq!(parcel.cell(&mut tx, "state").await.unwrap(), text("open"));
    assert_eq!(parcel.cell(&mut tx, "method").await.unwrap(), text("none"));
    rule.write(
        &mut tx,
        RawVals::new()
            .set_cell("receiver_type", text("existing_asset"))
            .set_cell("target_asset_id", Cell::Id(id)),
    )
    .await
    .unwrap();
    entry(
        &mut tx,
        company,
        l.journal,
        d(2024, 2, 1),
        &[(l.cip, "500"), (l.bank, "-500")],
        Some(site_id),
        true,
    )
    .await;
    settled(&mut tx, company, &site, d(2024, 2, 29)).await;
    assert_eq!(
        parcel.cell(&mut tx, "value_residual").await.unwrap(),
        Cell::Decimal(num("1500"))
    );
    assert!(
        parcel
            .related(&mut tx, "depreciation_line_ids")
            .await
            .unwrap()
            .is_empty()
    );
    let denied = tx
        .savepoint(async |tx| {
            parcel
                .call::<_, ()>(tx, "action_compute_depreciation_board", ())
                .await
        })
        .await
        .unwrap_err();
    assert!(denied.message().contains("No Depreciation"), "{denied}");
    tx.commit().await.unwrap();
    let (total, classes) = register(&fx, "2024-02-29").await;
    assert_eq!(total, classes);
    assert_eq!(total[3], num("1500"));
    let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
    let parcel = model(&tx, company, "account.asset").browse([id]).unwrap();
    parcel
        .write(
            &mut tx,
            RawVals::new().set_cell("disposal_date", Cell::Date(d(2024, 3, 1))),
        )
        .await
        .unwrap();
    parcel
        .call::<_, ()>(&mut tx, "action_dispose_asset", ())
        .await
        .unwrap();
    assert_eq!(balance_of(&mut tx, l.fixed).await, Decimal::ZERO);
    assert_eq!(balance_of(&mut tx, l.accum).await, Decimal::ZERO);
    assert_eq!(balance_of(&mut tx, l.expense).await, num("1500"));
    tx.commit().await.unwrap();
    let (january, _) = register(&fx, "2024-01-31").await;
    assert_eq!(
        january,
        [num("2000"), num("1000"), Decimal::ZERO, num("1000")]
    );
    let (february, _) = register(&fx, "2024-02-29").await;
    assert_eq!(february, total);
    assert_eq!(register(&fx, "2024-03-01").await.0[3], Decimal::ZERO);
    let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
    let parcel = model(&tx, company, "account.asset").browse([id]).unwrap();
    parcel
        .call::<_, ()>(&mut tx, "action_reopen", ())
        .await
        .unwrap();
    assert_eq!(parcel.cell(&mut tx, "state").await.unwrap(), text("open"));
    assert!(
        parcel
            .related(&mut tx, "depreciation_line_ids")
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(balance_of(&mut tx, l.fixed).await, num("1500"));
}
