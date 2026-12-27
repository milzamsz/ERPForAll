// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{Event, companies, company, meetings::timestamp, output};
use erp_sdk::{
    prelude::*,
    serde_json::{Value as Json, json},
};

fn applies_to(block: &Json, users: &[i64]) -> bool {
    block["user_id"]
        .as_i64()
        .is_some_and(|u| users.contains(&u))
        || (block["employee_id"].is_null() && block["location_id"].is_null())
        || block["affected_user_ids"]
            .as_array()
            .is_some_and(|members| {
                members
                    .iter()
                    .filter_map(Json::as_i64)
                    .any(|u| users.contains(&u))
            })
}

/// The Leave bridge requests neighboring civil days to cover all time zones. Keep
/// its response within the caller's actual UTC window before returning it to a client.
fn block_overlaps(block: &Json, start: DateTime, end: DateTime) -> Result<bool> {
    fn instant(block: &Json, key: &str) -> Result<DateTime> {
        let raw = block[key]
            .as_str()
            .and_then(|s| s.strip_suffix('Z'))
            .ok_or_else(|| {
                Error::invariant("The calendar layer returned an invalid UTC interval.")
            })?;
        timestamp(&raw.replace('T', " "))
    }
    let (a, b) = (instant(block, "start")?, instant(block, "end")?);
    Ok(a < end && b > start)
}

#[methods(Event, addon = "calendar")]
impl Event {
    #[method]
    async fn _absence_layer(
        _this: &RecordSet<Event>,
        _tx: &mut Transaction,
        _start: String,
        _end: String,
    ) -> Result<Value> {
        Ok(output(json!([])))
    }

    #[method]
    #[rpc(effect=read,model)]
    async fn agenda(
        this: &RecordSet<Event>,
        tx: &mut Transaction,
        start: String,
        end: String,
        team: bool,
    ) -> Result<Value> {
        let selected = companies(tx, this.env()).await?;
        let first = timestamp(&start)?;
        let last = timestamp(&end)?;
        if last <= first || last.micros() - first.micros() > 93 * 86_400_000_000 {
            return Err(Error::validation("Choose a period of at most 93 days."));
        }
        let admin = tx.has_group(this.env(), "base.group_system").await?;
        let rows = tx
            .query(
                include_str!("agenda.sql"),
                &[
                    &selected[0],
                    &this.env().uid(),
                    &start,
                    &end,
                    &team,
                    &selected,
                    &admin,
                ],
            )
            .await?;
        let truncated = rows.len() > 1000;
        let meetings = rows
            .into_iter()
            .take(1000)
            .map(|r| {
                r.try_get(0)
                    .map_err(|_| Error::invariant("Invalid calendar result."))
            })
            .collect::<Result<Vec<Json>>>()?;
        let absences: Value = this
            .as_records()
            .call(
                tx,
                "_absence_layer",
                (
                    DateTime::from_micros(first.micros() - 86_400_000_000)
                        .date()
                        .to_string(),
                    DateTime::from_micros(last.micros() + 86_399_999_999)
                        .date()
                        .to_string(),
                ),
            )
            .await?;
        let Value::Json(blocks) = absences else {
            return Err(Error::invariant("Invalid calendar absence layer."));
        };
        let mut visible = Vec::new();
        for b in blocks
            .as_array()
            .ok_or_else(|| Error::invariant("Invalid calendar absence layer."))?
        {
            if (team || applies_to(b, &[this.env().uid()])) && block_overlaps(b, first, last)? {
                visible.push(b);
            }
        }
        Ok(output(
            json!({"meetings":meetings,"absences":visible,"truncated":truncated}),
        ))
    }
    #[method]
    #[rpc(effect=read,model)]
    async fn people(this: &RecordSet<Event>, tx: &mut Transaction, query: String) -> Result<Value> {
        let c = company(tx, this.env()).await?;
        if query.len() > 200 {
            return Err(Error::validation("Search by a shorter name."));
        }
        let rows=tx.query("SELECT jsonb_build_object('id',u.id,'name',u.name) FROM res_users u JOIN res_company_users_rel r ON r.user_id=u.id AND r.cid=$1 WHERE u.active AND NOT u.share AND strpos(lower(u.name),lower($2))>0 ORDER BY u.name,u.id LIMIT 50",&[&c,&query]).await?;
        Ok(output(Json::Array(
            rows.into_iter()
                .map(|r| {
                    r.try_get(0)
                        .map_err(|_| Error::invariant("Invalid calendar member."))
                })
                .collect::<Result<_>>()?,
        )))
    }

