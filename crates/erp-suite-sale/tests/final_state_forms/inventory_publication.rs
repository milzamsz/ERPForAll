// SPDX-License-Identifier: MIT OR Apache-2.0
//! A failed asynchronous journal cannot consume a sibling's evidence or duplicate a voucher.
use super::{create, installed_with, run};
use erp_sdk::{Context, ErrorKind, SUPERUSER_ID, prelude::*};

#[test]
fn inventory_publication_reports_the_blocker_and_replays_only_pending_journals() {
    run(async {
        let (db, orm, manager) = installed_with(
            "erp-suite-sale:inventory-publication:v1",
            &["sale_stock", "purchase_stock", "valuation"],
        )
        .await;
        let mut setup = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let co: i64 = setup
            .query(
                "SELECT res_id FROM ir_model_data WHERE module='base' AND name='main_company'",
                &[],
            )
            .await
            .unwrap()[0]
            .get(0);
        let env = setup.env().with_company(co).unwrap();
        let text = |s: &str| Cell::Str(s.into());
        let today = erp_addon_base::company_calendar::business_date(&mut setup, co)
            .await
            .unwrap();
        let product = create(
            &mut setup,
            &env,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Contoh"))
                .set_cell("type", text("consu"))
                .set_cell("is_storable", Cell::Bool(true)),
        )
        .await
        .ids()[0];
        let account = |code: &str, kind: &str| {
            RawVals::new()
                .set_cell("name", text(code))
                .set_cell("code", text(code))
                .set_cell("account_type", text(kind))
        };
        let asset = create(
            &mut setup,
            &env,
            "account.account",
            account("ST1200", "asset_current"),
        )
        .await
        .ids()[0];
        let normal = create(
            &mut setup,
            &env,
            "account.account",
            account("ST2100", "liability_current"),
        )
        .await
        .ids()[0];
        let archived = create(
            &mut setup,
            &env,
            "account.account",
            account("ST2110", "liability_current"),
        )
        .await;
        let journal = create(
            &mut setup,
            &env,
            "account.journal",
            RawVals::new()
                .set_cell("name", text("Stock"))
                .set_cell("code", text("STK"))
                .set_cell("type", text("general"))
                .set_cell("company_id", Cell::Id(co))
                .set_cell("default_account_id", Cell::Id(asset)),
        )
        .await
        .ids()[0];
        let book = create(
            &mut setup,
            &env,
            "stock.posting.book",
            RawVals::new()
                .set_cell("name", text("Deferred stock"))
                .set_cell("company_id", Cell::Id(co))
                .set_cell("post_async", Cell::Bool(true))
                .set_cell("effective_from", Cell::Date(today)),
        )
        .await
        .ids()[0];
        // A budget expects the expense account of a product, until its bills clear stock receipts.
        let checked: Result<()> = setup
            .savepoint(async |tx| {
                let expense =
                    create(tx, &env, "account.account", account("ST6100", "expense")).await;
                env.records("product.product")?
                    .browse([product])?
                    .write(
                        tx,
                        RawVals::new()
                            .set_cell("property_account_expense_id", Cell::Id(expense.ids()[0])),
                    )
                    .await?;
                for (published, expected) in [(false, vec![expense.ids()[0]]), (true, Vec::new())] {
                    tx.flush().await?;
                    tx.execute(
                        "UPDATE stock_posting_book SET published=$2,method='fifo',journal_id=$3,asset_id=$4,
                                grni_id=$5,cogs_id=$6,adjustment_id=$6 WHERE id=$1",
                        &[&book, &published, &journal, &asset, &normal, &expense.ids()[0]],
                    )
                    .await?;
                    let found = erp_addon_account::budget::avc::expected_bill_accounts(
                        tx,
                        &env,
                        co,
                        today,
                        &[product].into(),
                    )
                    .await?;
                    assert_eq!(found.into_values().collect::<Vec<_>>(), expected);
                }
                Err(Error::validation("discard"))
            })
            .await;
        assert_eq!(checked.unwrap_err().message(), "discard");
        let reader_group:i64=setup.query("SELECT res_id FROM ir_model_data WHERE module='account' AND name='group_account_readonly'",&[]).await.unwrap()[0].get(0);
        let currency = env
            .records("res.company")
            .unwrap()
            .browse([co])
            .unwrap()
            .cell(&mut setup, "currency_id")
            .await
            .unwrap();
        let other = create(
            &mut setup,
            &env,
            "res.company",
            RawVals::new()
                .set_cell("name", text("Other inventory company"))
                .set_cell("currency_id", currency),
        )
        .await
        .ids()[0];
        let reader = create(
            &mut setup,
            &env,
            "res.users",
            RawVals::new()
                .set_cell("name", text("Ledger reader"))
                .set_cell("login", text("publication-reader"))
                .set_cell("company_id", Cell::Id(co))
                .set_commands(
                    "company_ids",
                    [Command::set([
                        RecId::from_real(co).unwrap(),
                        RecId::from_real(other).unwrap(),
                    ])],
                )
                .set_commands(
                    "group_ids",
                    [Command::set([RecId::from_real(reader_group).unwrap()])],
                ),
        )
        .await
        .ids()[0];

        // Seed the exact frozen rows at the queue boundary. Posting uses the saved
        // accounts even with no published pricing configuration available.
        let mut ids = Vec::new();
        for (counterpart, value) in [(normal, 10_i64), (archived.ids()[0], 20), (normal, 30)] {
            let legs = serde_json::json!([
                [asset, value.to_string()],
                [counterpart, (-value).to_string()]
            ]);
            let id:i64=setup.query(
               "WITH a AS (INSERT INTO stock_cost_adjustment(name,company_id,product_id,date,kind,reason,state)
                    VALUES('Stock', $1,$2,$3,'opening','Fixture','draft') RETURNING id),
                  d AS (INSERT INTO stock_cost_distribution (company_id,book_id,product_id,adjustment_id,recognition_date,event,method,
                    quantity,value,source_value,currency_id,journal_id,asset_account_id,counterpart_account_id,grni_account_id)
                    SELECT $1,$4,$2,a.id,$3,'opening','fifo',1,$5,$5,c.currency_id,$6,$7,$8,$8 FROM a,res_company c WHERE c.id=$1 RETURNING id)
                INSERT INTO stock_cost_publication (company_id,distribution_id,journal_id,recognition_date,label,balances,state,submitted_by,batch_key)
                    SELECT $1,d.id,$6,$3,'Stock',$9,'pending',$10,'test-publication' FROM d RETURNING id",
               &[&co,&product,&today,&book,&Decimal::from(value),&journal,&asset,&counterpart,&legs,&manager.get()]).await.unwrap()[0].get(0);
            ids.push(id);
        }
        archived
            .write(
                &mut setup,
                RawVals::new().set_cell("active", Cell::Bool(false)),
            )
            .await
            .unwrap();
        setup.commit().await.unwrap();
        drop(setup);

        let queue = |tx: &Transaction| {
            tx.env()
                .records("stock.cost.publication")
                .unwrap()
                .browse(ids.iter().copied())
                .unwrap()
        };
        let context = Context::new().with_company_id(co);
        let manager_tx = || {
            erp_testkit::begin_audited_fixture_with(
                &orm,
                erp_orm::BeginOptions::new(manager).context(context.clone()),
            )
        };
        let mut submit = manager_tx().await.unwrap();
        queue(&submit)
            .call::<_, ()>(&mut submit, "action_retry", ())
            .await
            .unwrap();
        submit.commit().await.unwrap();
        drop(submit);
        let runner = erp_orm::jobs::JobRunner::builder(
            orm.clone(),
            erp_security::jobs::SecurityJobPrincipalResolver,
        )
        .only_caller_kinds(&["valuation.publish_inventory".to_owned()])
        .unwrap()
        .build()
        .unwrap();
        let job = runner.claim(1).await.unwrap().pop().unwrap();
        runner.run_claimed(job).await.unwrap();
        let mut tx = manager_tx().await.unwrap();
        let rows = queue(&tx);
        let statuses = rows.cells(&mut tx, "worker_status").await.unwrap();
        assert_eq!(statuses[0], text("Posted"));
        assert!(
            matches!(&statuses[1],Cell::Str(s) if s.contains("Blocking journal")),
            "{statuses:?}"
        );
        assert!(matches!(&statuses[2],Cell::Str(s) if s.contains("Waiting behind")));
        assert!(matches!(
            rows.cells(&mut tx, "failed_at").await.unwrap()[1],
            Cell::DateTime(_)
        ));
        assert_eq!(
            rows.cells(&mut tx, "source_product_id").await.unwrap(),
            vec![Cell::Id(product); 3]
        );
        let first = rows.cells(&mut tx, "account_move_id").await.unwrap()[0].clone();
        let period:i64=tx.query("SELECT id FROM account_fiscal_period WHERE company_id=$1 AND kind='regular' AND $2 BETWEEN date_from AND date_to",&[&co,&today]).await.unwrap()[0].get(0);
        let closed = tx
            .env()
            .records("account.fiscal.period")
            .unwrap()
            .browse([period])
            .unwrap();
        let err = tx
            .savepoint(async |tx| closed.call::<_, ()>(tx, "_check_subledger_close", ()).await)
            .await
            .unwrap_err();
        assert!(
            err.message().contains("outstanding inventory journals"),
            "{err}"
        );
        tx.rollback().await.unwrap();
        drop(tx);
        let reader = erp_sdk::UserId::new(reader).unwrap();
        let mut tx = orm
            .begin_with(reader, Context::new().with_company_id(other))
            .await
            .unwrap();
        assert!(
            queue(&tx)
                .filtered_access(&mut tx, erp_sdk::Operation::Read)
                .await
                .unwrap()
                .is_empty()
        );
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = orm.begin_with(reader, context.clone()).await.unwrap();
        assert!(
            queue(&tx)
                .has_access(&mut tx, erp_sdk::Operation::Read)
                .await
                .unwrap()
        );
        let err = queue(&tx)
            .call::<_, ()>(&mut tx, "action_retry", ())
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Access);
        tx.rollback().await.unwrap();
        drop(tx);
        let mut correction = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        correction
            .env()
            .records("account.account")
            .unwrap()
            .browse(archived.ids())
            .unwrap()
            .write(
                &mut correction,
                RawVals::new().set_cell("active", Cell::Bool(true)),
            )
            .await
            .unwrap();
        correction.commit().await.unwrap();
        drop(correction);
        let mut tx = manager_tx().await.unwrap();
        for _ in 0..2 {
            queue(&tx)
                .call::<_, ()>(&mut tx, "action_retry", ())
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();
        drop(tx);
        let mut jobs = runner.claim(2).await.unwrap();
        assert_eq!(jobs.len(), 1);
        runner.run_claimed(jobs.pop().unwrap()).await.unwrap();
        let mut tx = manager_tx().await.unwrap();
        let rows = queue(&tx);
        assert_eq!(
            rows.cells(&mut tx, "worker_status").await.unwrap(),
            vec![text("Posted"); 3]
        );
        assert_eq!(
            rows.cells(&mut tx, "account_move_id").await.unwrap()[0],
            first
        );
        let totals=tx.query(
            "SELECT d.value,SUM(l.balance),SUM(l.balance) FILTER(WHERE l.account_id=d.asset_account_id)
             FROM stock_cost_publication p JOIN stock_cost_distribution d ON d.id=p.distribution_id AND d.account_move_id=p.account_move_id
             JOIN account_move m ON m.id=p.account_move_id AND m.state='posted' AND m.date=d.recognition_date
             JOIN account_move_line l ON l.move_id=m.id WHERE p.id=ANY($1) GROUP BY p.id,d.id ORDER BY p.id",&[&ids]).await.unwrap();
        assert_eq!(totals.len(), 3);
        for (row, value) in totals.iter().zip([10, 20, 30]) {
            assert_eq!(row.get::<_, Decimal>(0), Decimal::from(value));
            assert_eq!(row.get::<_, Decimal>(1), Decimal::ZERO);
            assert_eq!(row.get::<_, Decimal>(2), Decimal::from(value));
        }
        tx.env()
            .records("account.fiscal.period")
            .unwrap()
            .browse([period])
            .unwrap()
            .call::<_, ()>(&mut tx, "_check_subledger_close", ())
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        drop(tx);
        drop(runner);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}
