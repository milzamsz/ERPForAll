// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_sdk::serde_json::{Value as Json, json};

async fn account_value(tx: &mut Transaction, company: i64, plan: i64, name: &str) -> i64 {
    co_env(tx, company)
        .records("account.analytic.account")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(name.into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("plan_id", Cell::Id(plan)),
            ],
        )
        .await
        .unwrap()
        .int()
        .unwrap()
}
async fn current_item_ids(tx: &mut Transaction, account: &Records) -> Vec<i64> {
    account
        .related(tx, "value_item_ids")
        .await
        .unwrap()
        .related(tx, "line_id")
        .await
        .unwrap()
        .ids()
}

async fn entry(
    tx: &mut Transaction,
    company: i64,
    journal: i64,
    expense: i64,
    cash: i64,
    distribution: Json,
) -> Result<Records> {
    co_env(tx, company)
        .records("account.move")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", Cell::Str("entry".into()))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("date", Cell::Date(d(2026, 6, 15)))
                    .set_commands(
                        "line_ids",
                        vec![
                            Command::create(
                                RawVals::new()
                                    .set_cell("account_id", Cell::Id(expense))
                                    .set_cell("name", Cell::Str("Analytic service".into()))
                                    .set_cell("debit", Cell::Decimal(dec("100.01")))
                                    .set_cell(
                                        "analytic_distribution",
                                        Cell::Json(Arc::new(distribution)),
                                    ),
                            ),
                            Command::create(
                                RawVals::new()
                                    .set_cell("account_id", Cell::Id(cash))
                                    .set_cell("name", Cell::Str("Payment".into()))
                                    .set_cell("credit", Cell::Decimal(dec("100.01"))),
                            ),
                        ],
                    ),
            ],
        )
        .await
}

