//! Pricelist and Pricing Engine tests.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use erp_addon_product::ProductPricelist;
mod support;

use erp_sdk::prelude::*;
use erp_testkit::Harness;

async fn harness() -> Harness {
    let h = support::base_harness().await;
    support::seed_company(&h, "Pricelist Company").await;
    h
}

#[tokio::test]
async fn test_pricelist_currency_default() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let pl_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist")
        .unwrap();

    let pl = pl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Default Currency PL".into()))],
        )
        .await
        .unwrap();

    let curr_cell = pl.cell(&mut tx, "currency_id").await.unwrap();
    assert!(
        matches!(curr_cell, Cell::Id(id) if id > 0),
        "Expected valid currency_id defaulted on pricelist"
    );
}

#[tokio::test]
async fn test_pricelist_item_precedence_sorting() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let pl_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist")
        .unwrap();
    let item_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist.item")
        .unwrap();

    let pl = pl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Sort PL".into()))],
        )
        .await
        .unwrap();
    let pl_id = pl.rec_ids()[0].get();

    // Create rules out of order: Global, Category, Template, Variant
    item_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("pricelist_id", Cell::Id(pl_id))
                    .set_cell("applied_on", Cell::Str("3_global".into()))
                    .set_cell("min_quantity", Cell::Decimal(Decimal::ONE)),
                RawVals::new()
                    .set_cell("pricelist_id", Cell::Id(pl_id))
                    .set_cell("applied_on", Cell::Str("2_product_category".into()))
                    .set_cell("min_quantity", Cell::Decimal(Decimal::ONE)),
                RawVals::new()
                    .set_cell("pricelist_id", Cell::Id(pl_id))
                    .set_cell("applied_on", Cell::Str("0_product_variant".into()))
                    .set_cell("min_quantity", Cell::Decimal(Decimal::ONE)),
                RawVals::new()
                    .set_cell("pricelist_id", Cell::Id(pl_id))
                    .set_cell("applied_on", Cell::Str("1_product".into()))
                    .set_cell("min_quantity", Cell::Decimal(Decimal::ONE)),
            ],
        )
        .await
        .unwrap();

    let d = Domain::condition("pricelist_id", Operator::Eq, pl_id).unwrap();
    let items = item_model.search(&mut tx, &d).await.unwrap();
    assert_eq!(items.len(), 4);

    let mut applied_ons = Vec::new();
    for id in items.rec_ids() {
        let rec = item_model.browse(vec![id.get()]).unwrap();
        if let Ok(Cell::Str(s)) = rec.cell(&mut tx, "applied_on").await {
            applied_ons.push(s.to_string());
        }
    }

    assert_eq!(
        applied_ons,
        vec![
            "0_product_variant",
            "1_product",
            "2_product_category",
            "3_global"
        ],
        "Expected items sorted by applied_on tier order"
    );
}

#[tokio::test]
async fn test_pricelist_rule_variant_tier() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let tmpl_model = support::company_env(&mut tx)
        .await
        .records("product.template")
        .unwrap();
    let prod_model = support::company_env(&mut tx)
        .await
        .records("product.product")
        .unwrap();
    let pl_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist")
        .unwrap();
    let item_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist.item")
        .unwrap();

    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("T1".into()))
                    .set_cell("list_price", Cell::Decimal(Decimal::from(50))),
            ],
        )
        .await
        .unwrap();
    let tmpl_id = tmpl.rec_ids()[0].get();
    let d_prod = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap();
    let variant = prod_model.search(&mut tx, &d_prod).await.unwrap();
    let variant_id = variant.rec_ids()[0].get();

    let pl = pl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("PL1".into()))],
        )
        .await
        .unwrap();
    let pl_id = pl.rec_ids()[0].get();

    // R1 on Variant: 15.0; R2 on Template: 20.0
    item_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("pricelist_id", Cell::Id(pl_id))
                    .set_cell("applied_on", Cell::Str("1_product".into()))
                    .set_cell("product_tmpl_id", Cell::Id(tmpl_id))
                    .set_cell("compute_price", Cell::Str("fixed".into()))
                    .set_cell("fixed_price", Cell::Decimal(Decimal::from(20))),
                RawVals::new()
                    .set_cell("pricelist_id", Cell::Id(pl_id))
                    .set_cell("applied_on", Cell::Str("0_product_variant".into()))
                    .set_cell("product_id", Cell::Id(variant_id))
                    .set_cell("compute_price", Cell::Str("fixed".into()))
                    .set_cell("fixed_price", Cell::Decimal(Decimal::from(15))),
            ],
        )
        .await
        .unwrap();

    let pl_set = RecordSet::<ProductPricelist>::try_from(pl).unwrap();
    let price =
        ProductPricelist::get_product_price(&pl_set, &mut tx, variant_id, Decimal::ONE, None)
            .await
            .unwrap();
    assert_eq!(
        price,
        Decimal::from(15),
        "Variant-specific rule must win over template rule"
    );
}

