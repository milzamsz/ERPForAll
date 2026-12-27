// SPDX-License-Identifier: MIT OR Apache-2.0
//! A fiscal position owns its substitutions, including a deliberate removal.
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration fixture")]
#[allow(dead_code, reason = "shared installation fixture")]
mod installed;
use erp_sdk::{Command, SUPERUSER_ID, migrations::SemverVersion, prelude::*, serde_json::json};
use installed::*;

async fn create(tx: &mut Transaction, company: i64, model: &str, vals: RawVals) -> Records {
    tx.env()
        .with_company(company)
        .unwrap()
        .records(model)
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
}

async fn tax(tx: &mut Transaction, company: i64, country: i64, name: &str, side: &str) -> i64 {
    let group = create(
        tx,
        company,
        "account.tax.group",
        RawVals::new()
            .set_cell("name", text(name))
            .set_cell("country_id", Cell::Id(country)),
    )
    .await;
    create(
        tx,
        company,
        "account.tax",
        RawVals::new()
            .set_cell("name", text(name))
            .set_cell("type_tax_use", text(side))
            .set_cell("country_id", Cell::Id(country))
            .set_cell("tax_group_id", Cell::Id(group.ids()[0])),
    )
    .await
    .ids()[0]
}

fn mapping(src: i64, dest: Option<i64>) -> RawVals {
    RawVals::new()
        .set_cell("tax_src_id", Cell::Id(src))
        .set_cell("tax_dest_id", dest.map_or(Cell::Null, Cell::Id))
}

async fn mapped(tx: &mut Transaction, position: &Records, ids: Vec<i64>) -> Vec<i64> {
    position.call(tx, "map_tax", (ids,)).await.unwrap()
}

#[test]
fn empty_tax_summary_on_new_position_onchange_and_after_save() {
    use erp_sdk::{ValueMap, web::Spec};

    big_stack(|| async {
        let (_db, orm) = install("account").await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let main = xml_id(&mut tx, "base", "main_company").await;
        let positions = tx
            .env()
            .with_company(main)
            .unwrap()
            .records("account.fiscal.position")
            .unwrap();
        let spec = Spec::new().field("name").field("tax_mapping_summary");
        let initial = positions
            .onchange(&mut tx, ValueMap::new(), Vec::new(), spec.clone())
            .await
            .unwrap();
        let Value::Map(response) = initial else {
            panic!("invalid onchange response")
        };
        let Value::Map(changes) = &response["value"] else {
            panic!("missing onchange values")
        };
        assert_eq!(changes["tax_mapping_summary"], Value::str(""));

        // Editing the name also reads the summary when taking the initial snapshot.
        positions
            .onchange(
                &mut tx,
                ValueMap::from([("name".into(), Value::str("Export"))]),
                vec!["name".into()],
                spec,
            )
            .await
            .unwrap();

        let saved = create(
            &mut tx,
            main,
            "account.fiscal.position",
            RawVals::new().set_cell("name", text("Export")),
        )
        .await;
        assert_eq!(saved.cell(&mut tx, "tax_map").await.unwrap(), Cell::Null);
        assert_eq!(
            saved.cell(&mut tx, "tax_mapping_summary").await.unwrap(),
            text("")
        );
        tx.rollback().await.unwrap();
    });
}

