// SPDX-License-Identifier: MIT OR Apache-2.0
//! Changes of a saved quotation keep what its form shows: an edited line, a new fiscal position,
//! customer, date or pricelist, a copy, and the optional products.

use std::collections::BTreeMap;
use std::sync::Arc;

use erp_fields::Decimal;
use erp_sdk::ValueMap;
use erp_sdk::web::{Spec, SpecItem};

use super::prices::{add_line, company_country, dec, foreign_pricelist, product, tax};
use super::*;

/// The fields a line form holds that its onchanges read or set.
const FORM: [&str; 9] = [
    "product_id",
    "name",
    "product_uom_id",
    "product_uom_qty",
    "price_unit",
    "technical_price_unit",
    "discount",
    "tax_ids",
    "price_subtotal",
];

async fn create(tx: &mut Transaction, model: &str, vals: RawVals) -> Records {
    let company = xmlid(tx, "base", "main_company").await;
    let env = tx.env().with_company(company).unwrap();
    let model = env.records(model).unwrap();
    model.create(tx, vec![vals]).await.unwrap()
}

fn cell(value: &str) -> Cell {
    Cell::Decimal(dec(value))
}

fn number(value: &str) -> Value {
    Value::Decimal(dec(value))
}

fn quantity(value: &str) -> RawVals {
    RawVals::new().set_cell("product_uom_qty", cell(value))
}

fn of(product: i64) -> RawVals {
    RawVals::new().set_cell("product_id", Cell::Id(product))
}

async fn amount(tx: &mut Transaction, record: &Records, field: &str) -> Decimal {
    match record.cell(tx, field).await.unwrap() {
        Cell::Decimal(value) => value.normalize(),
        other => panic!("{field} is {other:?}"),
    }
}

async fn price(tx: &mut Transaction, record: &Records) -> Decimal {
    amount(tx, record, "price_unit").await
}

async fn taxes(tx: &mut Transaction, line: &Records) -> Vec<i64> {
    line.related(tx, "tax_ids").await.unwrap().ids()
}

/// Untaxed amount, tax and total.
async fn totals(tx: &mut Transaction, order: &Records) -> [Decimal; 3] {
    [
        amount(tx, order, "amount_untaxed").await,
        amount(tx, order, "amount_tax").await,
        amount(tx, order, "amount_total").await,
    ]
}

fn sums(values: [&str; 3]) -> [Decimal; 3] {
    values.map(|value| dec(value).normalize())
}

/// The totals the form of `order` shows after the user chose `value` for the header `field`.
async fn shown(
    tx: &mut Transaction,
    order: &Records,
    field: &'static str,
    value: Value,
) -> [Decimal; 3] {
    let names = ["amount_untaxed", "amount_tax", "amount_total"];
    // totals the form cannot have, so that the answer always carries them
    let mut values: ValueMap = names
        .into_iter()
        .map(|name| (name.to_owned(), Value::Int(-1)))
        .collect();
    values.insert(field.into(), value);
    let line = Spec::new()
        .field("price_unit")
        .field("technical_price_unit")
        .field("tax_ids");
    let spec = names.into_iter().fold(
        Spec::new()
            .field(field)
            .field("fiscal_position_id")
            .field("currency_id")
            .with("order_line", SpecItem::fields(line)),
        Spec::field,
    );
    let answer = order
        .onchange(tx, values, vec![field.into()], spec)
        .await
        .unwrap();
    let answer = erp_fields::convert::value_to_json(&answer).unwrap();
    names.map(|name| {
        let value = &answer["value"][name];
        let text = value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned);
        dec(&text).normalize()
    })
}

/// Apply the links and removals from an onchange to the taxes still in the form.
fn taxes_after(ids: &mut Vec<i64>, commands: &Value) -> Value {
    let Value::List(commands) = commands else {
        panic!("invalid tax commands {commands:?}")
    };
    for command in commands.iter() {
        let Value::List(command) = command else {
            panic!("invalid tax command {command:?}")
        };
        match &command[..] {
            [Value::Int(3), Value::Int(id), _] => ids.retain(|other| other != id),
            [Value::Int(4), Value::Int(id), _] => {
                if !ids.contains(id) {
                    ids.push(*id);
                }
            }
            [Value::Int(5), ..] => ids.clear(),
            other => panic!("unexpected tax command {other:?}"),
        }
    }
    Value::list([Value::list([
        Value::Int(6),
        Value::Int(0),
        Value::list(ids.iter().copied().map(Value::Int)),
    ])])
}

