//! Product Variant and Attribute generation tests.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use erp_addon_product::ProductTemplate;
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
async fn generated_default_variant_uses_its_templates_active_state() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let templates = tx
        .env()
        .records("product.template")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new().set_cell("name", Cell::Str("Active item".into())),
                RawVals::new()
                    .set_cell("name", Cell::Str("Archived item".into()))
                    .set_cell("active", Cell::Bool(false)),
            ],
        )
        .await
        .unwrap();
    let variants = tx
        .env()
        .with_context([("active_test", Value::Bool(false))])
        .records("product.product")
        .unwrap();
    for (id, expected) in templates.ids().iter().zip([true, false]) {
        let domain = Domain::condition("product_tmpl_id", Operator::Eq, *id).unwrap();
        let child = variants.search(&mut tx, &domain).await.unwrap();
        assert_eq!(child.len(), 1);
        assert_eq!(
            child.cell(&mut tx, "active").await.unwrap(),
            Cell::Bool(expected)
        );
    }
}

#[tokio::test]
async fn rpc_import_of_archived_template_keeps_its_generated_variant_archived() -> Result<()> {
    use erp_sdk::rpc::{Exposure, RpcArgs};

    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let model = h.registry().model_id("product.template").unwrap();
    let Some(Exposure::Exposed(load)) = h.orm().exposure().get(model, "load") else {
        return Err(Error::validation(
            "The product template load RPC must be exposed",
        ));
    };
    let templates = tx.env().records("product.template").unwrap();
    let args = RpcArgs::new(erp_sdk::ValueMap::from([
        (
            "fields".into(),
            Value::list([Value::str("name"), Value::str("active")]),
        ),
        (
            "data".into(),
            Value::list([Value::list([
                Value::str("Archived catalogue item"),
                Value::str("false"),
            ])]),
        ),
    ]));
    let result = load.call(&mut tx, templates, args).await.unwrap();
    let Value::Map(output) = result else {
        return Err(Error::validation("import returned no result"));
    };
    assert!(matches!(output.get("messages"), Some(Value::List(items)) if items.is_empty()));
    let Some(Value::List(ids)) = output.get("ids") else {
        return Err(Error::validation("import returned no template IDs"));
    };
    let [Value::Int(id)] = ids.as_ref() else {
        return Err(Error::validation("expected one imported template"));
    };
    let variants = tx.env().records("product.product").unwrap();
    let domain = Domain::condition("product_tmpl_id", Operator::Eq, *id).unwrap();
    assert!(variants.search(&mut tx, &domain).await.unwrap().is_empty());
    let archived = tx
        .env()
        .with_context([("active_test", Value::Bool(false))])
        .records("product.product")
        .unwrap()
        .search(&mut tx, &domain)
        .await
        .unwrap();
    assert_eq!(archived.len(), 1);
    assert_eq!(
        archived.cell(&mut tx, "active").await.unwrap(),
        Cell::Bool(false)
    );
    Ok(())
}

#[tokio::test]
async fn test_variant_generation_always_matrix() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let attr_model = tx.env().records("product.attribute").unwrap();
    let val_model = tx.env().records("product.attribute.value").unwrap();
    let tmpl_model = tx.env().records("product.template").unwrap();
    let ptal_model = tx.env().records("product.template.attribute.line").unwrap();
    let prod_model = tx.env().records("product.product").unwrap();

    // 1. Attribute Size (S, M, L) - mode 'always'
    let size_attr = attr_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Size".into()))
                    .set_cell("create_variant", Cell::Str("always".into())),
            ],
        )
        .await
        .unwrap();
    let size_attr_id = size_attr.rec_ids()[0].get();

    let val_s = val_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("S".into()))
                    .set_cell("attribute_id", Cell::Id(size_attr_id)),
            ],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();
    let val_m = val_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("M".into()))
                    .set_cell("attribute_id", Cell::Id(size_attr_id)),
            ],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();
    let val_l = val_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("L".into()))
                    .set_cell("attribute_id", Cell::Id(size_attr_id)),
            ],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();

    // 2. Attribute Color (Red, Blue) - mode 'always'
    let col_attr = attr_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Color".into()))
                    .set_cell("create_variant", Cell::Str("always".into())),
            ],
        )
        .await
        .unwrap();
    let col_attr_id = col_attr.rec_ids()[0].get();

    let val_red = val_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Red".into()))
                    .set_cell("attribute_id", Cell::Id(col_attr_id)),
            ],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();
    let val_blue = val_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Blue".into()))
                    .set_cell("attribute_id", Cell::Id(col_attr_id)),
            ],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();

    // 3. Template Shirt
    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("T-Shirt".into()))],
        )
        .await
        .unwrap();
    let tmpl_id = tmpl.rec_ids()[0].get();

    // 4. Lines on template
    ptal_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("product_tmpl_id", Cell::Id(tmpl_id))
                    .set_cell("attribute_id", Cell::Id(size_attr_id))
                    .set_cell(
                        "value_ids",
                        Cell::Ids(
                            vec![
                                RecId::from_real(val_s).unwrap(),
                                RecId::from_real(val_m).unwrap(),
                                RecId::from_real(val_l).unwrap(),
                            ]
                            .into(),
                        ),
                    ),
            ],
        )
        .await
        .unwrap();

    ptal_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("product_tmpl_id", Cell::Id(tmpl_id))
                    .set_cell("attribute_id", Cell::Id(col_attr_id))
                    .set_cell(
                        "value_ids",
                        Cell::Ids(
                            vec![
                                RecId::from_real(val_red).unwrap(),
                                RecId::from_real(val_blue).unwrap(),
                            ]
                            .into(),
                        ),
                    ),
            ],
        )
        .await
        .unwrap();

    // Verify exactly 3 x 2 = 6 variants exist
    let d = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap();
    let variants = prod_model.search(&mut tx, &d).await.unwrap();
    assert_eq!(
        variants.len(),
        6,
        "Expected exactly 6 variants from 3x2 attribute lines"
    );
}

