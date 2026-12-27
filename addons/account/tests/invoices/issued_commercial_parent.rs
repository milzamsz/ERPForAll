// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

#[tokio::test]
async fn issued_parent_preserves_address_bank_amounts_and_every_original_financial_item() {
    Box::pin(exercise()).await;
}

async fn exercise() {
    let h = native_models()
        .policy(
            erp_testkit::FieldPolicy::new()
                .member(70512, ["base.group_user"])
                .member(1, ["account.group_account_manager", "base.group_user"]),
        )
        .schema_sync_options(erp_testkit::SchemaSyncOptions::inline().lifecycle(true))
        .build()
        .await
        .unwrap();
    let mut tx = h.begin().await.unwrap();
    posting_groups::seed(&mut tx, false).await;
    let b = books(&mut tx, "Issued party").await;
    let other = company(&mut tx, "Other party company").await;
    let env = tx.env().with_company(b.company).unwrap();
    let parties = env.records("res.partner").unwrap();
    let address = parties
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Billing address"))
                    .set_cell("parent_id", Cell::Id(b.customer))
                    .set_cell("type", text("invoice")),
            ],
        )
        .await
        .unwrap()
        .int()
        .unwrap();
    let bank = env
        .records("res.partner.bank")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("partner_id", Cell::Id(b.customer))
                    .set_cell("account_number", text("8080000101")),
            ],
        )
        .await
        .unwrap()
        .int()
        .unwrap();
    let wrong = partner(&mut tx, "Unrelated vendor").await;
    let foreign_bank = env
        .records("res.partner.bank")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("partner_id", Cell::Id(wrong))
                    .set_cell("account_number", text("8080000102")),
            ],
        )
        .await
        .unwrap()
        .int()
        .unwrap();
    let vals = || {
        invoice(
            "in_invoice",
            address,
            vec![product_line("1", "100", "0", &[b.purchase_tax])],
        )
        .set_cell("journal_id", Cell::Id(b.purchase))
        .set_cell("partner_bank_id", Cell::Id(bank))
    };
    let model = moves(&tx, b.company);
    let doc = model.create(&mut tx, vec![vals()]).await.unwrap();
    let mid = doc.int().unwrap();
    let ordinary = model.create(&mut tx, vec![vals()]).await.unwrap();
    ordinary
        .call::<_, ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    for (alias, model, id) in [
        ("bill", "account.move", mid),
        ("parent", "res.partner", b.customer),
        ("stranger", "res.partner", wrong),
    ] {
        tx.execute(
            "INSERT INTO ir_model_data(module,name,model,res_id) VALUES ('archive',$1,$2,$3)",
            &[&alias, &model, &id],
        )
        .await
        .unwrap();
    }
    let items=tx.query("SELECT id::int8,display_type,balance::text,amount_currency::text,date_maturity::text,partner_id::int8
                        FROM account_move_line WHERE move_id=$1 ORDER BY id",&[&mid]).await.unwrap();
    assert_eq!(items.len(), 3);
    let mut refs = vec![];
    let mut installment = String::new();
    let mut base = String::new();
    let mut foreign = String::new();
    let mut maturity = String::new();
    for item in items {
        let id = item.get::<_, i64>(0);
        let name = format!("original{id}");
        tx.execute("INSERT INTO ir_model_data(module,name,model,res_id) VALUES ('archive',$1,'account.move.line',$2)",&[&name,&id]).await.unwrap();
        let alias = format!("archive.{name}");
        assert_eq!(
            item.get::<_, i64>(5),
            b.customer,
            "the firm carries the items"
        );
        if item.get::<_, String>(1) == "payment_term" {
            installment = alias.clone();
            base = item.get(2);
            foreign = item.get(3);
            maturity = item.get(4);
        }
        refs.push(alias);
    }
    // a draft staged before the items moved to the firm still names the billing contact on them
    tx.execute(
        "UPDATE account_move_line SET partner_id=$1 WHERE move_id=$2",
        &[&address, &mid],
    )
    .await
    .unwrap();
    let args = || {
        (
            "archive.bill".to_string(),
            maturity.clone(),
            vec![installment.clone()],
            vec![maturity.clone()],
            vec![base.clone()],
            vec![foreign.clone()],
            "archive.parent".to_string(),
            refs.clone(),
        )
    };
    let action = "action_post_with_issued_commercial_parent";
    let snapshot="SELECT jsonb_agg(jsonb_build_array(id,display_type,company_id,account_id,currency_id,balance,amount_currency,
                        date,date_maturity,tax_repartition_line_id,analytic_distribution) ORDER BY id)::text FROM account_move_line WHERE move_id=$1";
    let before: String = tx.query(snapshot, &[&mid]).await.unwrap()[0].get(0);
    let denied = env
        .with_user(70512)
        .sudo(false)
        .records("account.move")
        .unwrap()
        .browse([mid])
        .unwrap();
    let failure = denied
        .call::<_, ()>(&mut tx, action, args())
        .await
        .unwrap_err();
    assert_eq!(failure.kind(), erp_sdk::ErrorKind::Access, "{failure}");
    let mut incomplete = args();
    incomplete.7.pop();
    assert!(
        doc.call::<_, ()>(&mut tx, action, incomplete)
            .await
            .is_err()
    );
    let mut unrelated = args();
    unrelated.6 = "archive.stranger".to_string();
    assert!(doc.call::<_, ()>(&mut tx, action, unrelated).await.is_err());
    let mut duplicate = args();
    duplicate.7[1] = duplicate.7[0].clone();
    assert!(doc.call::<_, ()>(&mut tx, action, duplicate).await.is_err());
    tx.execute(
        "UPDATE res_partner SET company_id=$1 WHERE id=$2",
        &[&other, &b.customer],
    )
    .await
    .unwrap();
    assert!(doc.call::<_, ()>(&mut tx, action, args()).await.is_err());
    tx.execute(
        "UPDATE res_partner SET company_id=NULL WHERE id=$1",
        &[&b.customer],
    )
    .await
    .unwrap();
    // Simulate staged legacy data with a foreign beneficiary. The archive path must
    // apply the same recipient checks as a newly entered vendor bill.
    tx.execute(
        "UPDATE account_move SET partner_bank_id=$1 WHERE id=$2",
        &[&foreign_bank, &mid],
    )
    .await
    .unwrap();
    let invalid = doc
        .call::<_, ()>(&mut tx, action, args())
        .await
        .unwrap_err();
    assert!(invalid.to_string().contains("bank"), "{invalid}");
    tx.execute(
        "UPDATE account_move SET partner_bank_id=$1 WHERE id=$2",
        &[&bank, &mid],
    )
    .await
    .unwrap();
    assert_eq!(doc.cell(&mut tx, "state").await.unwrap(), text("draft"));
    // a tax at a rate of its own leaves an item that no issued document has
    let kinds = "UPDATE account_move_line SET display_type=$2::text WHERE move_id=$1 AND display_type=$3::text";
    tx.execute(kinds, &[&mid, &"tax_exchange", &"tax"])
        .await
        .unwrap();
    let refusal = doc.call::<_, ()>(&mut tx, action, args()).await;
    let refusal = refusal.unwrap_err();
    assert!(
        refusal.message().contains("Rate of the document"),
        "{refusal}"
    );
    tx.execute(kinds, &[&mid, &"tax", &"tax_exchange"])
        .await
        .unwrap();
    doc.call::<_, ()>(&mut tx, action, args()).await.unwrap();
    let audit = doc.cell(&mut tx, "issued_installments").await.unwrap();
    doc.call::<_, ()>(&mut tx, action, args()).await.unwrap();
    assert_eq!(
        doc.cell(&mut tx, "issued_installments").await.unwrap(),
        audit
    );
    assert_eq!(
        doc.cell(&mut tx, "partner_id").await.unwrap(),
        Cell::Id(address)
    );
    assert_eq!(
        doc.cell(&mut tx, "partner_bank_id").await.unwrap(),
        Cell::Id(bank)
    );
    assert_eq!(doc.cell(&mut tx, "state").await.unwrap(), text("posted"));
    assert_eq!(
        tx.query(snapshot, &[&mid]).await.unwrap()[0].get::<_, String>(0),
        before
    );
    let result=tx.query("SELECT l.move_id::int8,l.partner_id::int8,l.id::int8,l.display_type,l.balance::text FROM account_move_line l
                         WHERE l.move_id=ANY($1::int8[])", &[&[mid,ordinary.int().unwrap()].as_slice()]).await.unwrap();
    assert_eq!(result.len(), 6);
    for row in result {
        assert_eq!(row.get::<_, i64>(1), b.customer);
        if row.get::<_, String>(3) == "payment_term" {
            let item = env
                .records("account.move.line")
                .unwrap()
                .browse([row.get::<_, i64>(2)])
                .unwrap();
            assert_eq!(
                item.cell(&mut tx, "amount_residual").await.unwrap(),
                Cell::Decimal(d(&row.get::<_, String>(4)))
            );
            assert_eq!(
                item.cell(&mut tx, "partner_id").await.unwrap(),
                Cell::Id(b.customer)
            );
        }
    }
    let ordinary_id = ordinary.int().unwrap();
    tx.execute("INSERT INTO ir_model_data(module,name,model,res_id) VALUES ('archive','ordinary','account.move',$1)",
               &[&ordinary_id]).await.unwrap();
    let mut preexisting = args();
    preexisting.0 = "archive.ordinary".to_string();
    preexisting.7.clear();
    for row in tx
        .query(
            "SELECT id::int8,display_type FROM account_move_line WHERE move_id=$1 ORDER BY id",
            &[&ordinary_id],
        )
        .await
        .unwrap()
    {
        let id = row.get::<_, i64>(0);
        let name = format!("preexisting{id}");
        tx.execute("INSERT INTO ir_model_data(module,name,model,res_id) VALUES ('archive',$1,'account.move.line',$2)",&[&name,&id]).await.unwrap();
        let alias = format!("archive.{name}");
        if row.get::<_, String>(1) == "payment_term" {
            preexisting.2 = vec![alias.clone()];
        }
        preexisting.7.push(alias);
    }
    let refusal = ordinary
        .call::<_, ()>(&mut tx, action, preexisting)
        .await
        .unwrap_err();
    assert!(
        refusal.to_string().contains("Only a staged draft"),
        "{refusal}"
    );
    assert!(matches!(
        ordinary.cell(&mut tx, "issued_installments").await.unwrap(),
        Cell::Null
    ));
    // A different, explicitly identified historical ledger party must retain the
    // original billing and banking identities even when no current parent link exists.
    let independent = model.create(&mut tx, vec![vals()]).await.unwrap();
    let independent_id = independent.int().unwrap();
    for (name, model, id) in [
        ("independent", "account.move", independent_id),
        ("bill_to", "res.partner", address),
    ] {
        tx.execute(
            "INSERT INTO ir_model_data(module,name,model,res_id) VALUES ('archive',$1,$2,$3)",
            &[&name, &model, &id],
        )
        .await
        .unwrap();
    }
    let mut all = Vec::new();
    let mut term = String::new();
    for row in tx
        .query(
            "SELECT id::int8,display_type FROM account_move_line WHERE move_id=$1 ORDER BY id",
            &[&independent_id],
        )
        .await
        .unwrap()
    {
        let id = row.get::<_, i64>(0);
        let label = format!("independent_item_{id}");
        tx.execute("INSERT INTO ir_model_data(module,name,model,res_id) VALUES ('archive',$1,'account.move.line',$2)", &[&label,&id]).await.unwrap();
        let alias = format!("archive.{label}");
        if row.get::<_, String>(1) == "payment_term" {
            term = alias.clone();
        }
        all.push(alias);
    }
    let original = || {
        (
            "archive.independent".to_owned(),
            maturity.clone(),
            vec![term.clone()],
            vec![maturity.clone()],
            vec![base.clone()],
            vec![foreign.clone()],
            "archive.stranger".to_owned(),
            all.clone(),
            "archive.bill_to".to_owned(),
            "ab".repeat(32),
        )
    };
    let issued = "action_post_with_issued_ledger_party";
    let mut partial = original();
    partial.7.pop();
    assert!(
        independent
            .call::<_, ()>(&mut tx, issued, partial)
            .await
            .is_err()
    );
    let mut wrong_address = original();
    wrong_address.8 = "archive.parent".into();
    assert!(
        independent
            .call::<_, ()>(&mut tx, issued, wrong_address)
            .await
            .is_err()
    );
    let mut wrong_digest = original();
    wrong_digest.9 = "invalid".to_owned();
    assert!(
        independent
            .call::<_, ()>(&mut tx, issued, wrong_digest)
            .await
            .is_err()
    );
    let limited = env
        .with_user(70512)
        .sudo(false)
        .records("account.move")
        .unwrap()
        .browse([independent_id])
        .unwrap();
    assert_eq!(
        limited
            .call::<_, ()>(&mut tx, issued, original())
            .await
            .unwrap_err()
            .kind(),
        erp_sdk::ErrorKind::Access
    );
    tx.execute(
        "UPDATE res_partner SET company_id=$1 WHERE id=$2",
        &[&other, &wrong],
    )
    .await
    .unwrap();
    assert!(
        independent
            .call::<_, ()>(&mut tx, issued, original())
            .await
            .is_err()
    );
    tx.execute(
        "UPDATE res_partner SET company_id=NULL WHERE id=$1",
        &[&wrong],
    )
    .await
    .unwrap();
    let prior: String = tx.query(snapshot, &[&independent_id]).await.unwrap()[0].get(0);
    independent
        .call::<_, ()>(&mut tx, issued, original())
        .await
        .unwrap();
    independent
        .call::<_, ()>(&mut tx, issued, original())
        .await
        .unwrap();
    let mut modified = original();
    modified.9 = "cd".repeat(32);
    assert!(
        independent
            .call::<_, ()>(&mut tx, issued, modified)
            .await
            .is_err()
    );
    assert_eq!(
        tx.query(snapshot, &[&independent_id]).await.unwrap()[0].get::<_, String>(0),
        prior
    );
    assert_eq!(
        independent.cell(&mut tx, "partner_id").await.unwrap(),
        Cell::Id(address)
    );
    assert_eq!(
        independent.cell(&mut tx, "partner_bank_id").await.unwrap(),
        Cell::Id(bank)
    );
    let result=tx.query("SELECT m.state,m.issued_installments#>>'{source,ledger_party,source_sha256}',
        bool_and(l.partner_id=$2),count(*) FROM account_move m JOIN account_move_line l ON l.move_id=m.id
        WHERE m.id=$1 GROUP BY m.id",&[&independent_id,&wrong]).await.unwrap();
    assert_eq!(result[0].get::<_, String>(0), "posted");
    assert_eq!(result[0].get::<_, String>(1), "ab".repeat(32));
    assert!(result[0].get::<_, bool>(2));
    assert_eq!(result[0].get::<_, i64>(3), 3);
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}
