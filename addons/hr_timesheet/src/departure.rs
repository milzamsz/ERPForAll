// SPDX-License-Identifier: MIT OR Apache-2.0
//! Registering a departure names the weeks that nobody approved yet.
use crate::week::invalid;
use erp_sdk::prelude::*;

erp_sdk::model_ref!(Departure = "hr.departure.wizard");

#[extend(Departure, addon = "hr_timesheet", kind = "transient")]
struct OpenWeeks {}

#[methods(Departure, addon = "hr_timesheet")]
impl OpenWeeks {
    #[method(override)]
    async fn action_register_departure(
        this: &RecordSet<Departure>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<Value> {
        let action: Value = sup.call(tx, this.as_records(), ()).await?;
        let employee = this.as_records().related(tx, "employee_id").await?.int()?;
        tx.flush().await?;
        let weeks: Option<String> = tx
            .query(
                "SELECT string_agg(w.week_start::text, ', ' ORDER BY w.week_start)
                 FROM hr_timesheet_week w WHERE w.employee_id=$1 AND w.state<>'approved'
                   AND EXISTS(SELECT FROM hr_timesheet_entry e WHERE e.week_id=w.id)",
                &[&employee],
            )
            .await?
            .first()
            .ok_or_else(invalid)?
            .try_get(0)
            .map_err(|_| invalid())?;
        let (Some(weeks), Value::Map(notice)) = (weeks, &action) else {
            return Ok(action);
        };
        let Some(Value::Map(params)) = notice.get("params") else {
            return Ok(action);
        };
        let Some(Value::Str(message)) = params.get("message") else {
            return Ok(action);
        };
        let message = format!(
            "{message} Timesheet weeks to approve: {weeks}. The reviewer approves a week that the \
             employee can no longer submit."
        );
        let mut params = params.as_ref().clone();
        params.insert("message".into(), Value::str(message));
        let mut notice = notice.as_ref().clone();
        notice.insert("params".into(), Value::Map(Arc::new(params)));
        Ok(Value::Map(Arc::new(notice)))
    }
}