#[tokio::test]
async fn test_pricelist_rule_template_tier() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let tmpl_model = support::company_env(&mut tx)
        .await
        .records("product.template")
        .unwrap();
    let prod_model = support::company_env(&mut tx)
        .await
        .records("product.product")
        .unwrap();
    let pl_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist")
        .unwrap();
    let item_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist.item")
        .unwrap();

    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("T2".into()))
                    .set_cell("list_price", Cell::Decimal(Decimal::from(100))),
            ],
        )
        .await
        .unwrap();
    let tmpl_id = tmpl.rec_ids()[0].get();
    let d_prod = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap();
    let variant_id = prod_model.search(&mut tx, &d_prod).await.unwrap().rec_ids()[0].get();

    let pl = pl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("PL2".into()))],
        )
        .await
        .unwrap();
    let pl_id = pl.rec_ids()[0].get();

    // Template rule: fixed 45.0; Global rule: discount 10% (would be 90.0)
    item_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("pricelist_id", Cell::Id(pl_id))
                    .set_cell("applied_on", Cell::Str("3_global".into()))
                    .set_cell("compute_price", Cell::Str("discount".into()))
                    .set_cell("price_discount", Cell::Decimal(Decimal::from(10))),
                RawVals::new()
                    .set_cell("pricelist_id", Cell::Id(pl_id))
                    .set_cell("applied_on", Cell::Str("1_product".into()))
                    .set_cell("product_tmpl_id", Cell::Id(tmpl_id))
                    .set_cell("compute_price", Cell::Str("fixed".into()))
                    .set_cell("fixed_price", Cell::Decimal(Decimal::from(45))),
            ],
        )
        .await
        .unwrap();

    let pl_set = RecordSet::<ProductPricelist>::try_from(pl).unwrap();
    let price =
        ProductPricelist::get_product_price(&pl_set, &mut tx, variant_id, Decimal::ONE, None)
            .await
            .unwrap();
    assert_eq!(
        price,
        Decimal::from(45),
        "Template-specific rule must win over global rule"
    );
}

#[tokio::test]
async fn test_pricelist_rule_category_tier() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let cat_model = support::company_env(&mut tx)
        .await
        .records("product.category")
        .unwrap();
    let tmpl_model = support::company_env(&mut tx)
        .await
        .records("product.template")
        .unwrap();
    let prod_model = support::company_env(&mut tx)
        .await
        .records("product.product")
        .unwrap();
    let pl_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist")
        .unwrap();
    let item_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist.item")
        .unwrap();

    let cat = cat_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Chairs".into()))],
        )
        .await
        .unwrap();
    let cat_id = cat.rec_ids()[0].get();

    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Office Chair".into()))
                    .set_cell("categ_id", Cell::Id(cat_id))
                    .set_cell("list_price", Cell::Decimal(Decimal::from(100))),
            ],
        )
        .await
        .unwrap();
    let tmpl_id = tmpl.rec_ids()[0].get();
    let d_prod = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap();
    let variant_id = prod_model.search(&mut tx, &d_prod).await.unwrap().rec_ids()[0].get();

    let pl = pl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("PL3".into()))],
        )
        .await
        .unwrap();
    let pl_id = pl.rec_ids()[0].get();

    // Category rule: discount 15%; Global rule: discount 5%
    item_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("pricelist_id", Cell::Id(pl_id))
                    .set_cell("applied_on", Cell::Str("3_global".into()))
                    .set_cell("compute_price", Cell::Str("discount".into()))
                    .set_cell("price_discount", Cell::Decimal(Decimal::from(5))),
                RawVals::new()
                    .set_cell("pricelist_id", Cell::Id(pl_id))
                    .set_cell("applied_on", Cell::Str("2_product_category".into()))
                    .set_cell("categ_id", Cell::Id(cat_id))
                    .set_cell("compute_price", Cell::Str("discount".into()))
                    .set_cell("price_discount", Cell::Decimal(Decimal::from(15))),
            ],
        )
        .await
        .unwrap();

    let pl_set = RecordSet::<ProductPricelist>::try_from(pl).unwrap();
    let price =
        ProductPricelist::get_product_price(&pl_set, &mut tx, variant_id, Decimal::ONE, None)
            .await
            .unwrap();
    assert_eq!(
        price,
        Decimal::from(85),
        "Category rule (15% off 100 = 85) must win over global rule"
    );
}