/// Changes the saved `line` in its form and saves its order as the web client does: an onchange
/// after every change, then only the keys that changed, whether the user or an onchange did it.
/// Answers the unit price and the untaxed amount that the form showed before it was saved.
async fn edit(
    tx: &mut Transaction,
    order: &Records,
    line: &Records,
    changes: Vec<(&'static str, Value)>,
) -> [Decimal; 2] {
    let mut parent = ValueMap::from([("id".into(), Value::False)]);
    for field in [
        "partner_id",
        "company_id",
        "currency_id",
        "pricelist_id",
        "date_order",
        "state",
    ] {
        parent.insert(
            field.into(),
            Value::from_cell(&order.cell(tx, field).await.unwrap()),
        );
    }
    let mut values = ValueMap::from([("order_id".into(), Value::Map(Arc::new(parent)))]);
    let mut spec = Spec::new();
    for field in FORM {
        let mut value = Value::from_cell(&line.cell(tx, field).await.unwrap());
        if field == "tax_ids" {
            value = Value::list([Value::list([Value::Int(6), Value::Int(0), value])]);
        }
        values.insert(field.into(), value);
        spec = spec.field(field);
    }
    let mut tax_ids = taxes(tx, line).await;
    let mut sent = BTreeMap::new();
    for (field, value) in changes {
        values.insert(field.into(), value.clone());
        sent.insert(field.to_owned(), value);
        let answer = line
            .onchange(tx, values.clone(), vec![field.into()], spec.clone())
            .await
            .unwrap();
        let Value::Map(answer) = answer else {
            panic!("invalid onchange answer")
        };
        let Value::Map(set) = &answer["value"] else {
            panic!("the onchange answers no values")
        };
        for (name, value) in set.iter() {
            let value = if name == "tax_ids" {
                taxes_after(&mut tax_ids, value)
            } else {
                value.clone()
            };
            values.insert(name.clone(), value.clone());
            // the amount is read-only in the form
            if name != "price_subtotal" {
                sent.insert(name.clone(), value);
            }
        }
    }
    let vals = line.vals_from_values(&sent).unwrap();
    write(
        tx,
        order,
        RawVals::new().set_commands("order_line", [Command::Update(line.rec_ids()[0], vals)]),
    )
    .await
    .unwrap();
    ["price_unit", "price_subtotal"].map(|field| match &values[field] {
        Value::Decimal(value) => value.normalize(),
        other => panic!("{field} is {other:?}"),
    })
}

/// A pricelist of the main company in `currency`.
async fn pricelist(tx: &mut Transaction, name: &str, currency: i64) -> i64 {
    let vals = RawVals::new()
        .set_cell("name", Cell::Str(name.into()))
        .set_cell("currency_id", Cell::Id(currency));
    create(tx, "product.pricelist", vals).await.ids()[0]
}

/// The fixed price `price` of `product` on `pricelist`; `rule` limits it.
async fn listed(
    tx: &mut Transaction,
    pricelist: i64,
    product: i64,
    price: &str,
    rule: RawVals,
) -> Records {
    let vals = rule
        .set_cell("pricelist_id", Cell::Id(pricelist))
        .set_cell("applied_on", Cell::Str("0_product_variant".into()))
        .set_cell("product_id", Cell::Id(product))
        .set_cell("compute_price", Cell::Str("fixed".into()))
        .set_cell("fixed_price", cell(price));
    create(tx, "product.pricelist.item", vals).await
}

async fn home(tx: &mut Transaction, world: &World) -> i64 {
    let companies = tx.env().records("res.company").unwrap();
    let company = companies.browse([world.company]).unwrap();
    many2one(tx, &company, "currency_id").await.unwrap()
}

#[test]
fn an_edited_line_is_saved_as_its_form_shows_it() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let tx = &mut tx;
        let world = world(tx).await;
        company_country(tx, world.company).await;
        let vat = tax(tx, world.company, "VAT", "10").await;
        let chair = product(tx, "Chair", "100", &[]).await;
        let desk = product(tx, "Desk", "150", &[vat]).await;
        let stool = product(tx, "Stool", "80", &[]).await;
        let currency = home(tx, &world).await;
        let list = pricelist(tx, "Breaks", currency).await;
        let ten = RawVals::new().set_cell("min_quantity", cell("10"));
        listed(tx, list, chair, "90", ten).await;
        let quotation = order(
            tx,
            &world,
            RawVals::new().set_cell("pricelist_id", Cell::Id(list)),
        )
        .await;

        // another product, and a quantity over a price break
        let line = add_line(tx, &quotation, of(chair)).await;
        let seen = edit(
            tx,
            &quotation,
            &line,
            vec![("product_id", Value::Int(desk))],
        )
        .await;
        assert_eq!(seen, [dec("150"), dec("150")]);
        assert_eq!(price(tx, &line).await, dec("150"));
        assert_eq!(taxes(tx, &line).await, vec![vat]);
        assert_eq!(text(tx, &line, "name").await, "Desk");
        assert_eq!(totals(tx, &quotation).await, sums(["150", "15", "165"]));
        let back = vec![
            ("product_id", Value::Int(chair)),
            ("product_uom_qty", number("10")),
        ];
        let seen = edit(tx, &quotation, &line, back).await;
        assert_eq!(seen, [dec("90"), dec("900")]);
        assert_eq!(price(tx, &line).await, dec("90"));
        assert!(taxes(tx, &line).await.is_empty());
        assert_eq!(totals(tx, &quotation).await, sums(["900", "0", "900"]));

        // a price typed before stays with a new quantity and gives way to a new product
        for (product, listed) in [(desk, "150"), (stool, "80")] {
            let typed = of(chair)
                .set_cell("price_unit", cell("80"))
                .set_cell("technical_price_unit", cell("100"));
            let line = add_line(tx, &quotation, typed).await;
            let seen = edit(
                tx,
                &quotation,
                &line,
                vec![("product_uom_qty", number("10"))],
            )
            .await;
            assert_eq!(seen, [dec("80"), dec("800")]);
            assert_eq!(price(tx, &line).await, dec("80"));
            let seen = edit(
                tx,
                &quotation,
                &line,
                vec![("product_id", Value::Int(product))],
            )
            .await;
            assert_eq!(seen[0], dec(listed));
            assert_eq!(price(tx, &line).await, dec(listed));
            // the price of the new product counts as the list's again
            assert_eq!(amount(tx, &line, "technical_price_unit").await, dec(listed));
        }

        // a price typed after the form proposed one stays, also with the next quantity
        let line = add_line(tx, &quotation, of(chair)).await;
        let typed = vec![
            ("product_uom_qty", number("10")),
            ("price_unit", number("85")),
        ];
        let seen = edit(tx, &quotation, &line, typed).await;
        assert_eq!(seen, [dec("85"), dec("850")]);
        write(tx, &line, quantity("12")).await.unwrap();
        assert_eq!(price(tx, &line).await, dec("85"));
        // a stale proposal is worked out again, and the technical price alone is refused
        let stale = quantity("1")
            .set_cell("price_unit", cell("70"))
            .set_cell("technical_price_unit", cell("70"));
        write(tx, &line, stale).await.unwrap();
        assert_eq!(price(tx, &line).await, dec("100"));
        refused(
            write(
                tx,
                &line,
                RawVals::new().set_cell("technical_price_unit", cell("70")),
            )
            .await,
            ErrorKind::Validation,
            "is computed from the order and its lines and cannot be written.",
        );
    });
}

