//! Product Template and Variant delegation tests.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

mod support;

use erp_sdk::prelude::*;
use erp_testkit::Harness;

async fn harness() -> Harness {
    let h = support::base_harness().await;

    let mut tx = h.begin().await.unwrap();
    tx.commit().await.unwrap();

    h
}

#[tokio::test]
async fn test_variant_delegation_inherits() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let tmpl_model = tx.env().records("product.template").unwrap();
    let prod_model = tx.env().records("product.product").unwrap();

    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Acoustic Bloc Screens".into()))
                    .set_cell("list_price", Cell::Decimal(Decimal::from(250))),
            ],
        )
        .await
        .unwrap();
    let tmpl_id = tmpl.rec_ids()[0].get();

    // Verify default variant was created automatically
    let variants = prod_model
        .search(
            &mut tx,
            &Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        variants.len(),
        1,
        "Exactly one variant should be created automatically"
    );

    // Reading inherited field 'name' on variant delegates to template
    let var_name = variants.cell(&mut tx, "name").await.unwrap();
    assert_eq!(var_name, Cell::Str("Acoustic Bloc Screens".into()));
}

#[tokio::test]
async fn test_auto_create_single_default_variant() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let tmpl_model = tx.env().records("product.template").unwrap();
    let prod_model = tx.env().records("product.product").unwrap();

    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Office Chair".into()))],
        )
        .await
        .unwrap();
    let tmpl_id = tmpl.rec_ids()[0].get();

    let variants = prod_model
        .search(
            &mut tx,
            &Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(variants.len(), 1);
}

#[tokio::test]
async fn test_variant_created_without_template_is_the_only_variant() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let prod_model = tx.env().records("product.product").unwrap();

    let product = prod_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Printer Paper".into()))],
        )
        .await
        .unwrap();
    let Cell::Id(tmpl_id) = product.cell(&mut tx, "product_tmpl_id").await.unwrap() else {
        panic!("the variant has a template");
    };

    let variants = prod_model
        .search(
            &mut tx,
            &Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        variants.rec_ids(),
        product.rec_ids(),
        "the created variant is the template's only variant"
    );
}

#[tokio::test]
async fn test_synchronized_scalars_single_variant() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let tmpl_model = tx.env().records("product.template").unwrap();
    let prod_model = tx.env().records("product.product").unwrap();

    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Desk Lamp".into()))
                    .set_cell("default_code", Cell::Str("LAMP-01".into()))
                    .set_cell("barcode", Cell::Str("1234567890128".into())),
            ],
        )
        .await
        .unwrap();
    let tmpl_id = tmpl.rec_ids()[0].get();

    let variants = prod_model
        .search(
            &mut tx,
            &Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(variants.len(), 1);

    let var_code = variants.cell(&mut tx, "default_code").await.unwrap();
    assert_eq!(var_code, Cell::Str("LAMP-01".into()));

    let var_bc = variants.cell(&mut tx, "barcode").await.unwrap();
    assert_eq!(var_bc, Cell::Str("1234567890128".into()));
}

/// attribute part is in `test_variant_display_name_lists_attribute_values`)
#[tokio::test]
async fn test_variant_display_name_formatting() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let tmpl_model = tx.env().records("product.template").unwrap();
    let prod_model = tx.env().records("product.product").unwrap();

    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Conference Table".into()))
                    .set_cell("default_code", Cell::Str("CONF-01".into())),
            ],
        )
        .await
        .unwrap();
    let tmpl_id = tmpl.rec_ids()[0].get();

    let variants = prod_model
        .search(
            &mut tx,
            &Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap(),
        )
        .await
        .unwrap();
    let display_name = variants.cell(&mut tx, "display_name").await.unwrap();
    assert_eq!(display_name, Cell::Str("[CONF-01] Conference Table".into()));
}