#[tokio::test]
async fn split_by_three_dimensions_conserves_one_total_and_reverses_immutable_facts() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    seed_security_groups(&mut tx).await;
    let usd = ensure_currency(&mut tx, "USD", "$").await;
    let company = make_company(&mut tx, "Dimensional A", usd).await;
    let foreign = make_company(&mut tx, "Dimensional B", usd).await;
    let journal = make_journal(&mut tx, company, "Analytic Journal", "DIMA").await;
    let expense = make_account(&mut tx, company, "Materials", "6300", "expense").await;
    let cash = make_account(&mut tx, company, "Cash", "1070", "asset_cash").await;
    let cost = make_plan(&mut tx, "Cost Centre").await;
    let project = make_plan(&mut tx, "Project").await;
    let region = make_plan(&mut tx, "Region").await;
    let a = account_value(&mut tx, company, cost, "Sales").await;
    let b = account_value(&mut tx, company, cost, "Service").await;
    let p = account_value(&mut tx, company, project, "Launch").await;
    let r = account_value(&mut tx, company, region, "East").await;
    let other = account_value(&mut tx, foreign, cost, "Other company").await;
    co_env(&tx, company)
        .records("account.analytic.plan")
        .unwrap()
        .browse([region])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("default_applicability", Cell::Str("mandatory".into())),
        )
        .await
        .unwrap();
    for distribution in [
        json!({format!("{a},{p}"):100}),
        json!({format!("{a},{b},{r}"):100}),
        json!({format!("{other},{r}"):100}),
        json!({format!("{a},{p},{r}"):90}),
    ] {
        let attempt = tx
            .savepoint(async |tx| {
                let mv = entry(tx, company, journal, expense, cash, distribution).await?;
                mv.call::<_, ()>(tx, "action_post", ()).await
            })
            .await;
        assert!(attempt.is_err(), "invalid distribution posted");
    }
    let blocked = co_env(&tx, company)
        .records("account.analytic.combination.rule")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Contract excludes East".into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("first_id", Cell::Id(p))
                    .set_cell("second_id", Cell::Id(r)),
            ],
        )
        .await
        .unwrap();
    let blocked_attempt = tx
        .savepoint(async |tx| {
            let mv = entry(
                tx,
                company,
                journal,
                expense,
                cash,
                json!({format!("{a},{p},{r}"):100}),
            )
            .await?;
            mv.call::<_, ()>(tx, "action_post", ()).await
        })
        .await
        .unwrap_err();
    assert!(blocked_attempt.message().contains("Contract excludes East"));
    blocked
        .write(
            &mut tx,
            RawVals::new().set_cell("active", Cell::Bool(false)),
        )
        .await
        .unwrap();
    // A previous-version scalar fact keeps its id, company, amount and exact one-member key
    // when the registered migrations run or are retried.
    let manual:i64=tx.query("INSERT INTO account_analytic_line (account_id,plan_id,company_id,currency_id,date,name,amount,unit_amount,cost_kind)
         VALUES ($1,$2,$3,$4,'2026-06-14','Legacy scalar',0,0,'primary') RETURNING id",&[&a,&cost,&company,&usd]).await.unwrap()[0].get(0);
    tx.execute(
        "DELETE FROM account_analytic_line_dimension WHERE line_id=$1",
        &[&manual],
    )
    .await
    .unwrap();
    tx.execute(
        "UPDATE account_analytic_line SET dimension_key=NULL WHERE id=$1",
        &[&manual],
    )
    .await
    .unwrap();
    for _ in 0..2 {
        for (addon, name) in [
            ("analytic", "backfill_dimension_members"),
            ("account", "backfill_analytic_postings"),
        ] {
            let migration = erp_sdk::__private::MIGRATIONS
                .iter()
                .find(|step| step.addon() == addon && step.name() == name)
                .unwrap();
            (migration.run())(&mut tx, &erp_sdk::migrations::SemverVersion::new(1, 2, 0))
                .await
                .unwrap();
        }
    }
    let migrated=tx.query("SELECT f.dimension_key,d.account_id FROM account_analytic_line f JOIN account_analytic_line_dimension d ON d.line_id=f.id WHERE f.id=$1",&[&manual]).await.unwrap();
    assert_eq!(migrated.len(), 1);
    assert_eq!(migrated[0].get::<_, String>(0), format!("{cost}={a}"));
    assert_eq!(migrated[0].get::<_, i64>(1), a);
    let dist = json!({format!("{a},{p},{r}"):60,format!("{b},{p},{r}"):40});
    let mv = entry(&mut tx, company, journal, expense, cash, dist)
        .await
        .unwrap();
    mv.call::<_, ()>(&mut tx, "action_post", ()).await.unwrap();
    let id = mv.int().unwrap();
    let rows=tx.query("SELECT f.id,f.amount,(SELECT count(*) FROM account_analytic_line_dimension d WHERE d.line_id=f.id) FROM account_analytic_line f JOIN account_move_line l ON l.id=f.move_line_id WHERE l.move_id=$1 ORDER BY amount",&[&id]).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].get::<_, Decimal>(1), dec("-60.01"));
    assert_eq!(rows[1].get::<_, Decimal>(1), dec("-40.00"));
    assert!(rows.iter().all(|row| row.get::<_, i64>(2) == 3));
    // Both facts match project and region. Only the 60% slice also matches the
    // requested cost center, present through primary and dimensional membership.
    let budget = super::pooled::budget(&mut tx, company, 2026).await;
    let budget_line = co_env(&tx, company)
        .records("account.budget.line")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Regional launch".into()))
                    .set_cell("budget_id", Cell::Id(budget.ids()[0]))
                    .set_cell("date_from", Cell::Date(d(2026, 1, 1)))
                    .set_cell("date_to", Cell::Date(d(2026, 12, 31)))
                    .set_cell("original_amount", Cell::Decimal(dec("100")))
                    .set_cell("account_id", Cell::Id(expense))
                    .set_cell("analytic_account_id", Cell::Id(a))
                    .set_commands(
                        "dimension_account_ids",
                        [Command::set([p, r].map(|id| RecId::from_real(id).unwrap()))],
                    ),
            ],
        )
        .await
        .unwrap();
    budget
        .call::<_, ()>(&mut tx, "action_refresh_practical", ())
        .await
        .unwrap();
    assert_eq!(
        budget_line.cell(&mut tx, "practical_amount").await.unwrap(),
        Cell::Decimal(dec("60.01"))
    );
    let fact = co_env(&tx, company)
        .records("account.analytic.line")
        .unwrap()
        .browse([rows[0].get::<_, i64>(0)])
        .unwrap();
    assert!(
        fact.write(
            &mut tx,
            RawVals::new().set_cell("amount", Cell::Decimal(Decimal::ZERO))
        )
        .await
        .is_err()
    );
    assert!(fact.unlink(&mut tx).await.is_err());
    let keys=tx.query("SELECT f.dimension_key FROM account_analytic_line f JOIN account_move_line l ON l.id=f.move_line_id WHERE l.move_id=$1 ORDER BY f.amount",&[&id]).await.unwrap();
    assert_eq!(
        keys[0].get::<_, String>(0),
        format!("{cost}={a},{project}={p},{region}={r}")
    );
    assert_eq!(
        keys[1].get::<_, String>(0),
        format!("{cost}={b},{project}={p},{region}={r}")
    );
    let project_account = co_env(&tx, company)
        .records("account.analytic.account")
        .unwrap()
        .browse([p])
        .unwrap();
    assert_eq!(
        project_account.cell(&mut tx, "balance").await.unwrap(),
        Cell::Decimal(dec("-100.01"))
    );
    let first_items = current_item_ids(&mut tx, &project_account).await;
    assert_eq!(first_items.len(), 2);
    assert!(rows.iter().all(|row| first_items.contains(&row.get(0))));
    verify_secondary_slices(&mut tx, company, a, b, p, r).await;
    let _: Value = mv.call(&mut tx, "action_reverse", ()).await.unwrap();
    let pending:i64=tx.query("SELECT DISTINCT r.move_id FROM account_move_line r JOIN account_move_line o ON o.id=r.analytic_reversal_line_id WHERE o.move_id=$1",&[&id]).await.unwrap()[0].get(0);
    // A permitted reset retires the active projection while keeping the immutable amount,
    // dimensions and source reference. Reposting publishes exactly one new set of facts.
    tx.execute(
        "UPDATE res_company SET allow_posted_reset=true WHERE id=$1",
        &[&company],
    )
    .await
    .unwrap();
    // The draft reversal has to be cancelled first, so that the entry is not reversed twice.
    let draft_reversal = co_env(&tx, company)
        .records("account.move")
        .unwrap()
        .browse([pending])
        .unwrap();
    let error = tx
        .savepoint(async |tx| mv.call::<_, ()>(tx, "button_draft", ()).await)
        .await
        .unwrap_err();
    assert!(
        error
            .message()
            .contains("draft or posted credit or reversal"),
        "{}",
        error.message()
    );
    draft_reversal
        .call::<_, ()>(&mut tx, "button_cancel", ())
        .await
        .unwrap();
    mv.call::<_, ()>(&mut tx, "button_draft", ()).await.unwrap();
    let error = tx
        .savepoint(async |tx| draft_reversal.call::<_, ()>(tx, "button_draft", ()).await)
        .await
        .unwrap_err();
    assert!(
        error
            .message()
            .contains("requires a posted original document"),
        "{error}"
    );
    let archived_ids: Vec<i64> = rows.iter().map(|r| r.get(0)).collect();
    let archived=tx.query("SELECT f.active,f.amount,f.move_line_id,f.source_journal_item_number FROM account_analytic_line f WHERE f.id=ANY($1::int8[]) ORDER BY amount",&[&archived_ids]).await.unwrap();
    let current = current_item_ids(&mut tx, &project_account).await;
    assert!(archived_ids.iter().all(|id| !current.contains(id)));
    // The Superseded Journal Postings filter still exposes the retired amounts for audit.
    let superseded = co_env(&tx, company)
        .records("account.analytic.line")
        .unwrap()
        .search(&mut tx, &Domain::field("active").unwrap().eq(false))
        .await
        .unwrap()
        .ids();
    assert!(archived_ids.iter().all(|id| superseded.contains(id)));
    assert_eq!(archived.len(), 2);
    assert!(archived.iter().all(|f| !f.get::<_, bool>(0)
        && f.get::<_, Option<i64>>(2).is_none()
        && f.get::<_, i64>(3) > 0));
    assert_eq!(archived[0].get::<_, Decimal>(1), dec("-60.01"));
    assert_eq!(
        project_account.cell(&mut tx, "balance").await.unwrap(),
        Cell::Decimal(Decimal::ZERO)
    );
    // Only after reposting the original can we restore the reversal. Its posting must
    // reverse the current dimensions exactly once, even with the archived versions present.
    mv.call::<_, ()>(&mut tx, "action_post", ()).await.unwrap();
    draft_reversal
        .call::<_, ()>(&mut tx, "button_draft", ())
        .await
        .unwrap();
    let reposted=tx.query("SELECT f.id FROM account_analytic_line f JOIN account_move_line l ON f.move_line_id=l.id WHERE l.move_id=$1 AND f.active",&[&id]).await.unwrap();
    assert_eq!(reposted.len(), 2);
    let current = current_item_ids(&mut tx, &project_account).await;
    assert!(reposted.iter().all(|row| current.contains(&row.get(0))));
    assert!(archived_ids.iter().all(|id| !current.contains(id)));
    assert!(reposted.iter().all(|f| !archived_ids.contains(&f.get(0))));
    // Changing applicability cannot prevent or reclassify the reversal of a historic dimension.
    co_env(&tx, company)
        .records("account.analytic.plan")
        .unwrap()
        .browse([region])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("default_applicability", Cell::Str("unavailable".into())),
        )
        .await
        .unwrap();
    draft_reversal
        .call::<_, ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    let recorded = tx
        .query(
            "SELECT SUM(f.amount) FROM account_analytic_line f \
         JOIN account_move_line l ON l.id=f.move_line_id WHERE f.active AND l.move_id=$1",
            &[&pending],
        )
        .await
        .unwrap();
    assert_eq!(recorded[0].get::<_, Decimal>(0), dec("100.01"));
    let sums=tx.query("SELECT d.account_id,SUM(f.amount) FROM account_analytic_line_dimension d JOIN account_analytic_line f ON f.id=d.line_id WHERE f.active GROUP BY d.account_id ORDER BY d.account_id",&[]).await.unwrap();
    assert_eq!(sums.len(), 4);
    assert!(sums.iter().all(|row| row.get::<_, Decimal>(1).is_zero()));
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

