// SPDX-License-Identifier: MIT OR Apache-2.0
//! G/L budget pools use the native journal and approval paths.
use super::*;

fn membership(ids: &[i64]) -> RawVals {
    RawVals::new().set_commands(
        "account_ids",
        [Command::set(
            ids.iter().map(|&id| RecId::from_real(id).unwrap()),
        )],
    )
}

pub(super) async fn group(tx: &mut Transaction, company: i64, ids: &[i64]) -> Records {
    co_env(tx, company)
        .records("account.budget.account.group")
        .unwrap()
        .create(
            tx,
            vec![
                membership(ids)
                    .set_cell("name", Cell::Str("Office overhead".into()))
                    .set_cell("company_id", Cell::Id(company)),
            ],
        )
        .await
        .unwrap()
}

pub(super) async fn budget(tx: &mut Transaction, company: i64, year: i32) -> Records {
    co_env(tx, company)
        .records("account.budget")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Office budget".into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("date_from", Cell::Date(d(year, 1, 1)))
                    .set_cell("date_to", Cell::Date(d(year, 12, 31))),
            ],
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn group_members_share_one_limit_and_carry_the_same_scope_into_the_next_year() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    seed_security_groups(&mut tx).await;
    let currency = ensure_currency(&mut tx, "USD", "$").await;
    let company = make_company(&mut tx, "Company A", currency).await;
    let other = make_company(&mut tx, "Company B", currency).await;
    let supplies = make_account(&mut tx, company, "Supplies", "6100", "expense").await;
    let printing = make_account(&mut tx, company, "Printing", "6101", "expense").await;
    let freight = make_account(&mut tx, company, "Freight", "6200", "expense").await;
    let cash = make_account(&mut tx, company, "Petty cash", "1100", "asset_cash").await;
    let foreign = make_account(&mut tx, other, "Foreign expense", "6102", "expense").await;
    let pool = group(&mut tx, company, &[supplies, printing]).await;
    assert!(
        tx.savepoint(async |tx| pool.write(tx, membership(&[supplies, foreign])).await)
            .await
            .is_err()
    );
    assert!(
        tx.savepoint(async |tx| pool.write(tx, membership(&[])).await)
            .await
            .is_err()
    );
    let current = budget(&mut tx, company, 2026).await;
    let next = budget(&mut tx, company, 2027).await;
    let env = co_env(&tx, company);
    let lines = env.records("account.budget.line").unwrap();
    let scope = || {
        RawVals::new()
            .set_cell("name", Cell::Str("Overhead".into()))
            .set_cell("budget_id", Cell::Id(current.ids()[0]))
            .set_cell("account_group_id", Cell::Id(pool.ids()[0]))
            .set_cell("date_from", Cell::Date(d(2026, 1, 1)))
            .set_cell("date_to", Cell::Date(d(2026, 12, 31)))
            .set_cell("original_amount", Cell::Decimal(dec("100")))
    };
    assert!(
        tx.savepoint(async |tx| lines
            .create(tx, vec![scope().set_cell("account_id", Cell::Id(supplies))])
            .await)
            .await
            .is_err()
    );
    let foreign_budget = budget(&mut tx, other, 2026).await;
    assert!(
        tx.savepoint(async |tx| lines
            .create(
                tx,
                vec![scope().set_cell("budget_id", Cell::Id(foreign_budget.ids()[0]))]
            )
            .await)
            .await
            .is_err()
    );
    let account = env
        .records("account.account")
        .unwrap()
        .browse([supplies])
        .unwrap();
    assert!(
        tx.savepoint(async |tx| account
            .write(
                tx,
                RawVals::new().set_commands(
                    "company_ids",
                    [Command::set([RecId::from_real(other).unwrap()])]
                )
            )
            .await)
            .await
            .is_err()
    );
    let journal = make_journal(&mut tx, company, "General", "GEN").await;
    let asset = env
        .records("account.asset")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Office printer".into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("account_asset_id", Cell::Id(cash))
                    .set_cell("acquisition_date", Cell::Date(d(2026, 1, 1))),
            ],
        )
        .await
        .unwrap();
    let asset_line = lines
        .create(
            &mut tx,
            vec![scope().set_cell("asset_id", Cell::Id(asset.ids()[0]))],
        )
        .await
        .unwrap();
    let plan = make_plan(&mut tx, "Office departments").await;
    let center = env
        .records("account.analytic.account")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Administration".into()))
                    .set_cell("code", Cell::Str("ADM".into()))
                    .set_cell("plan_id", Cell::Id(plan))
                    .set_cell("company_id", Cell::Id(company)),
            ],
        )
        .await
        .unwrap();
    let center_line = lines
        .create(
            &mut tx,
            vec![scope().set_cell("analytic_account_id", Cell::Id(center.ids()[0]))],
        )
        .await
        .unwrap();
    for (gl, amount) in [(supplies, -12), (freight, -30)] {
        env.records("account.analytic.line")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Office adjustment".into()))
                        .set_cell("company_id", Cell::Id(company))
                        .set_cell("general_account_id", Cell::Id(gl))
                        .set_cell("account_id", Cell::Id(center.ids()[0]))
                        .set_cell("date", Cell::Date(d(2026, 3, 12)))
                        .set_cell("amount", Cell::Decimal(Decimal::from(amount))),
                ],
            )
            .await
            .unwrap();
    }
    let line = lines.create(&mut tx, vec![scope()]).await.unwrap();
    assert!(
        tx.savepoint(async |tx| current
            .write(tx, RawVals::new().set_cell("company_id", Cell::Id(other)))
            .await)
            .await
            .is_err()
    );
    pool.write(&mut tx, membership(&[printing, supplies]))
        .await
        .unwrap();
    assert!(
        tx.savepoint(async |tx| pool.write(tx, membership(&[supplies, freight])).await)
            .await
            .is_err()
    );
    current
        .call::<_, ()>(&mut tx, "action_budget_validate", ())
        .await
        .unwrap();
    assert_eq!(
        center_line.cell(&mut tx, "practical_amount").await.unwrap(),
        Cell::Decimal(dec("12"))
    );
    let journal_items = [(supplies, 70), (printing, 15), (freight, 10), (cash, -95)]
        .into_iter()
        .map(|(account, n)| {
            let amount = Decimal::from(n);
            let asset_link = if [printing, freight].contains(&account) {
                RawVals::new().set_cell("asset_id", Cell::Id(asset.ids()[0]))
            } else {
                RawVals::new()
            };
            Command::create(
                asset_link
                    .set_cell("account_id", Cell::Id(account))
                    .set_cell("name", Cell::Str("Office costs".into()))
                    .set_cell("balance", Cell::Decimal(amount))
                    .set_cell("amount_currency", Cell::Decimal(amount)),
            )
        });
    let entry = env
        .records("account.move")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("date", Cell::Date(d(2026, 3, 12)))
                    .set_cell("move_type", Cell::Str("entry".into()))
                    .set_commands("line_ids", journal_items),
            ],
        )
        .await
        .unwrap();
    entry
        .call::<_, ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    assert_eq!(
        line.cell(&mut tx, "practical_amount").await.unwrap(),
        Cell::Decimal(dec("85"))
    );
    assert_eq!(
        line.cell(&mut tx, "available_amount").await.unwrap(),
        Cell::Decimal(dec("15"))
    );
    assert_eq!(
        asset_line.cell(&mut tx, "practical_amount").await.unwrap(),
        Cell::Decimal(dec("15"))
    );
    let carry = env
        .records("account.budget.amendment")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Year end".into()))
                    .set_cell("budget_id", Cell::Id(current.ids()[0]))
                    .set_cell("target_budget_id", Cell::Id(next.ids()[0]))
                    .set_cell("amendment_type", Cell::Str("carryforward".into()))
                    .set_cell("date", Cell::Date(d(2026, 12, 31)))
                    .set_commands(
                        "line_ids",
                        [Command::create(
                            RawVals::new()
                                .set_cell("budget_line_id", Cell::Id(line.ids()[0]))
                                .set_cell("amount", Cell::Decimal(dec("15"))),
                        )],
                    ),
            ],
        )
        .await
        .unwrap();
    let cancelled = budget(&mut tx, company, 2027).await;
    cancelled
        .call::<_, ()>(&mut tx, "action_budget_cancel", ())
        .await
        .unwrap();
    let closed = budget(&mut tx, company, 2027).await;
    closed
        .call::<_, ()>(&mut tx, "action_budget_validate", ())
        .await
        .unwrap();
    closed
        .call::<_, ()>(&mut tx, "action_budget_done", ())
        .await
        .unwrap();
    let revenue = budget(&mut tx, company, 2027).await;
    revenue
        .write(
            &mut tx,
            RawVals::new().set_cell("budget_type", Cell::Str("revenue".into())),
        )
        .await
        .unwrap();
    let earlier = budget(&mut tx, company, 2025).await;
    for wrong in [cancelled, closed, revenue, earlier] {
        let denied = tx
            .savepoint(async |tx| {
                carry
                    .write(
                        tx,
                        RawVals::new().set_cell("target_budget_id", Cell::Id(wrong.ids()[0])),
                    )
                    .await?;
                carry.call::<_, ()>(tx, "action_approve", ()).await
            })
            .await
            .unwrap_err();
        assert!(denied.message().contains("later budget"), "{denied}");
        assert_eq!(
            line.cell(&mut tx, "available_amount").await.unwrap(),
            Cell::Decimal(dec("15"))
        );
    }
    carry
        .call::<_, ()>(&mut tx, "action_approve", ())
        .await
        .unwrap();
    let carried = lines
        .search(
            &mut tx,
            &Domain::field("budget_id").unwrap().eq(next.ids()[0]),
        )
        .await
        .unwrap();
    assert_eq!(carried.len(), 1);
    assert_eq!(
        carried.cell(&mut tx, "account_group_id").await.unwrap(),
        Cell::Id(pool.ids()[0])
    );
    assert_eq!(
        carried.cell(&mut tx, "planned_amount").await.unwrap(),
        Cell::Decimal(dec("15"))
    );
    for record in [&carried, &next] {
        let denied = tx
            .savepoint(async |tx| record.unlink(tx).await)
            .await
            .unwrap_err();
        assert!(denied.message().contains("carried funds"), "{denied}");
    }
    carried
        .write(
            &mut tx,
            RawVals::new().set_cell("planned_amount", Cell::Decimal(dec("135"))),
        )
        .await
        .unwrap();
    assert_eq!(
        carried.cell(&mut tx, "revision_amount").await.unwrap(),
        Cell::Decimal(dec("15"))
    );
    assert_eq!(
        carried.cell(&mut tx, "original_amount").await.unwrap(),
        Cell::Decimal(dec("120"))
    );
}

