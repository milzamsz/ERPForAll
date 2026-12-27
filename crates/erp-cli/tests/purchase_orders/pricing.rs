// SPDX-License-Identifier: MIT OR Apache-2.0
//! What changes the price, discount, taxes and arrival date of a saved purchase line: an edit in
//! its form, a quantity on a draft or an agreed order, and a new vendor, currency or deadline.

use std::collections::{BTreeMap, BTreeSet};

use super::*;
use erp_orm::web::{Spec, SpecItem};
use erp_sdk::ValueMap;

const DAY: i64 = 86_400_000_000;

/// The fields a line form holds that its onchanges read or set.
const FORM: [&str; 9] = [
    "product_id",
    "name",
    "product_qty",
    "uom_id",
    "date_planned",
    "price_unit",
    "technical_price_unit",
    "discount",
    "tax_ids",
];

struct World {
    _db: TestDb,
    orm: Orm,
    main: i64,
    admin: UserId,
    buyer: UserId,
    k: Catalog,
}

async fn world() -> World {
    let (db, orm) = installed(&["purchase"]).await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let main = xmlid(&mut tx, "base", "main_company").await;
    let system = xmlid(&mut tx, "base", "group_system").await;
    let buyer_group = xmlid(&mut tx, "purchase", "group_purchase_user").await;
    let admin = user(&mut tx, "purchase-admin", &[system], &[main]).await;
    let buyer = user(&mut tx, "buyer", &[buyer_group], &[main]).await;
    let k = catalog(&mut tx, main).await;
    tx.install_audit_schema().await.unwrap();
    tx.commit().await.unwrap();
    World {
        _db: db,
        orm,
        main,
        admin,
        buyer,
        k,
    }
}

async fn made(tx: &mut Transaction, main: i64, model: &str, vals: RawVals) -> i64 {
    let env = tx.env().with_company(main).unwrap();
    let model = env.records(model).unwrap();
    model.create(tx, vec![vals]).await.unwrap().ids()[0]
}

/// The currency `name`, of which one unit of the company currency buys `rate`.
async fn foreign(tx: &mut Transaction, main: i64, name: &str, rate: &str) -> i64 {
    let currency = xmlid(tx, "base", name).await;
    tx.env()
        .records("res.currency")
        .unwrap()
        .browse([currency])
        .unwrap()
        .write(tx, RawVals::new().set_cell("active", Cell::Bool(true)))
        .await
        .unwrap();
    made(
        tx,
        main,
        "res.currency.rate",
        RawVals::new()
            .set_cell("currency_id", Cell::Id(currency))
            .set_cell("company_id", Cell::Id(main))
            .set_cell("name", Cell::Date(Date::from_ymd(2018, 1, 1).unwrap()))
            .set_cell("rate", decimal(rate)),
    )
    .await;
    currency
}

fn decimal(value: &str) -> Cell {
    Cell::Decimal(dec(value))
}

fn number(value: &str) -> Value {
    Value::Decimal(dec(value))
}

fn quantity(value: &str) -> RawVals {
    RawVals::new().set_cell("product_qty", decimal(value))
}

/// A draft of `lines` for the vendor of the catalog.
async fn draft(tx: &mut Transaction, w: &World, lines: Vec<RawVals>) -> (Records, Vec<Records>) {
    let vals = RawVals::new()
        .set_cell("partner_id", Cell::Id(w.k.vendor))
        .set_commands(
            "order_line",
            lines.into_iter().map(Command::Create).collect::<Vec<_>>(),
        );
    let po = order(tx, &[w.main], vals).await;
    let lines = lines_of(tx, &[w.main], &po).await;
    (po, lines)
}

/// Price, discount and untaxed amount.
async fn priced(tx: &mut Transaction, line: &Records) -> [Decimal; 3] {
    [
        num(tx, line, "price_unit").await,
        num(tx, line, "discount").await,
        num(tx, line, "price_subtotal").await,
    ]
}

fn p(price: &str, discount: &str, subtotal: &str) -> [Decimal; 3] {
    [price, discount, subtotal].map(|value| dec(value).normalize())
}

/// The command that sets the taxes a form holds after an onchange changed `before` by `commands`.
fn taxes_after(before: &Value, commands: &Value) -> Value {
    let mut taxes = BTreeSet::new();
    for list in [before, commands] {
        let Value::List(list) = list else {
            panic!("invalid tax commands {list:?}")
        };
        for command in list.iter() {
            let Value::List(command) = command else {
                panic!("invalid tax command {command:?}")
            };
            match &command[..] {
                [Value::Int(3), Value::Int(id), ..] => {
                    taxes.remove(id);
                }
                [Value::Int(4), Value::Int(id), ..] => {
                    taxes.insert(*id);
                }
                [Value::Int(5), ..] => taxes.clear(),
                [Value::Int(6), _, Value::List(ids)] => {
                    taxes = ids
                        .iter()
                        .map(|id| match id {
                            Value::Int(id) => *id,
                            other => panic!("invalid tax {other:?}"),
                        })
                        .collect();
                }
                other => panic!("unexpected tax command {other:?}"),
            }
        }
    }
    Value::list([Value::list([
        Value::Int(6),
        Value::Int(0),
        Value::list(taxes.into_iter().map(Value::Int).collect::<Vec<_>>()),
    ])])
}

/// What the form of the saved `line` holds, under an order form that shows `header` instead of the
/// saved values.
async fn form_line(
    tx: &mut Transaction,
    po: &Records,
    line: &Records,
    header: Vec<(&'static str, Value)>,
) -> ValueMap {
    let mut parent = ValueMap::from([("id".into(), Value::False)]);
    for field in [
        "partner_id",
        "company_id",
        "currency_id",
        "date_order",
        "state",
    ] {
        parent.insert(field.into(), Value::from_cell(&cell(tx, po, field).await));
    }
    for (field, value) in header {
        parent.insert(field.into(), value);
    }
    let mut values = ValueMap::from([("order_id".into(), Value::Map(Arc::new(parent)))]);
    for field in FORM {
        let mut value = Value::from_cell(&cell(tx, line, field).await);
        if field == "tax_ids" {
            value = Value::list([Value::list([Value::Int(6), Value::Int(0), value])]);
        }
        values.insert(field.into(), value);
    }
    values
}

/// Changes `values` in the form of `line`, with an onchange after every change. The answer is what
/// the web client saves: only the keys that changed, whether the user or an onchange did it.
async fn typed(
    tx: &mut Transaction,
    line: &Records,
    mut values: ValueMap,
    changes: Vec<(&'static str, Value)>,
) -> BTreeMap<String, Value> {
    let spec = FORM.into_iter().fold(Spec::new(), Spec::field);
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
                taxes_after(&values["tax_ids"], value)
            } else {
                value.clone()
            };
            values.insert(name.clone(), value.clone());
            sent.insert(name.clone(), value);
        }
    }
    sent
}

/// The command that saves `sent` on the saved `line`.
fn update(line: &Records, sent: &BTreeMap<String, Value>) -> Command {
    let id = RecId::from_real(line.ids()[0]).unwrap();
    Command::Update(id, line.vals_from_values(sent).unwrap())
}

