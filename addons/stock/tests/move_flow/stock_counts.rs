// SPDX-License-Identifier: MIT OR Apache-2.0
//! Physical counts: what a counted row posts, and which counts are refused.
use super::*;
use erp_sdk::ValueMap;

/// The groups the count date settings and the apply right name; the schema-only fixture loads no
/// XML records.
pub(super) async fn count_groups(tx: &mut Transaction) {
    for (module, xml_name, label) in [
        ("base", "group_user", "Internal User"),
        ("base", "group_system", "Administration / Settings"),
        ("stock", "group_stock_manager", "Inventory / Administrator"),
    ] {
        let group: i64 = tx
            .query(
                "INSERT INTO res_groups (name) VALUES (jsonb_build_object('en_US', $1::text)) \
                 RETURNING id::int8",
                &[&label],
            )
            .await
            .unwrap()[0]
            .get(0);
        tx.execute(
            "INSERT INTO ir_model_data (module, name, model, res_id) \
             VALUES ($1, $2, 'res.groups', $3)",
            &[&module, &xml_name, &group],
        )
        .await
        .unwrap();
    }
}

/// The stored balance of `product` at L.
async fn quant_of(f: &Fixture, tx: &mut Transaction, product: i64) -> i64 {
    tx.query(
        "SELECT id FROM stock_quant WHERE product_id = $1 AND location_id = $2",
        &[&product, &f.l],
    )
    .await
    .unwrap()[0]
        .get(0)
}

async fn count(f: &Fixture, tx: &mut Transaction, quant: i64, counted: &str) {
    f.write_as(
        tx,
        "stock.quant",
        &[quant],
        RawVals::new().set_cell("inventory_quantity", Cell::Decimal(dec(counted))),
        false,
    )
    .await
    .unwrap();
}

async fn on_quants(
    f: &Fixture,
    tx: &mut Transaction,
    quants: &[i64],
    method: &'static str,
) -> Result<()> {
    let records = f
        .env(tx)
        .records("stock.quant")?
        .browse(quants.iter().copied())?;
    tx.savepoint(async move |tx| records.call::<(), ()>(tx, method, ()).await)
        .await
}

/// The quantities of the done inventory adjustments of `product`, oldest first.
async fn adjustments(tx: &mut Transaction, product: i64) -> Vec<Decimal> {
    tx.query(
        "SELECT quantity FROM stock_move WHERE product_id = $1 AND is_inventory \
           AND state = 'done' ORDER BY id",
        &[&product],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| row.get(0))
    .collect()
}

#[tokio::test]
async fn an_empty_bin_counts_as_zero_and_a_row_without_a_count_is_named() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    count_groups(&mut tx).await;
    let other = product(&mut tx, f.company, "Uncounted", true).await;
    let ticked = product(&mut tx, f.company, "Ticked", true).await;
    for item in [f.p, other, ticked] {
        f.stock(&mut tx, item, "5").await;
    }
    tx.commit().await.unwrap();

    let mut tx = f.h.begin().await.unwrap();
    // only the quantity is written, as an API client does
    let empty = quant_of(&f, &mut tx, f.p).await;
    count(&f, &mut tx, empty, "0").await;
    // only Counted is ticked beside the zero the form shows
    let shown = quant_of(&f, &mut tx, ticked).await;
    f.write_as(
        &mut tx,
        "stock.quant",
        &[shown],
        RawVals::new().set_cell("inventory_quantity_set", Cell::Bool(true)),
        false,
    )
    .await
    .unwrap();
    let uncounted = quant_of(&f, &mut tx, other).await;
    let error = on_quants(
        &f,
        &mut tx,
        &[empty, shown, uncounted],
        "action_apply_inventory",
    )
    .await
    .unwrap_err();
    user_error(&error, "Uncounted in L is not marked as counted");
    assert_eq!(f.quant(&mut tx, f.p).await, Some((dec("5"), Decimal::ZERO)));
    on_quants(&f, &mut tx, &[empty, shown], "action_apply_inventory")
        .await
        .unwrap();
    for (item, left, posted) in [
        (f.p, None, vec![dec("5")]),
        (ticked, None, vec![dec("5")]),
        (other, Some((dec("5"), Decimal::ZERO)), vec![]),
    ] {
        assert_eq!(f.quant(&mut tx, item).await, left);
        assert_eq!(adjustments(&mut tx, item).await, posted);
    }
    // an emptied quantity takes the count back
    count(&f, &mut tx, uncounted, "4").await;
    f.write_as(
        &mut tx,
        "stock.quant",
        &[uncounted],
        RawVals::new().set_cell("inventory_quantity", Cell::Null),
        false,
    )
    .await
    .unwrap();
    let error = on_quants(&f, &mut tx, &[uncounted], "action_apply_inventory")
        .await
        .unwrap_err();
    user_error(&error, "is not marked as counted");
    tx.rollback().await.unwrap();
}