#[tokio::test]
async fn a_cost_center_budget_checks_the_same_items_as_its_actual() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    seed_security_groups(&mut tx).await;
    let currency = ensure_currency(&mut tx, "USD", "$").await;
    let company = make_company(&mut tx, "Asset buyer", currency).await;
    let expense = make_account(&mut tx, company, "Repairs", "6100", "expense").await;
    let fixed = make_account(&mut tx, company, "Servers", "1700", "asset_fixed").await;
    make_account(&mut tx, company, "Payable", "2100", "liability_payable").await;
    let journal = make_journal(&mut tx, company, "Bills", "BIL").await;
    tx.execute(
        "UPDATE account_journal SET type='purchase',default_account_id=$2 WHERE id=$1",
        &[&journal, &expense],
    )
    .await
    .unwrap();
    let plan = make_plan(&mut tx, "Departments").await;
    let env = co_env(&tx, company);
    let text = |s: &str| Cell::Str(s.into());
    let add = async |tx: &mut Transaction, model: &str, vals: RawVals| {
        env.records(model)
            .unwrap()
            .create(tx, vec![vals])
            .await
            .unwrap()
            .ids()[0]
    };
    let mut centers = Vec::new();
    for code in ["IT", "LAB"] {
        let vals = RawVals::new()
            .set_cell("name", text(code))
            .set_cell("code", text(code))
            .set_cell("plan_id", Cell::Id(plan))
            .set_cell("company_id", Cell::Id(company));
        centers.push(add(&mut tx, "account.analytic.account", vals).await);
    }
    let strict = RawVals::new()
        .set_cell("name", text("Strict"))
        .set_cell("code", text("STOP"))
        .set_cell("avc_mode", text("hard_stop"))
        .set_cell("company_id", Cell::Id(company));
    let strict = add(&mut tx, "account.budget.profile", strict).await;
    let mut lines = Vec::new();
    for (kind, center) in [("opex", centers[0]), ("capex", centers[1])] {
        let head = budget(&mut tx, company, 2026).await;
        head.write(
            &mut tx,
            RawVals::new()
                .set_cell("budget_type", text(kind))
                .set_cell("profile_id", Cell::Id(strict)),
        )
        .await
        .unwrap();
        let vals = RawVals::new()
            .set_cell("name", text(kind))
            .set_cell("budget_id", Cell::Id(head.ids()[0]))
            .set_cell("analytic_account_id", Cell::Id(center))
            .set_cell("date_from", Cell::Date(d(2026, 1, 1)))
            .set_cell("date_to", Cell::Date(d(2026, 12, 31)))
            .set_cell("original_amount", Cell::Decimal(dec("100")));
        lines.push(add(&mut tx, "account.budget.line", vals).await);
        head.call::<_, ()>(&mut tx, "action_budget_validate", ())
            .await
            .unwrap();
    }
    let vendor = RawVals::new().set_cell("name", text("Server vendor"));
    let vendor = add(&mut tx, "res.partner", vendor).await;
    let bill = |account: i64, center: i64, price: &str| {
        RawVals::new()
            .set_cell("move_type", text("in_invoice"))
            .set_cell("partner_id", Cell::Id(vendor))
            .set_cell("journal_id", Cell::Id(journal))
            .set_cell("invoice_date", Cell::Date(d(2026, 5, 12)))
            .set_commands(
                "invoice_line_ids",
                [Command::create(
                    RawVals::new()
                        .set_cell("name", text("Item"))
                        .set_cell("account_id", Cell::Id(account))
                        .set_cell("analytic_account_id", Cell::Id(center))
                        .set_cell("quantity", Cell::Decimal(Decimal::ONE))
                        .set_cell("price_unit", Cell::Decimal(dec(price))),
                )],
            )
    };
    let practical = async |tx: &mut Transaction, line: i64| -> Decimal {
        tx.query(
            "SELECT practical_amount FROM account_budget_line WHERE id=$1",
            &[&line],
        )
        .await
        .unwrap()[0]
            .get(0)
    };
    let moves = env.records("account.move").unwrap();

    // a server on the fixed asset account belongs to no operating budget
    let server = add(&mut tx, "account.move", bill(fixed, centers[0], "500")).await;
    let server = moves.browse([server]).unwrap();
    let Value::Json(preview) = server
        .call::<_, Value>(&mut tx, "preview_budget_impact", ())
        .await
        .unwrap()
    else {
        panic!("expected a preview")
    };
    assert_eq!(preview["rows"].as_array().unwrap().len(), 0);
    server
        .call::<_, ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    assert_eq!(practical(&mut tx, lines[0]).await, Decimal::ZERO);

    // the capital budget of the other cost center does count it
    let blocked = add(&mut tx, "account.move", bill(fixed, centers[1], "500")).await;
    let blocked = moves.browse([blocked]).unwrap();
    let error = tx
        .savepoint(async |tx| blocked.call::<_, ()>(tx, "action_post", ()).await)
        .await
        .unwrap_err();
    assert!(error.message().contains("Hard Limit"), "{error}");

    // moving an asset into expense consumes the budget: the credit on the asset is no saving
    let item = |account: i64, amount: &str, center: Cell| {
        Command::create(
            RawVals::new()
                .set_cell("name", text("Write-off"))
                .set_cell("account_id", Cell::Id(account))
                .set_cell("analytic_account_id", center)
                .set_cell("balance", Cell::Decimal(dec(amount)))
                .set_cell("amount_currency", Cell::Decimal(dec(amount))),
        )
    };
    let general = make_journal(&mut tx, company, "General", "GEN").await;
    for (amount, credit, refused) in [("120", "-120", true), ("90", "-90", false)] {
        let vals = RawVals::new()
            .set_cell("move_type", text("entry"))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("journal_id", Cell::Id(general))
            .set_cell("date", Cell::Date(d(2026, 5, 13)))
            .set_commands(
                "line_ids",
                [
                    item(expense, amount, Cell::Id(centers[0])),
                    item(fixed, credit, Cell::Id(centers[0])),
                ],
            );
        let entry = add(&mut tx, "account.move", vals).await;
        let entry = moves.browse([entry]).unwrap();
        let posted = tx
            .savepoint(async |tx| entry.call::<_, ()>(tx, "action_post", ()).await)
            .await;
        assert_eq!(posted.is_err(), refused, "{posted:?}");
    }
    assert_eq!(practical(&mut tx, lines[0]).await, dec("90"));
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn attaching_a_group_fences_a_membership_edit_from_an_older_snapshot() {
    let h = harness().await;
    let mut setup = h.begin().await.unwrap();
    seed_security_groups(&mut setup).await;
    let currency = ensure_currency(&mut setup, "USD", "$").await;
    let company = make_company(&mut setup, "Pool concurrency", currency).await;
    let one = make_account(&mut setup, company, "Supplies", "6100", "expense").await;
    let two = make_account(&mut setup, company, "Postage", "6101", "expense").await;
    let group = group(&mut setup, company, &[one, two]).await.ids()[0];
    let owner = budget(&mut setup, company, 2026).await.ids()[0];
    setup.commit().await.unwrap();

    let mut stale = h.begin().await.unwrap();
    let old = co_env(&stale, company)
        .records("account.budget.account.group")
        .unwrap()
        .browse([group])
        .unwrap();
    assert_eq!(
        old.related(&mut stale, "account_ids").await.unwrap().len(),
        2
    );
    let mut attach = h.begin().await.unwrap();
    co_env(&attach, company)
        .records("account.budget.line")
        .unwrap()
        .create(
            &mut attach,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Mailroom".into()))
                    .set_cell("budget_id", Cell::Id(owner))
                    .set_cell("account_group_id", Cell::Id(group))
                    .set_cell("date_from", Cell::Date(d(2026, 1, 1)))
                    .set_cell("date_to", Cell::Date(d(2026, 12, 31)))
                    .set_cell("original_amount", Cell::Decimal(dec("100"))),
            ],
        )
        .await
        .unwrap();
    attach.commit().await.unwrap();
    let refused = old.write(&mut stale, membership(&[one])).await.unwrap_err();
    assert_eq!(refused.sqlstate(), Some("40001"), "{refused}");
    stale.rollback().await.unwrap();
}