/// An attribute that creates its variants on demand would leave a product without any variant to
/// sell, so it is refused on a product and says what to choose instead.
#[tokio::test]
async fn an_attribute_that_creates_variants_dynamically_is_refused_on_a_product() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let (inscription, values) = attribute(&mut tx, "Inscription", "dynamic", &["Engraved"]).await;
    let ring = product(&mut tx, RawVals::new().set_cell("name", text("Ring"))).await;
    let before = variants(&mut tx, ring).await;
    let error = tx
        .savepoint(async |tx| {
            tx.env()
                .records("product.template.attribute.line")?
                .create(tx, vec![line_values(ring, inscription, &values)])
                .await
        })
        .await
        .unwrap_err();
    assert_eq!(error.kind(), erp_sdk::ErrorKind::UserError);
    assert!(
        error.message().contains("Inscription")
            && error.message().contains("Instantly")
            && error.message().contains("Never"),
        "{error}"
    );
    assert_eq!(variants(&mut tx, ring).await, before);
    assert_eq!(before.len(), 1);
}

#[tokio::test]
async fn test_attribute_line_empty_values_refused() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let attr_model = tx.env().records("product.attribute").unwrap();
    let tmpl_model = tx.env().records("product.template").unwrap();
    let ptal_model = tx.env().records("product.template.attribute.line").unwrap();

    let attr = attr_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Material".into()))],
        )
        .await
        .unwrap();
    let attr_id = attr.rec_ids()[0].get();

    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Box".into()))],
        )
        .await
        .unwrap();
    let tmpl_id = tmpl.rec_ids()[0].get();

    let err = ptal_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("product_tmpl_id", Cell::Id(tmpl_id))
                    .set_cell("attribute_id", Cell::Id(attr_id))
                    .set_cell("value_ids", Cell::Ids(vec![].into())),
            ],
        )
        .await;

    assert!(
        err.is_err(),
        "Empty value_ids on active line must be refused"
    );
}

#[tokio::test]
async fn test_attribute_line_mismatched_value_refused() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let attr_model = tx.env().records("product.attribute").unwrap();
    let val_model = tx.env().records("product.attribute.value").unwrap();
    let tmpl_model = tx.env().records("product.template").unwrap();
    let ptal_model = tx.env().records("product.template.attribute.line").unwrap();

    let attr1 = attr_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Attr1".into()))],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();
    let attr2 = attr_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Attr2".into()))],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();

    let val_of_attr2 = val_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Val2".into()))
                    .set_cell("attribute_id", Cell::Id(attr2)),
            ],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();

    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Prod".into()))],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();

    // Adding val_of_attr2 to line of attr1 must fail
    let err = ptal_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("product_tmpl_id", Cell::Id(tmpl))
                    .set_cell("attribute_id", Cell::Id(attr1))
                    .set_cell(
                        "value_ids",
                        Cell::Ids(vec![RecId::from_real(val_of_attr2).unwrap()].into()),
                    ),
            ],
        )
        .await;

    assert!(
        err.is_err(),
        "Value belonging to different attribute must be refused"
    );
}