/// One person counts and another applies, so goods can move in between.
#[tokio::test]
async fn a_count_is_refused_when_the_stock_moved_after_it() {
    let policy = erp_testkit::FieldPolicy::new()
        .group_name("stock.group_stock_manager", "Inventory / Administrator")
        .member(7, ["base.group_user"]);
    let f = build_fixture(fixture_builder().policy(policy)).await;
    let mut tx = f.h.begin().await.unwrap();
    count_groups(&mut tx).await;
    f.stock(&mut tx, f.p, "10").await;
    tx.execute(
        "INSERT INTO res_users (id,name,login,active,company_id) VALUES (7,'Clerk','clerk',true,$1)",
        &[&f.company],
    )
    .await
    .unwrap();
    tx.execute(
        "INSERT INTO res_company_users_rel (user_id,cid) VALUES (7,$1)",
        &[&f.company],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // the clerk finds two missing; only an administrator applies the count
    let mut tx = f.h.begin_as(7).await.unwrap();
    let quant = quant_of(&f, &mut tx, f.p).await;
    count(&f, &mut tx, quant, "8").await;
    let error = on_quants(&f, &mut tx, &[quant], "action_apply_inventory")
        .await
        .unwrap_err();
    assert!(
        error
            .message()
            .contains("Only an Inventory Administrator can apply"),
        "{error}"
    );
    tx.commit().await.unwrap();

    let mut tx = f.h.begin().await.unwrap();
    let (delivery, _) = f.ready_delivery(&mut tx, f.p, "3").await;
    f.validate(&mut tx, delivery).await.unwrap();
    let row = f
        .env(&tx)
        .records("stock.quant")
        .unwrap()
        .browse([quant])
        .unwrap();
    // the difference stays the one the clerk found
    assert_eq!(
        row.cell(&mut tx, "inventory_diff_quantity").await.unwrap(),
        Cell::Decimal(dec("-2"))
    );
    let error = on_quants(&f, &mut tx, &[quant], "action_apply_inventory")
        .await
        .unwrap_err();
    user_error(
        &error,
        "The stock of P in L changed after it was counted: 10 on hand then, 7 now.",
    );
    assert_eq!(f.quant(&mut tx, f.p).await, Some((dec("7"), Decimal::ZERO)));
    assert!(adjustments(&mut tx, f.p).await.is_empty());

    // counted again: only the two missing pieces are posted, and a second click finds no count
    on_quants(&f, &mut tx, &[quant], "action_clear_inventory_quantity")
        .await
        .unwrap();
    count(&f, &mut tx, quant, "5").await;
    on_quants(&f, &mut tx, &[quant], "action_apply_inventory")
        .await
        .unwrap();
    assert_eq!(f.quant(&mut tx, f.p).await, Some((dec("5"), Decimal::ZERO)));
    assert_eq!(adjustments(&mut tx, f.p).await, vec![dec("2")]);
    let error = on_quants(&f, &mut tx, &[quant], "action_apply_inventory")
        .await
        .unwrap_err();
    user_error(&error, "is not marked as counted");

    // a count entered before the comparison was recorded cannot be judged
    count(&f, &mut tx, quant, "4").await;
    tx.execute(
        "UPDATE stock_quant SET inventory_quantity_base = NULL WHERE id = $1",
        &[&quant],
    )
    .await
    .unwrap();
    let error = on_quants(&f, &mut tx, &[quant], "action_apply_inventory")
        .await
        .unwrap_err();
    user_error(&error, "does not say how much was on hand");
    assert_eq!(f.quant(&mut tx, f.p).await, Some((dec("5"), Decimal::ZERO)));
    tx.rollback().await.unwrap();
}

/// Record Stock Count for `product` at L, with the extra values a person fills in.
async fn record_count(
    f: &Fixture,
    tx: &mut Transaction,
    product: i64,
    counted: &str,
    extra: RawVals,
) -> Result<()> {
    let wizard = f
        .env(tx)
        .records("stock.inventory.adjustment.new")?
        .create(
            tx,
            vec![
                extra
                    .set_cell("company_id", Cell::Id(f.company))
                    .set_cell("product_id", Cell::Id(product))
                    .set_cell("location_id", Cell::Id(f.l))
                    .set_cell("counted_quantity", Cell::Decimal(dec(counted))),
            ],
        )
        .await?;
    tx.savepoint(async move |tx| {
        wizard
            .call::<(), Value>(tx, "action_apply", ())
            .await
            .map(drop)
    })
    .await
}

/// The balances of `product` at L as `(package, owner, quantity)`.
async fn balances(
    f: &Fixture,
    tx: &mut Transaction,
    product: i64,
) -> Vec<(Option<i64>, Option<i64>, Decimal)> {
    tx.query(
        "SELECT package_id, owner_id, quantity FROM stock_quant \
         WHERE product_id = $1 AND location_id = $2 ORDER BY id",
        &[&product, &f.l],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1), row.get(2)))
    .collect()
}

