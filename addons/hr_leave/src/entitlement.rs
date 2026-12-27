// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::schedule::{days, db, minutes};
use erp_sdk::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
struct Grant {
    first: Date,
    last: Option<Date>,
    minutes: i64,
    monthly: bool,
    carry: i64,
}

/// Minutes used on a day. A collective day is imposed by the company, so it may run ahead of the
/// allocation. Personal leave may not.
#[derive(Clone, Copy)]
struct Charge {
    day: Date,
    minutes: i64,
    collective: bool,
}

/// The days on which approved or requested leave is not covered, with the minutes that are missing.
pub(crate) type Shortages = BTreeMap<Date, i64>;

struct Balance {
    minutes: i64,
    short: Shortages,
}

/// Dated lots retain their expiry and annual carry limit. Spend the earliest expiring
/// lot first. Monthly grants vest on each month's first day, independently of a worker.
/// Leave that no lot covers becomes a debt, which the next vesting repays before it adds a lot.
fn balance(grants: &[Grant], charges: &[Charge], at: Date) -> Result<Balance> {
    let mut events: BTreeMap<Date, Vec<usize>> = BTreeMap::new();
    for (index, g) in grants.iter().enumerate() {
        if g.first > at {
            continue;
        }
        let mut date = g.first;
        while date <= at && g.last.is_none_or(|last| date <= last) {
            events.entry(date).or_default().push(index);
            if !g.monthly {
                break;
            }
            let (year, month, _) = date.ymd();
            date = Date::from_ymd(year + i32::from(month == 12), month % 12 + 1, 1)
                .ok_or_else(|| Error::validation("Allocation date is out of range."))?;
        }
    }
    let mut spending = BTreeMap::new();
    for charge in charges.iter().filter(|c| c.day <= at) {
        *spending
            .entry((charge.day, !charge.collective))
            .or_insert(0i64) += charge.minutes;
        events.entry(charge.day).or_default();
    }
    let mut lots = vec![0i64; grants.len()];
    let mut order = (0..grants.len()).collect::<Vec<_>>();
    order.sort_by_key(|&i| (grants[i].last.is_none(), grants[i].last, grants[i].first, i));
    let mut debt = 0;
    let mut short = Shortages::new();
    for (date, vesting) in events {
        for i in vesting {
            let grant = &grants[i];
            if grant.monthly && date.ymd().1 == 1 && date > grant.first {
                lots[i] = lots[i].min(grant.carry);
            }
            let repaid = debt.min(grant.minutes);
            debt -= repaid;
            lots[i] += grant.minutes - repaid;
        }
        for personal in [false, true] {
            let mut due = spending.get(&(date, personal)).copied().unwrap_or(0);
            for &i in &order {
                if due == 0 {
                    break;
                }
                if grants[i].last.is_some_and(|last| date > last) {
                    continue;
                }
                let used = due.min(lots[i]);
                lots[i] -= used;
                due -= used;
            }
            debt += due;
            if personal && due > 0 {
                short.insert(date, debt);
            }
        }
    }
    let valid: i64 = lots
        .into_iter()
        .zip(grants)
        .filter(|(_, g)| g.last.is_none_or(|last| last >= at))
        .map(|(n, _)| n)
        .sum();
    Ok(Balance {
        minutes: valid - debt,
        short,
    })
}

/// Refuse a change that adds a shortage. A shortage that was there before, for example because a
/// collective day was imported after the approval, does not block unrelated requests.
pub(crate) fn refuse_shortage(before: &Shortages, after: &Shortages) -> Result<()> {
    match after
        .iter()
        .find(|(day, short)| before.get(day).is_none_or(|known| known < short))
    {
        None => Ok(()),
        Some((day, short)) => Err(Error::validation(format!(
            "The leave balance is short by {short} minutes on {day}. Ask HR to check the allocation."
        ))),
    }
}