#[tokio::test]
async fn test_variant_exclusion_pruning() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let attr_model = tx.env().records("product.attribute").unwrap();
    let val_model = tx.env().records("product.attribute.value").unwrap();
    let tmpl_model = tx.env().records("product.template").unwrap();
    let ptal_model = tx.env().records("product.template.attribute.line").unwrap();
    let ptav_model = tx
        .env()
        .records("product.template.attribute.value")
        .unwrap();
    let prod_model = tx.env().records("product.product").unwrap();

    // Color: Red, Blue
    let col = attr_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Color".into()))],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();
    let v_red = val_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Red".into()))
                    .set_cell("attribute_id", Cell::Id(col)),
            ],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();
    let v_blue = val_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Blue".into()))
                    .set_cell("attribute_id", Cell::Id(col)),
            ],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();

    // Size: M, XL
    let sz = attr_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Size".into()))],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();
    let v_m = val_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("M".into()))
                    .set_cell("attribute_id", Cell::Id(sz)),
            ],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();
    let v_xl = val_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("XL".into()))
                    .set_cell("attribute_id", Cell::Id(sz)),
            ],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();

    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Polo".into()))],
        )
        .await
        .unwrap();
    let tmpl_id = tmpl.rec_ids()[0].get();

    ptal_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("product_tmpl_id", Cell::Id(tmpl_id))
                    .set_cell("attribute_id", Cell::Id(col))
                    .set_cell(
                        "value_ids",
                        Cell::Ids(
                            vec![
                                RecId::from_real(v_red).unwrap(),
                                RecId::from_real(v_blue).unwrap(),
                            ]
                            .into(),
                        ),
                    ),
                RawVals::new()
                    .set_cell("product_tmpl_id", Cell::Id(tmpl_id))
                    .set_cell("attribute_id", Cell::Id(sz))
                    .set_cell(
                        "value_ids",
                        Cell::Ids(
                            vec![
                                RecId::from_real(v_m).unwrap(),
                                RecId::from_real(v_xl).unwrap(),
                            ]
                            .into(),
                        ),
                    ),
            ],
        )
        .await
        .unwrap();

    // Find PTAV for Red and PTAV for XL
    let d_red = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap()
        & Domain::condition("product_attribute_value_id", Operator::Eq, v_red).unwrap();
    let ptav_red = ptav_model.search(&mut tx, &d_red).await.unwrap();

    let d_xl = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap()
        & Domain::condition("product_attribute_value_id", Operator::Eq, v_xl).unwrap();
    let ptav_xl = ptav_model.search(&mut tx, &d_xl).await.unwrap();
    let ptav_xl_id = ptav_xl.rec_ids()[0].get();

    // Declare exclusion: Red excludes XL
    ptav_red
        .write(
            &mut tx,
            RawVals::new().set_cell(
                "excluded_value_ids",
                Cell::Ids(vec![RecId::from_real(ptav_xl_id).unwrap()].into()),
            ),
        )
        .await
        .unwrap();

    // Trigger matrix sync
    let tmpl_rec = tmpl_model.browse(vec![tmpl_id]).unwrap();
    let tmpl_set = RecordSet::<ProductTemplate>::try_from(tmpl_rec).unwrap();
    ProductTemplate::create_variant_matrix(&tmpl_set, &mut tx)
        .await
        .unwrap();

    // Without exclusion: 2x2 = 4 variants. With Red-XL excluded: exactly 3 variants.
    let d_var = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap();
    let variants = prod_model.search(&mut tx, &d_var).await.unwrap();
    assert_eq!(
        variants.len(),
        3,
        "Expected 3 variants after Red-XL combination excluded"
    );
}

