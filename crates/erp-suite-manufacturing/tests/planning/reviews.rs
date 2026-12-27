// SPDX-License-Identifier: MIT OR Apache-2.0
#[path = "landed_reviews.rs"]
mod landed_reviews;
#[path = "posting_configuration.rs"]
mod posting_configuration;
use super::*;
use erp_addon_base::ir_config_setting::{read_values, write_values};
use erp_fields::RecId;
use erp_orm::Command;
use erp_sdk::{
    serde_json::json,
    views::wire::{SettingsScope, WireId},
};

pub(super) async fn enable(tx: &mut Transaction, company: i64, key: &str) {
    let env = tx.env().with_company(company).unwrap();
    let scope = || SettingsScope::Company {
        company_id: WireId::try_from(u64::try_from(company).unwrap()).unwrap(),
    };
    let current = read_values(&env, tx, scope(), vec![key.into()])
        .await
        .unwrap();
    let revision = json!(current)["revision"].as_str().unwrap().to_owned();
    write_values(
        &env,
        tx,
        scope(),
        revision,
        vec![(key.into(), Value::Bool(true))],
    )
    .await
    .unwrap();
}

pub(super) async fn staff(tx: &mut Transaction, company: i64, group: i64, login: &str) -> i64 {
    let partner = create(
        tx,
        "res.partner",
        RawVals::new().set_cell("name", Cell::Str(login.into())),
    )
    .await
    .int()
    .unwrap();
    create(
        tx,
        "res.users",
        RawVals::new()
            .set_cell("name", Cell::Str(login.into()))
            .set_cell("login", Cell::Str(login.into()))
            .set_cell("partner_id", Cell::Id(partner))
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

async fn book(tx: &mut Transaction, company: i64, date: Date, method: &str) {
    let mut values = RawVals::new()
        .set_cell("name", Cell::Str("Standard cost control".into()))
        .set_cell("company_id", Cell::Id(company))
        .set_cell("effective_from", Cell::Date(date))
        .set_cell("method", Cell::Str(method.into()));
    for (field, kind, code) in [
        ("asset_id", "asset_current", "INV1200"),
        ("grni_id", "liability_current", "INV2100"),
        ("cogs_id", "expense_direct_cost", "INV6100"),
        ("adjustment_id", "expense", "INV6200"),
        ("variance_id", "expense", "INV6300"),
    ] {
        let id = create(
            tx,
            "account.account",
            RawVals::new()
                .set_cell("name", Cell::Str(code.into()))
                .set_cell("code", Cell::Str(code.into()))
                .set_commands(
                    "company_ids",
                    [Command::link(RecId::from_real(company).unwrap())],
                )
                .set_cell("account_type", Cell::Str(kind.into())),
        )
        .await
        .int()
        .unwrap();
        values.insert(field.into(), Cell::Id(id));
        if field == "asset_id" {
            let journal = create(
                tx,
                "account.journal",
                RawVals::new()
                    .set_cell("name", Cell::Str("Inventory review".into()))
                    .set_cell("type", Cell::Str("general".into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("code", Cell::Str("IVAL".into()))
                    .set_cell("default_account_id", Cell::Id(id)),
            )
            .await
            .int()
            .unwrap();
            values.insert("journal_id".into(), Cell::Id(journal));
        }
    }
    create(tx, "stock.posting.book", values)
        .await
        .call::<_, ()>(tx, "action_publish", ())
        .await
        .unwrap();
}

#[test]
fn a_new_book_needs_a_variance_account_under_every_costing_method() {
    run(|| async {
        let (db, initial) = installed(&["valuation"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        let first = Date::from_ymd(2024, 1, 31).unwrap();
        book(&mut tx, company, first, "fifo").await;
        let row = tx
            .query(
                "SELECT id,journal_id::int8,asset_id::int8,grni_id::int8,cogs_id::int8,adjustment_id::int8,variance_id::int8
                 FROM stock_posting_book WHERE company_id=$1 AND published",
                &[&company],
            )
            .await
            .unwrap()
            .remove(0);
        let (ledger, variance): (i64, i64) = (row.get(0), row.get(6));
        // A book published before the rule has no variance account. It can still be retired.
        tx.execute(
            "UPDATE stock_posting_book SET variance_id=NULL WHERE id=$1",
            &[&ledger],
        )
        .await
        .unwrap();
        tx.invalidate_all().await.unwrap();
        let old = tx
            .env()
            .records("stock.posting.book")
            .unwrap()
            .browse([ledger])
            .unwrap();
        old.write(
            &mut tx,
            RawVals::new()
                .set_cell("effective_to", Cell::Date(first))
                .set_cell("change_reason", Cell::Str("Retire the old book".into())),
        )
        .await
        .unwrap();

        let next = Date::from_ymd(2024, 2, 1).unwrap();
        // The rule comes before the checks of a primary book's opening balance.
        let mut live = RawVals::new()
            .set_cell("name", Cell::Str("Next live book".into()))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("effective_from", Cell::Date(next))
            .set_cell("method", Cell::Str("fifo".into()));
        for (index, field) in [
            "journal_id",
            "asset_id",
            "grni_id",
            "cogs_id",
            "adjustment_id",
        ]
        .into_iter()
        .enumerate()
        {
            live.insert(field.into(), Cell::Id(row.get(index + 1)));
        }
        let live = create(&mut tx, "stock.posting.book", live).await;
        let refused = tx
            .savepoint(async |tx| live.call::<_, ()>(tx, "action_publish", ()).await)
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("Cost variance account"),
            "{refused}"
        );
        // The older book names the account it lacks. A draft cannot do without it, so its hint about
        // optional accounts leaves it out.
        for (book, lacks) in [(&old, true), (&live, false)] {
            let guidance = book.cell(&mut tx, "account_guidance").await.unwrap();
            assert!(
                matches!(&guidance, Cell::Str(text)
                    if text.contains("Vendor returns need Cost variance.") == lacks),
                "{guidance:?}"
            );
        }
        for method in [
            "standard",
            "average",
            "fifo",
            "specific",
            "periodic_average",
        ] {
            let mut values = RawVals::new()
                .set_cell("name", Cell::Str(format!("Next {method} book").into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("purpose", Cell::Str("simulation".into()))
                .set_cell("effective_from", Cell::Date(next))
                .set_cell("method", Cell::Str(method.into()));
            for (index, field) in [
                "journal_id",
                "asset_id",
                "grni_id",
                "cogs_id",
                "adjustment_id",
            ]
            .into_iter()
            .enumerate()
            {
                values.insert(field.into(), Cell::Id(row.get(index + 1)));
            }
            let draft = create(&mut tx, "stock.posting.book", values).await;
            let refused = tx
                .savepoint(async |tx| draft.call::<_, ()>(tx, "action_publish", ()).await)
                .await
                .unwrap_err();
            // Standard cost was already guarded by the table constraint, with its own message.
            assert!(
                method == "standard" || refused.to_string().contains("Cost variance account"),
                "{method}: {refused}"
            );
            assert_eq!(
                draft.cell(&mut tx, "published").await.unwrap(),
                Cell::Bool(false)
            );
            draft
                .write(
                    &mut tx,
                    RawVals::new().set_cell("variance_id", Cell::Id(variance)),
                )
                .await
                .unwrap();
            draft
                .call::<_, ()>(&mut tx, "action_publish", ())
                .await
                .unwrap();
            let today = erp_addon_base::company_calendar::business_date(&mut tx, company)
                .await
                .unwrap();
            let refused = tx
                .savepoint(async |tx| {
                    draft
                        .write(
                            tx,
                            RawVals::new()
                                .set_cell("variance_id", Cell::Null)
                                .set_cell("change_reason", Cell::Str("Remove the account".into()))
                                .set_cell("change_from", Cell::Date(today)),
                        )
                        .await
                })
                .await
                .unwrap_err();
            assert!(
                refused.to_string().contains("Cost variance account"),
                "{method}: {refused}"
            );
        }
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn adjustment_inbox_uses_the_real_manager_and_preserves_the_preparer() {
    run(|| async {
        let (db, initial) = installed(&["valuation", "approvals"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        ensure_admin(&mut tx, company).await;
        let group = xid(&mut tx, "account", "group_account_manager").await;
        let preparer = staff(&mut tx, company, group, "cost-preparer").await;
        let manager = staff(&mut tx, company, group, "independent-manager").await;
        let product = create(
            &mut tx,
            "product.product",
            RawVals::new()
                .set_cell("name", Cell::Str("Sample component".into()))
                .set_cell("type", Cell::Str("consu".into()))
                .set_cell("is_storable", Cell::Bool(true)),
        )
        .await
        .int()
        .unwrap();
        let today = erp_addon_base::company_calendar::business_date(&mut tx, company)
            .await
            .unwrap();
        book(&mut tx, company, today, "standard").await;
        enable(&mut tx, company, "approvals.cost_adjustments").await;
        tx.commit().await.unwrap();

        let orm = policy_orm(&db, &initial).await;
        let mut tx = orm.begin(UserId::new(preparer).unwrap()).await.unwrap();
        let doc = create(
            &mut tx,
            "stock.cost.adjustment",
            RawVals::new()
                .set_cell("name", Cell::Str("Unit price".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("product_id", Cell::Id(product))
                .set_cell("kind", Cell::Str("standard_revaluation".into()))
                .set_cell("date", Cell::Date(today))
                .set_cell("reason", Cell::Str("Reviewed quote".into()))
                .set_cell("amount", Cell::Decimal(45.into())),
        )
        .await;
        let id = doc.int().unwrap();
        doc.call::<_, ()>(&mut tx, "action_submit", ())
            .await
            .unwrap();
        assert!(
            doc.call::<_, ()>(&mut tx, "action_approve", ())
                .await
                .is_err()
        );
        tx.commit().await.unwrap();
        drop(tx);
        // The system has no manager role and cannot withdraw this user's submission.
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let other = tx
            .env()
            .with_company(company)
            .unwrap()
            .records("stock.cost.adjustment")
            .unwrap()
            .browse([id])
            .unwrap();
        let denied = other
            .call::<_, ()>(&mut tx, "action_withdraw", ())
            .await
            .unwrap_err();
        assert_eq!(denied.kind(), erp_fields::ErrorKind::Validation);
        assert!(denied.to_string().contains("Only the preparer"));
        tx.rollback().await.unwrap();

        let mut tx = orm.begin(UserId::new(manager).unwrap()).await.unwrap();
        let pending = tx
            .env()
            .records("stock.cost.adjustment")
            .unwrap()
            .browse([id])
            .unwrap();
        pending
            .call::<_, ()>(&mut tx, "action_withdraw", ())
            .await
            .unwrap();
        assert_eq!(
            tx.query(
                "SELECT 1 FROM stock_cost_adjustment a JOIN ir_approval_request r
             ON r.document_id=a.id AND r.target_model='stock.cost.adjustment'
             WHERE a.id=$1 AND a.state='draft' AND a.submitted_by IS NULL AND a.write_uid=$2
               AND r.state='cancelled' AND r.decider_id=$2 AND r.requester_id=$3",
                &[&id, &manager, &preparer],
            )
            .await
            .unwrap()
            .len(),
            1
        );
        assert!(
            pending
                .call::<_, ()>(&mut tx, "action_withdraw", ())
                .await
                .is_err()
        );
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm.begin(UserId::new(preparer).unwrap()).await.unwrap();
        let draft = tx
            .env()
            .records("stock.cost.adjustment")
            .unwrap()
            .browse([id])
            .unwrap();
        draft
            .call::<_, ()>(&mut tx, "action_submit", ())
            .await
            .unwrap();
        let row=tx.query("SELECT id,document_title,payload FROM ir_approval_request WHERE target_model='stock.cost.adjustment' AND document_id=$1 AND state='pending' AND requester_id=$2 AND document_company_id=$3",&[&id,&preparer,&company]).await.unwrap();
        assert_eq!(row.len(), 1);
        assert!(row[0].get::<_, String>(1).contains("45"));
        let receipt: i64 = row[0].get(0);
        let digest: String = row[0].get(2);
        tx.commit().await.unwrap();
        let mut tx = orm.begin(UserId::new(manager).unwrap()).await.unwrap();
        let request = tx
            .env()
            .records("approval.request.view")
            .unwrap()
            .browse([receipt])
            .unwrap()
            .with_context([
                ("approval_step", Value::Int(1)),
                ("approval_digest", Value::str(&digest)),
            ]);
        request
            .call::<_, ()>(&mut tx, "action_approve", ())
            .await
            .unwrap();
        tx.env()
            .records("stock.cost.adjustment")
            .unwrap()
            .browse([id])
            .unwrap()
            .call::<_, ()>(&mut tx, "action_approve", ())
            .await
            .unwrap();
        assert_eq!(tx.query("SELECT 1 FROM stock_cost_adjustment a JOIN ir_approval_decision d ON d.request_id=$2 AND d.reviewer_id=a.approved_by WHERE a.id=$1 AND a.state='posted' AND a.approved_by=$3 AND a.submitted_by=$4 AND d.approved",&[&id,&receipt,&manager,&preparer]).await.unwrap().len(),1);
        tx.commit().await.unwrap();
    });
}
