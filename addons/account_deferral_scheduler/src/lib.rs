// SPDX-License-Identifier: MIT OR Apache-2.0
//! Automatic posting of due recognition periods. An hourly job, run as the Deferral Scheduler
//! user this addon ships, posts the planned periods that are due in the companies that opted in
//! (`res.company.deferral_auto_post`). It posts through the action behind the schedule's button,
//! under the scheduler's own accounting rights; opting a company in makes it one of the
//! scheduler's companies. Accounting needs none of this: without the addon every period is
//! posted by hand.

use std::time::Duration;

use erp_addon_account::recurring::{AccountRecurringEntry, is_posting_refusal};
use erp_addon_base::ResCompany;
use erp_sdk::ErrorKind;
use erp_sdk::jobs::{HandlerRef, JobKindDecl, JobKindRequirement, Schedule, StepArgs, StepOutcome};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use erp_sdk::settings::ParameterDecl;

erp_sdk::addon!(
    name = "account_deferral_scheduler",
    depends = ["base", "account"]
);

const KIND: &str = "account_deferral_scheduler.post_due";
/// The internal user the job runs as (`data/res.users.csv`).
const WORKER: &str = "account_deferral_scheduler.user_scheduler";
/// Most periods the job posts in one step, each step being one transaction.
pub const POST_BATCH: &str = "account_deferral_scheduler.post_batch";
/// Longest refusal kept on a schedule.
const ERROR_CHARS: usize = 2000;

erp_sdk::jobs::register_job_kind!(
    POST_DUE,
    JobKindDecl::new(
        "account_deferral_scheduler",
        KIND,
        HandlerRef::Step {
            model: "account.recurring.entry",
            method: "_post_due"
        }
    )
    .schedule(Schedule::every(Duration::from_secs(3600), WORKER))
);

/// Keeps the worker linked into each binary that runs accounting jobs.
pub fn job_kinds() -> &'static [JobKindRequirement] {
    std::hint::black_box(&POST_DUE);
    &REQUIRED
}

const REQUIRED: [JobKindRequirement; 1] = [JobKindRequirement::new(
    KIND,
    "erp-addon-account-deferral-scheduler",
)];

fn parameters() -> Result<Vec<ParameterDecl>> {
    Ok(vec![ParameterDecl::integer(
        POST_BATCH,
        "Deferral scheduler: periods posted automatically in one step",
        100,
        (1, 500),
    )?])
}
erp_sdk::system_parameters!(parameters);

fn db(err: impl std::fmt::Display) -> Error {
    Error::db(format!("Deferral scheduler query failed: {err}"))
}

/// Stored by SQL: the reason is a diagnostic that `create` and `write` accept from no caller.
async fn set_reason(tx: &mut Transaction, schedules: &Records, reason: Option<&str>) -> Result<()> {
    tx.execute(
        "UPDATE account_recurring_entry SET post_error = $2 \
         WHERE id = ANY($1::int8[]) AND post_error IS DISTINCT FROM $2",
        &[&schedules.ids(), &reason],
    )
    .await?;
    tx.invalidate_records(schedules, Some(&["post_error"]))
        .await
}

fn reason_is_the_jobs() -> Error {
    Error::user("The automatic posting error of a schedule is written by the posting job only.")
}

/// What the job leaves on a schedule it could not post.
#[extend(AccountRecurringEntry, addon = "account_deferral_scheduler")]
pub struct ScheduledPosting {
    /// Why the hourly job could not post this schedule's due period; cleared when a period posts
    /// and when the schedule is stopped or reset.
    #[field(
        text,
        readonly = true,
        copy = false,
        string = "Automatic Posting Error"
    )]
    pub post_error: Option<Arc<str>>,
}