/// Changes the saved `line` in its form and saves its order as the web client does.
async fn edit(
    tx: &mut Transaction,
    po: &Records,
    line: &Records,
    changes: Vec<(&'static str, Value)>,
) -> erp_sdk::Result<()> {
    let values = form_line(tx, po, line, Vec::new()).await;
    let sent = typed(tx, line, values, changes).await;
    let vals = RawVals::new().set_commands("order_line", [update(line, &sent)]);
    write(tx, po, vals).await
}

#[test]
fn an_edited_line_is_saved_as_its_form_shows_it() {
    run(async {
        let w = world().await;
        let mut tx = w.orm.begin(w.buyer).await.unwrap();
        let tx = &mut tx;
        let (po, found) = draft(
            tx,
            &w,
            vec![
                line_vals(w.k.nut).set_cell("product_qty", decimal("5")),
                line_vals(w.k.bolt),
            ],
        )
        .await;
        let (nut, bolt) = (&found[0], &found[1]);
        assert_eq!(priced(tx, nut).await, p("4", "0", "20"));
        // the price break of 10 units, then back below it
        edit(tx, &po, nut, vec![("product_qty", number("12"))])
            .await
            .unwrap();
        assert_eq!(priced(tx, nut).await, p("3", "10", "32.4"));
        edit(tx, &po, nut, vec![("product_qty", number("5"))])
            .await
            .unwrap();
        assert_eq!(priced(tx, nut).await, p("4", "0", "20"));
        // another unit
        edit(tx, &po, bolt, vec![("uom_id", Value::Int(w.k.dozen))])
            .await
            .unwrap();
        assert_eq!(priced(tx, bolt).await, p("30", "0", "30"));
        assert_eq!(cell(tx, bolt, "uom_id").await, Cell::Id(w.k.dozen));
        // a price typed after the new quantity is the user's, also at the next quantity
        edit(
            tx,
            &po,
            nut,
            vec![
                ("product_qty", number("12")),
                ("price_unit", number("3.50")),
            ],
        )
        .await
        .unwrap();
        assert_eq!(priced(tx, nut).await, p("3.5", "10", "37.8"));
        edit(tx, &po, nut, vec![("product_qty", number("20"))])
            .await
            .unwrap();
        assert_eq!(priced(tx, nut).await, p("3.5", "10", "63"));
        // the form proposes the price of a new product over the typed one
        edit(tx, &po, nut, vec![("product_id", Value::Int(w.k.bolt))])
            .await
            .unwrap();
        assert_eq!(priced(tx, nut).await, p("2.5", "0", "50"));
        assert_eq!(
            cell(tx, nut, "tax_ids").await,
            Cell::Ids(vec![w.k.tax].into())
        );
        assert_eq!(num(tx, &po, "amount_untaxed").await, dec("80"));
        // the price typed for the nut is also the one of the bolt: the form sends only the last
        // price with the new product, and the line follows the vendor's list from then on
        let (po, found) = draft(
            tx,
            &w,
            vec![
                line_vals(w.k.nut)
                    .set_cell("price_unit", decimal("2.5"))
                    .set_cell("technical_price_unit", decimal("0")),
            ],
        )
        .await;
        edit(
            tx,
            &po,
            &found[0],
            vec![("product_id", Value::Int(w.k.bolt))],
        )
        .await
        .unwrap();
        assert_eq!(priced(tx, &found[0]).await, p("2.5", "0", "2.5"));
        assert_eq!(num(tx, &found[0], "technical_price_unit").await, dec("2.5"));
        edit(
            tx,
            &po,
            &found[0],
            vec![("product_id", Value::Int(w.k.nut))],
        )
        .await
        .unwrap();
        assert_eq!(priced(tx, &found[0]).await, p("4", "0", "4"));
    });
}

#[test]
fn a_discount_given_with_a_new_quantity_stays() {
    run(async {
        let w = world().await;
        let mut tx = w.orm.begin(w.buyer).await.unwrap();
        let tx = &mut tx;
        let nuts = |qty: &str| line_vals(w.k.nut).set_cell("product_qty", decimal(qty));
        let (po, found) = draft(tx, &w, vec![nuts("2"), nuts("12")]).await;
        // given together with the quantity; the next one takes the vendor's price and discount
        write(
            tx,
            &found[0],
            quantity("5").set_cell("discount", decimal("5")),
        )
        .await
        .unwrap();
        assert_eq!(priced(tx, &found[0]).await, p("4", "5", "19"));
        write(tx, &found[0], quantity("6")).await.unwrap();
        assert_eq!(priced(tx, &found[0]).await, p("4", "0", "24"));
        edit(tx, &po, &found[0], vec![("product_qty", number("12"))])
            .await
            .unwrap();
        assert_eq!(priced(tx, &found[0]).await, p("3", "10", "32.4"));
        // the vendor's own discount removed by hand
        write(tx, &found[1], quantity("5")).await.unwrap();
        assert_eq!(priced(tx, &found[1]).await, p("4", "0", "20"));
        edit(
            tx,
            &po,
            &found[1],
            vec![("product_qty", number("12")), ("discount", number("0"))],
        )
        .await
        .unwrap();
        assert_eq!(priced(tx, &found[1]).await, p("3", "0", "36"));
        write(tx, &found[1], quantity("20")).await.unwrap();
        assert_eq!(priced(tx, &found[1]).await, p("3", "10", "54"));
        // the same on a new line: the form already showed the vendor's price and discount
        let (_, added) = draft(
            tx,
            &w,
            vec![
                nuts("12")
                    .set_cell("price_unit", decimal("3"))
                    .set_cell("technical_price_unit", decimal("3"))
                    .set_cell("discount", decimal("0")),
            ],
        )
        .await;
        assert_eq!(priced(tx, &added[0]).await, p("3", "0", "36"));
        // a copy of an order from before the vendor's list changed: the new price comes without
        // the discount of the old one
        let (po, _) = draft(tx, &w, vec![nuts("12")]).await;
        tx.execute(
            "UPDATE product_supplierinfo SET price=2, discount=0 WHERE product_id=$1 AND min_qty=10",
            &[&w.k.nut],
        )
        .await
        .unwrap();
        tx.invalidate_all().await.unwrap();
        let copy = po.copy(tx, None).await.unwrap();
        let copied = lines_of(tx, &[w.main], &copy).await.remove(0);
        assert_eq!(priced(tx, &copied).await, p("3", "10", "32.4"));
        write(tx, &copied, quantity("20")).await.unwrap();
        assert_eq!(priced(tx, &copied).await, p("2", "0", "40"));
    });
}

#[test]
fn an_agreed_price_does_not_follow_the_quantity() {
    run(async {
        let w = world().await;
        let mut tx = w.orm.begin(w.admin).await.unwrap();
        set(
            &mut tx,
            w.main,
            vec![
                (APPROVAL_SETTING, Value::str("two_step")),
                (AMOUNT_SETTING, Value::Float(50.0)),
            ],
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = w.orm.begin(w.buyer).await.unwrap();
        let (po, _) = draft(
            &mut tx,
            &w,
            vec![line_vals(w.k.nut).set_cell("product_qty", decimal("100"))],
        )
        .await;
        act(&mut tx, &po, "button_confirm").await.unwrap();
        assert_eq!(state(&mut tx, &po).await, "to approve");
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = w.orm.begin(w.admin).await.unwrap();
        let tx = &mut tx;
        let po = orders(tx, &[w.main]).browse(po.ids()).unwrap();
        let line = lines_of(tx, &[w.main], &po).await.remove(0);
        assert_eq!(priced(tx, &line).await, p("3", "10", "270"));
        // waiting for approval: 5 units would cost 4 each on a new order
        write(tx, &line, quantity("5")).await.unwrap();
        assert_eq!(priced(tx, &line).await, p("3", "10", "13.5"));
        act(tx, &po, "button_approve").await.unwrap();
        assert_eq!(state(tx, &po).await, "purchase");
        write(tx, &line, quantity("6")).await.unwrap();
        assert_eq!(priced(tx, &line).await, p("3", "10", "16.2"));
        edit(tx, &po, &line, vec![("product_qty", number("7"))])
            .await
            .unwrap();
        assert_eq!(priced(tx, &line).await, p("3", "10", "18.9"));
        // a caller that repeats the product and unit changes only the quantity
        write(
            tx,
            &line,
            quantity("8")
                .set_cell("product_id", Cell::Id(w.k.nut))
                .set_cell("uom_id", Cell::Id(w.k.unit)),
        )
        .await
        .unwrap();
        assert_eq!(priced(tx, &line).await, p("3", "10", "21.6"));
        // nor does it follow a price list changed since
        tx.execute(
            "UPDATE product_supplierinfo SET price=8, discount=0 WHERE product_id=$1",
            &[&w.k.nut],
        )
        .await
        .unwrap();
        tx.invalidate_all().await.unwrap();
        write(tx, &line, quantity("40")).await.unwrap();
        assert_eq!(priced(tx, &line).await, p("3", "10", "108"));
        assert_eq!(num(tx, &po, "amount_untaxed").await, dec("108"));
        // another unit or product tried in the form and left again
        for (field, other, back) in [
            ("uom_id", w.k.dozen, w.k.unit),
            ("product_id", w.k.bolt, w.k.nut),
        ] {
            let tried = vec![(field, Value::Int(other)), (field, Value::Int(back))];
            edit(tx, &po, &line, tried).await.unwrap();
            assert_eq!(priced(tx, &line).await, p("3", "10", "108"), "{field}");
        }
        // a discount agreed after that is the user's
        let mut tried = vec![
            ("uom_id", Value::Int(w.k.dozen)),
            ("uom_id", Value::Int(w.k.unit)),
        ];
        for discount in ["5", "10"] {
            tried.push(("discount", number(discount)));
            edit(tx, &po, &line, tried.clone()).await.unwrap();
            tried.pop();
            let net = dec("1.2") * (dec("100") - dec(discount));
            assert_eq!(num(tx, &line, "price_subtotal").await, net.normalize());
        }
        // a form opened while the order was a draft proposes the price of the list
        let id = RecId::from_real(line.ids()[0]).unwrap();
        let stale = quantity("30")
            .set_cell("price_unit", decimal("8"))
            .set_cell("technical_price_unit", decimal("8"))
            .set_cell("discount", decimal("0"));
        write(
            tx,
            &po,
            RawVals::new().set_commands("order_line", [Command::Update(id, stale)]),
        )
        .await
        .unwrap();
        assert_eq!(priced(tx, &line).await, p("3", "10", "81"));
        // the price itself can still be agreed again, and a new product has its own price
        write(
            tx,
            &line,
            quantity("50").set_cell("price_unit", decimal("2")),
        )
        .await
        .unwrap();
        assert_eq!(priced(tx, &line).await, p("2", "10", "90"));
        edit(tx, &po, &line, vec![("product_id", Value::Int(w.k.bolt))])
            .await
            .unwrap();
        assert_eq!(priced(tx, &line).await, p("2.5", "0", "125"));
    });
}

/// The values the order form shows on its lines, by id or key, after `field` changed; `values` are
/// what the web client sends.
async fn order_form(
    tx: &mut Transaction,
    po: &Records,
    values: ValueMap,
    field: &str,
) -> Vec<(Value, ValueMap)> {
    let line = Spec::new()
        .field("price_unit")
        .field("technical_price_unit")
        .field("discount")
        .field("date_planned")
        .field("price_subtotal")
        .field("tax_ids");
    let spec = Spec::new()
        .field("amount_total")
        .with("order_line", SpecItem::fields(line));
    let answer = po
        .onchange(tx, values, vec![field.into()], spec)
        .await
        .unwrap();
    let Value::Map(answer) = answer else {
        panic!("invalid onchange answer")
    };
    let Value::Map(set) = &answer["value"] else {
        panic!("the onchange answers no values")
    };
    let mut shown = Vec::new();
    if let Some(Value::List(commands)) = set.get("order_line") {
        for command in commands.iter() {
            if let Value::List(command) = command
                && let [Value::Int(1), line, Value::Map(values)] = &command[..]
            {
                shown.push((line.clone(), (**values).clone()));
            }
        }
    }
    shown
}

/// The values the order form shows on its saved lines after `field` changes to `value`; the client
/// sends of a line only what was `edited` on it before.
async fn preview_edited(
    tx: &mut Transaction,
    po: &Records,
    field: &str,
    value: Value,
    edited: Vec<(&Records, &str, Value)>,
) -> BTreeMap<i64, ValueMap> {
    let lines = edited.into_iter().map(|(line, field, value)| {
        let values = ValueMap::from([(field.into(), value)]);
        Value::list([
            Value::Int(1),
            Value::Int(line.ids()[0]),
            Value::Map(Arc::new(values)),
        ])
    });
    let lines = Value::list(lines.collect::<Vec<_>>());
    let values = ValueMap::from([(field.into(), value), ("order_line".into(), lines)]);
    order_form(tx, po, values, field)
        .await
        .into_iter()
        .map(|(line, values)| match line {
            Value::Int(id) => (id, values),
            other => panic!("a saved line is {other:?}"),
        })
        .collect()
}

async fn preview(
    tx: &mut Transaction,
    po: &Records,
    field: &str,
    value: Value,
) -> BTreeMap<i64, ValueMap> {
    preview_edited(tx, po, field, value, Vec::new()).await
}

async fn arrival(tx: &mut Transaction, line: &Records) -> i64 {
    match cell(tx, line, "date_planned").await {
        Cell::DateTime(at) => at.micros(),
        other => panic!("expected arrival {other:?}"),
    }
}

#[test]
fn a_new_currency_or_deadline_prices_saved_lines_again() {
    run(async {
        let w = world().await;
        let mut tx = w.orm.begin(SUPERUSER_ID).await.unwrap();
        let eur = foreign(&mut tx, w.main, "EUR", "2").await;
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = w.orm.begin(w.buyer).await.unwrap();
        let tx = &mut tx;
        let (po, found) = draft(
            tx,
            &w,
            vec![
                line_vals(w.k.nut).set_cell("product_qty", decimal("12")),
                line_vals(w.k.bolt)
                    .set_cell("product_qty", decimal("4"))
                    .set_cell("price_unit", decimal("7"))
                    .set_cell("technical_price_unit", decimal("0"))
                    .set_cell("discount", decimal("5")),
            ],
        )
        .await;
        let (nut, hand) = (&found[0], &found[1]);
        let arrivals = [arrival(tx, nut).await, arrival(tx, hand).await];
        let shown = preview(tx, &po, "currency_id", Value::Int(eur)).await;
        assert_eq!(shown[&nut.ids()[0]]["price_unit"], number("6"));
        write(
            tx,
            &po,
            RawVals::new().set_cell("currency_id", Cell::Id(eur)),
        )
        .await
        .unwrap();
        // 12 x 6 less 10 %, and 4 x 7 less 5 % with 10 % tax
        assert_eq!(priced(tx, nut).await, p("6", "10", "64.8"));
        assert_eq!(priced(tx, hand).await, p("7", "5", "26.6"));
        assert_eq!(num(tx, &po, "amount_total").await, dec("94.06"));
        assert_eq!(num(tx, &po, "amount_total_cc").await, dec("47.03"));
        assert_eq!(arrival(tx, nut).await, arrivals[0]);

        // ten days later: both arrivals move, a date given in the same write wins
        let Cell::DateTime(deadline) = cell(tx, &po, "date_order").await else {
            panic!("no deadline")
        };
        let later = |days: i64| DateTime::from_micros(deadline.micros() + days * DAY);
        let shown = preview(tx, &po, "date_order", Value::DateTime(later(10))).await;
        write(
            tx,
            &po,
            RawVals::new().set_cell("date_order", Cell::DateTime(later(10))),
        )
        .await
        .unwrap();
        for (line, was) in [(nut, arrivals[0]), (hand, arrivals[1])] {
            assert_eq!(arrival(tx, line).await, was + 10 * DAY);
            assert_eq!(
                shown[&line.ids()[0]]["date_planned"],
                Value::DateTime(DateTime::from_micros(was + 10 * DAY))
            );
        }
        assert_eq!(priced(tx, hand).await, p("7", "5", "26.6"));
        let promised = Cell::DateTime(later(30));
        write(
            tx,
            &po,
            RawVals::new()
                .set_cell("date_order", Cell::DateTime(later(20)))
                .set_commands(
                    "order_line",
                    [
                        Command::Update(
                            RecId::from_real(nut.ids()[0]).unwrap(),
                            quantity("5").set_cell("date_planned", promised.clone()),
                        ),
                        Command::Create(
                            line_vals(w.k.nut).set_cell("date_planned", promised.clone()),
                        ),
                    ],
                ),
        )
        .await
        .unwrap();
        assert_eq!(priced(tx, nut).await, p("8", "0", "40"));
        let all = lines_of(tx, &[w.main], &po).await;
        assert_eq!(all.len(), 3);
        for line in [nut, &all[2]] {
            assert_eq!(cell(tx, line, "date_planned").await, promised);
        }
        // the same deadline again is no change
        write(
            tx,
            &po,
            RawVals::new().set_cell("date_order", Cell::DateTime(later(20))),
        )
        .await
        .unwrap();
        assert_eq!(cell(tx, nut, "date_planned").await, promised);
        // a date typed in the form and not saved yet is the user's too
        let edited = vec![(hand, "date_planned", Value::DateTime(later(35)))];
        let deadline_40 = Value::DateTime(later(40));
        let shown = preview_edited(tx, &po, "date_order", deadline_40, edited).await;
        let shown = shown.get(&hand.ids()[0]);
        assert!(shown.is_none_or(|line| !line.contains_key("date_planned")));
        // a promised date outlives another deadline, in the form as in the save
        let shown = preview(tx, &po, "date_order", Value::DateTime(later(40))).await;
        write(
            tx,
            &po,
            RawVals::new().set_cell("date_order", Cell::DateTime(later(40))),
        )
        .await
        .unwrap();
        for line in [nut, &all[2]] {
            assert_eq!(cell(tx, line, "date_planned").await, promised);
            let shown = shown.get(&line.ids()[0]);
            assert!(shown.is_none_or(|line| !line.contains_key("date_planned")));
        }
        assert_eq!(arrival(tx, hand).await, arrivals[1] + 40 * DAY);
        assert_eq!(
            shown[&hand.ids()[0]]["date_planned"],
            Value::DateTime(DateTime::from_micros(arrivals[1] + 40 * DAY))
        );
    });
}

#[test]
fn a_new_vendor_brings_its_taxes_discount_and_arrival() {
    run(async {
        let w = world().await;
        let mut tx = w.orm.begin(SUPERUSER_ID).await.unwrap();
        let tax_of = async |tx: &mut Transaction, name: &str, amount: &str| -> RecId {
            let source = tx
                .env()
                .records("account.tax")
                .unwrap()
                .browse([w.k.tax.get()])
                .unwrap();
            let mut vals = RawVals::new()
                .set_cell("name", text(name))
                .set_cell("amount", decimal(amount));
            for field in [
                "amount_type",
                "type_tax_use",
                "company_id",
                "country_id",
                "tax_group_id",
            ] {
                vals.insert(field.into(), cell(tx, &source, field).await);
            }
            RecId::from_real(made(tx, w.main, "account.tax", vals).await).unwrap()
        };
        let import = tax_of(&mut tx, "Import 1%", "1").await;
        let chosen = tax_of(&mut tx, "Chosen 5%", "5").await;
        let position = made(
            &mut tx,
            w.main,
            "account.fiscal.position",
            RawVals::new()
                .set_cell("name", text("Import"))
                .set_commands(
                    "tax_mapping_ids",
                    [Command::Create(
                        RawVals::new()
                            .set_cell("tax_src_id", Cell::Id(w.k.tax.get()))
                            .set_cell("tax_dest_id", Cell::Id(import.get())),
                    )],
                ),
        )
        .await;
        let abroad = made(
            &mut tx,
            w.main,
            "res.partner",
            RawVals::new()
                .set_cell("name", text("Vendor abroad"))
                .set_cell("property_account_position_id", Cell::Id(position)),
        )
        .await;
        made(
            &mut tx,
            w.main,
            "product.supplierinfo",
            RawVals::new()
                .set_cell("partner_id", Cell::Id(abroad))
                .set_cell("product_id", Cell::Id(w.k.bolt))
                .set_cell("price", decimal("20"))
                .set_cell("discount", decimal("25"))
                .set_cell("delay", Cell::Int(9)),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = w.orm.begin(w.buyer).await.unwrap();
        let tx = &mut tx;
        let bolts = || line_vals(w.k.bolt).set_cell("product_qty", decimal("4"));
        let (po, found) = draft(
            tx,
            &w,
            vec![
                bolts(),
                bolts().set_commands("tax_ids", [Command::Set(vec![chosen])]),
            ],
        )
        .await;
        let taxes = |tax: RecId| Cell::Ids(vec![tax].into());
        let start = arrival(tx, &found[0]).await;
        let shown = preview(tx, &po, "partner_id", Value::Int(abroad)).await;
        let vendor = |id: i64| RawVals::new().set_cell("partner_id", Cell::Id(id));
        write(tx, &po, vendor(abroad)).await.unwrap();
        assert_eq!(cell(tx, &found[0], "tax_ids").await, taxes(import));
        assert_eq!(
            cell(tx, &found[1], "tax_ids").await,
            taxes(chosen),
            "taxes chosen by hand stay"
        );
        for line in &found {
            assert_eq!(priced(tx, line).await, p("20", "25", "60"));
            assert_eq!(arrival(tx, line).await, start + 9 * DAY);
            let shown = &shown[&line.ids()[0]];
            assert_eq!(shown["price_subtotal"], number("60"));
            assert_eq!(
                shown["date_planned"],
                Value::DateTime(DateTime::from_micros(start + 9 * DAY))
            );
        }
        assert!(shown[&found[0].ids()[0]].contains_key("tax_ids"));
        assert!(!shown[&found[1].ids()[0]].contains_key("tax_ids"));
        // 1 % and 5 % of 60
        assert_eq!(num(tx, &po, "amount_tax").await, dec("3.6"));
        let needed = Cell::DateTime(DateTime::from_micros(start + 3 * DAY));
        let promised = RawVals::new().set_cell("date_planned", needed.clone());
        write(tx, &found[1], promised).await.unwrap();
        write(tx, &po, vendor(w.k.vendor)).await.unwrap();
        assert_eq!(
            cell(tx, &found[1], "date_planned").await,
            needed,
            "an arrival date set by hand stays"
        );
        assert_eq!(cell(tx, &found[0], "tax_ids").await, taxes(w.k.tax));
        assert_eq!(priced(tx, &found[0]).await, p("2.5", "0", "10"));
        assert_eq!(arrival(tx, &found[0]).await, start);

        // a price typed in the same save is net, whether the price or the vendor came first
        let (po, found) = draft(tx, &w, vec![bolts(), bolts(), bolts()]).await;
        let edited = vec![(&found[0], "price_unit", number("7"))];
        let shown = preview_edited(tx, &po, "partner_id", Value::Int(abroad), edited).await;
        assert_eq!(shown[&found[0].ids()[0]]["price_subtotal"], number("28"));
        assert_eq!(shown[&found[1].ids()[0]]["price_unit"], number("20"));
        let header = vec![("partner_id", Value::Int(abroad))];
        let mut values = form_line(tx, &po, &found[1], header).await;
        values.extend(
            shown[&found[1].ids()[0]]
                .iter()
                .filter(|(field, _)| {
                    ["price_unit", "technical_price_unit", "discount"].contains(&field.as_str())
                })
                .map(|(field, value)| (field.clone(), value.clone())),
        );
        let sent = typed(tx, &found[1], values, vec![("price_unit", number("7"))]).await;
        assert_eq!(sent["discount"], number("0"));
        let first = BTreeMap::from([("price_unit".to_owned(), number("7"))]);
        let mut third = first.clone();
        third.insert("discount".into(), number("5"));
        let lines = [
            update(&found[0], &first),
            update(&found[1], &sent),
            update(&found[2], &third),
        ];
        write(tx, &po, vendor(abroad).set_commands("order_line", lines))
            .await
            .unwrap();
        for (line, price) in
            found
                .iter()
                .zip([p("7", "0", "28"), p("7", "0", "28"), p("7", "5", "26.6")])
        {
            assert_eq!(priced(tx, line).await, price);
            assert_eq!(cell(tx, line, "selected_seller_id").await, Cell::Null);
        }
    });
}

#[test]
fn a_new_deadline_takes_the_discount_of_its_price_list() {
    run(async {
        let w = world().await;
        let mut tx = w.orm.begin(SUPERUSER_ID).await.unwrap();
        let washer = made(
            &mut tx,
            w.main,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Washer"))
                .set_cell("uom_id", Cell::Id(w.k.unit)),
        )
        .await;
        let now = DateTime::now();
        let later = |days: i64| DateTime::from_micros(now.micros() + days * DAY);
        // 100 less 10 % for five days, 100 net after that
        let list = |discount: &str, bound: &'static str, day: i64| {
            RawVals::new()
                .set_cell("partner_id", Cell::Id(w.k.vendor))
                .set_cell("product_id", Cell::Id(washer))
                .set_cell("price", decimal("100"))
                .set_cell("discount", decimal(discount))
                .set_cell(bound, Cell::Date(later(day).date()))
        };
        for row in [list("10", "date_end", 5), list("0", "date_start", 6)] {
            made(&mut tx, w.main, "product.supplierinfo", row).await;
        }
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = w.orm.begin(w.buyer).await.unwrap();
        let tx = &mut tx;
        let (po, found) = draft(tx, &w, vec![line_vals(washer), line_vals(washer)]).await;
        for line in &found {
            assert_eq!(priced(tx, line).await, p("100", "10", "90"));
        }
        // a new RFQ, its line as the form sends it: without the vendor price row
        let mut line = form_line(tx, &po, &found[0], Vec::new()).await;
        line.shift_remove("order_id");
        let new = Value::list([
            Value::Int(0),
            Value::str("line_1"),
            Value::Map(Arc::new(line)),
        ]);
        let mut values = ValueMap::from([
            ("order_line".into(), Value::list([new])),
            ("date_order".into(), Value::DateTime(later(10))),
        ]);
        for field in ["partner_id", "company_id", "currency_id"] {
            values.insert(field.into(), Value::from_cell(&cell(tx, &po, field).await));
        }
        let model = orders(tx, &[w.main]);
        let shown = order_form(tx, &model, values, "date_order").await;
        let [(key, line)] = &shown[..] else {
            panic!("the form shows {shown:?}")
        };
        assert_eq!(*key, Value::str("line_1"));
        assert_eq!(line["discount"], number("0"));
        assert_eq!(line["price_subtotal"], number("100"));

        // a price typed with another deadline keeps the discount of the same list, not of another
        let given = BTreeMap::from([("price_unit".to_owned(), number("95"))]);
        for (line, days, price) in [
            (&found[0], 1, p("95", "10", "85.5")),
            (&found[1], 10, p("95", "0", "95")),
        ] {
            let deadline = Value::DateTime(later(days));
            let edited = vec![(line, "price_unit", number("95"))];
            let shown = preview_edited(tx, &po, "date_order", deadline, edited).await;
            assert_eq!(
                shown[&line.ids()[0]]["price_subtotal"],
                Value::Decimal(price[2])
            );
            write(
                tx,
                &po,
                RawVals::new()
                    .set_cell("date_order", Cell::DateTime(later(days)))
                    .set_commands("order_line", [update(line, &given)]),
            )
            .await
            .unwrap();
            assert_eq!(priced(tx, line).await, price);
        }
        // a price and discount saved before are the user's
        assert_eq!(priced(tx, &found[0]).await, p("95", "10", "85.5"));
    });
}

#[test]
fn a_price_that_nothing_proposes_again_stays() {
    run(async {
        let w = world().await;
        let mut tx = w.orm.begin(SUPERUSER_ID).await.unwrap();
        let eur = foreign(&mut tx, w.main, "EUR", "2").await;
        let mut bare = Vec::new();
        // neither a vendor price nor a cost
        for name in ["Gasket", "Seal"] {
            let vals = RawVals::new()
                .set_cell("name", text(name))
                .set_cell("uom_id", Cell::Id(w.k.unit))
                .set_commands(
                    "uom_ids",
                    [Command::link(RecId::from_real(w.k.dozen).unwrap())],
                );
            bare.push(made(&mut tx, w.main, "product.product", vals).await);
        }
        let other = made(
            &mut tx,
            w.main,
            "res.partner",
            RawVals::new().set_cell("name", text("Other vendor")),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = w.orm.begin(w.buyer).await.unwrap();
        let tx = &mut tx;
        // as an import gives it
        let imported = line_vals(bare[0])
            .set_cell("price_unit", decimal("10"))
            .set_cell("discount", decimal("5"));
        let (po, found) = draft(tx, &w, vec![imported]).await;
        let line = &found[0];
        write(tx, line, quantity("4")).await.unwrap();
        assert_eq!(priced(tx, line).await, p("10", "5", "38"));
        edit(tx, &po, line, vec![("product_qty", number("6"))])
            .await
            .unwrap();
        assert_eq!(priced(tx, line).await, p("10", "5", "57"));
        edit(tx, &po, line, vec![("uom_id", Value::Int(w.k.dozen))])
            .await
            .unwrap();
        assert_eq!(priced(tx, line).await, p("10", "5", "57"));
        let Cell::DateTime(deadline) = cell(tx, &po, "date_order").await else {
            panic!("no deadline")
        };
        let later = DateTime::from_micros(deadline.micros() + 10 * DAY);
        for (field, value, price) in [
            ("date_order", Cell::DateTime(later), p("10", "5", "57")),
            ("currency_id", Cell::Id(eur), p("10", "5", "57")),
            // the discount was the former vendor's
            ("partner_id", Cell::Id(other), p("10", "0", "60")),
        ] {
            let shown = preview(tx, &po, field, Value::from_cell(&value)).await;
            let shown = shown.get(&line.ids()[0]);
            assert!(shown.is_none_or(|line| !line.contains_key("price_unit")));
            write(tx, &po, RawVals::new().set_cell(field, value))
                .await
                .unwrap();
            assert_eq!(priced(tx, line).await, price, "{field}");
        }
        // the price of another product is none
        write(tx, line, line_vals(bare[1])).await.unwrap();
        assert_eq!(priced(tx, line).await, p("0", "0", "0"));
    });
}

async fn quotation_action(tx: &mut Transaction, record: &Records, action: &'static str) -> Records {
    let Value::Json(result) = record.call(tx, action, ()).await.unwrap() else {
        panic!("expected a quotation action");
    };
    record
        .env()
        .records("purchase.order")
        .unwrap()
        .browse([result["res_id"].as_i64().unwrap()])
        .unwrap()
}

async fn alternative(tx: &mut Transaction, po: &Records, vendor: i64) -> Records {
    let wizard = po
        .env()
        .records("purchase.alternative.wizard")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("origin_po_id", Cell::Id(po.ids()[0]))
                    .set_cell("partner_id", Cell::Id(vendor))
                    .set_cell("copy_products", Cell::Bool(true)),
            ],
        )
        .await
        .unwrap();
    quotation_action(tx, &wizard, "action_create_alternative").await
}

#[test]
fn blanket_orders_are_valid_for_one_vendor_and_only_the_remaining_quantities() {
    run(async {
        let w = world().await;
        let mut tx = w.orm.begin(SUPERUSER_ID).await.unwrap();
        let tx = &mut tx;
        let env = tx.env().with_company(w.main).unwrap();
        let other = made(
            tx,
            w.main,
            "res.partner",
            RawVals::new().set_cell("name", text("Other supplier")),
        )
        .await;
        let eur = foreign(tx, w.main, "EUR", "2").await;
        let agreement = env
            .records("purchase.requisition")
            .unwrap()
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("currency_id", Cell::Id(eur))
                        .set_commands(
                            "line_ids",
                            [
                                Command::Create(
                                    line_vals(w.k.nut)
                                        .set_cell("product_qty", decimal("20"))
                                        .set_cell("price_unit", decimal("9")),
                                ),
                                Command::Create(
                                    line_vals(w.k.bolt).set_cell("product_qty", decimal("2")),
                                ),
                            ],
                        ),
                ],
            )
            .await
            .unwrap();
        let vendor = |id| RawVals::new().set_cell("vendor_id", Cell::Id(id));
        let link = || RawVals::new().set_cell("requisition_id", Cell::Id(agreement.ids()[0]));
        let (po, _) = draft(tx, &w, vec![line_vals(w.k.nut)]).await;
        refused(
            write(tx, &po, link()).await,
            ErrorKind::Validation,
            &["confirmed"],
        );
        refused(
            act(tx, &agreement, "action_confirm").await,
            ErrorKind::Validation,
            &["Vendor"],
        );
        write(tx, &agreement, vendor(w.k.vendor)).await.unwrap();
        refused(
            write(
                tx,
                &agreement,
                RawVals::new().set_commands("line_ids", [Command::Create(line_vals(w.k.nut))]),
            )
            .await,
            ErrorKind::Validation,
            &["only once"],
        );
        act(tx, &agreement, "action_confirm").await.unwrap();
        refused(
            write(tx, &agreement, vendor(other)).await,
            ErrorKind::Validation,
            &["vendor_id"],
        );
        refused(
            write(
                tx,
                &agreement,
                RawVals::new().set_cell("currency_id", Cell::Id(eur)),
            )
            .await,
            ErrorKind::Validation,
            &["currency_id"],
        );
        let start = |date| RawVals::new().set_cell("date_start", date);
        write(
            tx,
            &agreement,
            start(Cell::Date(Date::from_ymd(2099, 1, 1).unwrap())),
        )
        .await
        .unwrap();
        refused(
            agreement
                .call::<_, Value>(tx, "action_create_rfq", ())
                .await,
            ErrorKind::Validation,
            &["2099-01-01"],
        );
        write(
            tx,
            &agreement,
            start(Cell::Null).set_cell("date_end", Cell::Date(Date::from_ymd(2000, 1, 1).unwrap())),
        )
        .await
        .unwrap();
        refused(
            write(tx, &po, link()).await,
            ErrorKind::Validation,
            &["2000-01-01"],
        );
        write(
            tx,
            &agreement,
            RawVals::new().set_cell("date_end", Cell::Null),
        )
        .await
        .unwrap();

        let called = quotation_action(tx, &agreement, "action_create_rfq").await;
        assert_eq!(cell(tx, &called, "currency_id").await, Cell::Id(eur));
        refused(
            write(
                tx,
                &called,
                RawVals::new().set_cell("partner_id", Cell::Id(other)),
            )
            .await,
            ErrorKind::Validation,
            &["vendor"],
        );
        let alt = alternative(tx, &called, other).await;
        assert_eq!(cell(tx, &alt, "requisition_id").await, Cell::Null);
        for action in ["action_done", "action_cancel"] {
            refused(
                act(tx, &agreement, action).await,
                ErrorKind::Validation,
                &["open quotations"],
            );
        }
        refused(
            agreement
                .call::<_, Value>(tx, "action_create_rfq", ())
                .await,
            ErrorKind::Validation,
            &["No quantity"],
        );
        let nut = lines_of(tx, &[w.main], &called).await.remove(0);
        write(tx, &nut, quantity("5")).await.unwrap();
        let second = quotation_action(tx, &agreement, "action_create_rfq").await;
        let lines = lines_of(tx, &[w.main], &second).await;
        assert_eq!(lines.len(), 1);
        assert_eq!(num(tx, &lines[0], "product_qty").await, dec("15"));
        act(tx, &second, "button_cancel").await.unwrap();
        act(tx, &called, "button_confirm").await.unwrap();
        refused(
            write(
                tx,
                &called,
                RawVals::new().set_cell("requisition_id", Cell::Null),
            )
            .await,
            ErrorKind::Validation,
            &["requisition_id"],
        );
        act(tx, &agreement, "action_done").await.unwrap();
        refused(
            act(tx, &second, "button_draft").await,
            ErrorKind::Validation,
            &["confirmed"],
        );
    });
}