/// The grants and the charges of an employee through `at`, or through the last approved day when
/// `approved` asks for it, together with that horizon. Holiday debits replace the personal debit
/// on that civil day even when the holiday was added after the request.
async fn ledger(
    tx: &mut Transaction,
    employee: i64,
    company: i64,
    kind: i64,
    at: Date,
    approved: bool,
) -> Result<(Vec<Grant>, Vec<Charge>, Date)> {
    // The projection reads SQL and must see what this transaction wrote.
    tx.flush().await?;
    let rows = tx.query(
        "SELECT start_on, end_on, minutes::bigint, frequency='monthly', COALESCE(carry_minutes,0)::bigint
           FROM hr_leave_allocation
          WHERE employee_id=$1 AND company_id=$2 AND type_id=$3 ORDER BY end_on,start_on,id",
        &[&employee, &company, &kind],
    ).await?;
    let mut grants = Vec::new();
    for r in rows {
        grants.push(Grant {
            first: r.try_get(0).map_err(db)?,
            last: r.try_get(1).map_err(db)?,
            minutes: r.try_get(2).map_err(db)?,
            monthly: r.try_get(3).map_err(db)?,
            carry: r.try_get(4).map_err(db)?,
        });
    }
    // Collective days that passed before a change of schedule or location keep their minutes.
    let mut taken = BTreeMap::new();
    for r in tx
        .query(
            "SELECT h.day,h.type_id::bigint,c.minutes::bigint FROM hr_leave_collective_debit c
               JOIN hr_leave_holiday h ON h.id=c.holiday_id
              WHERE c.employee_id=$1 AND h.company_id=$2 ORDER BY c.minutes",
            &[&employee, &company],
        )
        .await?
    {
        let day: Date = r.try_get(0).map_err(db)?;
        let kind: Option<i64> = r.try_get(1).map_err(db)?;
        let used: i64 = r.try_get(2).map_err(db)?;
        taken.insert(day, (kind, used));
    }
    let rows = tx
        .query(
            "SELECT s.day, sum(extract(epoch FROM s.end_at-s.start_at)/60)::bigint, false
           FROM hr_leave_slot s
           JOIN hr_leave_request r ON r.id=s.request_id
           JOIN hr_employee e ON e.id=r.employee_id
          WHERE r.employee_id=$1 AND r.company_id=$2 AND r.type_id=$3 AND r.state='approved'
            AND NOT EXISTS (SELECT FROM hr_leave_holiday h
                              LEFT JOIN hr_leave_collective_debit c ON c.holiday_id=h.id AND c.employee_id=$1
                             WHERE h.company_id=$2 AND h.day=s.day
                               AND CASE WHEN c.id IS NULL THEN h.location_id IS NULL OR h.location_id=e.work_location_id
                                        ELSE c.minutes>0 END)
          GROUP BY s.day
          UNION ALL
         SELECT d.day,sum(d.minutes)::bigint,true FROM hr_leave_history_debit d
           JOIN hr_leave_history_request r ON r.id=d.request_id
          WHERE r.employee_id=$1 AND r.company_id=$2 AND r.type_id=$3 AND r.activation_id IS NOT NULL
          GROUP BY d.day",
            &[&employee, &company, &kind],
        )
        .await?;
    let mut charges = Vec::with_capacity(rows.len());
    let mut historical_days = BTreeSet::new();
    for r in rows {
        let day = r.try_get(0).map_err(db)?;
        if r.try_get::<_, bool>(2).map_err(db)? {
            historical_days.insert(day);
        }
        charges.push(Charge {
            day,
            minutes: r.try_get(1).map_err(db)?,
            collective: false,
        });
    }
    let horizon = if approved {
        charges.iter().map(|c| c.day).max().unwrap_or(at).max(at)
    } else {
        at
    };
    if let Some(first) = grants
        .iter()
        .map(|g| g.first)
        .min()
        .filter(|d| *d <= horizon)
    {
        let mut collective: BTreeMap<Date, (Option<i64>, i64)> =
            days(tx, employee, company, first, horizon, 0, 1440, true)
                .await?
                .into_iter()
                .map(|day| (day.date, (day.debit, minutes(&day.work))))
                .collect();
        collective.extend(taken.into_iter().filter(|(day, _)| *day <= horizon));
        for (day, (debit, minutes)) in collective {
            if debit == Some(kind)
                && !historical_days.contains(&day)
                && grants
                    .iter()
                    .any(|g| g.first <= day && g.last.is_none_or(|last| day <= last))
            {
                charges.push(Charge {
                    day,
                    minutes,
                    collective: true,
                });
            }
        }
    }
    Ok((grants, charges, horizon))
}

/// The balance at the end of `at`, negative while collective leave runs ahead of the allocation.
/// `new` charges are refused when they, or leave approved for a later day, are not covered.
pub(crate) async fn projected(
    tx: &mut Transaction,
    employee: i64,
    company: i64,
    kind: i64,
    at: Date,
    new: &[(Date, i64)],
) -> Result<i64> {
    let (grants, mut charges, horizon) =
        ledger(tx, employee, company, kind, at, !new.is_empty()).await?;
    if !new.is_empty() {
        let before = balance(&grants, &charges, horizon)?.short;
        charges.extend(new.iter().map(|&(day, minutes)| Charge {
            day,
            minutes,
            collective: false,
        }));
        refuse_shortage(&before, &balance(&grants, &charges, horizon)?.short)?;
    }
    Ok(balance(&grants, &charges, at)?.minutes)
}