#[test]
fn explicit_tax_lines_handle_splits_removals_and_invalid_edits() {
    big_stack(|| async {
        let (_db, orm) = install("account").await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let main = xml_id(&mut tx, "base", "main_company").await;
        let country = xml_id(&mut tx, "base", "fr").await;
        let other = company(&mut tx, main, "Other").await;
        let source = tax(&mut tx, main, country, "Original", "sale").await;
        let a = tax(&mut tx, main, country, "First", "sale").await;
        let b = tax(&mut tx, main, country, "Second", "sale").await;
        let vendor = tax(&mut tx, main, country, "Vendor", "purchase").await;
        let foreign = tax(&mut tx, other, country, "Other", "sale").await;
        let position = create(
            &mut tx,
            main,
            "account.fiscal.position",
            RawVals::new()
                .set_cell("name", text("Export"))
                .set_commands(
                    "tax_mapping_ids",
                    [
                        Command::create(mapping(source, Some(a))),
                        Command::create(mapping(source, Some(b))),
                        Command::create(mapping(vendor, None)),
                    ],
                ),
        )
        .await;
        assert_eq!(
            mapped(&mut tx, &position, vec![source, vendor, a]).await,
            [a, b]
        );
        assert_eq!(
            position.cell(&mut tx, "tax_map").await.unwrap(),
            Cell::Json(Arc::new(
                json!({source.to_string(): [a,b], vendor.to_string(): []})
            ))
        );
        let Cell::Str(summary) = position.cell(&mut tx, "tax_mapping_summary").await.unwrap()
        else {
            panic!("missing summary")
        };
        assert!(
            summary.contains("Original → First, Second") && summary.contains("Vendor → Remove tax")
        );
        let lines = position.related(&mut tx, "tax_mapping_ids").await.unwrap();
        for bad in [
            mapping(source, Some(vendor)),
            mapping(source, Some(foreign)),
            mapping(source, None),
            mapping(source, Some(a)),
        ] {
            let err = tx
                .savepoint(async |tx| {
                    lines
                        .create(
                            tx,
                            vec![bad.set_cell("position_id", Cell::Id(position.ids()[0]))],
                        )
                        .await
                })
                .await
                .unwrap_err();
            assert_eq!(err.kind(), erp_sdk::ErrorKind::Validation);
        }
        let edited = tx
            .env()
            .records("account.tax")
            .unwrap()
            .browse([a])
            .unwrap();
        assert!(
            tx.savepoint(async |tx| edited
                .write(
                    tx,
                    RawVals::new().set_cell("type_tax_use", text("purchase"))
                )
                .await)
                .await
                .is_err()
        );
        let partner = create(
            &mut tx,
            main,
            "res.partner",
            RawVals::new()
                .set_cell("name", text("Buyer"))
                .set_cell("property_account_position_id", Cell::Id(position.ids()[0])),
        )
        .await;
        let product = create(
            &mut tx,
            main,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Item"))
                .set_commands("taxes_id", [Command::set([rec(source)])])
                .set_commands("supplier_taxes_id", [Command::set([rec(vendor)])]),
        )
        .await;
        for (sale, expected) in [(true, vec![rec(a), rec(b)]), (false, vec![])] {
            assert_eq!(
                erp_addon_account::fpos::product_taxes(
                    &mut tx,
                    &product,
                    sale,
                    Some(partner.ids()[0])
                )
                .await
                .unwrap(),
                expected
            );
        }
        lines
            .iter()
            .next()
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("tax_dest_id", Cell::Id(source)),
            )
            .await
            .unwrap();
        assert_eq!(mapped(&mut tx, &position, vec![source]).await, [source, b]);
        tx.rollback().await.unwrap();
    });
}

