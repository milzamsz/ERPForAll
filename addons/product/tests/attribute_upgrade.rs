// SPDX-License-Identifier: MIT OR Apache-2.0
//! Legacy activity defaults do not rewrite configured identities or sequences.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]
mod support;

use erp_sdk::prelude::*;

#[tokio::test]
async fn legacy_attributes_gain_activity_without_rewriting_catalog_values() {
    let h = support::base_harness().await;
    let mut tx = h.begin().await.unwrap();
    tx.batch(
        "CREATE TEMP TABLE product_attribute(id bigint, sequence integer);
        CREATE TEMP TABLE product_attribute_value(id bigint, default_extra_price numeric);
        INSERT INTO product_attribute VALUES (10,1),(11,42);
        INSERT INTO product_attribute_value VALUES (20,12.345),(21,0);",
    )
    .await
    .unwrap();
    for _ in 0..2 {
        erp_addon_product::migrations::migrate_attribute_activity(
            &mut tx,
            &erp_sdk::migrations::SemverVersion::new(1, 1, 0),
        )
        .await
        .unwrap();
    }
    let rows = tx
        .query(
            "SELECT id, sequence, active FROM product_attribute ORDER BY id",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| (r.get::<_, i64>(0), r.get::<_, i32>(1), r.get::<_, bool>(2)))
            .collect::<Vec<_>>(),
        [(10, 1, true), (11, 42, true)]
    );
    let rows = tx
        .query(
            "SELECT id, default_extra_price::text, active FROM product_attribute_value ORDER BY id",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| (
                r.get::<_, i64>(0),
                r.get::<_, String>(1),
                r.get::<_, bool>(2)
            ))
            .collect::<Vec<_>>(),
        [(20, "12.345".to_owned(), true), (21, "0".to_owned(), true)]
    );
}

#[tokio::test]
async fn activity_migration_preserves_archived_records() {
    let h = support::base_harness().await;
    let mut tx = h.begin().await.unwrap();
    tx.batch(
        "CREATE TEMP TABLE product_attribute(id bigint, active boolean);
        CREATE TEMP TABLE product_attribute_value(id bigint, active boolean);
        INSERT INTO product_attribute VALUES (10,false),(11,NULL);
        INSERT INTO product_attribute_value VALUES (20,false),(21,NULL);",
    )
    .await
    .unwrap();
    erp_addon_product::migrations::migrate_attribute_activity(
        &mut tx,
        &erp_sdk::migrations::SemverVersion::new(1, 1, 0),
    )
    .await
    .unwrap();
    for sql in [
        "SELECT active FROM product_attribute ORDER BY id",
        "SELECT active FROM product_attribute_value ORDER BY id",
    ] {
        let rows = tx.query(sql, &[]).await.unwrap();
        assert_eq!(
            rows.iter().map(|r| r.get::<_, bool>(0)).collect::<Vec<_>>(),
            [false, true]
        );
    }
}

#[tokio::test]
async fn stored_template_values_become_active_once() {
    let h = support::base_harness().await;
    let mut tx = h.begin().await.unwrap();
    tx.batch(
        "CREATE TEMP TABLE product_template_attribute_value(id bigint);
        INSERT INTO product_template_attribute_value VALUES (10),(11);",
    )
    .await
    .unwrap();
    let script = include_str!("../migrations/1.13/pre-template-value-activity.sql");
    tx.batch(script).await.unwrap();
    tx.execute(
        "UPDATE product_template_attribute_value SET active=false WHERE id=11",
        &[],
    )
    .await
    .unwrap();
    tx.batch(script).await.unwrap();
    let rows = tx
        .query(
            "SELECT active FROM product_template_attribute_value ORDER BY id",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        rows.iter().map(|r| r.get(0)).collect::<Vec<bool>>(),
        [true, false]
    );
}

/// A product saved with only attributes that never create variants had none to buy or sell.
#[tokio::test]
async fn products_without_any_variant_get_one() {
    let h = support::base_harness().await;
    let mut tx = h.begin().await.unwrap();
    let env = tx.env();
    assert_eq!(env.company_id().unwrap(), None);
    let mut create = async |model: &str, vals: RawVals| {
        env.records(model)
            .unwrap()
            .create(&mut tx, vec![vals])
            .await
            .unwrap()
            .ids()[0]
    };
    let name = |name: &str| RawVals::new().set_cell("name", Cell::Str(name.into()));
    let attribute = create(
        "product.attribute",
        name("Engraving").set_cell("create_variant", Cell::Str("no_variant".into())),
    )
    .await;
    let value = create(
        "product.attribute.value",
        name("Text").set_cell("attribute_id", Cell::Id(attribute)),
    )
    .await;
    let ring = create("product.template", name("Ring")).await;
    let mug = create("product.template", name("Mug")).await;
    create(
        "product.template.attribute.line",
        RawVals::new()
            .set_cell("product_tmpl_id", Cell::Id(ring))
            .set_cell("attribute_id", Cell::Id(attribute))
            .set_cell(
                "value_ids",
                Cell::Ids(vec![RecId::from_real(value).unwrap()].into()),
            ),
    )
    .await;
    tx.execute("DELETE FROM product_product", &[])
        .await
        .unwrap();
    tx.invalidate_all().await.unwrap();
    for _ in 0..2 {
        erp_addon_product::migrations::create_missing_variants(
            &mut tx,
            &erp_sdk::migrations::SemverVersion::new(1, 12, 0),
        )
        .await
        .unwrap();
        tx.flush().await.unwrap();
        let rows = tx
            .query("SELECT product_tmpl_id, active FROM product_product", &[])
            .await
            .unwrap();
        assert_eq!(
            rows.iter()
                .map(|r| (r.get(0), r.get(1)))
                .collect::<Vec<(i64, bool)>>(),
            [(ring, true)],
            "{mug} has no attribute, so somebody else removed its variant"
        );
    }
}
