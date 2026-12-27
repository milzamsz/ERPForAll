// SPDX-License-Identifier: MIT OR Apache-2.0
use super::engine::*;
use erp_sdk::prelude::*;

fn demand(day: i32, qty: i32, record: i64) -> Demand {
    Demand {
        day,
        qty: Decimal::from(qty),
        origin: Origin {
            model: "mrp.forecast",
            record,
            path: format!("week {day}"),
        },
    }
}
fn make(lead: i32, lot: i32) -> Rule {
    Rule {
        lead,
        lot: lot.into(),
        safety: Decimal::ZERO,
        vendor: None,
    }
}
fn buy(lead: i32, lot: i32) -> Rule {
    Rule {
        lead,
        lot: lot.into(),
        safety: Decimal::ZERO,
        vendor: Some(777),
    }
}
fn ingredient(product: i64, qty: i32) -> Ingredient {
    Ingredient {
        product,
        qty: qty.into(),
        fixed: false,
        phantom: None,
    }
}
fn bom(product: i64, batch: i32, lines: Vec<Ingredient>) -> Revision {
    Revision {
        product,
        batch: batch.into(),
        from: None,
        through: None,
        lines,
        secondary: vec![],
    }
}
#[test]
fn actual_sales_consume_only_the_forecast_in_their_bucket() {
    assert_eq!(forecast_remaining(12.into(), 7.into()).unwrap(), 5.into());
    assert_eq!(
        forecast_remaining(12.into(), 15.into()).unwrap(),
        Decimal::ZERO
    );
}

#[test]
fn supply_keeps_the_safety_stock_and_ignores_it_while_stock_is_enough() {
    for (stock, safety, expected) in [
        (250, 200, vec![190.into()]),
        (250, 0, vec![]),
        (440, 200, vec![]),
        (439, 200, vec![Decimal::ONE]),
        // Stock that is below the buffer already is filled up with the first need.
        (0, 200, vec![440.into()]),
    ] {
        let mut x = Inputs::default();
        x.balances.insert(1, stock.into());
        x.needs.insert(1, vec![demand(10, 240, 1)]);
        x.rules.insert(
            1,
            Rule {
                safety: safety.into(),
                ..buy(3, 1)
            },
        );
        let quantities: Vec<Decimal> = x.proposals().unwrap().iter().map(|p| p.qty).collect();
        assert_eq!(quantities, expected, "stock {stock}, safety stock {safety}");
    }
}