#[tokio::test]
async fn test_pricelist_rule_global_tier() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let tmpl_model = support::company_env(&mut tx)
        .await
        .records("product.template")
        .unwrap();
    let prod_model = support::company_env(&mut tx)
        .await
        .records("product.product")
        .unwrap();
    let pl_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist")
        .unwrap();
    let item_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist.item")
        .unwrap();

    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Desk".into()))
                    .set_cell("list_price", Cell::Decimal(Decimal::from(100))),
            ],
        )
        .await
        .unwrap();
    let tmpl_id = tmpl.rec_ids()[0].get();
    let d_prod = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap();
    let variant_id = prod_model.search(&mut tx, &d_prod).await.unwrap().rec_ids()[0].get();

    let pl = pl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Global PL".into()))],
        )
        .await
        .unwrap();
    let pl_id = pl.rec_ids()[0].get();

    // Global rule: discount 10%
    item_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("pricelist_id", Cell::Id(pl_id))
                    .set_cell("applied_on", Cell::Str("3_global".into()))
                    .set_cell("compute_price", Cell::Str("discount".into()))
                    .set_cell("price_discount", Cell::Decimal(Decimal::from(10))),
            ],
        )
        .await
        .unwrap();

    let pl_set = RecordSet::<ProductPricelist>::try_from(pl).unwrap();
    let price =
        ProductPricelist::get_product_price(&pl_set, &mut tx, variant_id, Decimal::ONE, None)
            .await
            .unwrap();
    assert_eq!(price, Decimal::from(90), "Global rule (10% off 100 = 90)");
}

#[tokio::test]
async fn test_pricelist_computation_fixed() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let tmpl_model = support::company_env(&mut tx)
        .await
        .records("product.template")
        .unwrap();
    let prod_model = support::company_env(&mut tx)
        .await
        .records("product.product")
        .unwrap();
    let pl_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist")
        .unwrap();
    let item_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist.item")
        .unwrap();

    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Item".into()))
                    .set_cell("list_price", Cell::Decimal(Decimal::from(100))),
            ],
        )
        .await
        .unwrap();
    let tmpl_id = tmpl.rec_ids()[0].get();
    let d_prod = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap();
    let variant_id = prod_model.search(&mut tx, &d_prod).await.unwrap().rec_ids()[0].get();

    let pl = pl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Fixed PL".into()))],
        )
        .await
        .unwrap();
    let pl_id = pl.rec_ids()[0].get();

    item_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("pricelist_id", Cell::Id(pl_id))
                    .set_cell("compute_price", Cell::Str("fixed".into()))
                    .set_cell("fixed_price", Cell::Decimal(Decimal::new(2999, 2))),
            ],
        )
        .await
        .unwrap();

    let pl_set = RecordSet::<ProductPricelist>::try_from(pl).unwrap();
    let price =
        ProductPricelist::get_product_price(&pl_set, &mut tx, variant_id, Decimal::ONE, None)
            .await
            .unwrap();
    assert_eq!(
        price,
        Decimal::new(2999, 2),
        "Fixed price should evaluate exactly to 29.99"
    );
}