#[test]
fn a_call_for_tenders_can_issue_the_same_items_to_different_vendors() {
    run(async {
        let w = world().await;
        let mut tx = w.orm.begin(SUPERUSER_ID).await.unwrap();
        let tx = &mut tx;
        let env = tx.env().with_company(w.main).unwrap();
        let other = made(
            tx,
            w.main,
            "res.partner",
            RawVals::new().set_cell("name", text("Other supplier")),
        )
        .await;
        let agreement = env
            .records("purchase.requisition")
            .unwrap()
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("requisition_type", text("purchase_template"))
                        .set_commands(
                            "line_ids",
                            [Command::Create(
                                line_vals(w.k.nut).set_cell("product_qty", decimal("20")),
                            )],
                        ),
                ],
            )
            .await
            .unwrap();
        act(tx, &agreement, "action_confirm").await.unwrap();
        for vendor in [w.k.vendor, other] {
            write(
                tx,
                &agreement,
                RawVals::new().set_cell("vendor_id", Cell::Id(vendor)),
            )
            .await
            .unwrap();
            let order = quotation_action(tx, &agreement, "action_create_rfq").await;
            assert_eq!(cell(tx, &order, "partner_id").await, Cell::Id(vendor));
            let line = lines_of(tx, &[w.main], &order).await.remove(0);
            assert_eq!(num(tx, &line, "product_qty").await, dec("20"));
        }
    });
}