#[test]
fn net_shared_material_in_date_order_with_future_receipts_and_rounded_lots() {
    let mut x = Inputs::default();
    x.needs.insert(1, vec![demand(20, 4, 9)]);
    x.needs.insert(2, vec![demand(16, 2, 8)]);
    x.rules
        .extend([(1, make(4, 1)), (2, make(5, 1)), (3, buy(2, 5))]);
    x.revisions.insert(20, bom(1, 1, vec![ingredient(3, 2)]));
    x.revisions.insert(21, bom(2, 1, vec![ingredient(3, 2)]));
    x.balances.insert(3, 2.into());
    x.receipts.insert(3, vec![(15, 4.into())]);
    let out = x.proposals().unwrap();
    let child: Vec<_> = out.iter().filter(|p| p.product == 3).collect();
    assert_eq!(child.len(), 2);
    assert_eq!(
        (
            child[0].day,
            child[0].start,
            child[0].qty,
            child[0].origin.record
        ),
        (11, 9, 5.into(), 8)
    );
    assert_eq!(
        (child[1].day, child[1].qty, child[1].origin.record),
        (16, 5.into(), 9)
    );
}
#[test]
fn phantom_proportions_and_fixed_inputs_match_order_release() {
    let mut x = Inputs::default();
    x.rules
        .extend([(1, make(2, 1)), (3, buy(1, 1)), (4, buy(0, 1))]);
    x.needs.insert(1, vec![demand(15, 6, 1)]);
    x.revisions.insert(
        10,
        bom(
            1,
            2,
            vec![Ingredient {
                phantom: Some(11),
                ..ingredient(2, 4)
            }],
        ),
    );
    x.revisions.insert(
        11,
        bom(
            2,
            2,
            vec![
                ingredient(3, 3),
                Ingredient {
                    fixed: true,
                    ..ingredient(4, 7)
                },
            ],
        ),
    );
    let p = x.proposals().unwrap();
    assert!(!p.iter().any(|p| p.product == 2));
    assert_eq!(p.iter().find(|p| p.product == 3).unwrap().qty, 18.into());
    assert_eq!(p.iter().find(|p| p.product == 4).unwrap().qty, 7.into());
}
#[test]
fn selected_revision_uses_start_date_and_rejects_ambiguity() {
    let mut x = Inputs::default();
    x.rules.insert(1, make(5, 1));
    x.needs.insert(1, vec![demand(13, 1, 4)]);
    let mut old = bom(1, 1, vec![]);
    old.through = Some(9);
    let mut new = bom(1, 1, vec![]);
    new.from = Some(10);
    x.revisions.extend([(20, old), (21, new)]);
    assert_eq!(x.proposals().unwrap()[0].bom, Some(20));
}
#[test]
fn late_work_starts_today_with_the_recipe_of_today() {
    // The need, and the revision that ended on day 9 when there is one.
    for (need, old) in [(12, false), (12, true), (4, true)] {
        let mut x = Inputs {
            today: 10,
            ..Inputs::default()
        };
        x.rules.extend([(1, make(5, 1)), (2, buy(3, 1))]);
        x.needs.insert(1, vec![demand(need, 6, 4)]);
        let mut new = bom(1, 1, vec![ingredient(2, 2)]);
        new.from = Some(10);
        x.revisions.insert(21, new);
        if old {
            let mut ended = bom(1, 1, vec![ingredient(2, 9)]);
            ended.through = Some(9);
            x.revisions.insert(20, ended);
        }
        // Five of the twelve parts were due yesterday and still count.
        x.receipts.insert(2, vec![(9, 5.into())]);
        let out: Vec<_> = x
            .proposals()
            .unwrap()
            .into_iter()
            .map(|p| (p.product, p.qty, p.start, p.day, p.bom))
            .collect();
        assert_eq!(
            out,
            [
                (1, 6.into(), 10, need.max(10), Some(21)),
                (2, 7.into(), 10, 10, None)
            ],
            "need on day {need}, earlier revision {old}"
        );
    }
}
#[test]
fn requirements_have_the_precision_of_a_released_order() {
    // Three pieces take 1 kg, so ten take 3.33 kg. A trace of 0.001 kg can only be posted as 0.01.
    for (stock, expected) in [(333, vec![]), (332, vec![Decimal::from(1000)])] {
        let mut x = Inputs {
            digits: 2,
            ..Inputs::default()
        };
        x.rules
            .extend([(1, make(0, 1)), (2, buy(0, 1000)), (3, buy(0, 1))]);
        x.rules.get_mut(&3).unwrap().lot = Decimal::new(1, 2);
        x.needs.insert(1, vec![demand(5, 10, 1)]);
        let trace = Ingredient {
            qty: Decimal::new(1, 3),
            fixed: true,
            ..ingredient(3, 1)
        };
        x.revisions
            .insert(7, bom(1, 3, vec![ingredient(2, 1), trace]));
        x.balances.insert(2, Decimal::new(stock, 2));
        let out = x.proposals().unwrap();
        let of = |product| -> Vec<Decimal> {
            out.iter()
                .filter(|p| p.product == product)
                .map(|p| p.qty)
                .collect()
        };
        assert_eq!(of(2), expected);
        assert_eq!(of(3), [Decimal::new(1, 2)]);
    }
}
#[test]
fn published_cycles_and_missing_supply_policy_are_explicit_errors() {
    let mut x = Inputs::default();
    x.rules.extend([(1, make(0, 1)), (2, make(0, 1))]);
    x.needs.insert(1, vec![demand(10, 1, 1)]);
    x.revisions.extend([
        (7, bom(1, 1, vec![ingredient(2, 1)])),
        (8, bom(2, 1, vec![ingredient(1, 1)])),
    ]);
    assert!(x.proposals().is_err());
    let mut x = Inputs::default();
    x.needs.insert(10, vec![demand(5, 10, 4)]);
    assert!(x.proposals().is_err());
}

#[test]
fn co_product_offsets_its_own_requirements_only_after_the_parent_due_date() {
    let mut x = Inputs::default();
    let mut r = bom(1, 4, vec![]);
    r.secondary.push(ingredient(2, 2));
    x.revisions.insert(8, r);
    x.rules.extend([(1, make(0, 1)), (2, buy(0, 1))]);
    x.needs.insert(1, vec![demand(15, 8, 9)]);
    x.needs
        .insert(2, vec![demand(12, 1, 10), demand(16, 6, 11)]);
    let child: Vec<_> = x
        .proposals()
        .unwrap()
        .into_iter()
        .filter(|p| p.product == 2)
        .map(|p| p.qty)
        .collect();
    assert_eq!(child, [1.into(), 2.into()]);
}

#[test]
fn expired_revisions_do_not_produce_false_material_cycles() {
    let mut x = Inputs::default();
    x.rules.extend([(1, make(0, 1)), (2, make(0, 1))]);
    x.needs.insert(1, vec![demand(42, 1, 1)]);
    let mut expired = bom(2, 1, vec![ingredient(1, 1)]);
    expired.through = Some(20);
    let mut active = bom(2, 1, vec![]);
    active.from = Some(21);
    x.revisions.extend([
        (10, bom(1, 1, vec![ingredient(2, 1)])),
        (11, expired),
        (12, active),
    ]);
    let out = x.proposals().unwrap();
    assert_eq!(
        out.iter().map(|p| p.bom).collect::<Vec<_>>(),
        [Some(10), Some(12)]
    );
}

#[test]
fn phantom_revision_must_cover_the_orders_effective_date() {
    let mut x = Inputs::default();
    x.needs.insert(1, vec![demand(20, 1, 4)]);
    x.rules.insert(1, make(3, 1));
    x.revisions.insert(
        8,
        bom(
            1,
            1,
            vec![Ingredient {
                phantom: Some(9),
                ..ingredient(2, 1)
            }],
        ),
    );
    let mut child = bom(2, 1, vec![]);
    child.through = Some(16);
    x.revisions.insert(9, child);
    assert!(x.proposals().is_err());
}