#[test]
fn a_new_fiscal_position_changes_the_taxes_of_saved_lines() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let tx = &mut tx;
        let world = world(tx).await;
        company_country(tx, world.company).await;
        let vat = tax(tx, world.company, "VAT 11%", "11").await;
        let bonded = tax(tx, world.company, "VAT 0% in bonded zones", "0").await;
        let companies = tx.env().records("res.company").unwrap();
        companies
            .browse([world.company])
            .unwrap()
            .write(
                tx,
                RawVals::new().set_cell("account_sale_tax_id", Cell::Id(vat)),
            )
            .await
            .unwrap();
        let zone = create(
            tx,
            "account.fiscal.position",
            RawVals::new()
                .set_cell("name", Cell::Str("Bonded zone".into()))
                .set_cell("company_id", Cell::Id(world.company)),
        )
        .await
        .ids()[0];
        let env = tx.env().with_company(world.company).unwrap();
        env.records("account.tax")
            .unwrap()
            .browse([bonded])
            .unwrap()
            .write(
                tx,
                RawVals::new()
                    .set_commands("fiscal_position_ids", [Command::set([id(zone)])])
                    .set_commands("original_tax_ids", [Command::set([id(vat)])]),
            )
            .await
            .unwrap();
        let press = product(tx, "Press", "1000", &[vat]).await;
        let unit = xmlid(tx, "uom", "product_uom_unit").await;
        // a charge or discount without product; without `taxes` it takes the company's default
        let charge = |name: &str, price: &str, taxes: Option<Vec<i64>>| {
            let vals = RawVals::new()
                .set_cell("name", Cell::Str(name.into()))
                .set_cell("product_uom_id", Cell::Id(unit))
                .set_cell("price_unit", cell(price));
            match taxes {
                None => vals,
                Some(taxes) => {
                    vals.set_commands("tax_ids", [Command::set(taxes.into_iter().map(id))])
                }
            }
        };
        let quotation = new_order(tx, &world).await;
        let goods = add_line(tx, &quotation, of(press)).await;
        let discount = add_line(tx, &quotation, charge("Discount", "-100", Some(vec![vat]))).await;
        let install = add_line(tx, &quotation, charge("Installation", "500", None)).await;
        let stamp = add_line(tx, &quotation, charge("Stamp duty", "10", Some(vec![]))).await;
        let taxed = sums(["1410", "154", "1564"]);
        let free = sums(["1410", "0", "1410"]);
        assert_eq!(totals(tx, &quotation).await, taxed);

        let at = |position: Cell| RawVals::new().set_cell("fiscal_position_id", position);
        // chosen on the form
        let seen = shown(tx, &quotation, "fiscal_position_id", Value::Int(zone)).await;
        assert_eq!(seen, free);
        write(tx, &quotation, at(Cell::Id(zone))).await.unwrap();
        assert_eq!(totals(tx, &quotation).await, free);
        for line in [&goods, &discount, &install] {
            assert_eq!(taxes(tx, line).await, vec![bonded]);
        }
        assert!(taxes(tx, &stamp).await.is_empty());
        let seen = shown(tx, &quotation, "fiscal_position_id", Value::False).await;
        assert_eq!(seen, taxed);
        write(tx, &quotation, at(Cell::Null)).await.unwrap();
        assert_eq!(totals(tx, &quotation).await, taxed);
        assert!(taxes(tx, &stamp).await.is_empty());

        // taxes given with the change stay
        let given = Command::update(
            goods.rec_ids()[0],
            RawVals::new().set_commands("tax_ids", [Command::set([id(vat)])]),
        );
        write(
            tx,
            &quotation,
            at(Cell::Id(zone)).set_commands("order_line", [given]),
        )
        .await
        .unwrap();
        assert_eq!(taxes(tx, &goods).await, vec![vat]);
        assert_eq!(totals(tx, &quotation).await, sums(["1410", "110", "1520"]));
        write(tx, &quotation, at(Cell::Null)).await.unwrap();

        // found from a corrected customer
        let importer = partner(
            tx,
            RawVals::new()
                .set_cell("name", Cell::Str("Importer".into()))
                .set_cell("property_account_position_id", Cell::Id(zone)),
        )
        .await;
        let seen = shown(tx, &quotation, "partner_id", Value::Int(importer)).await;
        assert_eq!(seen, free);
        let customer = |partner: i64| RawVals::new().set_cell("partner_id", Cell::Id(partner));
        write(tx, &quotation, customer(importer)).await.unwrap();
        assert_eq!(
            many2one(tx, &quotation, "fiscal_position_id").await,
            Some(zone)
        );
        assert_eq!(totals(tx, &quotation).await, free);
        write(tx, &quotation, customer(world.customer))
            .await
            .unwrap();
        assert_eq!(totals(tx, &quotation).await, taxed);

        // a confirmed order keeps its taxes when only the delivery address changes
        act(tx, &quotation, "action_confirm").await.unwrap();
        let depot = partner(
            tx,
            RawVals::new()
                .set_cell("name", Cell::Str("Depot".into()))
                .set_cell("parent_id", Cell::Id(world.customer))
                .set_cell("type", Cell::Str("delivery".into()))
                .set_cell("property_account_position_id", Cell::Id(zone)),
        )
        .await;
        write(
            tx,
            &quotation,
            RawVals::new().set_cell("partner_shipping_id", Cell::Id(depot)),
        )
        .await
        .unwrap();
        assert_eq!(totals(tx, &quotation).await, taxed);
    });
}