#[tokio::test]
async fn test_combination_indices_serialization() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let attr_model = tx.env().records("product.attribute").unwrap();
    let val_model = tx.env().records("product.attribute.value").unwrap();
    let tmpl_model = tx.env().records("product.template").unwrap();
    let ptal_model = tx.env().records("product.template.attribute.line").unwrap();
    let ptav_model = tx
        .env()
        .records("product.template.attribute.value")
        .unwrap();
    let prod_model = tx.env().records("product.product").unwrap();

    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Test".into()))],
        )
        .await
        .unwrap();
    let tmpl_id = tmpl.rec_ids()[0].get();

    // Create 3 attributes with 1 value each
    let a1 = attr_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("A1".into()))],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();
    let v1 = val_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("V1".into()))
                    .set_cell("attribute_id", Cell::Id(a1)),
            ],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();

    let a2 = attr_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("A2".into()))],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();
    let v2 = val_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("V2".into()))
                    .set_cell("attribute_id", Cell::Id(a2)),
            ],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();

    let a3 = attr_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("A3".into()))],
        )
        .await
        .unwrap()
        .rec_ids()[0]
        .get();
    let v3 = val_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("V3".into()))
                    .set_cell("attribute_id", Cell::Id(a3)),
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
                    .set_cell("attribute_id", Cell::Id(a1))
                    .set_cell(
                        "value_ids",
                        Cell::Ids(vec![RecId::from_real(v1).unwrap()].into()),
                    ),
                RawVals::new()
                    .set_cell("product_tmpl_id", Cell::Id(tmpl_id))
                    .set_cell("attribute_id", Cell::Id(a2))
                    .set_cell(
                        "value_ids",
                        Cell::Ids(vec![RecId::from_real(v2).unwrap()].into()),
                    ),
                RawVals::new()
                    .set_cell("product_tmpl_id", Cell::Id(tmpl_id))
                    .set_cell("attribute_id", Cell::Id(a3))
                    .set_cell(
                        "value_ids",
                        Cell::Ids(vec![RecId::from_real(v3).unwrap()].into()),
                    ),
            ],
        )
        .await
        .unwrap();

    let d_ptav = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap();
    let ptavs = ptav_model.search(&mut tx, &d_ptav).await.unwrap();
    let mut ids: Vec<i64> = ptavs.rec_ids().iter().map(|r| r.get()).collect();
    assert_eq!(ids.len(), 3);
    ids.sort_unstable();

    // The always-mode lines already generated the one variant of this combination; archive it
    // so the combination can be created again by hand (only active variants are unique).
    let generated = prod_model
        .search(
            &mut tx,
            &Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(generated.len(), 1, "one generated variant for 1x1x1 values");
    generated
        .write(
            &mut tx,
            RawVals::new().set_cell("active", Cell::Bool(false)),
        )
        .await
        .unwrap();

    // Create a variant with PTAV IDs intentionally out of order (reverse)
    let rev_ids: Vec<RecId> = ids
        .iter()
        .rev()
        .map(|&id| RecId::from_real(id).unwrap())
        .collect();
    let prod = prod_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("product_tmpl_id", Cell::Id(tmpl_id))
                    .set_cell(
                        "product_template_attribute_value_ids",
                        Cell::Ids(rev_ids.into()),
                    ),
            ],
        )
        .await
        .unwrap();

    let expected = format!("{},{},{}", ids[0], ids[1], ids[2]);
    let indices = prod.cell(&mut tx, "combination_indices").await.unwrap();
    assert_eq!(indices, Cell::Str(expected.into()));
}

/// A product that already has such an attribute keeps its variants, also through the archive, and
/// a variant can still be created on demand.
#[tokio::test]
async fn test_dynamic_variant_on_demand_instantiation() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let (metal, values) = attribute(&mut tx, "Metal", "always", &["Gold", "Silver"]).await;
    let watch = product(&mut tx, RawVals::new().set_cell("name", text("Watch"))).await;
    let line = add_line(&mut tx, watch, metal, &values[..1]).await;
    let gold = variants(&mut tx, watch).await;
    assert_eq!(gold.len(), 1);
    let watches = tx
        .env()
        .records("product.template")
        .unwrap()
        .browse([watch])
        .unwrap();
    // the mode can change only while no active product uses the attribute
    set_active(&mut tx, "product.template", watch, false).await;
    tx.env()
        .records("product.attribute")
        .unwrap()
        .browse([metal])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("create_variant", text("dynamic")),
        )
        .await
        .unwrap();
    set_active(&mut tx, "product.template", watch, true).await;
    assert_eq!(variants(&mut tx, watch).await, gold);

    set_line_values(&mut tx, line, &values).await;
    assert_eq!(variants(&mut tx, watch).await, gold, "Silver waits");
    let silver = tx
        .env()
        .records("product.template.attribute.value")
        .unwrap()
        .search(
            &mut tx,
            &Domain::condition("product_attribute_value_id", Operator::Eq, values[1].get())
                .unwrap(),
        )
        .await
        .unwrap()
        .ids()[0];
    let watch_set = RecordSet::<ProductTemplate>::try_from(watches).unwrap();
    let created = ProductTemplate::create_or_get_dynamic_variant(&watch_set, &mut tx, &[silver])
        .await
        .unwrap();
    assert_eq!(created.len(), 1);
    // Calling again returns existing variant without creating duplicate
    let again = ProductTemplate::create_or_get_dynamic_variant(&watch_set, &mut tx, &[silver])
        .await
        .unwrap();
    assert_eq!(again.ids(), created.ids());
    assert_eq!(active_values(&mut tx, watch).await, ["Gold", "Silver"]);
}

fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}

/// An attribute with its values, in the given order.
async fn attribute(
    tx: &mut Transaction,
    name: &str,
    mode: &str,
    values: &[&str],
) -> (i64, Vec<RecId>) {
    let attribute = tx
        .env()
        .records("product.attribute")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("create_variant", text(mode)),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let values = tx
        .env()
        .records("product.attribute.value")
        .unwrap()
        .create(
            tx,
            values
                .iter()
                .map(|value| {
                    RawVals::new()
                        .set_cell("name", text(value))
                        .set_cell("attribute_id", Cell::Id(attribute))
                })
                .collect(),
        )
        .await
        .unwrap();
    (attribute, values.rec_ids().to_vec())
}

async fn product(tx: &mut Transaction, vals: RawVals) -> i64 {
    tx.env()
        .records("product.template")
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
        .ids()[0]
}

fn line_values(template: i64, attribute: i64, values: &[RecId]) -> RawVals {
    RawVals::new()
        .set_cell("product_tmpl_id", Cell::Id(template))
        .set_cell("attribute_id", Cell::Id(attribute))
        .set_cell("value_ids", Cell::Ids(values.to_vec().into()))
}

async fn add_line(tx: &mut Transaction, template: i64, attribute: i64, values: &[RecId]) -> i64 {
    tx.env()
        .records("product.template.attribute.line")
        .unwrap()
        .create(tx, vec![line_values(template, attribute, values)])
        .await
        .unwrap()
        .ids()[0]
}

async fn set_line_values(tx: &mut Transaction, line: i64, values: &[RecId]) {
    tx.env()
        .records("product.template.attribute.line")
        .unwrap()
        .browse([line])
        .unwrap()
        .write(
            tx,
            RawVals::new().set_commands("value_ids", [Command::set(values.to_vec())]),
        )
        .await
        .unwrap();
}

async fn drop_line(tx: &mut Transaction, line: i64) {
    tx.env()
        .records("product.template.attribute.line")
        .unwrap()
        .browse([line])
        .unwrap()
        .unlink(tx)
        .await
        .unwrap();
}

async fn set_active(tx: &mut Transaction, model: &str, id: i64, active: bool) {
    tx.env()
        .records(model)
        .unwrap()
        .browse([id])
        .unwrap()
        .write(tx, RawVals::new().set_cell("active", Cell::Bool(active)))
        .await
        .unwrap();
}

/// Every stored variant of the product: id, active, and the names of its values.
async fn variants(tx: &mut Transaction, template: i64) -> Vec<(i64, bool, String)> {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT p.id, p.active, COALESCE(string_agg(v.name->>'en_US', '/' ORDER BY v.id), '')
           FROM product_product p
           LEFT JOIN product_variant_combination c ON c.product_product_id = p.id
           LEFT JOIN product_template_attribute_value t
                  ON t.id = c.product_template_attribute_value_id
           LEFT JOIN product_attribute_value v ON v.id = t.product_attribute_value_id
          WHERE p.product_tmpl_id = $1 GROUP BY p.id ORDER BY p.id",
        &[&template],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1), row.get(2)))
    .collect()
}

/// The values of the active variants, sorted.
async fn active_values(tx: &mut Transaction, template: i64) -> Vec<String> {
    let mut values: Vec<String> = variants(tx, template)
        .await
        .into_iter()
        .filter(|(_, active, _)| *active)
        .map(|(_, _, values)| values)
        .collect();
    values.sort();
    values
}

/// A row that refers to the variant like a stock move or an order line does. The table goes with
/// the test transaction, which is never committed.
async fn use_variant(tx: &mut Transaction, variant: i64) {
    tx.batch(
        "CREATE TABLE IF NOT EXISTS uses_variant
             (product_id bigint REFERENCES product_product (id) ON DELETE RESTRICT)",
    )
    .await
    .unwrap();
    tx.execute("INSERT INTO uses_variant VALUES ($1)", &[&variant])
        .await
        .unwrap();
}

async fn cell_of(tx: &mut Transaction, variant: i64, field: &str) -> Cell {
    tx.env()
        .records("product.product")
        .unwrap()
        .browse([variant])
        .unwrap()
        .cell(tx, field)
        .await
        .unwrap()
}

