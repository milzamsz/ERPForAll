// SPDX-License-Identifier: MIT OR Apache-2.0
//! Collective leave is charged with the schedule and location of its day. The employee record
//! holds only the present ones, so the days that already passed are written down before they change.
use crate::schedule::{Day, days, minutes, today};
use erp_sdk::{ErrorKind, prelude::*};
use std::collections::BTreeMap;

/// The day and the leave type stay on the holiday, so a corrected holiday still counts here.
#[model(name = "hr.leave.collective.debit", description = "Collective Leave Taken", company_access = parent(edge = "employee_id"), rec_name = "holiday_id", unique_indexes=[("_unique_employee_holiday","(employee_id,holiday_id)","This collective leave is already recorded for the employee.")])]
struct CollectiveDebit {
    #[field(
        many2one,
        comodel = "hr.employee",
        ondelete = "cascade",
        required,
        string = "Employee"
    )]
    employee_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.leave.holiday",
        ondelete = "cascade",
        required,
        index,
        string = "Collective leave"
    )]
    holiday_id: Option<RecId>,
    #[field(integer, required, string = "Minutes taken")]
    minutes: i32,
}

/// The collective days that passed, or nothing when no working time is known for them.
async fn passed(
    tx: &mut Transaction,
    env: &Env,
    employee: i64,
    company: i64,
) -> Result<Option<Vec<Day>>> {
    let yesterday = Date::from_days(today(tx, env, company).await?.days() - 1);
    let first = Date::from_days(0);
    match days(tx, employee, company, first, yesterday, 0, 1440, true).await {
        Ok(days) => Ok(Some(days)),
        Err(error) if error.kind() == ErrorKind::Validation => Ok(None),
        Err(error) => Err(error),
    }
}

erp_sdk::model_ref!(Employee = "hr.employee");
#[extend(Employee, addon = "hr_leave")]
struct EmployeeCollectiveLeave {}
#[methods(Employee, addon = "hr_leave")]
impl Employee {
    #[method(override)]
    async fn write(
        this: &RecordSet<Employee>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let employees = this.as_records();
        let saved = employees.rec_ids().iter().all(|id| !id.is_new());
        if !saved || !(vals.contains("work_schedule_id") || vals.contains("work_location_id")) {
            return sup.call(tx, employees, (vals,)).await;
        }
        let mut before = Vec::new();
        for employee in employees.iter() {
            if let Cell::Id(company) = employee.cell(tx, "company_id").await? {
                let id = employee.int()?;
                if let Some(taken) = passed(tx, this.env(), id, company).await? {
                    before.push((id, company, taken));
                }
            }
        }
        let _: () = sup.call(tx, employees, (vals,)).await?;
        for (employee, company, taken) in before {
            let mut debits: BTreeMap<i64, i32> = BTreeMap::new();
            // A closure of the new location did not apply to the employee when it passed.
            for day in passed(tx, this.env(), employee, company)
                .await?
                .unwrap_or_default()
            {
                debits.extend(day.holiday_id.map(|holiday| (holiday, 0)));
            }
            for day in taken {
                let used = i32::try_from(minutes(&day.work)).map_err(crate::schedule::db)?;
                debits.extend(day.holiday_id.map(|holiday| (holiday, used)));
            }
            let (holidays, used): (Vec<i64>, Vec<i32>) = debits.into_iter().unzip();
            tx.execute(
                "INSERT INTO hr_leave_collective_debit
                    (employee_id,holiday_id,minutes,create_uid,write_uid,create_date,write_date)
                 SELECT $1::bigint,d.holiday,d.used,$4::bigint,$4::bigint,now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC'
                   FROM unnest($2::bigint[],$3::integer[]) d(holiday,used)
                  ORDER BY d.holiday ON CONFLICT (employee_id,holiday_id) DO NOTHING",
                &[&employee, &holidays, &used, &this.env().uid()],
            )
            .await?;
        }
        Ok(())
    }
}
