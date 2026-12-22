// SPDX-License-Identifier: MIT OR Apache-2.0
//! Opt-in, destructive only inside a new TestDb. Never accepts an existing database.
use super::*;
use erp_sdk::serde_json::Value as Json;
use std::time::Instant;

const REPORTS: [&str; 13] = [
    "posted_journal_activity",
    "account_movements",
    "ledger_trial_balance",
    "balance_sheet",
    "profit_loss",
    "general_ledger",
    "cash_flow",
    "partner_ledger",
    "aged_receivable",
    "aged_payable",
    "tax_report",
    "invoice_analysis",
    "invoice_pivot_graph",
];

#[test]
#[ignore = "loads two million posted moves into an isolated PostgreSQL test database"]
fn compare_all_reports() {
    big_stack(compare);
}

#[derive(Debug, PartialEq)]
enum Output {
    Report(Json),
    Pivot(Vec<Vec<Value>>),
}

async fn render(tx: &mut Transaction, options: &Json) -> Output {
    if options.is_null() {
        return Output::Pivot(pivot(tx).await);
    }
    let report = options["report"].as_i64().unwrap();
    let resolved = erp_addon_reporting::runtime::report_options(&tx.env(), tx, report, options)
        .await
        .unwrap();
    let mut result =
        erp_addon_reporting::runtime::report_lines(&tx.env(), tx, &resolved["options"])
            .await
            .unwrap();
    result.as_object_mut().unwrap().remove("computed_at");
    Output::Report(result)
}