#[tokio::test]
async fn a_recorded_count_asks_for_the_package_and_owner_of_the_goods() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    count_groups(&mut tx).await;
    let package = create(
        &mut tx,
        "stock.package",
        RawVals::new().set_cell("name", text("PACK-1")),
    )
    .await;
    let consignor = create(
        &mut tx,
        "res.partner",
        RawVals::new().set_cell("name", text("Consignor")),
    )
    .await;
    let consigned = product(&mut tx, f.company, "Consigned", true).await;
    let key = |item| QuantKey::new(f.company, item, f.l);
    apply_quant_changes(
        &mut tx,
        &[
            QuantChange::new(key(f.p).package_id(Some(package)), dec("10"), Decimal::ZERO),
            QuantChange::new(
                key(consigned).owner_id(Some(consignor)),
                dec("4"),
                Decimal::ZERO,
            ),
        ],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut tx = f.h.begin().await.unwrap();
    let exact = || RawVals::new().set_cell("exact_scope", Cell::Bool(true));

    for (item, counted, chosen, needle, stored) in [
        (
            f.p,
            "10",
            RawVals::new().set_cell("package_id", Cell::Id(package)),
            "P in L also has goods in packages. Select the package that you counted.",
            (Some(package), None, dec("10")),
        ),
        (
            consigned,
            "4",
            RawVals::new().set_cell("owner_id", Cell::Id(consignor)),
            "Consigned in L also has goods of other owners. Select the owner that you counted.",
            (None, Some(consignor), dec("4")),
        ),
    ] {
        let error = record_count(&f, &mut tx, item, counted, RawVals::new())
            .await
            .unwrap_err();
        user_error(&error, needle);
        // the right balance has nothing to correct, and no loose piece was found beside it
        record_count(&f, &mut tx, item, counted, chosen)
            .await
            .unwrap();
        record_count(&f, &mut tx, item, "0", exact()).await.unwrap();
        assert_eq!(balances(&f, &mut tx, item).await, vec![stored]);
        assert!(adjustments(&mut tx, item).await.is_empty());
        // two loose pieces that were really there
        record_count(&f, &mut tx, item, "2", exact()).await.unwrap();
        assert_eq!(
            balances(&f, &mut tx, item).await,
            vec![stored, (None, None, dec("2"))]
        );
        assert_eq!(adjustments(&mut tx, item).await, vec![dec("2")]);
    }
    tx.rollback().await.unwrap();
}

