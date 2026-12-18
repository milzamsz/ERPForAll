// SPDX-License-Identifier: MIT OR Apache-2.0
#![allow(clippy::unwrap_used, reason = "test assertions")]
use super::*;

fn party(partner: i64, company: Option<i64>, percentage: u32) -> Owner {
    Owner {
        partner,
        company,
        share: Decimal::from(percentage),
        withholding: Decimal::ZERO,
    }
}

#[test]
fn five_owners_and_five_subsidiaries_do_not_double_count_group_income() {
    let holding = vec![
        party(11, None, 35),
        party(12, None, 25),
        party(13, None, 20),
        party(14, None, 15),
        party(15, None, 5),
    ];
    let mut receipts = Decimal::ZERO;
    let mut totals = BTreeMap::<i64, Decimal>::new();
    let step = Increment::unit();
    for issuer in 2..=6 {
        let shares = if issuer < 5 {
            vec![party(10, Some(1), 100)]
        } else {
            vec![party(10, Some(1), 70), party(100 + issuer, None, 30)]
        };
        let amount = Decimal::from(100_000);
        let direct = allocate(&shares, amount, &step).unwrap();
        assert!(
            direct
                .iter()
                .all(|part| part.owner.partner == 10 || part.owner.partner == 100 + issuer)
        );
        receipts += direct
            .iter()
            .find(|p| p.owner.company == Some(1))
            .unwrap()
            .gross;
        let network = Network::from([(issuer, shares), (1, holding.clone())]);
        for (owner, (_, share)) in interests(&network, issuer, amount, &step).unwrap() {
            *totals.entry(owner).or_default() += share;
        }
    }
    assert_eq!(receipts, Decimal::from(440_000));
    assert_eq!(totals[&11], Decimal::from(154_000));
    assert_eq!(totals[&15], Decimal::from(22_000));
    assert_eq!(totals[&105] + totals[&106], Decimal::from(60_000));
    assert_eq!(
        totals.values().copied().sum::<Decimal>(),
        Decimal::from(500_000)
    );
    assert!(!totals.contains_key(&10));
}

#[test]
fn shared_ancestors_and_multiple_paths_are_aggregated_once() {
    let graph = Network::from([
        (1, vec![party(2, Some(2), 40), party(3, Some(3), 60)]),
        (2, vec![party(3, Some(3), 50), party(4, None, 50)]),
        (3, vec![party(4, None, 25), party(5, None, 75)]),
    ]);
    let result = interests(&graph, 1, Decimal::from(200), &Increment::unit()).unwrap();
    assert_eq!(result[&4], (Decimal::from(40), Decimal::from(80)));
    assert_eq!(result[&5], (Decimal::from(60), Decimal::from(120)));
}

#[test]
fn currency_ticks_conserve_even_tiny_dividends_and_ties_are_stable() {
    let mut rows = vec![party(9, None, 50), party(5, None, 50)];
    rows[0].withholding = Decimal::from(10);
    let step = Increment::new(Decimal::new(5, 2)).unwrap();
    for _ in 0..2 {
        let result = allocate(&rows, Decimal::new(105, 2), &step).unwrap();
        assert_eq!(result[0].owner.partner, 5);
        assert_eq!(result[0].gross, Decimal::new(55, 2));
        assert_eq!(result[1].tax, Decimal::new(5, 2));
        let tiny = allocate(&rows, Decimal::new(5, 2), &step).unwrap();
        assert_eq!(tiny[0].gross, Decimal::new(5, 2));
        assert_eq!(tiny[1].gross, Decimal::ZERO);
        rows.reverse();
    }
    assert!(allocate(&rows, Decimal::new(104, 2), &step).is_err());
}

#[test]
fn reject_incomplete_duplicate_and_circular_ownership() {
    let step = Increment::unit();
    for rows in [
        vec![],
        vec![party(1, None, 99)],
        vec![party(2, None, 50), party(2, None, 50)],
        vec![party(2, None, 60), party(3, None, 41)],
    ] {
        assert!(allocate(&rows, Decimal::ONE, &step).is_err());
    }
    let mut chain = Network::from([(1, vec![party(2, Some(2), 100)])]);
    assert!(interests(&chain, 1, Decimal::ONE, &step).is_err());
    chain.insert(2, vec![party(1, Some(1), 100)]);
    assert!(interests(&chain, 1, Decimal::ONE, &step).is_err());
}