#[test]
fn selecting_an_agreement_prices_the_form_and_saved_lines_in_order_units_and_currency() {
    run(async {
        let w = world().await;
        let mut tx = w.orm.begin(SUPERUSER_ID).await.unwrap();
        let tx = &mut tx;
        let env = tx.env().with_company(w.main).unwrap();
        let eur = foreign(tx, w.main, "EUR", "2").await;
        let agreement = env
            .records("purchase.requisition")
            .unwrap()
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("currency_id", Cell::Id(eur))
                        .set_cell("vendor_id", Cell::Id(w.k.vendor))
                        .set_commands(
                            "line_ids",
                            [
                                Command::Create(
                                    line_vals(w.k.nut)
                                        .set_cell("product_qty", decimal("30"))
                                        .set_cell("price_unit", decimal("9")),
                                ),
                                Command::Create(
                                    line_vals(w.k.bolt)
                                        .set_cell("product_qty", decimal("2"))
                                        .set_cell("product_uom_id", Cell::Id(w.k.dozen))
                                        .set_cell("price_unit", decimal("96")),
                                ),
                            ],
                        ),
                ],
            )
            .await
            .unwrap();
        act(tx, &agreement, "action_confirm").await.unwrap();
        let id = agreement.ids()[0];
        let (po, lines) = draft(
            tx,
            &w,
            vec![line_vals(w.k.nut).set_cell("product_qty", decimal("12"))],
        )
        .await;
        let nut = &lines[0];
        let shown = preview(tx, &po, "requisition_id", Value::Int(id)).await;
        assert_eq!(shown[&nut.ids()[0]]["price_unit"], number("4.5"));
        write(
            tx,
            &po,
            RawVals::new().set_cell("requisition_id", Cell::Id(id)),
        )
        .await
        .unwrap();
        assert_eq!(priced(tx, nut).await, p("4.5", "0", "54"));
        assert_eq!(cell(tx, nut, "selected_seller_id").await, Cell::Null);
        let bolt = env
            .records("purchase.order.line")
            .unwrap()
            .create(
                tx,
                vec![
                    line_vals(w.k.bolt)
                        .set_cell("order_id", Cell::Id(po.ids()[0]))
                        .set_cell("uom_id", Cell::Id(w.k.unit))
                        .set_cell("product_qty", decimal("3")),
                ],
            )
            .await
            .unwrap();
        assert_eq!(priced(tx, &bolt).await, p("4", "0", "12"));
        write(
            tx,
            &po,
            RawVals::new().set_cell("currency_id", Cell::Id(eur)),
        )
        .await
        .unwrap();
        assert_eq!(priced(tx, nut).await, p("9", "0", "108"));
        assert_eq!(priced(tx, &bolt).await, p("8", "0", "24"));
        write(
            tx,
            &po,
            RawVals::new().set_cell("requisition_id", Cell::Null),
        )
        .await
        .unwrap();
        assert_eq!(priced(tx, nut).await, p("6", "10", "64.8"));
    });
}