async fn template_of(tx: &mut Transaction, product: i64) -> i64 {
    tx.query(
        "SELECT product_tmpl_id::int8 FROM product_product WHERE id = $1",
        &[&product],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// The warning the product form shows when `tracking` is chosen, if any.
async fn tracking_warning(
    f: &Fixture,
    tx: &mut Transaction,
    template: i64,
    tracking: &str,
) -> Option<String> {
    let fields = Value::Map(
        ValueMap::from([("tracking".into(), Value::Map(ValueMap::new().into()))]).into(),
    );
    let answer = f
        .env(tx)
        .records("product.template")
        .unwrap()
        .browse([template])
        .unwrap()
        .onchange(
            tx,
            ValueMap::from([("tracking".into(), Value::str(tracking))]),
            vec!["tracking".into()],
            erp_sdk::web::Spec::from_value(&fields).unwrap(),
        )
        .await
        .unwrap();
    let Value::Map(answer) = answer else {
        panic!("onchange answers a map")
    };
    match answer.get("warning") {
        None => None,
        Some(Value::Map(warning)) => match &warning["message"] {
            Value::Str(message) => Some(message.to_string()),
            other => panic!("the warning is {other:?}"),
        },
        Some(other) => panic!("the warning is {other:?}"),
    }
}

#[tokio::test]
async fn stock_from_before_a_tracking_change_is_counted_down_and_in_again() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    count_groups(&mut tx).await;
    f.stock(&mut tx, f.p, "10").await;
    let template = template_of(&mut tx, f.p).await;
    let lot = create(
        &mut tx,
        "stock.lot",
        RawVals::new()
            .set_cell("name", text("LOT-A"))
            .set_cell("product_id", Cell::Id(f.p))
            .set_cell("company_id", Cell::Id(f.company)),
    )
    .await;
    let on_lot = |id| RawVals::new().set_cell("lot_id", Cell::Id(id));
    let tracked = async |tx: &mut Transaction, mode: &str| {
        f.write_as(
            tx,
            "product.template",
            &[template],
            RawVals::new().set_cell("tracking", text(mode)),
            false,
        )
        .await
        .unwrap();
    };

    let warning = tracking_warning(&f, &mut tx, template, "lot")
        .await
        .unwrap();
    assert!(
        warning.contains("This product has stock without a lot or serial number."),
        "{warning}"
    );
    tracked(&mut tx, "lot").await;
    let unlabelled = quant_of(&f, &mut tx, f.p).await;
    // the pieces without a lot can go down, never up
    count(&f, &mut tx, unlabelled, "11").await;
    let error = on_quants(&f, &mut tx, &[unlabelled], "action_apply_inventory")
        .await
        .unwrap_err();
    assert!(error.message().contains("Choose the lot"), "{error}");
    count(&f, &mut tx, unlabelled, "4").await;
    on_quants(&f, &mut tx, &[unlabelled], "action_apply_inventory")
        .await
        .unwrap();
    record_count(&f, &mut tx, f.p, "0", RawVals::new())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut tx = f.h.begin().await.unwrap();
    record_count(&f, &mut tx, f.p, "10", on_lot(lot))
        .await
        .unwrap();
    let rows = async |tx: &mut Transaction| -> Vec<(Option<i64>, Decimal, Decimal)> {
        tx.query(
            "SELECT lot_id, quantity, reserved_quantity FROM stock_quant \
             WHERE product_id = $1 AND location_id = $2",
            &[&f.p, &f.l],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2)))
        .collect()
    };
    assert_eq!(rows(&mut tx).await, [(Some(lot), dec("10"), Decimal::ZERO)]);
    let (delivery, _) = f.ready_delivery(&mut tx, f.p, "10").await;
    assert_eq!(rows(&mut tx).await, [(Some(lot), dec("10"), dec("10"))]);
    f.call(&mut tx, delivery, "do_unreserve").await.unwrap();

    // and back: pieces under a lot of a product that no longer uses lots
    let warning = tracking_warning(&f, &mut tx, template, "none")
        .await
        .unwrap();
    assert!(warning.contains("stock under a lot number"), "{warning}");
    tracked(&mut tx, "none").await;
    let error = record_count(&f, &mut tx, f.p, "11", on_lot(lot))
        .await
        .unwrap_err();
    assert!(error.message().contains("no longer uses lots"), "{error}");
    record_count(&f, &mut tx, f.p, "0", on_lot(lot))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut tx = f.h.begin().await.unwrap();
    // nothing on hand: nothing to warn about
    assert_eq!(tracking_warning(&f, &mut tx, template, "lot").await, None);
    record_count(&f, &mut tx, f.p, "10", RawVals::new())
        .await
        .unwrap();
    f.call(&mut tx, delivery, "action_assign").await.unwrap();
    f.validate(&mut tx, delivery).await.unwrap();
    assert_eq!(f.quant(&mut tx, f.p).await, None);
    tx.rollback().await.unwrap();
}