#[test]
fn prices_and_options_of_a_saved_quotation_follow_its_date_and_pricelist() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let tx = &mut tx;
        let world = world(tx).await;
        let (home, _, abroad) = foreign_pricelist(tx, &world).await;
        let chair = product(tx, "Chair", "100", &[]).await;
        let local = pricelist(tx, "Local", home).await;
        let sale = RawVals::new().set_cell(
            "date_start",
            Cell::DateTime(DateTime::parse_odoo("2027-06-01 00:00:00").unwrap()),
        );
        let sale = listed(tx, local, chair, "80", sale).await;
        let quotation = order(
            tx,
            &world,
            RawVals::new().set_cell("pricelist_id", Cell::Id(local)),
        )
        .await;
        let own = of(chair).set_cell("order_id", Cell::Id(quotation.ids()[0]));
        let typed = RawVals::new().set_cell("price_unit", cell("95"));
        let goods = add_line(tx, &quotation, of(chair)).await;
        let agreed = add_line(tx, &quotation, of(chair)).await;
        write(tx, &agreed, typed).await.unwrap();
        let option = create(tx, "sale.order.option", own.clone()).await;
        let special = create(
            tx,
            "sale.order.option",
            own.set_cell("price_unit", cell("30")),
        )
        .await;
        let found = async |tx: &mut Transaction| {
            let mut found = Vec::new();
            for record in [&goods, &agreed, &option, &special] {
                found.push(price(tx, record).await);
            }
            found
        };
        let prices = |values: [&str; 4]| values.map(dec).to_vec();
        assert_eq!(found(tx).await, prices(["100", "95", "100", "30"]));

        // the order date moves into the period of a dated price
        let june = DateTime::parse_odoo("2027-06-15 05:00:00").unwrap();
        let seen = shown(tx, &quotation, "date_order", Value::DateTime(june)).await;
        assert_eq!(seen, sums(["175", "0", "175"]));
        write(
            tx,
            &quotation,
            RawVals::new().set_cell("date_order", Cell::DateTime(june)),
        )
        .await
        .unwrap();
        assert_eq!(found(tx).await, prices(["80", "95", "80", "30"]));
        assert_eq!(totals(tx, &quotation).await, seen);

        // another currency prices every product again; typed options are converted
        let to = |pricelist: i64| RawVals::new().set_cell("pricelist_id", Cell::Id(pricelist));
        let seen = shown(tx, &quotation, "pricelist_id", Value::Int(abroad)).await;
        assert_eq!(seen, sums(["180", "0", "180"]));
        write(tx, &quotation, to(abroad)).await.unwrap();
        assert_eq!(found(tx).await, prices(["90", "90", "90", "27"]));
        assert_eq!(totals(tx, &quotation).await, seen);
        write(tx, &quotation, to(local)).await.unwrap();
        assert_eq!(found(tx).await, prices(["80", "80", "80", "30"]));

        // Update Prices, then Add Options
        write(
            tx,
            &sale,
            RawVals::new().set_cell("fixed_price", cell("70")),
        )
        .await
        .unwrap();
        act(tx, &quotation, "action_update_prices").await.unwrap();
        assert_eq!(found(tx).await, prices(["70", "70", "70", "70"]));
        write(
            tx,
            &special,
            RawVals::new().set_cell("price_unit", cell("60")),
        )
        .await
        .unwrap();
        let _: Value = quotation
            .call(tx, "action_add_optional_products", ())
            .await
            .unwrap();
        let lines = quotation.related(tx, "order_line").await.unwrap();
        let mut added = Vec::new();
        for line in lines.iter().skip(2) {
            write(tx, &line, quantity("2")).await.unwrap();
            added.push(price(tx, &line).await);
        }
        // the special price stays one when the quantity changes
        assert_eq!(added, [dec("70"), dec("60")]);
        assert_eq!(totals(tx, &quotation).await, sums(["400", "0", "400"]));
    });
}