/// Restoring a product restores the variants it still offers, with the same identities; a
/// variant of a value that was taken off stays archived.
#[tokio::test]
async fn a_restored_product_gets_its_variants_back() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let plain = product(&mut tx, RawVals::new().set_cell("name", text("Mug"))).await;
    let shirt = product(&mut tx, RawVals::new().set_cell("name", text("Shirt"))).await;
    let (colour, colours) = attribute(&mut tx, "Colour", "always", &["Red", "Blue"]).await;
    let (size, sizes) = attribute(&mut tx, "Size", "always", &["S", "M", "L"]).await;
    add_line(&mut tx, shirt, colour, &colours).await;
    let line = add_line(&mut tx, shirt, size, &sizes).await;
    for (id, _, values) in variants(&mut tx, shirt).await {
        if values.ends_with("/L") {
            use_variant(&mut tx, id).await;
        }
    }
    set_line_values(&mut tx, line, &sizes[..2]).await;
    for template in [plain, shirt] {
        let before = variants(&mut tx, template).await;
        set_active(&mut tx, "product.template", template, false).await;
        assert!(active_values(&mut tx, template).await.is_empty());
        set_active(&mut tx, "product.template", template, true).await;
        assert_eq!(variants(&mut tx, template).await, before);
    }
    assert_eq!(
        active_values(&mut tx, shirt).await,
        ["Blue/M", "Blue/S", "Red/M", "Red/S"]
    );
    assert_eq!(variants(&mut tx, shirt).await.len(), 6);
}

/// A variant somebody archived is not made a second time when the product gets another value, and
/// can be restored afterwards.
#[tokio::test]
async fn an_archived_variant_stays_archived_when_a_value_is_added() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let shirt = product(&mut tx, RawVals::new().set_cell("name", text("Shirt"))).await;
    let (size, sizes) = attribute(&mut tx, "Size", "always", &["S", "M", "L", "XL"]).await;
    let line = add_line(&mut tx, shirt, size, &sizes[..3]).await;
    let medium = variants(&mut tx, shirt)
        .await
        .into_iter()
        .find(|(_, _, values)| values == "M")
        .unwrap()
        .0;
    set_active(&mut tx, "product.product", medium, false).await;
    set_line_values(&mut tx, line, &sizes).await;
    assert_eq!(active_values(&mut tx, shirt).await, ["L", "S", "XL"]);
    assert_eq!(variants(&mut tx, shirt).await.len(), 4);
    set_active(&mut tx, "product.product", medium, true).await;
    assert_eq!(active_values(&mut tx, shirt).await, ["L", "M", "S", "XL"]);
}

/// Taking values or whole attributes off a product leaves exactly the variants it still offers,
/// and at least one.
#[tokio::test]
async fn a_product_without_an_attribute_keeps_variants_to_sell() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let (colour, colours) = attribute(&mut tx, "Colour", "always", &["Red", "Blue"]).await;
    let (size, sizes) = attribute(&mut tx, "Size", "always", &["S", "M", "L"]).await;

    let cap = product(&mut tx, RawVals::new().set_cell("name", text("Cap"))).await;
    let line = add_line(&mut tx, cap, size, &sizes).await;
    drop_line(&mut tx, line).await;
    assert_eq!(active_values(&mut tx, cap).await, [""]);
    assert_eq!(variants(&mut tx, cap).await.len(), 1);

    // straight from 2 x 3, and by way of one remaining size
    for step in [false, true] {
        let shirt = product(&mut tx, RawVals::new().set_cell("name", text("Shirt"))).await;
        add_line(&mut tx, shirt, colour, &colours).await;
        let line = add_line(&mut tx, shirt, size, &sizes).await;
        assert_eq!(variants(&mut tx, shirt).await.len(), 6);
        let mut kept = Vec::new();
        if step {
            kept = variants(&mut tx, shirt).await;
            kept.retain(|(_, _, values)| values.ends_with("/S"));
            set_line_values(&mut tx, line, &sizes[..1]).await;
            assert_eq!(variants(&mut tx, shirt).await, kept);
        }
        drop_line(&mut tx, line).await;
        let left = variants(&mut tx, shirt).await;
        assert_eq!(active_values(&mut tx, shirt).await, ["Blue", "Red"]);
        assert_eq!(left.len(), 2);
        if step {
            assert_eq!(
                left.iter().map(|v| v.0).collect::<Vec<_>>(),
                kept.iter().map(|v| v.0).collect::<Vec<_>>(),
                "a variant that only loses the single size stays the same variant"
            );
        }
    }
}