#[tokio::test]
async fn test_pricelist_computation_discount() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let tmpl_model = support::company_env(&mut tx)
        .await
        .records("product.template")
        .unwrap();
    let prod_model = support::company_env(&mut tx)
        .await
        .records("product.product")
        .unwrap();
    let pl_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist")
        .unwrap();
    let item_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist.item")
        .unwrap();

    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Item200".into()))
                    .set_cell("list_price", Cell::Decimal(Decimal::from(200))),
            ],
        )
        .await
        .unwrap();
    let tmpl_id = tmpl.rec_ids()[0].get();
    let d_prod = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap();
    let variant_id = prod_model.search(&mut tx, &d_prod).await.unwrap().rec_ids()[0].get();

    let pl = pl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Discount PL".into()))],
        )
        .await
        .unwrap();
    let pl_id = pl.rec_ids()[0].get();

    item_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("pricelist_id", Cell::Id(pl_id))
                    .set_cell("base", Cell::Str("list_price".into()))
                    .set_cell("compute_price", Cell::Str("discount".into()))
                    .set_cell("price_discount", Cell::Decimal(Decimal::from(20))),
            ],
        )
        .await
        .unwrap();

    let pl_set = RecordSet::<ProductPricelist>::try_from(pl).unwrap();
    let price =
        ProductPricelist::get_product_price(&pl_set, &mut tx, variant_id, Decimal::ONE, None)
            .await
            .unwrap();
    assert_eq!(
        price,
        Decimal::from(160),
        "20% discount on 200 should evaluate to 160"
    );
}

#[tokio::test]
async fn test_pricelist_computation_markup() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let tmpl_model = support::company_env(&mut tx)
        .await
        .records("product.template")
        .unwrap();
    let prod_model = support::company_env(&mut tx)
        .await
        .records("product.product")
        .unwrap();
    let pl_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist")
        .unwrap();
    let item_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist.item")
        .unwrap();

    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("CostItem".into()))
                    .set_cell("standard_price", Cell::Decimal(Decimal::from(50))),
            ],
        )
        .await
        .unwrap();
    let tmpl_id = tmpl.rec_ids()[0].get();
    let d_prod = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap();
    let variant_id = prod_model.search(&mut tx, &d_prod).await.unwrap().rec_ids()[0].get();

    let pl = pl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Markup PL".into()))],
        )
        .await
        .unwrap();
    let pl_id = pl.rec_ids()[0].get();

    item_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("pricelist_id", Cell::Id(pl_id))
                    .set_cell("base", Cell::Str("standard_price".into()))
                    .set_cell("compute_price", Cell::Str("markup".into()))
                    .set_cell("price_markup", Cell::Decimal(Decimal::from(25))),
            ],
        )
        .await
        .unwrap();

    let pl_set = RecordSet::<ProductPricelist>::try_from(pl).unwrap();
    let price =
        ProductPricelist::get_product_price(&pl_set, &mut tx, variant_id, Decimal::ONE, None)
            .await
            .unwrap();
    assert_eq!(
        price,
        Decimal::new(625, 1),
        "25% markup on cost 50 should evaluate to 62.5"
    );
}

#[tokio::test]
async fn test_pricelist_computation_rounding() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let tmpl_model = support::company_env(&mut tx)
        .await
        .records("product.template")
        .unwrap();
    let prod_model = support::company_env(&mut tx)
        .await
        .records("product.product")
        .unwrap();
    let pl_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist")
        .unwrap();
    let item_model = support::company_env(&mut tx)
        .await
        .records("product.pricelist.item")
        .unwrap();

    let tmpl = tmpl_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("RoundItem".into()))
                    .set_cell("list_price", Cell::Decimal(Decimal::from(100))),
            ],
        )
        .await
        .unwrap();
    let tmpl_id = tmpl.rec_ids()[0].get();
    let d_prod = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id).unwrap();
    let variant_id = prod_model.search(&mut tx, &d_prod).await.unwrap().rec_ids()[0].get();

    let pl = pl_model
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Round PL".into()))],
        )
        .await
        .unwrap();
    let pl_id = pl.rec_ids()[0].get();

    item_model
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("pricelist_id", Cell::Id(pl_id))
                    .set_cell("base", Cell::Str("list_price".into()))
                    .set_cell("compute_price", Cell::Str("discount".into()))
                    .set_cell("price_discount", Cell::Decimal(Decimal::from(15)))
                    .set_cell("price_round", Cell::Decimal(Decimal::from(10))),
            ],
        )
        .await
        .unwrap();

    let pl_set = RecordSet::<ProductPricelist>::try_from(pl).unwrap();
    let price =
        ProductPricelist::get_product_price(&pl_set, &mut tx, variant_id, Decimal::ONE, None)
            .await
            .unwrap();
    assert_eq!(
        price,
        Decimal::from(90),
        "85.0 rounded to multiple of 10.0 should evaluate to 90.0"
    );
}

fn dec(value: &str) -> Decimal {
    value.parse().unwrap()
}