#[test]
fn only_the_winning_order_can_cancel_its_open_alternatives() {
    run(async {
        let w = world().await;
        let mut tx = w.orm.begin(SUPERUSER_ID).await.unwrap();
        let tx = &mut tx;
        let other = made(
            tx,
            w.main,
            "res.partner",
            RawVals::new().set_cell("name", text("Other supplier")),
        )
        .await;
        let (winner, _) = draft(tx, &w, vec![line_vals(w.k.nut)]).await;
        let (unrelated, _) = draft(tx, &w, vec![line_vals(w.k.nut)]).await;
        let open = alternative(tx, &winner, other).await;
        let placed = alternative(tx, &winner, other).await;
        let key = cell(tx, &winner, "rfq_group_key").await;
        refused(
            write(
                tx,
                &unrelated,
                RawVals::new().set_cell("rfq_group_key", key),
            )
            .await,
            ErrorKind::Validation,
            &["rfq_group_key"],
        );
        refused(
            act(tx, &winner, "action_cancel_alternatives").await,
            ErrorKind::Validation,
            &["Confirm"],
        );
        act(tx, &placed, "button_confirm").await.unwrap();
        act(tx, &winner, "button_confirm").await.unwrap();
        assert_eq!(
            cell(tx, &winner, "has_open_alternatives").await,
            Cell::Bool(true)
        );
        assert_eq!(cell(tx, &winner, "alternative_count").await, Cell::Int(2));
        for _ in 0..2 {
            act(tx, &winner, "action_cancel_alternatives")
                .await
                .unwrap();
            assert_eq!(state(tx, &open).await, "cancel");
            assert_eq!(state(tx, &unrelated).await, "draft");
            assert_eq!(state(tx, &placed).await, "purchase");
            assert_eq!(state(tx, &winner).await, "purchase");
        }
        assert_eq!(
            cell(tx, &winner, "has_open_alternatives").await,
            Cell::Bool(false)
        );
        assert_eq!(cell(tx, &winner, "alternative_count").await, Cell::Int(1));
        let Value::Json(result) = winner
            .call(tx, "action_compare_alternatives", ())
            .await
            .unwrap()
        else {
            panic!("expected a comparison");
        };
        let ids: BTreeSet<i64> = result["domain"][0][2]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_i64().unwrap())
            .collect();
        assert_eq!(ids, BTreeSet::from([winner.ids()[0], placed.ids()[0]]));
        assert_eq!(result["views"][1][1], "form");
        let line = winner.related(tx, "order_line").await.unwrap();
        let Value::Json(parent) = line
            .call(tx, "action_open_purchase_order", ())
            .await
            .unwrap()
        else {
            panic!("expected the selected quotation");
        };
        assert_eq!(parent["res_model"], "purchase.order");
        assert_eq!(parent["res_id"], winner.ids()[0]);
    });
}