async fn compare() {
    let n = std::env::var("ERP_HTAP_BENCH_ROWS").map_or(2_000_000, |v| v.parse::<i32>().unwrap());
    assert!((1000..=2_000_000).contains(&n));
    let (db, orm, company) = install_reports().await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let b = books(&mut tx, company).await;
    let cash = account(&mut tx, company, "102901", "asset_cash").await;
    let vat = account(&mut tx, company, "251901", "liability_current").await;
    let country = xml_id(&mut tx, "base", "fr").await;
    let env = tx.env().with_company(company).unwrap();
    let group = env
        .records("account.tax.group")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Benchmark VAT"))
                    .set_cell("country_id", Cell::Id(country)),
            ],
        )
        .await
        .unwrap();
    let tax = env
        .records("account.tax")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Benchmark sales VAT"))
                    .set_cell("type_tax_use", text("sale"))
                    .set_cell("amount", Cell::Decimal(num("10")))
                    .set_cell("country_id", Cell::Id(country))
                    .set_cell("tax_group_id", Cell::Id(group.ids()[0])),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let date = d(2024, 2, 1);
    let ordinary = posted_entry(&mut tx, &b, b.bank, b.income, None, "125", date)
        .await
        .ids()[0];
    let receipt = posted_entry(&mut tx, &b, cash, vat, None, "50", date)
        .await
        .ids()[0];
    let sale = posted_invoice(&mut tx, &b, "out_invoice", b.customer, "250", date)
        .await
        .ids()[0];
    let purchase = posted_invoice(&mut tx, &b, "in_invoice", b.vendor, "75", date)
        .await
        .ids()[0];
    let admin = xml_id(&mut tx, "base", "group_system").await;
    user(&mut tx, "bench.admin", company, &[admin]).await;
    let group = xml_id(&mut tx, "account", "group_account_readonly").await;
    let reader = user(&mut tx, "bench.reader", company, &[group]).await;
    let dates = tx
        .query("SELECT (current_date-29)::text,current_date::text", &[])
        .await
        .unwrap();
    let from: String = dates[0].get(0);
    let to: String = dates[0].get(1);
    let mut options = Vec::new();
    for name in REPORTS {
        if name == "invoice_pivot_graph" {
            options.push(Json::Null);
            continue;
        }
        let report = xml_id(&mut tx, "account_reporting", &format!("report_{name}")).await;
        let mut date = json!({"mode":"range","preset":"custom","to":to});
        if !matches!(name, "balance_sheet" | "aged_receivable" | "aged_payable") {
            date["from"] = json!(from);
        } else {
            date["mode"] = json!("single");
        }
        options.push(json!({
            "report": report,
            "companies": [company],
            "date": date,
            "comparison": {"mode":"none","periods":1,"order":"descending"},
            "search": "",
            "hide_zero": false,
            "unfold_all": false,
        }));
    }
    tx.install_audit_schema().await.unwrap();
    tx.commit().await.unwrap();
    let conn = db.client().await.unwrap();
    conn.batch_execute(include_str!("load.sql")).await.unwrap();
    // Model a separate cash VAT adjustment on the synthetic receipt template.
    assert_eq!(
        conn.execute(
            "UPDATE bench_lines SET tax_line_id=$1,tax_repartition_line_id=(
        SELECT id FROM account_tax_repartition_line WHERE tax_id=$1 AND document_type='invoice'
        AND repartition_type='tax'),display_type='tax' WHERE move_id=$2 AND balance<0",
            &[&tax, &receipt]
        )
        .await
        .unwrap(),
        1
    );
    conn.execute(
        "INSERT INTO bench_config VALUES ($1,$2,$3,$4,$5)",
        &[&n, &ordinary, &receipt, &sale, &purchase],
    )
    .await
    .unwrap();
    eprintln!("Loading {n} moves over 1095 days, report range {from} to {to}");
    let started = Instant::now();
    // Bulk-load before the initial backfill. No readers are attached to this test database.
    conn.batch_execute(
        "BEGIN;
        DROP TRIGGER erp_htap_row ON public.account_move;
        DROP TRIGGER erp_htap_row ON public.account_move_line;
        DROP TABLE erp_htap.account_move,erp_htap.account_move_line;
        SELECT pg_temp.populate_ledger();
        COMMIT;",
    )
    .await
    .unwrap();
    eprintln!("Source loaded in {:?}", started.elapsed());
    conn.batch_execute(
        "BEGIN;
        SELECT erp_htap.provision('account_move');
        SELECT erp_htap.provision('account_move_line');
        COMMIT;",
    )
    .await
    .unwrap();
    for table in [
        "public.account_move",
        "public.account_move_line",
        "erp_htap.account_move",
        "erp_htap.account_move_line",
    ] {
        conn.batch_execute(&format!("VACUUM ANALYZE {table}"))
            .await
            .unwrap();
    }
    let counts = conn
        .query_one(
            "SELECT (SELECT count(*) FROM public.account_move),
        (SELECT count(*) FROM public.account_move_line),
        (SELECT count(*) FROM erp_htap.account_move),
        count(*), sum(debit)=sum(credit) AND sum(balance)=0 FROM erp_htap.account_move_line",
            &[],
        )
        .await
        .unwrap();
    let n = i64::from(n);
    for (i, expected) in [n, n * 2, n, n * 2].into_iter().enumerate() {
        assert_eq!(counts.get::<_, i64>(i), expected);
    }
    assert!(counts.get::<_, bool>(4));
    eprintln!(
        "Verified {n} moves and {} balanced lines on both paths after {:?}",
        n * 2,
        started.elapsed()
    );
    let secured = policy_orm(&db, &orm).await;
    let mut expected = Vec::new();
    let mut filtered = Vec::new();
    let mut samples = vec![[Vec::<f64>::new(), Vec::new()]; REPORTS.len()];
    let mut projected = true;
    for round in 0..4 {
        for htap in [round % 2 == 1, round % 2 == 0] {
            if htap != projected {
                conn.batch_execute(if htap {
                    include_str!("projected.sql")
                } else {
                    include_str!("source.sql")
                })
                .await
                .unwrap();
                projected = htap;
            }
            for (i, input) in options.iter().enumerate() {
                let mut tx = secured
                    .begin_opts(
                        BeginOptions::new(erp_orm::UserId::new(reader).unwrap())
                            .read_only("reporting.report.erp_report_lines"),
                    )
                    .await
                    .unwrap();
                tx.capture_statements(true);
                let now = Instant::now();
                let output = render(&mut tx, input).await;
                let ms = now.elapsed().as_secs_f64() * 1000.;
                assert_eq!(
                    tx.captured()
                        .iter()
                        .any(|s| s.contains("pg_catalog,erp_htap,public")),
                    matches!(
                        REPORTS[i],
                        "posted_journal_activity"
                            | "account_movements"
                            | "ledger_trial_balance"
                            | "balance_sheet"
                            | "profit_loss"
                            | "tax_report"
                            | "invoice_analysis"
                            | "invoice_pivot_graph"
                    ),
                    "{}",
                    REPORTS[i]
                );
                if round == 0 && input.is_null() {
                    let drafts = Output::Pivot(invoice_pivot(&mut tx, "draft").await);
                    assert_ne!(drafts, output);
                    if htap {
                        assert_eq!(filtered[i], drafts, "filtered pivot");
                    } else {
                        filtered.push(drafts);
                    }
                } else if round == 0 {
                    let mut filters = input.clone();
                    filters["hide_zero"] = json!(true);
                    filters["search"] = json!("102901");
                    filters["date"]["to"] = json!(from);
                    let result = render(&mut tx, &filters).await;
                    if htap {
                        assert_eq!(filtered[i], result, "filtered {}", REPORTS[i]);
                    } else {
                        filtered.push(result);
                    }
                }
                tx.rollback().await.unwrap();
                if round == 0 && !htap {
                    expected.push(output);
                } else {
                    assert_eq!(expected[i], output, "{}", REPORTS[i]);
                }
                if round > 0 {
                    samples[i][usize::from(htap)].push(ms);
                }
                eprintln!("round={round} htap={htap} {} {ms:.2}ms", REPORTS[i]);
            }
        }
    }
    if !projected {
        conn.batch_execute(include_str!("projected.sql"))
            .await
            .unwrap();
    }
    for (name, mut pair) in REPORTS.iter().zip(samples) {
        for series in &mut pair {
            series.sort_by(f64::total_cmp);
        }
        eprintln!("MEDIAN {name} {:.2} {:.2}", pair[0][1], pair[1][1]);
    }
}