/// A variant that stock or an order refers to is archived with its value in its name, and returns
/// when the value or the attribute does, also on a new attribute line.
#[tokio::test]
async fn a_variant_in_use_is_archived_and_returns_with_its_value() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let (size, sizes) = attribute(&mut tx, "Size", "always", &["S", "M"]).await;
    let shirt = product(&mut tx, RawVals::new().set_cell("name", text("Shirt"))).await;
    let whole = variants(&mut tx, shirt).await[0].0;
    use_variant(&mut tx, whole).await;
    let line = add_line(&mut tx, shirt, size, &sizes).await;
    assert_eq!(active_values(&mut tx, shirt).await, ["M", "S"]);
    assert_eq!(cell_of(&mut tx, whole, "active").await, Cell::Bool(false));
    let small = variants(&mut tx, shirt)
        .await
        .into_iter()
        .find(|(_, _, values)| values == "S")
        .unwrap()
        .0;
    use_variant(&mut tx, small).await;

    set_line_values(&mut tx, line, &sizes[1..]).await;
    assert_eq!(active_values(&mut tx, shirt).await, ["M"]);
    assert_eq!(cell_of(&mut tx, small, "active").await, Cell::Bool(false));
    assert_eq!(
        cell_of(&mut tx, small, "display_name").await,
        text("Shirt (S)")
    );

    set_line_values(&mut tx, line, &sizes).await;
    assert_eq!(active_values(&mut tx, shirt).await, ["M", "S"]);
    assert_eq!(cell_of(&mut tx, small, "active").await, Cell::Bool(true));

    // the whole attribute goes: the variant from before it is the product again
    drop_line(&mut tx, line).await;
    assert_eq!(active_values(&mut tx, shirt).await, [""]);
    assert_eq!(cell_of(&mut tx, whole, "active").await, Cell::Bool(true));
    assert_eq!(
        cell_of(&mut tx, small, "display_name").await,
        text("Shirt (S)")
    );
    let lines = tx
        .env()
        .records("product.template")
        .unwrap()
        .browse([shirt])
        .unwrap()
        .related(&mut tx, "attribute_line_ids")
        .await
        .unwrap();
    assert!(lines.is_empty(), "the archived line is not shown");

    add_line(&mut tx, shirt, size, &sizes).await;
    assert_eq!(active_values(&mut tx, shirt).await, ["M", "S"]);
    assert_eq!(cell_of(&mut tx, small, "active").await, Cell::Bool(true));
    assert_eq!(cell_of(&mut tx, whole, "active").await, Cell::Bool(false));
    assert_eq!(variants(&mut tx, shirt).await.len(), 3);
}

/// Attributes that never create variants leave the product its one variant, with the reference,
/// barcode and cost that were typed on the product; so does one value of another attribute.
#[tokio::test]
async fn a_product_saved_with_one_combination_has_its_own_variant() {
    let h = harness().await;
    let company = support::seed_company(&h, "One combination").await;
    let other = support::seed_company(&h, "Other company").await;
    let mut tx = h.begin().await.unwrap();
    let env = tx.env().with_company(company).unwrap();
    let (engraving, texts) = attribute(&mut tx, "Engraving", "no_variant", &["Yes", "No"]).await;
    let (metal, metals) = attribute(&mut tx, "Metal", "always", &["Gold"]).await;
    let cost = Cell::Decimal(Decimal::new(1250, 2));
    for (code, attribute, values, active, expected) in [
        ("RING-1", engraving, &texts, true, ""),
        ("RING-2", engraving, &texts, false, ""),
        ("RING-3", metal, &metals, true, "Gold"),
    ] {
        let ring = env
            .records("product.template")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text("Ring"))
                        .set_cell("active", Cell::Bool(active))
                        .set_cell("default_code", text(code))
                        .set_cell("barcode", text(&format!("BAR-{code}")))
                        .set_cell("standard_price", cost.clone())
                        .set_commands(
                            "attribute_line_ids",
                            [Command::create(
                                RawVals::new()
                                    .set_cell("attribute_id", Cell::Id(attribute))
                                    .set_cell("value_ids", Cell::Ids(values.clone().into())),
                            )],
                        ),
                ],
            )
            .await
            .unwrap();
        let found = variants(&mut tx, ring.ids()[0]).await;
        assert_eq!(found.len(), 1, "{code}");
        assert_eq!(
            (found[0].1, found[0].2.as_str()),
            (active, expected),
            "{code}"
        );
        let variant = env
            .records("product.product")
            .unwrap()
            .browse([found[0].0])
            .unwrap();
        let elsewhere = tx
            .env()
            .with_company(other)
            .unwrap()
            .records("product.product")
            .unwrap()
            .browse([found[0].0])
            .unwrap();
        assert_eq!(
            elsewhere.cell(&mut tx, "standard_price").await.unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
        for (field, value) in [
            ("default_code", text(code)),
            ("barcode", text(&format!("BAR-{code}"))),
            ("standard_price", cost.clone()),
        ] {
            assert_eq!(
                variant.cell(&mut tx, field).await.unwrap(),
                value,
                "{code} {field}"
            );
            if active {
                assert_eq!(
                    ring.cell(&mut tx, field).await.unwrap(),
                    value,
                    "{code} {field}"
                );
            }
        }
    }
}