#[methods(AccountRecurringEntry, addon = "account_deferral_scheduler")]
impl ScheduledPosting {
    #[method(override)]
    async fn create(
        this: &RecordSet<AccountRecurringEntry>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if vals_list.iter().any(|vals| vals.contains("post_error")) {
            return Err(reason_is_the_jobs());
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountRecurringEntry>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("post_error") {
            return Err(reason_is_the_jobs());
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    /// A period that posts, by hand or by the job, clears the reason of the last refusal.
    #[method(override)]
    async fn action_post_next_entry(
        this: &RecordSet<AccountRecurringEntry>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let (): () = sup.call(tx, this.as_records(), ()).await?;
        set_reason(tx, this.as_records(), None).await
    }

    /// The reason was about the plan that the reset removes.
    #[method(override)]
    async fn action_reset_draft(
        this: &RecordSet<AccountRecurringEntry>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let (): () = sup.call(tx, this.as_records(), ()).await?;
        set_reason(tx, this.as_records(), None).await
    }

    #[method(override)]
    async fn action_stop(
        this: &RecordSet<AccountRecurringEntry>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let (): () = sup.call(tx, this.as_records(), ()).await?;
        set_reason(tx, this.as_records(), None).await
    }

    /// One bounded pass over the due periods of the active companies that post them automatically,
    /// each company by its own business date. A schedule whose period is refused keeps the
    /// reason (`post_error`) and does not hold the others back; the next hourly run tries it
    /// again. So do the schedules of a company that the scheduler's user may not act in.
    #[method]
    async fn _post_due(
        this: &RecordSet<AccountRecurringEntry>,
        tx: &mut Transaction,
        args: StepArgs,
    ) -> Result<StepOutcome> {
        let seen = |key: &str| {
            args.progress
                .as_ref()
                .and_then(|progress| progress[key].as_i64())
                .unwrap_or(0)
        };
        let (from_company, from_schedule) = (seen("company"), seen("schedule"));
        let (mut posted, mut failed) = (seen("posted"), seen("failed"));
        let mut cursor = (from_company, from_schedule);
        let mut budget = erp_sdk::params::get_int(tx, &crate::ADDON, POST_BATCH).await?;
        let mut done = 0u64;
        let mut more = false;
        tx.flush().await?;
        // The opt-in is a company policy, read here without the caller's rules; every company it
        // names is then entered as the caller, which refuses one that is not the caller's.
        let companies = tx
            .query(
                "SELECT id::int8, name::text FROM res_company \
                 WHERE deferral_auto_post AND active AND id >= $1 ORDER BY id",
                &[&from_company],
            )
            .await?;
        'companies: for row in &companies {
            let company: i64 = row.try_get(0).map_err(db)?;
            let env = this.env().with_company(company)?;
            let (today, refusal) =
                match erp_addon_base::company_calendar::business_days(tx, &env, &[company]).await {
                    Ok(days) => {
                        let day = days.get(&company).ok_or_else(|| {
                            Error::missing(format!("Company {company} is unavailable."))
                        })?;
                        (Some(day.date), None)
                    }
                    Err(error) if error.kind() == ErrorKind::Access => {
                        let name: String = row.try_get(1).map_err(db)?;
                        let reason = format!(
                            "The Deferral Scheduler user cannot act in company {name:?}. Add the \
                             company to that user, or turn Post Due Periods Automatically off and \
                             post the periods by hand."
                        );
                        (None, Some(reason))
                    }
                    Err(error) => return Err(error),
                };
            let after = if company == from_company {
                from_schedule
            } else {
                0
            };
            // SKIP LOCKED leaves a schedule someone is posting by hand to the next run
            let due = tx
                .query(
                    "SELECT id::int8 FROM account_recurring_entry e \
                     WHERE e.company_id = $1 AND e.state = 'running' \
                       AND e.next_date <= COALESCE($2::date, CURRENT_DATE) \
                       AND e.id > $3 \
                     ORDER BY e.id LIMIT $4 FOR NO KEY UPDATE OF e SKIP LOCKED",
                    &[&company, &today, &after, &budget],
                )
                .await?;
            for row in &due {
                let id: i64 = row.try_get(0).map_err(db)?;
                let schedule = env.records("account.recurring.entry")?.browse([id])?;
                loop {
                    if budget == 0 {
                        // the rest of this schedule is the next step's
                        more = true;
                        break 'companies;
                    }
                    budget -= 1;
                    done += 1;
                    let attempt = match &refusal {
                        Some(reason) => Err(Error::access(reason.clone())),
                        None => {
                            tx.savepoint(async |tx| {
                                schedule
                                    .call::<_, ()>(tx, "action_post_next_entry", ())
                                    .await
                            })
                            .await
                        }
                    };
                    if let Err(error) = attempt {
                        if !is_posting_refusal(&error) {
                            return Err(error);
                        }
                        failed += 1;
                        let reason: String = error.message().chars().take(ERROR_CHARS).collect();
                        set_reason(tx, &schedule, Some(&reason)).await?;
                        break;
                    }
                    posted += 1;
                    let still_due = tx
                        .query(
                            "SELECT 1 FROM account_recurring_entry \
                             WHERE id = $1 AND state = 'running' AND next_date <= $2",
                            &[&id, &today],
                        )
                        .await?;
                    if still_due.is_empty() {
                        break;
                    }
                }
                cursor = (company, id);
            }
            if budget == 0 {
                // this company may have more due schedules than the step could take
                more = true;
                break;
            }
        }
        let progress = json!({
            "company": cursor.0,
            "schedule": cursor.1,
            "posted": posted,
            "failed": failed,
        });
        Ok(if more {
            StepOutcome::more(progress, done, None)
        } else {
            StepOutcome::done(progress, done)
        })
    }
}

/// The company's choice to have the job post its due periods.
#[extend(ResCompany, addon = "account_deferral_scheduler")]
pub struct CompanyAutoPost {
    /// Opt-in: the hourly job posts this company's due recognition periods.
    #[field(boolean, default = false, string = "Post Due Periods Automatically")]
    pub deferral_auto_post: bool,
}

#[methods(ResCompany, addon = "account_deferral_scheduler")]
impl CompanyAutoPost {
    /// Keeps the scheduler a member of the companies that post due periods automatically, and
    /// of no company that stopped (its own company aside). Written as the caller: who may change
    /// a company may change a user (`base.group_system`).
    #[constrains("deferral_auto_post")]
    async fn _sync_deferral_scheduler(
        this: &RecordSet<ResCompany>,
        tx: &mut Transaction,
    ) -> Result<()> {
        tx.flush().await?;
        let ids = this.ids();
        let worker =
            erp_sdk::script::XmlId::parse(WORKER).map_err(|e| Error::invariant(e.to_string()))?;
        let Some(user) = erp_sdk::script::env_ref(tx, this.env(), &worker, false).await? else {
            // a database that lost the shipped user has no scheduler; only an opt-in needs one
            let opted = tx
                .query(
                    "SELECT 1 FROM res_company \
                     WHERE id = ANY($1::int8[]) AND deferral_auto_post LIMIT 1",
                    &[&ids],
                )
                .await?;
            return if opted.is_empty() {
                Ok(())
            } else {
                Err(Error::invariant(format!(
                    "The Deferral Scheduler user ({WORKER}) is missing; upgrade the Deferral \
                     Scheduler addon before posting due periods automatically."
                )))
            };
        };
        let uid = user.int()?;
        // the companies whose membership differs from their choice; the scheduler's own stays
        let rows = tx
            .query(
                "SELECT c.id::int8, COALESCE(c.deferral_auto_post, false) \
                 FROM res_company c \
                 WHERE c.id = ANY($1::int8[]) \
                   AND COALESCE(c.deferral_auto_post, false) IS DISTINCT FROM EXISTS ( \
                         SELECT 1 FROM res_company_users_rel m \
                         WHERE m.cid = c.id AND m.user_id = $2) \
                   AND (c.deferral_auto_post \
                        OR c.id <> (SELECT u.company_id FROM res_users u WHERE u.id = $2)) \
                 ORDER BY c.id",
                &[&ids, &uid],
            )
            .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let mut commands = Vec::with_capacity(rows.len());
        for row in &rows {
            let company = RecId::from_real(row.try_get(0).map_err(db)?)
                .ok_or_else(|| Error::invariant("Invalid company id."))?;
            commands.push(if row.try_get(1).map_err(db)? {
                Command::Link(company)
            } else {
                Command::Unlink(company)
            });
        }
        let mut vals = RawVals::new();
        vals.insert_commands("company_ids".into(), commands);
        user.write(tx, vals).await
    }
}