#[test]
fn an_agreed_or_approved_price_stays_on_its_rfq() {
    run(async {
        let w = world().await;
        let mut tx = w.orm.begin(SUPERUSER_ID).await.unwrap();
        let tx = &mut tx;
        let eur = foreign(tx, w.main, "EUR", "2").await;
        // twenty nuts at a net 9; the vendor's list says 3 less 10 % from ten, 4 below
        let agreement = made(
            tx,
            w.main,
            "purchase.requisition",
            RawVals::new()
                .set_cell("vendor_id", Cell::Id(w.k.vendor))
                .set_cell("company_id", Cell::Id(w.main))
                .set_commands(
                    "line_ids",
                    [
                        Command::Create(
                            line_vals(w.k.nut)
                                .set_cell("product_qty", decimal("20"))
                                .set_cell("price_unit", decimal("9")),
                        ),
                        Command::Create(line_vals(w.k.bolt).set_cell("product_qty", decimal("4"))),
                    ],
                ),
        )
        .await;
        let env = tx.env().with_company(w.main).unwrap();
        let agreement = env
            .records("purchase.requisition")
            .unwrap()
            .browse([agreement])
            .unwrap();
        let _: () = agreement.call(tx, "action_confirm", ()).await.unwrap();
        let Value::Json(action) = agreement
            .call::<_, Value>(tx, "action_create_rfq", ())
            .await
            .unwrap()
        else {
            panic!("expected the RFQ form")
        };
        let called = orders(tx, &[w.main])
            .browse([action["res_id"].as_i64().unwrap()])
            .unwrap();

        let request = made(
            tx,
            w.main,
            "purchase.request",
            RawVals::new().set_cell("vendor_id", Cell::Id(w.k.vendor)),
        )
        .await;
        made(
            tx,
            w.main,
            "purchase.request.line",
            line_vals(w.k.nut)
                .set_cell("request_id", Cell::Id(request))
                .set_cell("product_qty", decimal("20"))
                .set_cell("price_unit", decimal("9")),
        )
        .await;
        let request = env
            .records("purchase.request")
            .unwrap()
            .browse([request])
            .unwrap();
        let _: () = request.call(tx, "action_submit", ()).await.unwrap();
        let _: Value = request.call(tx, "action_approve", ()).await.unwrap();
        let Value::Json(action) = request
            .call::<_, Value>(tx, "action_create_rfq", ())
            .await
            .unwrap()
        else {
            panic!("expected the RFQ wizard")
        };
        let wizard = env
            .records("purchase.request.rfq")
            .unwrap()
            .browse([action["res_id"].as_i64().unwrap()])
            .unwrap();
        let Value::Json(action) = wizard
            .call::<_, Value>(tx, "action_confirm", ())
            .await
            .unwrap()
        else {
            panic!("expected the RFQ form")
        };
        let requested = orders(tx, &[w.main])
            .browse([action["res_id"].as_i64().unwrap()])
            .unwrap();

        let mut found = lines_of(tx, &[w.main], &called).await;
        let unpriced = found.remove(1);
        assert_eq!(
            priced(tx, &unpriced).await,
            p("2.5", "0", "10"),
            "without an agreed price the line costs what the product does"
        );
        assert_ne!(
            requested.ids(),
            called.ids(),
            "a request does not consume an unrelated agreement"
        );
        found.extend(lines_of(tx, &[w.main], &requested).await);
        assert_eq!(found.len(), 2);
        let upgrade = erp_modules::migrations::MIGRATIONS
            .iter()
            .find(|m| m.addon() == "purchase" && m.name() == "keep_agreed_prices")
            .unwrap();
        for (line, po) in found.iter().zip([&called, &requested]) {
            // the list's 10 % belongs to the list price
            assert_eq!(priced(tx, line).await, p("9", "0", "180"));
            assert_eq!(cell(tx, line, "selected_seller_id").await, Cell::Null);
            write(tx, line, quantity("5")).await.unwrap();
            assert_eq!(priced(tx, line).await, p("9", "0", "45"));
            edit(tx, po, line, vec![("product_qty", number("12"))])
                .await
                .unwrap();
            assert_eq!(priced(tx, line).await, p("9", "0", "108"));
        }
        // the agreed and the approved price are amounts in the company currency: another currency
        // converts them, there and back, and a price typed over one stays as typed
        let home = cell(tx, &called, "currency_id").await;
        for (line, po) in found.iter().zip([&called, &requested]) {
            let in_currency = |id: Cell| RawVals::new().set_cell("currency_id", id);
            let id = line.ids()[0];
            let shown = preview(tx, po, "currency_id", Value::Int(eur)).await;
            assert_eq!(shown[&id]["price_unit"], number("18"));
            assert_eq!(shown[&id]["price_subtotal"], number("216"));
            write(tx, po, in_currency(Cell::Id(eur))).await.unwrap();
            assert_eq!(priced(tx, line).await, p("18", "0", "216"));
            assert_eq!(num(tx, line, "technical_price_unit").await, dec("0"));
            let shown = preview(tx, po, "currency_id", Value::from_cell(&home)).await;
            assert_eq!(shown[&id]["price_unit"], number("9"));
            write(tx, po, in_currency(home.clone())).await.unwrap();
            assert_eq!(priced(tx, line).await, p("9", "0", "108"));

            let price = |value: &str| RawVals::new().set_cell("price_unit", decimal(value));
            write(tx, line, price("7")).await.unwrap();
            write(tx, po, in_currency(Cell::Id(eur))).await.unwrap();
            assert_eq!(priced(tx, line).await, p("7", "0", "84"));
            write(tx, po, in_currency(home.clone())).await.unwrap();
            write(tx, line, price("9")).await.unwrap();
        }
        let start = arrival(tx, &found[0]).await;
        let Cell::DateTime(deadline) = cell(tx, &called, "date_order").await else {
            panic!("no deadline")
        };
        let later = DateTime::from_micros(deadline.micros() + 10 * DAY);
        write(
            tx,
            &called,
            RawVals::new().set_cell("date_order", Cell::DateTime(later)),
        )
        .await
        .unwrap();
        assert_eq!(priced(tx, &found[0]).await, p("9", "0", "108"));
        assert_eq!(arrival(tx, &found[0]).await, start + 10 * DAY);

        // RFQs from before the upgrade keep their agreed price too; an ordinary line, and a line
        // that already took the vendor's price, still follow the list
        let (_, ordinary) = draft(
            tx,
            &w,
            vec![
                line_vals(w.k.nut).set_cell("product_qty", decimal("12")),
                line_vals(w.k.nut)
                    .set_cell("product_qty", decimal("12"))
                    .set_cell("price_unit", decimal("9")),
            ],
        )
        .await;
        assert_eq!(
            priced(tx, &ordinary[1]).await,
            p("9", "0", "108"),
            "a price given without a discount is net"
        );
        tx.flush().await.unwrap();
        tx.execute(
            "UPDATE purchase_order_line SET technical_price_unit=price_unit",
            &[],
        )
        .await
        .unwrap();
        for _ in 0..2 {
            (upgrade.run())(tx, &erp_modules::SemverVersion::new(1, 22, 0))
                .await
                .unwrap();
        }
        tx.invalidate_all().await.unwrap();
        for line in &found {
            write(tx, line, quantity("5")).await.unwrap();
            assert_eq!(priced(tx, line).await, p("9", "0", "45"));
        }
        for line in &ordinary {
            write(tx, line, quantity("5")).await.unwrap();
            assert_eq!(priced(tx, line).await, p("4", "0", "20"));
        }
    });
}