/// The variant of a new product with this sales price and cost.
async fn variant(tx: &mut Transaction, sales_price: &str, cost: &str) -> i64 {
    let env = support::company_env(tx).await;
    let template = env
        .records("product.template")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Priced".into()))
                    .set_cell("list_price", Cell::Decimal(dec(sales_price)))
                    .set_cell("standard_price", Cell::Decimal(dec(cost))),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let own = Domain::condition("product_tmpl_id", Operator::Eq, template).unwrap();
    env.records("product.product")
        .unwrap()
        .search(tx, &own)
        .await
        .unwrap()
        .ids()[0]
}

/// A pricelist with one rule for each of `rules`, created in that order.
async fn pricelist(
    tx: &mut Transaction,
    rules: Vec<RawVals>,
) -> (RecordSet<ProductPricelist>, Records) {
    let env = support::company_env(tx).await;
    let list = env
        .records("product.pricelist")
        .unwrap()
        .create(
            tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Rules".into()))],
        )
        .await
        .unwrap();
    let rules = rules
        .into_iter()
        .map(|rule| rule.set_cell("pricelist_id", Cell::Id(list.ids()[0])))
        .collect();
    let rules = env
        .records("product.pricelist.item")
        .unwrap()
        .create(tx, rules)
        .await
        .unwrap();
    (RecordSet::try_from(list).unwrap(), rules)
}

fn fixed(price: &str) -> RawVals {
    RawVals::new()
        .set_cell("compute_price", Cell::Str("fixed".into()))
        .set_cell("fixed_price", Cell::Decimal(dec(price)))
}

fn instant(value: &str) -> DateTime {
    DateTime::parse_odoo(value).unwrap()
}

async fn price(
    tx: &mut Transaction,
    list: &RecordSet<ProductPricelist>,
    variant: i64,
    quantity: &str,
    date: Option<&str>,
) -> Decimal {
    ProductPricelist::get_product_price(list, tx, variant, dec(quantity), date.map(instant))
        .await
        .unwrap()
}

/// A temporary price wins during its period over the permanent rule of the same scope and
/// quantity, whichever of the two was entered first, and only during its period.
#[tokio::test]
async fn a_temporary_price_wins_over_the_permanent_one_during_its_period() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let variant = variant(&mut tx, "120", "50").await;
    let permanent = || fixed("100");
    let starts =
        |rule: RawVals| rule.set_cell("date_start", Cell::DateTime(instant("2026-06-01 00:00:00")));
    let ends =
        |rule: RawVals| rule.set_cell("date_end", Cell::DateTime(instant("2026-06-30 23:59:59")));
    for (name, rules, before) in [
        (
            "entered last",
            vec![permanent(), ends(starts(fixed("80")))],
            "100",
        ),
        (
            "entered first",
            vec![ends(starts(fixed("80"))), permanent()],
            "100",
        ),
        ("only an end", vec![ends(fixed("80")), permanent()], "80"),
    ] {
        let (list, _) = pricelist(&mut tx, rules).await;
        for (day, expected) in [
            ("2026-05-31 23:59:59", before),
            ("2026-06-01 00:00:00", "80"),
            ("2026-06-15 12:00:00", "80"),
            ("2026-06-30 23:59:59", "80"),
            ("2026-07-01 00:00:00", "100"),
        ] {
            assert_eq!(
                price(&mut tx, &list, variant, "1", Some(day)).await,
                dec(expected),
                "{name} on {day}"
            );
        }
        // no day given: today, long after this period
        assert_eq!(
            price(&mut tx, &list, variant, "1", None).await,
            dec("100"),
            "{name} without a day"
        );
    }
}

/// A rule entered without a minimum quantity applies from zero and does not hide the volume
/// price; a returned quantity has the price of its size.
#[tokio::test]
async fn a_volume_price_applies_from_its_minimum_and_a_return_has_the_same_price() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let variant = variant(&mut tx, "120", "50").await;
    let volume = fixed("90").set_cell("min_quantity", Cell::Decimal(dec("10")));
    let (list, rules) = pricelist(&mut tx, vec![volume, fixed("100")]).await;
    let mut minimums = rules.cells(&mut tx, "min_quantity").await.unwrap();
    minimums.sort_by_key(|cell| format!("{cell:?}"));
    assert_eq!(
        minimums,
        [Cell::Decimal(Decimal::ZERO), Cell::Decimal(dec("10"))]
    );
    for (quantity, expected) in [
        ("0", "100"),
        ("9.99", "100"),
        ("10", "90"),
        ("11", "90"),
        ("-1", "100"),
        ("-9.99", "100"),
        ("-10", "90"),
    ] {
        assert_eq!(
            price(&mut tx, &list, variant, quantity, None).await,
            dec(expected),
            "{quantity} pieces"
        );
    }
}