/// The approved leave without cover, from the first grant through the last approved day.
pub(crate) async fn shortages(
    tx: &mut Transaction,
    employee: i64,
    company: i64,
    kind: i64,
    at: Date,
) -> Result<Shortages> {
    let (grants, charges, horizon) = ledger(tx, employee, company, kind, at, true).await?;
    Ok(balance(&grants, &charges, horizon)?.short)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test fixtures")]
mod tests {
    use super::*;
    fn date(s: &str) -> Date {
        Date::parse_odoo(s).unwrap()
    }
    fn used(day: &str, minutes: i64, collective: bool) -> Charge {
        Charge {
            day: date(day),
            minutes,
            collective,
        }
    }
    #[test]
    fn collective_leave_ahead_of_the_accrual_is_repaid_by_later_grants() {
        let accrual = [Grant {
            first: date("2027-01-01"),
            last: None,
            minutes: 480,
            monthly: true,
            carry: 0,
        }];
        let mut charges = [
            "2027-02-05",
            "2027-03-09",
            "2027-03-12",
            "2027-03-15",
            "2027-03-25",
            "2027-05-18",
            "2027-05-19",
            "2027-12-24",
        ]
        .map(|day| used(day, 480, true))
        .to_vec();
        for (day, expected) in [
            ("2027-03-14", 0),
            ("2027-03-15", -480),
            ("2027-03-25", -960),
            ("2027-04-01", -480),
            ("2027-05-01", 0),
            ("2027-12-31", 1920),
        ] {
            let result = balance(&accrual, &charges, date(day)).unwrap();
            assert_eq!(result.minutes, expected, "{day}");
            assert!(result.short.is_empty(), "{day}");
        }
        // Personal leave needs cover. The message counts the debt that has to be repaid first.
        charges.push(used("2027-03-16", 240, false));
        let short = balance(&accrual, &charges, date("2027-12-31"))
            .unwrap()
            .short;
        assert_eq!(short, Shortages::from([(date("2027-03-16"), 720)]));
        assert_eq!(
            refuse_shortage(&Shortages::new(), &short)
                .unwrap_err()
                .message(),
            "The leave balance is short by 720 minutes on 2027-03-16. Ask HR to check the allocation."
        );
        refuse_shortage(&short, &short).unwrap();
    }
    #[test]
    fn a_debt_outlives_the_year_and_the_grant_that_ran_short() {
        let year = |first: &str, last: &str| Grant {
            first: date(first),
            last: Some(date(last)),
            minutes: 480,
            monthly: false,
            carry: 0,
        };
        let grants = [
            year("2027-01-01", "2027-12-31"),
            year("2028-01-01", "2028-12-31"),
        ];
        let charges = [used("2027-03-09", 480, true), used("2027-12-24", 240, true)];
        for (day, expected) in [("2027-12-31", -240), ("2028-01-01", 240), ("2029-01-01", 0)] {
            assert_eq!(
                balance(&grants, &charges, date(day)).unwrap().minutes,
                expected,
                "{day}"
            );
        }
    }
    #[test]
    fn monthly_entitlement_carries_only_unused_minutes_up_to_limit() {
        let a = Grant {
            first: date("2026-11-01"),
            last: Some(date("2027-04-30")),
            minutes: 480,
            monthly: true,
            carry: 240,
        };
        let charges = [used("2026-12-02", 360, false)];
        let january = balance(&[a], &charges, date("2027-01-01")).unwrap();
        assert_eq!(january.minutes, 720);
    }
    #[test]
    fn expiring_grant_is_consumed_before_longer_grant() {
        let first = date("2026-01-01");
        let a = Grant {
            first,
            last: Some(date("2026-05-31")),
            minutes: 300,
            monthly: false,
            carry: 0,
        };
        let b = Grant {
            first,
            last: Some(date("2026-12-31")),
            minutes: 480,
            monthly: false,
            carry: 0,
        };
        assert_eq!(
            balance(
                &[b, a],
                &[used("2026-02-02", 240, false)],
                date("2026-06-01")
            )
            .unwrap()
            .minutes,
            480
        );
    }
}