#[test]
fn a_copied_quotation_keeps_special_prices_and_added_options() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let tx = &mut tx;
        let world = world(tx).await;
        let chair = product(tx, "Chair", "100", &[]).await;
        let desk = product(tx, "Desk", "100", &[]).await;
        let quotation = new_order(tx, &world).await;
        let special = RawVals::new().set_cell("price_unit", cell("90"));
        let agreed = add_line(tx, &quotation, of(chair)).await;
        write(tx, &agreed, special.clone()).await.unwrap();
        let option = of(chair).set_cell("order_id", Cell::Id(quotation.ids()[0]));
        add_line(tx, &quotation, of(desk)).await;
        // an option at a special price of its own, added to the order
        let option = create(
            tx,
            "sale.order.option",
            option
                .set_cell("product_id", Cell::Id(desk))
                .set_cell("price_unit", cell("70")),
        )
        .await;
        let _: Value = option.call(tx, "button_add_to_order", ()).await.unwrap();

        let products = tx.env().records("product.product").unwrap();
        write(
            tx,
            &products.browse([desk]).unwrap(),
            RawVals::new().set_cell("list_price", cell("120")),
        )
        .await
        .unwrap();
        let copied = quotation.copy(tx, None).await.unwrap();
        assert_eq!(totals(tx, &copied).await, sums(["260", "0", "260"]));
        let lines = copied.related(tx, "order_line").await.unwrap();
        let mut prices = Vec::new();
        for line in lines.iter() {
            let before = price(tx, &line).await;
            write(tx, &line, quantity("5")).await.unwrap();
            prices.push([before, price(tx, &line).await]);
        }
        // only the price that came from the list follows it
        assert_eq!(
            prices,
            [["90", "90"], ["100", "120"], ["70", "70"]].map(|pair| pair.map(dec))
        );

        // the copy has the line of the option too
        let add = "action_add_optional_products";
        let done = "There are no pending optional products left to add.";
        for order in [&quotation, &copied] {
            let order = order.clone();
            let again = tx
                .savepoint(async move |tx| order.call::<(), Value>(tx, add, ()).await)
                .await;
            refused(again.map(|_| ()), ErrorKind::UserError, done);
        }
        // until every line of the product is deleted
        for line in lines.iter().skip(1) {
            let options = copied.related(tx, "sale_order_option_ids").await.unwrap();
            assert!(flag(tx, &options, "is_present").await);
            line.unlink(tx).await.unwrap();
        }
        let _: Value = copied.call(tx, add, ()).await.unwrap();
        let lines = copied.related(tx, "order_line").await.unwrap();
        assert_eq!(lines.ids().len(), 2);
        assert_eq!(totals(tx, &copied).await, sums(["520", "0", "520"]));
    });
}