/// attribute order then value order, leaving out values of single-value lines; the code prefix
/// comes from the variant's own internal reference
#[tokio::test]
async fn test_variant_display_name_lists_attribute_values() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let attr_model = tx.env().records("product.attribute").unwrap();
    let val_model = tx.env().records("product.attribute.value").unwrap();
    let tmpl_model = tx.env().records("product.template").unwrap();
    let ptal_model = tx.env().records("product.template.attribute.line").unwrap();
    let prod_model = tx.env().records("product.product").unwrap();

    // Created in this order on purpose: the attribute sequence, not the creation order, decides.
    let mut attribute = async |name: &str, sequence: i32| {
        attr_model
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str(name.into()))
                        .set_cell("sequence", Cell::Int(sequence)),
                ],
            )
            .await
            .unwrap()
            .rec_ids()[0]
            .get()
    };
    let color = attribute("Colour", 20).await;
    let size = attribute("Seat size", 10).await;
    let material = attribute("Frame", 30).await;
    let mut values = Vec::new();
    for (attr, name, sequence) in [
        (color, "Blue", 2),
        (color, "Red", 1),
        (size, "M", 2),
        (size, "S", 1),
        (material, "Oak", 1),
    ] {
        let id = val_model
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str(name.into()))
                        .set_cell("attribute_id", Cell::Id(attr))
                        .set_cell("sequence", Cell::Int(sequence)),
                ],
            )
            .await
            .unwrap()
            .rec_ids()[0]
            .get();
        values.push((attr, id));
    }
    let tmpl_id = tmpl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Chair".into()))],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();
    for attr in [color, size, material] {
        let ids: Vec<RecId> = values
            .iter()
            .filter(|(a, _)| *a == attr)
            .map(|(_, v)| RecId::from_real(*v).unwrap())
            .collect();
        ptal_model
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("product_tmpl_id", Cell::Id(tmpl_id))
                        .set_cell("attribute_id", Cell::Id(attr))
                        .set_cell("value_ids", Cell::Ids(ids.into())),
                ],
            )
            .await
            .unwrap();
    }

    let domain = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap();
    let variants = prod_model.search(&mut tx, &domain).await.unwrap();
    assert_eq!(variants.len(), 4);
    let mut names = Vec::new();
    for id in variants.rec_ids() {
        let one = prod_model.browse(vec![id.get()]).unwrap();
        match one.cell(&mut tx, "display_name").await.unwrap() {
            Cell::Str(name) => names.push(name.to_string()),
            other => panic!("display_name is not text: {other:?}"),
        }
    }
    names.sort();
    assert_eq!(
        names,
        [
            "Chair (M, Blue)",
            "Chair (M, Red)",
            "Chair (S, Blue)",
            "Chair (S, Red)"
        ],
        "the single-value Frame line is left out and Seat size (sequence 10) comes first"
    );

    let first = prod_model
        .browse(vec![variants.rec_ids()[0].get()])
        .unwrap();
    let plain = match first.cell(&mut tx, "display_name").await.unwrap() {
        Cell::Str(name) => name.to_string(),
        other => panic!("display_name is not text: {other:?}"),
    };
    first
        .write(
            &mut tx,
            RawVals::new().set_cell("default_code", Cell::Str("CH-01".into())),
        )
        .await
        .unwrap();
    let coded = first.cell(&mut tx, "display_name").await.unwrap();
    assert_eq!(coded, Cell::Str(format!("[CH-01] {plain}").into()));
}

#[tokio::test]
async fn test_default_template_list_price() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let tmpl_model = tx.env().records("product.template").unwrap();

    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Sample Product".into()))],
        )
        .await
        .unwrap();
    let price = tmpl.cell(&mut tx, "list_price").await.unwrap();
    assert_eq!(price, Cell::Decimal(Decimal::ONE));
}

/// follows a later change of the template list_price (the stored value depends on both)
#[tokio::test]
async fn test_variant_lst_price_compute() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let attr_model = tx.env().records("product.attribute").unwrap();
    let val_model = tx.env().records("product.attribute.value").unwrap();
    let tmpl_model = tx.env().records("product.template").unwrap();
    let ptal_model = tx.env().records("product.template.attribute.line").unwrap();
    let prod_model = tx.env().records("product.product").unwrap();

    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Monitor".into()))
                    .set_cell("list_price", Cell::Decimal(Decimal::new(19999, 2))),
            ],
        )
        .await
        .unwrap();
    let tmpl_id = tmpl.rec_ids()[0].get();

    let attr = attr_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Panel".into()))],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();
    let value = val_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("OLED".into()))
                    .set_cell("attribute_id", Cell::Id(attr))
                    .set_cell("default_extra_price", Cell::Decimal(Decimal::new(1000, 2))),
            ],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();
    ptal_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("product_tmpl_id", Cell::Id(tmpl_id))
                    .set_cell("attribute_id", Cell::Id(attr))
                    .set_cell(
                        "value_ids",
                        Cell::Ids(vec![RecId::from_real(value).unwrap()].into()),
                    ),
            ],
        )
        .await
        .unwrap();

    let domain = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap();
    let variants = prod_model.search(&mut tx, &domain).await.unwrap();
    assert_eq!(variants.len(), 1);
    let extra = variants.cell(&mut tx, "price_extra").await.unwrap();
    assert_eq!(extra, Cell::Decimal(Decimal::new(1000, 2)));
    let list_price = tmpl.cell(&mut tx, "list_price").await.unwrap();
    let (Cell::Decimal(list_price), Cell::Decimal(extra)) = (list_price, extra) else {
        panic!("decimal cells expected")
    };
    let lst_price = variants.cell(&mut tx, "lst_price").await.unwrap();
    assert_eq!(lst_price, Cell::Decimal(list_price + extra));

    // M3: a later change of the template price reaches the stored variant price
    tmpl.write(
        &mut tx,
        RawVals::new().set_cell("list_price", Cell::Decimal(Decimal::new(30000, 2))),
    )
    .await
    .unwrap();
    let after = variants.cell(&mut tx, "lst_price").await.unwrap();
    assert_eq!(after, Cell::Decimal(Decimal::new(30000, 2) + extra));
}