#[test]
fn a_converted_price_keeps_the_decimals_of_product_price() {
    run(async {
        let w = world().await;
        let mut tx = w.orm.begin(SUPERUSER_ID).await.unwrap();
        let tx = &mut tx;
        // 16,000 of the company currency buy one euro; one buys 160 pounds, or 1.168 dinars
        let eur = foreign(tx, w.main, "EUR", "0.0000625").await;
        let gbp = foreign(tx, w.main, "GBP", "160").await;
        let kwd = foreign(tx, w.main, "KWD", "1.168").await;
        // kept and priced by the dozen at 5, ordered by the piece: 0.41666.. of the company
        // currency, 66.67 pounds
        let washer = made(
            tx,
            w.main,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Washer"))
                .set_cell("uom_id", Cell::Id(w.k.dozen))
                .set_commands(
                    "uom_ids",
                    [Command::link(RecId::from_real(w.k.unit).unwrap())],
                ),
        )
        .await;
        made(
            tx,
            w.main,
            "product.supplierinfo",
            RawVals::new()
                .set_cell("partner_id", Cell::Id(w.k.vendor))
                .set_cell("product_id", Cell::Id(washer))
                .set_cell("uom_id", Cell::Id(w.k.dozen))
                .set_cell("price", decimal("5")),
        )
        .await;
        let in_currency = |currency: i64, product: i64, qty: &str| {
            RawVals::new()
                .set_cell("partner_id", Cell::Id(w.k.vendor))
                .set_cell("currency_id", Cell::Id(currency))
                .set_commands(
                    "order_line",
                    [Command::Create(
                        line_vals(product)
                            .set_cell("uom_id", Cell::Id(w.k.unit))
                            .set_cell("product_qty", decimal(qty)),
                    )],
                )
        };
        let po = order(tx, &[w.main], in_currency(gbp, washer, "12")).await;
        let line = lines_of(tx, &[w.main], &po).await.remove(0);
        assert_eq!(num(tx, &line, "price_unit").await, dec("66.67"));

        // a currency with three decimals: its price has the digits a unit price may have
        let washer = made(
            tx,
            w.main,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Washer"))
                .set_cell("standard_price", decimal("1"))
                .set_cell("uom_id", Cell::Id(w.k.unit)),
        )
        .await;
        let po = order(tx, &[w.main], in_currency(kwd, washer, "3")).await;
        let line = lines_of(tx, &[w.main], &po).await.remove(0);
        assert_eq!(priced(tx, &line).await, p("1.17", "0", "3.51"));

        tx.execute(
            "UPDATE decimal_precision SET digits=4 WHERE name='Product Price'",
            &[],
        )
        .await
        .unwrap();
        tx.invalidate_all().await.unwrap();
        let screw = made(
            tx,
            w.main,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Screw"))
                .set_cell("standard_price", decimal("1500"))
                .set_cell("uom_id", Cell::Id(w.k.unit)),
        )
        .await;
        let po = order(tx, &[w.main], in_currency(eur, screw, "10000")).await;
        let line = lines_of(tx, &[w.main], &po).await.remove(0);
        // 1500 / 16000 = 0.09375
        assert_eq!(priced(tx, &line).await, p("0.0938", "0", "938"));
        assert_eq!(num(tx, &po, "amount_untaxed").await, dec("938"));
    });
}