/// One value more or less for every variant is no reason to replace the variant.
#[tokio::test]
async fn a_single_value_keeps_the_variant_and_everything_it_has() {
    let h = harness().await;
    let company = support::seed_company(&h, "Single value").await;
    let mut tx = h.begin().await.unwrap();
    let env = tx.env().with_company(company).unwrap();
    let (material, materials) = attribute(&mut tx, "Material", "always", &["Cotton", "Wool"]).await;
    let cost = Cell::Decimal(Decimal::new(1250, 2));
    let shirt = env
        .records("product.template")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Shirt"))
                    .set_cell("default_code", text("SHIRT"))
                    .set_cell("barcode", text("BAR-SHIRT"))
                    .set_cell("standard_price", cost.clone()),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let before = variants(&mut tx, shirt).await[0].0;
    let line = add_line(&mut tx, shirt, material, &materials[..1]).await;
    let variant = env
        .records("product.product")
        .unwrap()
        .browse([before])
        .unwrap();
    assert_eq!(
        variants(&mut tx, shirt).await,
        [(before, true, "Cotton".to_owned())]
    );
    for (field, value) in [
        ("default_code", text("SHIRT")),
        ("barcode", text("BAR-SHIRT")),
        ("standard_price", cost.clone()),
        ("display_name", text("[SHIRT] Shirt")),
    ] {
        assert_eq!(
            variant.cell(&mut tx, field).await.unwrap(),
            value,
            "{field}"
        );
    }
    set_line_values(&mut tx, line, &materials).await;
    assert_eq!(active_values(&mut tx, shirt).await, ["Cotton", "Wool"]);
    assert_eq!(
        variant.cell(&mut tx, "active").await.unwrap(),
        Cell::Bool(true)
    );
    set_line_values(&mut tx, line, &materials[..1]).await;
    drop_line(&mut tx, line).await;
    assert_eq!(
        variants(&mut tx, shirt).await,
        [(before, true, String::new())]
    );
}

/// The variants that replace the whole product keep its cost, and the vendor prices of the whole
/// product count for each of them.
#[tokio::test]
async fn variants_that_replace_a_product_keep_its_cost_and_vendor_prices() {
    let h = harness().await;
    let company = support::seed_company(&h, "Split").await;
    let mut tx = h.begin().await.unwrap();
    let env = tx.env().with_company(company).unwrap();
    let (size, sizes) = attribute(&mut tx, "Size", "always", &["S", "M"]).await;
    let cost = Cell::Decimal(Decimal::new(1250, 2));
    let shirt = env
        .records("product.template")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Shirt"))
                    .set_cell("standard_price", cost.clone()),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let whole = variants(&mut tx, shirt).await[0].0;
    let vendor = env
        .records("res.partner")
        .unwrap()
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", text("Vendor"))],
        )
        .await
        .unwrap()
        .ids()[0];
    let price = env
        .records("product.supplierinfo")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("partner_id", Cell::Id(vendor))
                    .set_cell("product_id", Cell::Id(whole))
                    .set_cell("price", Cell::Decimal(Decimal::from(20))),
            ],
        )
        .await
        .unwrap();
    let line = add_line(&mut tx, shirt, size, &sizes).await;
    for (id, _, _) in variants(&mut tx, shirt).await {
        let variant = env
            .records("product.product")
            .unwrap()
            .browse([id])
            .unwrap();
        assert_eq!(variant.cell(&mut tx, "standard_price").await.unwrap(), cost);
    }
    assert_eq!(price.cell(&mut tx, "product_id").await.unwrap(), Cell::Null);
    assert_eq!(
        price.cell(&mut tx, "product_tmpl_id").await.unwrap(),
        Cell::Id(shirt)
    );
    drop_line(&mut tx, line).await;
    let left = variants(&mut tx, shirt).await;
    assert_eq!(left.len(), 1);
    let variant = env
        .records("product.product")
        .unwrap()
        .browse([left[0].0])
        .unwrap();
    assert_eq!(variant.cell(&mut tx, "standard_price").await.unwrap(), cost);
}