/// A price typed on the only variant goes to the product less the extra price; with several
/// variants another price is refused, because the next change of the product's price would drop it.
#[tokio::test]
async fn a_price_typed_on_a_variant_is_kept_or_refused() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let env = tx.env();
    let price = |field: &'static str, amount: i64| {
        RawVals::new().set_cell(field, Cell::Decimal(Decimal::from(amount)))
    };
    let named = |name: &str| RawVals::new().set_cell("name", Cell::Str(name.into()));
    let attribute = env
        .records("product.attribute")
        .unwrap()
        .create(&mut tx, vec![named("Memory")])
        .await
        .unwrap()
        .ids()[0];
    let sizes = env
        .records("product.attribute.value")
        .unwrap()
        .create(
            &mut tx,
            [("8 GB", 500_000), ("16 GB", 900_000), ("32 GB", 1_500_000)]
                .into_iter()
                .map(|(name, extra)| {
                    named(name)
                        .set_cell("attribute_id", Cell::Id(attribute))
                        .set_cell("default_extra_price", Cell::Decimal(Decimal::from(extra)))
                })
                .collect(),
        )
        .await
        .unwrap();
    let laptop = env
        .records("product.template")
        .unwrap()
        .create(
            &mut tx,
            vec![
                named("Laptop").set_cell("list_price", Cell::Decimal(Decimal::from(3_000_000_i64))),
            ],
        )
        .await
        .unwrap();
    let line = env
        .records("product.template.attribute.line")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("product_tmpl_id", Cell::Id(laptop.ids()[0]))
                    .set_cell("attribute_id", Cell::Id(attribute))
                    .set_cell("value_ids", Cell::Ids(sizes.rec_ids()[..1].to_vec().into())),
            ],
        )
        .await
        .unwrap();
    let domain = Domain::condition("product_tmpl_id", Operator::Eq, laptop.ids()[0]).unwrap();
    let products = env.records("product.product").unwrap();
    let only = products.search(&mut tx, &domain).await.unwrap();
    let amount = |value: i64| Cell::Decimal(Decimal::from(value));
    only.write(&mut tx, price("lst_price", 3_600_000))
        .await
        .unwrap();
    assert_eq!(
        laptop.cell(&mut tx, "list_price").await.unwrap(),
        amount(3_100_000)
    );
    assert_eq!(
        only.cell(&mut tx, "lst_price").await.unwrap(),
        amount(3_600_000)
    );
    laptop
        .write(&mut tx, price("list_price", 3_200_000))
        .await
        .unwrap();
    assert_eq!(
        only.cell(&mut tx, "lst_price").await.unwrap(),
        amount(3_700_000)
    );

    line.write(
        &mut tx,
        RawVals::new().set_commands("value_ids", [Command::set(sizes.rec_ids().to_vec())]),
    )
    .await
    .unwrap();
    assert_eq!(
        products.search_count(&mut tx, &domain, None).await.unwrap(),
        3
    );
    let error = tx
        .savepoint(async |tx| only.write(tx, price("lst_price", 3_900_000)).await)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), erp_sdk::ErrorKind::UserError);
    assert!(error.message().contains("Extra Prices"), "{error}");
    // the price that follows from the product is no change, so an import may repeat it
    only.write(&mut tx, price("lst_price", 3_700_000))
        .await
        .unwrap();
    assert_eq!(
        only.cell(&mut tx, "lst_price").await.unwrap(),
        amount(3_700_000)
    );
}