/// The upgrade gives a rule stored without a minimum quantity the minimum it had in effect.
#[tokio::test]
async fn the_upgrade_makes_a_missing_minimum_quantity_zero() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let volume = fixed("90").set_cell("min_quantity", Cell::Decimal(dec("10")));
    let (_, rules) = pricelist(&mut tx, vec![fixed("100"), volume]).await;
    tx.flush().await.unwrap();
    tx.batch("ALTER TABLE product_pricelist_item ALTER COLUMN min_quantity DROP NOT NULL")
        .await
        .unwrap();
    tx.execute(
        "UPDATE product_pricelist_item SET min_quantity = NULL WHERE id = $1",
        &[&rules.ids()[0]],
    )
    .await
    .unwrap();
    for _ in 0..2 {
        tx.batch(include_str!(
            "../migrations/1.13/pre-rule-minimum-quantity.sql"
        ))
        .await
        .unwrap();
        let stored: Vec<Option<String>> = tx
            .query(
                "SELECT min_quantity::float8::text FROM product_pricelist_item \
                 WHERE id = ANY($1) ORDER BY id",
                &[&rules.ids()],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        assert_eq!(stored, [Some("0".to_owned()), Some("10".to_owned())]);
    }
}

/// The rule form has one percentage for a discount and one for a markup. Both are the same stored
/// value with the opposite sign, so a change of the price type never shows a price the rule does
/// not have.
#[tokio::test]
async fn a_markup_rule_is_entered_as_a_markup() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let env = support::company_env(&mut tx).await;
    let model = env.records("product.pricelist.item").unwrap();
    let metadata = model
        .fields_get(&mut tx, Some(&["price_markup"]), Some(&["readonly"]))
        .await
        .unwrap();
    assert_eq!(metadata["price_markup"]["readonly"], Value::Bool(false));

    let map = |entries: Vec<(&str, Value)>| {
        let mut map = erp_sdk::ValueMap::new();
        for (key, value) in entries {
            map.insert(key.to_owned(), value);
        }
        Value::Map(std::sync::Arc::new(map))
    };
    for (kind, changed, value, other, expected) in [
        ("discount", "price_discount", "10", "price_markup", "-10"),
        ("markup", "price_markup", "25", "price_discount", "-25"),
    ] {
        let answer = model
            .web_call(
                &mut tx,
                "onchange",
                &map(vec![
                    (
                        "values",
                        map(vec![
                            ("compute_price", Value::str(kind)),
                            (changed, Value::Decimal(dec(value))),
                        ]),
                    ),
                    ("field_names", Value::list([Value::str(changed)])),
                    (
                        "fields_spec",
                        map(vec![
                            ("price_discount", map(vec![])),
                            ("price_markup", map(vec![])),
                        ]),
                    ),
                ]),
            )
            .await
            .unwrap();
        let values = answer.dict().unwrap().get("value").unwrap();
        assert_eq!(
            values.dict().unwrap().get(other).unwrap(),
            Value::Decimal(dec(expected)),
            "{changed} {value}"
        );
    }

    let variant = variant(&mut tx, "150000", "80000").await;
    let markup = |percent: &str| {
        RawVals::new()
            .set_cell("base", Cell::Str("standard_price".into()))
            .set_cell("compute_price", Cell::Str("markup".into()))
            .set_cell("price_markup", Cell::Decimal(dec(percent)))
    };
    let (list, rule) = pricelist(&mut tx, vec![markup("25")]).await;
    assert_eq!(
        price(&mut tx, &list, variant, "1", None).await,
        dec("100000")
    );
    rule.write(
        &mut tx,
        RawVals::new()
            .set_cell("price_markup", Cell::Decimal(dec("30")))
            .set_cell("price_max_margin", Cell::Decimal(dec("22000"))),
    )
    .await
    .unwrap();
    assert_eq!(
        price(&mut tx, &list, variant, "1", None).await,
        dec("102000"),
        "30% is 24,000, the maximum margin is 22,000"
    );
}