    #[method]
    #[rpc(effect=read,model)]
    async fn availability(
        this: &RecordSet<Event>,
        tx: &mut Transaction,
        start: String,
        end: String,
        users: Vec<i64>,
    ) -> Result<Value> {
        let selected = companies(tx, this.env()).await?;
        let first = timestamp(&start)?;
        let last = timestamp(&end)?;
        let users = users
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        if users.is_empty()
            || users.len() > 100
            || last <= first
            || last.micros() - first.micros() > 8 * 86_400_000_000
        {
            return Err(Error::validation(
                "Choose up to 100 colleagues and a period within one week.",
            ));
        }
        let allowed=tx.query("SELECT count(*) FROM res_users u JOIN res_company_users_rel c ON c.user_id=u.id AND c.cid=$1 WHERE u.id=ANY($2::bigint[]) AND u.active AND NOT u.share",&[&selected[0],&users]).await?;
        if allowed[0].get::<_, i64>(0) != users.len() as i64 {
            return Err(Error::access("Select colleagues in the active company."));
        }
        let rows=tx.query("SELECT DISTINCT jsonb_build_object('start',to_char(e.start_at,'YYYY-MM-DD HH24:MI:SS'),'end',to_char(e.end_at,'YYYY-MM-DD HH24:MI:SS'))
          FROM calendar_event e WHERE e.company_id=ANY($1::bigint[]) AND e.cancelled IS NOT TRUE AND e.start_at<$4::text::timestamp AND e.end_at>$3::text::timestamp
          AND (e.owner_id=ANY($2::bigint[]) OR EXISTS(SELECT 1 FROM calendar_invitation i WHERE i.event_id=e.id AND i.user_id=ANY($2::bigint[]) AND i.response<>'declined')) LIMIT 5001",
          &[&selected,&users,&start,&end]).await?;
        if rows.len() > 5000 {
            return Err(Error::validation(
                "Choose fewer colleagues or a shorter period.",
            ));
        }
        let mut result = rows
            .into_iter()
            .map(|r| {
                r.try_get(0)
                    .map_err(|_| Error::invariant("Invalid busy interval."))
            })
            .collect::<Result<Vec<Json>>>()?;
        let layer: Value = this
            .as_records()
            .call(
                tx,
                "_absence_layer",
                (
                    DateTime::from_micros(first.micros() - 86_400_000_000)
                        .date()
                        .to_string(),
                    DateTime::from_micros(last.micros() + 86_399_999_999)
                        .date()
                        .to_string(),
                ),
            )
            .await?;
        let Value::Json(blocks) = layer else {
            return Err(Error::invariant("Invalid time off projection."));
        };
        for b in blocks
            .as_array()
            .ok_or_else(|| Error::invariant("Invalid time off projection."))?
        {
            if applies_to(b, &users) && block_overlaps(b, first, last)? {
                result.push(json!({"start":b["start"],"end":b["end"]}));
            }
        }
        Ok(output(Json::Array(result)))
    }

    #[method]
    #[rpc(effect=read,model)]
    async fn my_alerts(this: &RecordSet<Event>, tx: &mut Transaction) -> Result<Value> {
        let selected = companies(tx, this.env()).await?;
        let now = tx.now().unwrap_or_else(DateTime::now);
        let rows = tx
            .query(
                include_str!("alerts.sql"),
                &[&selected, &this.env().uid(), &now],
            )
            .await?;
        let (mut invitations, mut reminders, mut cancellations) =
            (Vec::<Json>::new(), Vec::<Json>::new(), Vec::<Json>::new());
        let mut truncated = false;
        for row in rows {
            let list = match row.get::<_, &str>(0) {
                "reminder" => &mut reminders,
                "invitation" => &mut invitations,
                "cancellation" => &mut cancellations,
                _ => return Err(Error::invariant("Unknown calendar alert.")),
            };
            if list.len() < 50 {
                list.push(
                    row.try_get(1)
                        .map_err(|_| Error::invariant("Invalid calendar alert."))?,
                );
            } else {
                truncated = true;
            }
        }
        Ok(output(
            json!({"company_id":selected[0],"reminders":reminders,"invitations":invitations,"cancellations":cancellations,"truncated":truncated}),
        ))
    }

    #[method]
    #[rpc(effect=read,model)]
    async fn sync_identity(this: &RecordSet<Event>, tx: &mut Transaction) -> Result<Value> {
        let company_id = company(tx, this.env()).await?;
        Ok(output(
            json!({"company_id":company_id,"user_id":this.env().uid()}),
        ))
    }

    // Same user and company as the interactive agenda. Each account's connector
    // only sees meetings deliberately assigned to that provider.
    #[method]
    #[rpc(effect=read,model)]
    async fn sync_page(
        this: &RecordSet<Event>,
        tx: &mut Transaction,
        provider: String,
        after_id: i64,
    ) -> Result<Value> {
        let c = company(tx, this.env()).await?;
        if !matches!(provider.as_str(), "google" | "microsoft") || after_id < 0 {
            return Err(Error::validation(
                "Invalid calendar synchronization request.",
            ));
        }
        let rows=tx.query("SELECT jsonb_build_object('id',e.id,'revision',e.revision,'cancelled',e.cancelled,
           'key',e.series_key,'occurrence',e.occurrence,'name',e.name,'location',coalesce(e.location,''),'description',coalesce(e.description,''),
           'start',to_char(e.start_at,'YYYY-MM-DD HH24:MI:SS'),'end',to_char(e.end_at,'YYYY-MM-DD HH24:MI:SS'),'zone',e.tz,
           'external_invitation',e.external_invitation,'private',e.private,'all_day',e.all_day,'reminder',e.reminder_minutes,'guests',coalesce(e.guests,''),
           'attendees',coalesce((SELECT jsonb_agg(jsonb_build_object('id',u.id,'email',u.email,'response',i.response) ORDER BY u.id)
            FROM calendar_invitation i JOIN res_users u ON u.id=i.user_id WHERE i.event_id=e.id),'[]'::jsonb))
           FROM calendar_event e WHERE e.owner_id=$1 AND e.company_id=$2 AND e.destination=$3 AND e.id>$4 ORDER BY e.id LIMIT 200",
           &[&this.env().uid(),&c,&provider,&after_id]).await?;
        Ok(output(Json::Array(
            rows.into_iter()
                .map(|r| {
                    r.try_get(0)
                        .map_err(|_| Error::invariant("Invalid calendar synchronization result."))
                })
                .collect::<Result<_>>()?,
        )))
    }
}