/// Template `is_storable` is reset when the type is not `consu` (spec field table, product.md 4.1)
#[tokio::test]
async fn test_is_storable_reset_for_non_goods() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let tmpl_model = tx.env().records("product.template").unwrap();
    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Stocked".into()))
                    .set_cell("is_storable", Cell::Bool(true)),
            ],
        )
        .await
        .unwrap();
    assert_eq!(
        tmpl.cell(&mut tx, "type").await.unwrap(),
        Cell::Str("consu".into())
    );
    assert_eq!(
        tmpl.cell(&mut tx, "is_storable").await.unwrap(),
        Cell::Bool(true)
    );
    tmpl.write(
        &mut tx,
        RawVals::new().set_cell("type", Cell::Str("service".into())),
    )
    .await
    .unwrap();
    assert_eq!(
        tmpl.cell(&mut tx, "is_storable").await.unwrap(),
        Cell::Bool(false),
        "a service cannot be tracked in inventory"
    );
}

/// A template created without a unit takes `uom.product_uom_unit`, found by its external id
#[tokio::test]
async fn test_default_unit_is_the_seeded_unit_by_external_id() {
    let h = harness().await;
    let unit = support::unit_id(&h).await;
    let mut tx = h.begin().await.unwrap();
    let tmpl_model = tx.env().records("product.template").unwrap();
    let uom_model = tx.env().records("uom.uom").unwrap();
    // another unit exists and sorts first: the default is still the one named by the external id
    uom_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("AAA other root".into()))
                    .set_cell("relative_factor", Cell::Decimal(Decimal::ONE)),
            ],
        )
        .await
        .unwrap();
    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Defaulted".into()))],
        )
        .await
        .unwrap();
    assert_eq!(tmpl.cell(&mut tx, "uom_id").await.unwrap(), Cell::Id(unit));
}

/// The default unit is never invented: without the external id the create is refused
#[tokio::test]
async fn test_missing_default_unit_fails_loudly() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    tx.execute("DELETE FROM ir_model_data", &[]).await.unwrap();
    let tmpl_model = tx.env().records("product.template").unwrap();
    let err = tmpl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("NoUnit".into()))],
        )
        .await
        .unwrap_err();
    assert!(
        err.message().contains("uom.product_uom_unit")
            || err.message().contains("product_uom_unit"),
        "unexpected error: {}",
        err.message()
    );
}

#[tokio::test]
async fn sale_and_purchase_eligibility_follow_each_variants_template() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let templates = tx.env().records("product.template").unwrap();
    let products = tx.env().records("product.product").unwrap();
    for (name, values, sell, buy) in [
        ("General", RawVals::new(), true, true),
        (
            "Assembly",
            RawVals::new().set_cell("purchase_ok", Cell::Bool(false)),
            true,
            false,
        ),
        (
            "Supply",
            RawVals::new().set_cell("sale_ok", Cell::Bool(false)),
            false,
            true,
        ),
    ] {
        let template = templates
            .create(
                &mut tx,
                vec![values.set_cell("name", Cell::Str(name.into()))],
            )
            .await
            .unwrap();
        let own = Domain::field("product_tmpl_id")
            .unwrap()
            .eq(template.ids()[0]);
        let variant = products.search(&mut tx, &own).await.unwrap();
        assert_eq!(variant.len(), 1);
        for (field, expected) in [("sale_ok", sell), ("purchase_ok", buy)] {
            assert_eq!(
                template.cell(&mut tx, field).await.unwrap(),
                Cell::Bool(expected)
            );
            assert_eq!(
                variant.cell(&mut tx, field).await.unwrap(),
                Cell::Bool(expected)
            );
            let eligible = own.clone() & Domain::field(field).unwrap().eq(true);
            assert_eq!(
                products.search(&mut tx, &eligible).await.unwrap().len(),
                usize::from(expected)
            );
        }
    }
}

#[tokio::test]
async fn existing_catalog_products_remain_eligible_after_schema_upgrade() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let template = tx
        .env()
        .records("product.template")
        .unwrap()
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Existing assembly".into()))],
        )
        .await
        .unwrap();
    tx.flush().await.unwrap();
    tx.batch("ALTER TABLE product_template DROP COLUMN sale_ok, DROP COLUMN purchase_ok")
        .await
        .unwrap();
    let model = h.registry().model_id("product.template").unwrap();
    tx.init_models(&[model]).await.unwrap();
    let row = tx
        .query(
            "SELECT sale_ok, purchase_ok FROM product_template WHERE id = $1",
            &[&template.ids()[0]],
        )
        .await
        .unwrap();
    assert!(row[0].get::<_, bool>("sale_ok"));
    assert!(row[0].get::<_, bool>("purchase_ok"));
}
