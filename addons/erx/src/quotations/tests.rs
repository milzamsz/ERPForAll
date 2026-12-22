// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

fn quotation() -> Quotation {
    Quotation {
        id: 42,
        name: "Contoh".into(),
        expiry: Date::from_ymd(2032, 3, 2).unwrap(),
        revision: "first".into(),
        receipt: None,
        private_receipt: false,
        task: None,
    }
}

#[test]
fn seven_local_dates_include_leap_day_and_expiry() {
    let window = Window {
        company: 3,
        today: Date::from_ymd(2032, 2, 25).unwrap(),
    };
    let quote = quotation();
    assert_eq!(window.through(), quote.expiry);
    assert_eq!(quote.priority(window.today), "upcoming");
    assert_eq!(quote.priority(window.through()), "today");
    assert_eq!(quote.deadline(window.today), window.today);
}

#[test]
fn completion_only_covers_the_current_expiration_window() {
    let mut quote = quotation();
    let first = Date::from_days(quote.expiry.days() - 6);
    let previous = Task {
        id: 11,
        due: first,
        active: false,
        done: Some(Date::from_days(first.days() - 1)),
    };
    quote.consider(previous);
    quote.consider(Task {
        done: None,
        ..previous
    });
    assert_eq!(quote.status(), "ready");
    assert!(quote.validate_review("first").is_ok());
    quote.consider(Task {
        done: Some(first),
        ..previous
    });
    assert_eq!(quote.status(), "completed");
    assert!(quote.validate_review("first").is_err());
}

#[test]
fn earliest_pending_manual_activity_takes_precedence_and_blocks_execution() {
    let mut quote = quotation();
    let later = Task {
        id: 11,
        due: quote.expiry,
        active: true,
        done: None,
    };
    let earlier = Date::from_days(quote.expiry.days() - 1);
    quote.consider(later);
    quote.consider(Task {
        id: 12,
        due: earlier,
        ..later
    });
    quote.consider(Task {
        id: 13,
        active: false,
        done: Some(earlier),
        ..later
    });
    assert_eq!(quote.status(), "scheduled");
    assert_eq!(quote.deadline(quote.expiry), earlier);
    assert!(quote.validate_review("first").is_err());
}

#[test]
fn the_receipt_identifies_a_completion_on_the_previous_utc_date() {
    let mut quote = quotation();
    let deadline = Date::from_days(quote.expiry.days() - 6);
    quote.receipt = Some(Receipt {
        id: 7,
        activity: 11,
        revision: "first".into(),
        deadline,
    });
    quote.consider(Task {
        id: 11,
        due: deadline,
        active: false,
        done: Some(Date::from_days(deadline.days() - 1)),
    });
    assert_eq!(quote.status(), "completed");
}

#[test]
fn a_deleted_activity_allows_only_the_original_receipt_replay() {
    let mut quote = quotation();
    let deadline = Date::from_days(quote.expiry.days() - 1);
    quote.receipt = Some(Receipt {
        id: 7,
        activity: 11,
        revision: "first".into(),
        deadline,
    });
    assert_eq!(quote.status(), "recorded");
    assert_eq!(quote.deadline(quote.expiry), deadline);
    assert!(quote.validate_review("first").is_ok());
    quote.revision = "changed".into();
    assert!(quote.validate_review("first").is_err());
    assert!(quote.validate_review("changed").is_err());
}