async fn verify_secondary_slices(
    tx: &mut Transaction,
    company: i64,
    sender: i64,
    receiver: i64,
    project: i64,
    region: i64,
) {
    let env = co_env(tx, company);
    let cycle = env
        .records("account.cost.allocation.cycle")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Reallocate service cost".into()))
                    .set_cell("code", Cell::Str("DIM-ALLOC".into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("allocation_method", Cell::Str("distribution".into()))
                    .set_commands(
                        "rule_ids",
                        vec![Command::create(
                            RawVals::new()
                                .set_cell("name", Cell::Str("Transfer".into()))
                                .set_cell("sender_center_id", Cell::Id(sender))
                                .set_commands(
                                    "receiver_ids",
                                    vec![Command::create(
                                        RawVals::new()
                                            .set_cell("receiver_center_id", Cell::Id(receiver))
                                            .set_cell(
                                                "fixed_pct",
                                                Cell::Decimal(Decimal::from(100)),
                                            ),
                                    )],
                                ),
                        )],
                    ),
            ],
        )
        .await
        .unwrap();
    let run = env
        .records("account.cost.allocation.run")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("June dimensions".into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("cycle_id", Cell::Id(cycle.int().unwrap()))
                    .set_cell("date_from", Cell::Date(d(2026, 6, 1)))
                    .set_cell("date_to", Cell::Date(d(2026, 6, 30)))
                    .set_cell("posting_date", Cell::Date(d(2026, 6, 30))),
            ],
        )
        .await
        .unwrap();
    // The project closed after the original posting, before period-end allocation.
    let ended = env
        .records("account.analytic.account")
        .unwrap()
        .browse([project])
        .unwrap();
    ended
        .write(
            tx,
            RawVals::new().set_cell("valid_to", Cell::Date(d(2026, 6, 16))),
        )
        .await
        .unwrap();
    run.call::<_, ()>(tx, "action_execute_allocation", ())
        .await
        .unwrap();
    let id = run.int().unwrap();
    let facts=tx.query("SELECT f.amount,(SELECT count(*) FROM account_analytic_line_dimension d WHERE d.line_id=f.id AND d.account_id=ANY($2::int8[])) FROM account_analytic_line f WHERE f.allocation_run_id=$1 ORDER BY f.amount",&[&id,&vec![project,region]]).await.unwrap();
    assert_eq!(facts.len(), 2);
    assert_eq!(facts[0].get::<_, Decimal>(0), dec("-60.01"));
    assert!(facts.iter().all(|r| r.get::<_, i64>(1) == 2));
    run.call::<_, ()>(tx, "action_reverse_allocation", ())
        .await
        .unwrap();
    ended
        .write(tx, RawVals::new().set_cell("valid_to", Cell::Null))
        .await
        .unwrap();
    let rows=tx.query("SELECT r.dimension_key,o.dimension_key,r.amount+o.amount FROM account_analytic_line r JOIN account_analytic_line o ON o.id=r.reversal_of_id WHERE r.allocation_run_id=$1",&[&id]).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(
        |r| r.get::<_, String>(0) == r.get::<_, String>(1) && r.get::<_, Decimal>(2).is_zero()
    ));
}