#[tokio::test]
async fn draft_edits_keep_the_budget_period_baseline_and_release_on_approval() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    seed_security_groups(&mut tx).await;
    let currency = ensure_currency(&mut tx, "USD", "$").await;
    let company = make_company(&mut tx, "Company A", currency).await;
    let next = budget(&mut tx, company, 2027).await;
    let lines = co_env(&tx, company).records("account.budget.line").unwrap();
    let vals = RawVals::new()
        .set_cell("name", Cell::Str("Office".into()))
        .set_cell("budget_id", Cell::Id(next.ids()[0]))
        .set_cell("planned_amount", Cell::Decimal(dec("100")));
    for invalid in [
        vals.clone()
            .set_cell("date_from", Cell::Date(d(2026, 12, 31))),
        vals.clone()
            .set_cell("date_from", Cell::Date(d(2027, 3, 1)))
            .set_cell("date_to", Cell::Date(d(2027, 2, 28))),
    ] {
        let error = tx
            .savepoint(async |tx| lines.create(tx, vec![invalid]).await)
            .await
            .unwrap_err();
        assert!(error.message().contains("budget period"), "{error}");
    }
    let line = lines.create(&mut tx, vec![vals]).await.unwrap();
    assert_eq!(
        line.cell(&mut tx, "date_from").await.unwrap(),
        Cell::Date(d(2027, 1, 1))
    );
    assert_eq!(
        line.cell(&mut tx, "date_to").await.unwrap(),
        Cell::Date(d(2027, 12, 31))
    );
    line.write(
        &mut tx,
        RawVals::new().set_cell("original_amount", Cell::Decimal(dec("120"))),
    )
    .await
    .unwrap();
    assert_eq!(
        line.cell(&mut tx, "planned_amount").await.unwrap(),
        Cell::Decimal(dec("120"))
    );
    line.write(
        &mut tx,
        RawVals::new().set_cell("planned_amount", Cell::Decimal(dec("150"))),
    )
    .await
    .unwrap();
    assert_eq!(
        line.cell(&mut tx, "released_amount").await.unwrap(),
        Cell::Decimal(dec("150"))
    );
    line.write(
        &mut tx,
        RawVals::new().set_cell("release_pct", Cell::Decimal(dec("75"))),
    )
    .await
    .unwrap();
    next.write(
        &mut tx,
        RawVals::new().set_cell("date_to", Cell::Date(d(2027, 10, 31))),
    )
    .await
    .unwrap();
    let error = tx
        .savepoint(async |tx| next.call::<_, ()>(tx, "action_budget_validate", ()).await)
        .await
        .unwrap_err();
    assert!(error.message().contains("budget period"), "{error}");
    line.write(
        &mut tx,
        RawVals::new().set_cell("date_to", Cell::Date(d(2027, 10, 31))),
    )
    .await
    .unwrap();
    next.call::<_, ()>(&mut tx, "action_budget_confirm", ())
        .await
        .unwrap();
    next.call::<_, ()>(&mut tx, "action_budget_validate", ())
        .await
        .unwrap();
    for field in ["original_amount", "planned_amount"] {
        assert_eq!(
            line.cell(&mut tx, field).await.unwrap(),
            Cell::Decimal(dec("150"))
        );
    }
    assert_eq!(
        next.cell(&mut tx, "total_released").await.unwrap(),
        Cell::Decimal(dec("112.50"))
    );
}
