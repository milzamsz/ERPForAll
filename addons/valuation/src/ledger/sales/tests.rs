// SPDX-License-Identifier: MIT OR Apache-2.0
use super::{documents::Choices, *};

fn part(lot: i64, qty: i64, value: i64) -> Part {
    Part {
        lot: Some(lot),
        delivery: Some(100 + lot),
        qty: Decimal::from(qty),
        value: Decimal::from(value),
    }
}

#[test]
fn delivered_first_takes_only_the_billed_lots_and_clears_the_final_residual() -> Result<()> {
    let mut a = part(1, 4, 400_000);
    let mut b = part(2, 2, 240_000);
    let paid = a.take(Decimal::from(3), Decimal::ONE)?;
    assert_eq!(paid.value, Decimal::from(300_000));
    assert_eq!(a.value + b.value, Decimal::from(340_000));
    assert_eq!(paid.delivery, Some(101));
    let returned = b.take(Decimal::ONE, Decimal::ONE)?;
    assert_eq!(returned.value, Decimal::from(120_000));
    let rest =
        a.take(Decimal::ONE, Decimal::ONE)?.value + b.take(Decimal::ONE, Decimal::ONE)?.value;
    assert_eq!(paid.value + rest + returned.value, Decimal::from(640_000));
    assert!(b.take(Decimal::ONE, Decimal::ONE).is_err());
    Ok(())
}

#[test]
fn invoice_first_replaces_the_reservation_only_for_the_quantity_shipped() -> Result<()> {
    for actual in [80_000, 100_000, 120_000] {
        let mut advance = part(1, 10, 1_000_000);
        advance.delivery = None;
        let mut shipment = part(2, 6, actual * 6);
        let release = advance.take(shipment.qty, Decimal::ONE)?.reversed();
        let billed = shipment.take(shipment.qty, Decimal::ONE)?;
        assert_eq!(advance.value, Decimal::from(400_000));
        assert_eq!(billed.lot, Some(2));
        assert_eq!(
            release.value + billed.value,
            Decimal::from((actual - 100_000) * 6)
        );
        // Crediting the pre-billed remainder cancels the outstanding interim credit.
        let credit = advance.take(advance.qty, Decimal::ONE)?.reversed();
        assert_eq!(
            Decimal::from(1_000_000) + release.value + credit.value,
            Decimal::ZERO
        );
    }
    Ok(())
}

#[test]
fn a_draft_lot_choice_needs_matching_totals_unique_names_and_available_units() -> Result<()> {
    let qty = Decimal::from(3);
    for text in ["Lot A=1", "Lot A=1\nLot A=2", "Lot A=-1\nLot B=4", "Lot A"] {
        assert!(Choices::parse(text, qty).is_err());
    }
    let mut selection = Choices::parse("Lot A=1\nLot B=2", qty)?.unwrap();
    assert_eq!(selection.take(Some("Other"), qty)?, Decimal::ZERO);
    assert_eq!(selection.take(Some("Lot A"), qty)?, Decimal::ONE);
    assert_eq!(selection.take(Some("Lot A"), qty)?, Decimal::ZERO);
    assert_eq!(selection.take(Some("Lot B"), qty)?, Decimal::from(2));
    Ok(())
}

#[test]
fn partial_restated_costs_preserve_every_currency_unit_in_both_directions() -> Result<()> {
    for total in [-101, 101] {
        let mut delta = part(7, 3, total);
        let billed = delta.take(Decimal::ONE, Decimal::ONE)?;
        assert_eq!(billed.value, Decimal::from(total.signum() * 34));
        let remaining = delta.take(Decimal::from(2), Decimal::ONE)?;
        assert_eq!(billed.value + remaining.value, Decimal::from(total));
        assert_eq!(delta.value, Decimal::ZERO);
        assert_eq!(delta.qty, Decimal::ZERO);
    }
    Ok(())
}