#[tokio::test]
async fn sender_rules_share_the_original_cost_and_later_credit_without_losing_a_cent() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    seed_security_groups(&mut tx).await;
    let usd = ensure_currency(&mut tx, "USD", "$").await;
    let company = make_company(&mut tx, "Services", usd).await;
    let plan = make_plan(&mut tx, "Department").await;
    let it = account_value(&mut tx, company, plan, "IT").await;
    let plant = account_value(&mut tx, company, plan, "Plant").await;
    let sales = account_value(&mut tx, company, plan, "Sales").await;
    let env = co_env(&tx, company);
    let item = |month, amount| {
        RawVals::new()
            .set_cell("account_id", Cell::Id(it))
            .set_cell("name", Cell::Str("Support contract".into()))
            .set_cell("date", Cell::Date(d(2026, month, 10)))
            .set_cell("amount", Cell::Decimal(dec(amount)))
    };
    env.records("account.analytic.line")
        .unwrap()
        .create(&mut tx, vec![item(6, "-100.01"), item(7, "100.01")])
        .await
        .unwrap();

    let rule = |receiver, share, fixed| {
        Command::create(
            RawVals::new()
                .set_cell("name", Cell::Str(format!("Service for {receiver}").into()))
                .set_cell("sender_center_id", Cell::Id(it))
                .set_cell("sender_share_pct", Cell::Decimal(dec(share)))
                .set_commands(
                    "receiver_ids",
                    [Command::create(
                        RawVals::new()
                            .set_cell("receiver_center_id", Cell::Id(receiver))
                            .set_cell("fixed_pct", Cell::Decimal(dec(fixed))),
                    )],
                ),
        )
    };
    let cycle = env
        .records("account.cost.allocation.cycle")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("name", Cell::Str("IT services".into()))
                    .set_cell("code", Cell::Str("IT-SVC".into()))
                    .set_commands(
                        "rule_ids",
                        [rule(plant, "60", "60"), rule(sales, "100", "100")],
                    ),
            ],
        )
        .await
        .unwrap();
    let runs = env.records("account.cost.allocation.run").unwrap();
    let period = |month| {
        RawVals::new()
            .set_cell("name", Cell::Str(format!("Month {month}").into()))
            .set_cell("cycle_id", Cell::Id(cycle.int().unwrap()))
            .set_cell("date_from", Cell::Date(d(2026, month, 1)))
            .set_cell("date_to", Cell::Date(d(2026, month, 30)))
    };
    let june = runs.create(&mut tx, vec![period(6)]).await.unwrap();
    let rules = cycle.related(&mut tx, "rule_ids").await.unwrap();
    let first = rules.browse([rules.ids()[0]]).unwrap();
    let second = rules.browse([rules.ids()[1]]).unwrap();
    let error = june
        .call::<_, ()>(&mut tx, "action_execute_allocation", ())
        .await
        .unwrap_err();
    assert!(error.message().contains("must total 100%"), "{error}");
    first
        .related(&mut tx, "receiver_ids")
        .await
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("fixed_pct", Cell::Decimal(dec("100"))),
        )
        .await
        .unwrap();
    let error = june
        .call::<_, ()>(&mut tx, "action_execute_allocation", ())
        .await
        .unwrap_err();
    assert!(error.message().contains("above 100%"), "{error}");
    assert!(june.related(&mut tx, "line_ids").await.unwrap().is_empty());
    second
        .write(
            &mut tx,
            RawVals::new().set_cell("sender_share_pct", Cell::Decimal(dec("40"))),
        )
        .await
        .unwrap();

    let july = runs.create(&mut tx, vec![period(7)]).await.unwrap();
    for (run, expected) in [
        (june, ["100.01", "-60.01", "-40"]),
        (july, ["-100.01", "60.01", "40"]),
    ] {
        run.call::<_, ()>(&mut tx, "action_execute_allocation", ())
            .await
            .unwrap();
        let rows = tx.query(
            "SELECT account_id, SUM(amount) FROM account_analytic_line WHERE allocation_run_id=$1
             GROUP BY account_id ORDER BY account_id", &[&run.int().unwrap()],
        ).await.unwrap();
        assert_eq!(rows.len(), 3);
        for ((row, center), amount) in rows.iter().zip([it, plant, sales]).zip(expected) {
            assert_eq!(row.get::<_, i64>(0), center);
            assert_eq!(row.get::<_, Decimal>(1), dec(amount));
        }
    }
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}