#[test]
fn a_template_line_without_a_description_takes_the_name_of_its_product() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let tx = &mut tx;
        let world = world(tx).await;
        let chair = product(tx, "Chair", "100", &[]).await;
        let section = RawVals::new()
            .set_cell("display_type", Cell::Str("line_section".into()))
            .set_cell("name", Cell::Str("Furniture".into()));
        let template = create(
            tx,
            "sale.order.template",
            RawVals::new()
                .set_cell("name", Cell::Str("Office".into()))
                .set_commands(
                    "line_ids",
                    [
                        Command::create(section),
                        Command::create(of(chair).set_cell("name", Cell::Str("Chair, oak".into()))),
                    ],
                ),
        )
        .await;
        let lines = template.related(tx, "line_ids").await.unwrap();
        let line = |index: usize| lines.browse([lines.ids()[index]]).unwrap();
        let cleared = || RawVals::new().set_cell("name", Cell::Null);
        refused(
            write(tx, &line(0), cleared()).await,
            ErrorKind::Validation,
            "Each quotation template line requires a product or a description.",
        );
        write(tx, &line(1), cleared()).await.unwrap();
        assert_eq!(text(tx, &line(1), "name").await, "Chair");
        // a description cleared before is not in the way
        tx.flush().await.unwrap();
        tx.execute(
            "UPDATE sale_order_template_line SET name = NULL WHERE id = $1",
            &[&lines.ids()[1]],
        )
        .await
        .unwrap();
        let template =
            RawVals::new().set_cell("sale_order_template_id", Cell::Id(template.ids()[0]));
        let quotation = order(tx, &world, template).await;
        let _: Value = quotation
            .call(tx, "action_apply_template", ())
            .await
            .unwrap();
        let lines = quotation.related(tx, "order_line").await.unwrap();
        let mut names = Vec::new();
        for line in lines.iter() {
            names.push(text(tx, &line, "name").await);
        }
        assert_eq!(names, ["Furniture", "Chair"]);
        assert_eq!(totals(tx, &quotation).await, sums(["100", "0", "100"]));
    });
}
