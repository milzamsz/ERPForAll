// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_fields::RecId;
use erp_orm::Command;
use serde_json::{Value as Json, json};

struct Chart {
    company: i64,
    currency: i64,
    journal: i64,
    partner: i64,
    day: Date,
}
async fn entry(
    tx: &mut Transaction,
    c: &Chart,
    first: i64,
    second: i64,
    amount: i64,
) -> (i64, i64, i64) {
    let line = |account, balance: i64| {
        Command::create(
            RawVals::new()
                .set_cell("name", Cell::Str("Original".into()))
                .set_cell("account_id", Cell::Id(account))
                .set_cell("partner_id", Cell::Id(c.partner))
                .set_cell("currency_id", Cell::Id(c.currency))
                .set_cell("balance", Cell::Decimal(Decimal::from(balance))),
        )
    };
    let m = create(
        tx,
        "account.move",
        RawVals::new()
            .set_cell("move_type", Cell::Str("entry".into()))
            .set_cell("date", Cell::Date(c.day))
            .set_cell("company_id", Cell::Id(c.company))
            .set_cell("journal_id", Cell::Id(c.journal))
            .set_cell("currency_id", Cell::Id(c.currency))
            .set_cell("partner_id", Cell::Id(c.partner))
            .set_commands("line_ids", [line(first, amount), line(second, -amount)]),
    )
    .await;
    m.call::<_, ()>(tx, "action_post", ()).await.unwrap();
    let lines = tx
        .query(
            "SELECT id::bigint FROM account_move_line WHERE move_id=$1 ORDER BY balance DESC",
            &[&m.int().unwrap()],
        )
        .await
        .unwrap();
    (m.int().unwrap(), lines[0].get(0), lines[1].get(0))
}
async fn restore(tx: &mut Transaction, original: &Json) -> erp_fields::Result<i64> {
    tx.env()
        .records("hr.expense.history")?
        .call(tx, "restore_original", (original.to_string(),))
        .await
}
#[test]
fn completed_expense_evidence_binds_existing_books_and_keeps_the_receipt_private() {
    run(|| async {
        let (db, orm) = installed(&["hr_expense"], true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = external(&mut tx, "base", "main_company").await;
        ensure_admin(&mut tx, company).await;
        let ctx = Context::new().with_company_id(company);
        let currency = external(&mut tx, "base", "USD").await;
        let journal = external(&mut tx, "account", "journal_demo_general").await;
        let cost = external(&mut tx, "account", "account_demo_purchases").await;
        let payable = external(&mut tx, "account", "account_demo_payable").await;
        let clearing = external(&mut tx, "account", "account_demo_bank").await;
        let employee = external(&mut tx, "hr", "hr_demo_emp_nadia").await;
        let partner = create(
            &mut tx,
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str("Employee".into())),
        )
        .await
        .int()
        .unwrap();
        let c = Chart {
            company,
            currency,
            journal,
            partner,
            day: Date::parse_odoo("2026-06-04").unwrap(),
        };
        let (claim, costline, control) = entry(&mut tx, &c, cost, payable, 80).await;
        let (_, payment, _) = entry(&mut tx, &c, payable, clearing, 80).await;
        tx.env()
            .records("account.move.line")
            .unwrap()
            .browse([control, payment])
            .unwrap()
            .call::<_, ()>(&mut tx, "reconcile", ())
            .await
            .unwrap();
        let allocation:i64=tx.query("SELECT id::bigint FROM account_partial_reconcile WHERE debit_move_id=$1 AND credit_move_id=$2",&[&payment,&control]).await.unwrap()[0].get(0);
        let (company_claim, company_cost, _) = entry(&mut tx, &c, cost, clearing, 50).await;
        let (reversed, rev_cost, _) = entry(&mut tx, &c, cost, clearing, 30).await;
        let (reversal, _, _) = entry(&mut tx, &c, clearing, cost, 30).await;
        let importer_group = external(&mut tx, "hr_expense", "group_history_importer").await;
        let finance = external(&mut tx, "account", "group_account_manager").await;
        let internal = external(&mut tx, "base", "group_user").await;
        let mut users = Vec::new();
        for (login, roles) in [
            ("legacy-import", vec![finance, importer_group]),
            ("ordinary-staff", vec![internal]),
            ("claimant", vec![internal]),
        ] {
            let p = create(
                &mut tx,
                "res.partner",
                RawVals::new().set_cell("name", Cell::Str(login.into())),
            )
            .await
            .int()
            .unwrap();
            users.push(
                create(
                    &mut tx,
                    "res.users",
                    RawVals::new()
                        .set_cell("name", Cell::Str(login.into()))
                        .set_cell("login", Cell::Str(login.into()))
                        .set_cell("company_id", Cell::Id(company))
                        .set_cell("partner_id", Cell::Id(p))
                        .set_commands(
                            "company_ids",
                            [Command::Set(vec![RecId::from_real(company).unwrap()])],
                        )
                        .set_commands(
                            "group_ids",
                            [Command::Set(
                                roles
                                    .into_iter()
                                    .map(|r| RecId::from_real(r).unwrap())
                                    .collect(),
                            )],
                        ),
                )
                .await
                .int()
                .unwrap(),
            );
        }
        tx.env()
            .records("hr.employee")
            .unwrap()
            .browse([employee])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("user_id", Cell::Id(users[2])),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let policy = ui_orm(&db, &orm).await;
        let start = |id| policy.begin_with(erp_orm::UserId::new(id).unwrap(), ctx.clone());
        let original = |key: &str,
                        mv: i64,
                        costline: i64,
                        amount: &str,
                        paid_by: &str,
                        state: &str| json!({"source_system":"prior payroll","source_key":key,"name":"Expense report","company_id":company,"employee_id":employee,"company_currency_id":currency,"date":"2026-06-04","paid_by":paid_by,"state":state,"amount_company":amount,"move_id":mv,"items":[{"key":"original line","name":"Travel","date":"2026-06-04","currency_id":currency,"amount":amount,"amount_company":amount,"cost_line_ids":[costline]}]});
        let mut personal = original("emp-paid", claim, costline, "80", "employee", "paid");
        personal["approved_at"] = "2026-06-01 06:00:00".into();
        personal["settlements"] = json!([{"partial_id":allocation,"claim_line_id":control,"counterpart_line_id":payment,"date":"2026-06-04","amount":"80"}]);
        personal["receipts"] = json!([{"key":"proof","item_key":"original line","name":"proof.txt","mimetype":"text/plain","size":3,"sha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"}]);
        let corporate = original(
            "corporate",
            company_claim,
            company_cost,
            "50",
            "company",
            "paid",
        );
        let mut cancelled = original("rev", reversed, rev_cost, "30", "company", "reversed");
        cancelled["reversal_id"] = reversal.into();
        let mut tx = start(users[1]).await.unwrap();
        assert!(restore(&mut tx, &personal).await.is_err());
        drop(tx);
        let mut tx = start(users[0]).await.unwrap();
        let rows=tx.query("SELECT (SELECT count(*) FROM account_move),(SELECT count(*) FROM account_partial_reconcile), (SELECT count(*) FROM hr_expense)",&[]).await.unwrap();
        let before: (i64, i64, i64) = (rows[0].get(0), rows[0].get(1), rows[0].get(2));
        let id = restore(&mut tx, &personal).await.unwrap();
        assert_eq!(restore(&mut tx, &personal).await.unwrap(), id);
        restore(&mut tx, &corporate).await.unwrap();
        restore(&mut tx, &cancelled).await.unwrap();
        let r = tx
            .env()
            .records("hr.expense.history")
            .unwrap()
            .browse([id])
            .unwrap();
        assert_eq!(
            r.related(&mut tx, "settlement_ids")
                .await
                .unwrap()
                .int()
                .unwrap(),
            allocation
        );
        let item = r.related(&mut tx, "item_ids").await.unwrap();
        assert_eq!(
            item.related(&mut tx, "cost_line_ids")
                .await
                .unwrap()
                .int()
                .unwrap(),
            costline
        );
        let Value::Map(action) = r
            .call::<_, Value>(&mut tx, "action_open_receipts", ())
            .await
            .unwrap()
        else {
            panic!("Expected original receipt navigation");
        };
        assert_eq!(
            action.get("res_model"),
            Some(&Value::str("hr.expense.history.receipt"))
        );
        assert_eq!(
            action.get("domain"),
            Some(&Value::list([Value::list([
                Value::str("report_id"),
                Value::str("="),
                Value::Int(id)
            ])]))
        );
        let file = r.related(&mut tx, "receipt_ids").await.unwrap();
        let receipt_id = file.int().unwrap();
        file.call::<_, ()>(&mut tx, "restore_content", ("YWJj".to_owned(),))
            .await
            .unwrap();
        file.call::<_, ()>(&mut tx, "restore_content", ("YWJj".to_owned(),))
            .await
            .unwrap();
        assert_eq!(
            file.cell(&mut tx, "content_verified").await.unwrap(),
            Cell::Bool(true)
        );
        let rows=tx.query("SELECT (SELECT count(*) FROM account_move),(SELECT count(*) FROM account_partial_reconcile),(SELECT count(*) FROM hr_expense)",&[]).await.unwrap();
        assert_eq!(
            (
                rows[0].get::<_, i64>(0),
                rows[0].get::<_, i64>(1),
                rows[0].get::<_, i64>(2)
            ),
            before
        );
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(users[2]).await.unwrap();
        let own = tx
            .env()
            .records("hr.expense.history.receipt")
            .unwrap()
            .browse([receipt_id])
            .unwrap();
        assert!(
            matches!(own.cell(&mut tx,"content").await.unwrap(),Cell::Bytes(bytes) if &bytes[..]==b"abc")
        );
        let report = tx
            .env()
            .records("hr.expense.history")
            .unwrap()
            .browse([id])
            .unwrap();
        assert!(report.cell(&mut tx, "original").await.is_err());
        drop(tx);
        let mut tx = start(users[0]).await.unwrap();
        let mut unproven = personal.clone();
        unproven["source_key"] = "no-cash-or-payable-settlement".into();
        unproven["paid_by"] = "company".into();
        unproven["settlements"] = json!([]);
        let reason = restore(&mut tx, &unproven).await.unwrap_err().to_string();
        assert!(
            reason.contains("cash, card or reconciled settlement"),
            "{reason}"
        );
        drop(tx);
        let mut tx = start(users[0]).await.unwrap();
        let mut changed = personal.clone();
        changed["name"] = "Changed".into();
        assert!(restore(&mut tx, &changed).await.is_err());
        drop(tx);
        let mut tx = start(users[0]).await.unwrap();
        let mut wrong = personal.clone();
        wrong["source_key"] = "bad".into();
        wrong["settlements"][0]["amount"] = "79".into();
        assert!(restore(&mut tx, &wrong).await.is_err());
        drop(tx);
        let mut tx = start(users[0]).await.unwrap();
        let f = tx
            .env()
            .records("hr.expense.history.receipt")
            .unwrap()
            .browse([receipt_id])
            .unwrap();
        assert!(
            f.call::<_, ()>(&mut tx, "restore_content", ("eHl6".to_owned(),))
                .await
                .is_err()
        );
        drop(tx);
        let mut tx = start(users[1]).await.unwrap();
        let f = tx
            .env()
            .records("hr.expense.history.receipt")
            .unwrap()
            .browse([receipt_id])
            .unwrap();
        assert!(f.cell(&mut tx, "content").await.is_err());
    })
}

async fn person(tx: &mut Transaction, name: &str, group: i64, company: i64) -> i64 {
    create(
        tx,
        "res.users",
        RawVals::new()
            .set_cell("name", Cell::Str(name.into()))
            .set_cell("login", Cell::Str(name.into()))
            .set_cell("company_id", Cell::Id(company))
            .set_commands(
                "company_ids",
                [Command::link(RecId::from_real(company).unwrap())],
            )
            .set_commands(
                "group_ids",
                [Command::link(RecId::from_real(group).unwrap())],
            ),
    )
    .await
    .int()
    .unwrap()
}
#[path = "historical/claimant.rs"]
mod claimant;

#[path = "historical/empty.rs"]
mod empty;

#[path = "historical/streamed.rs"]
mod streamed;