#[test]
fn upgrading_legacy_tax_pairs_keeps_edits_local_to_each_position() {
    big_stack(|| async {
        let (_db, orm) = install("account").await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let co = xml_id(&mut tx, "base", "main_company").await;
        let country = xml_id(&mut tx, "base", "fr").await;
        let src = tax(&mut tx, co, country, "Source", "sale").await;
        let dest = tax(&mut tx, co, country, "Destination", "sale").await;
        let a = create(
            &mut tx,
            co,
            "account.fiscal.position",
            RawVals::new().set_cell("name", text("A")),
        )
        .await;
        let b = create(
            &mut tx,
            co,
            "account.fiscal.position",
            RawVals::new().set_cell("name", text("B")),
        )
        .await;
        tx.env()
            .records("account.tax")
            .unwrap()
            .browse([dest])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new()
                    .set_commands("original_tax_ids", [Command::set([rec(src)])])
                    .set_commands(
                        "fiscal_position_ids",
                        [Command::set([rec(a.ids()[0]), rec(b.ids()[0])])],
                    ),
            )
            .await
            .unwrap();
        assert_eq!(mapped(&mut tx, &a, vec![src]).await, [dest]);
        for _ in 0..2 {
            erp_addon_account::fpos::backfill_fiscal_tax_lines(
                &mut tx,
                &SemverVersion::new(1, 44, 0),
            )
            .await
            .unwrap();
        }
        let lines = a.related(&mut tx, "tax_mapping_ids").await.unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(mapped(&mut tx, &a, vec![src]).await, [dest]);
        lines.unlink(&mut tx).await.unwrap();
        assert_eq!(mapped(&mut tx, &a, vec![src]).await, [src]);
        assert_eq!(mapped(&mut tx, &b, vec![src]).await, [dest]);

        // Old clients may still create positions after the upgrade. A first inline edit
        // adopts the untouched source, and clearing the table remains effective on rerun.
        let later = create(
            &mut tx,
            co,
            "account.fiscal.position",
            RawVals::new()
                .set_cell("name", text("Later"))
                .set_commands("tax_ids", [Command::set([rec(dest)])]),
        )
        .await;
        let vendor = tax(&mut tx, co, country, "Vendor", "purchase").await;
        later
            .write(
                &mut tx,
                RawVals::new()
                    .set_commands("tax_mapping_ids", [Command::create(mapping(vendor, None))]),
            )
            .await
            .unwrap();
        assert_eq!(mapped(&mut tx, &later, vec![src, vendor]).await, [dest]);
        later
            .related(&mut tx, "tax_mapping_ids")
            .await
            .unwrap()
            .unlink(&mut tx)
            .await
            .unwrap();
        erp_addon_account::fpos::backfill_fiscal_tax_lines(&mut tx, &SemverVersion::new(1, 44, 0))
            .await
            .unwrap();
        assert_eq!(
            mapped(&mut tx, &later, vec![src, vendor]).await,
            [src, vendor]
        );
        tx.rollback().await.unwrap();
    });
}

#[test]
fn an_inventory_tax_keeps_its_expense_account_in_the_company_chart() {
    big_stack(|| async {
        let (_db, orm) = install("account").await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let main = xml_id(&mut tx, "base", "main_company").await;
        let country = xml_id(&mut tx, "base", "fr").await;
        let other = company(&mut tx, main, "Other").await;
        let expense = account(&mut tx, main, "613001", "expense").await;
        let foreign = account(&mut tx, other, "613002", "expense").await;
        let id = tax(&mut tx, main, country, "Inventory", "purchase").await;
        let purchase = tx
            .env()
            .with_company(main)
            .unwrap()
            .records("account.tax")
            .unwrap()
            .browse([id])
            .unwrap();
        purchase
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("amount", Cell::Decimal(11.into()))
                    .set_cell("capitalize_stock_tax", Cell::Bool(true)),
            )
            .await
            .unwrap();
        let lines = purchase
            .related(&mut tx, "repartition_line_ids")
            .await
            .unwrap();
        for line in lines.iter() {
            if line.cell(&mut tx, "repartition_type").await.unwrap() == text("tax") {
                let wrong = RawVals::new().set_cell("account_id", Cell::Id(foreign));
                assert!(
                    tx.savepoint(async |tx| line.write(tx, wrong).await)
                        .await
                        .is_err()
                );
                line.write(
                    &mut tx,
                    RawVals::new().set_cell("account_id", Cell::Id(expense)),
                )
                .await
                .unwrap();
            }
        }
        let local = purchase
            .env()
            .records("account.account")
            .unwrap()
            .browse([expense])
            .unwrap();
        for change in [
            RawVals::new().set_cell("account_type", text("asset_current")),
            RawVals::new().set_commands("company_ids", [Command::set([rec(other)])]),
        ] {
            assert!(
                tx.savepoint(async |tx| local.write(tx, change).await)
                    .await
                    .is_err()
            );
        }
        for change in [
            RawVals::new().set_cell("type_tax_use", text("sale")),
            RawVals::new().set_cell("amount", Cell::Decimal((-1).into())),
        ] {
            assert!(
                tx.savepoint(async |tx| purchase.write(tx, change).await)
                    .await
                    .is_err()
            );
        }
        tx.rollback().await.unwrap();
    });
}
