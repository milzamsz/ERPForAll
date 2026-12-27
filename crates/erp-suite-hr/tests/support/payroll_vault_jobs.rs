// SPDX-License-Identifier: MIT OR Apache-2.0
//! The running worker reopens a job-specific envelope without receiving a browser session.
use super::{Auth, Cell, CredentialOptions, SessionSecret, TestDb};
use erp_fields::{Date, Decimal, RecId, Uuid};
use erp_orm::{
    Command, RawVals,
    jobs::{EnqueueRequest, JobKey, JobRunner, OnDuplicate},
};
use erp_security::jobs::SecurityJobPrincipalResolver;
use serde_json::json;

const KIND: &str = "hr_payroll.compute";
fn request(run: i64, key: &str) -> EnqueueRequest {
    EnqueueRequest::new(KIND)
        .payload(&json!({"run_id":run}))
        .unwrap()
        .dedup(JobKey::new(key).unwrap(), OnDuplicate::Keep)
}

async fn run_claim(auth: &Auth, wanted: Uuid) {
    let runner = JobRunner::builder(auth.orm().clone(), SecurityJobPrincipalResolver)
        .only_caller_kinds(&[KIND.to_owned()])
        .unwrap()
        .build()
        .unwrap();
    let mut claimed = runner.claim(1).await.unwrap();
    assert_eq!(claimed.len(), 1);
    let claimed = claimed.remove(0);
    assert_eq!(claimed.job().uuid(), wanted);
    runner.run_claimed(claimed).await.unwrap();
}

/// Queue the computation as the officer does and run it. The state of the batch afterwards.
async fn queue_and_run(
    client: &tokio_postgres::Client,
    auth: &Auth,
    member: &SessionSecret,
    run: i64,
) -> String {
    let mut begun = auth
        .begin_session(member, CredentialOptions::new())
        .await
        .unwrap();
    let tx = &mut begun.tx;
    super::create(
        tx,
        "hr.payroll.compute.request",
        RawVals::new().set_cell("run_id", Cell::Id(run)),
    )
    .await;
    let queued = request(run, &format!("batch:{run}"));
    let job = tx.enqueue(&tx.env(), queued).await.unwrap().job().uuid();
    tx.commit().await.unwrap();
    drop(begun);
    run_claim(auth, job).await;
    let dead = client
        .query_opt(
            "SELECT 1 FROM erp_job WHERE job_uuid=$1 AND state='dead'",
            &[&job],
        )
        .await
        .unwrap();
    assert!(dead.is_none());
    client
        .query_one("SELECT state FROM hr_payslip_run WHERE id=$1", &[&run])
        .await
        .unwrap()
        .get(0)
}

/// A queued calculation that is refused says so on the batch, and a later one clears it.
async fn a_refused_calculation_shows_on_the_batch(
    client: &tokio_postgres::Client,
    auth: &Auth,
    member: &SessionSecret,
    company: i64,
    employee: i64,
) {
    let mut begun = auth
        .begin_session(member, CredentialOptions::new())
        .await
        .unwrap();
    let batch = super::create(
        &mut begun.tx,
        "hr.payslip.run",
        super::named("Queued with a missing check-out", company)
            .set_cell("date_from", Cell::Date(Date::from_ymd(2026, 4, 1).unwrap()))
            .set_cell("date_to", Cell::Date(Date::from_ymd(2026, 4, 30).unwrap()))
            .set_commands(
                "employee_ids",
                [Command::Set(vec![RecId::from_real(employee).unwrap()])],
            ),
    )
    .await;
    let run = batch.int().unwrap();
    begun.tx.commit().await.unwrap();
    drop(begun);
    client
        .execute(
            "INSERT INTO hr_attendance(employee_id,company_id,revision,check_in) \
             VALUES ($1,$2,1,'2026-04-20 01:00')",
            &[&employee, &company],
        )
        .await
        .unwrap();
    let failed = async || {
        let mut begun = auth
            .begin_session(member, CredentialOptions::new())
            .await
            .unwrap();
        let batches = begun.tx.env().records("hr.payslip.run").unwrap();
        let batch = batches.browse([run]).unwrap();
        let at = batch
            .cell(&mut begun.tx, "compute_failed_at")
            .await
            .unwrap();
        let slips = batch
            .related(&mut begun.tx, "slip_ids")
            .await
            .unwrap()
            .len();
        begun.tx.rollback().await.unwrap();
        (at != Cell::Null, slips)
    };
    assert_eq!(queue_and_run(client, auth, member, run).await, "draft");
    assert_eq!(failed().await, (true, 0));
    client
        .execute(
            "DELETE FROM hr_attendance WHERE employee_id=$1 AND check_out IS NULL",
            &[&employee],
        )
        .await
        .unwrap();
    assert_eq!(queue_and_run(client, auth, member, run).await, "computed");
    assert_eq!(failed().await, (false, 2));
}

pub(super) async fn compute_and_queue_again(
    db: &TestDb,
    auth: &Auth,
    member: &SessionSecret,
    other: &SessionSecret,
    company: i64,
) -> Uuid {
    let client = db.client().await.unwrap();
    let contract = client
        .query_one(
            "SELECT id,employee_id FROM hr_employee_version WHERE company_id=$1 AND name='Contract A'",
            &[&company],
        )
        .await
        .unwrap();
    a_refused_calculation_shows_on_the_batch(&client, auth, member, company, contract.get(1)).await;
    let mut begun = auth
        .begin_session(member, CredentialOptions::new())
        .await
        .unwrap();
    let tx = &mut begun.tx;
    let batch = super::create(
        tx,
        "hr.payslip.run",
        super::named("Queued vault batch", company)
            .set_cell("kind", Cell::Str("adjustment".into()))
            .set_cell("date_from", Cell::Date(Date::from_ymd(2026, 4, 1).unwrap()))
            .set_cell("date_to", Cell::Date(Date::from_ymd(2026, 4, 30).unwrap())),
    )
    .await;
    let run = batch.int().unwrap();
    super::create(
        tx,
        "hr.payslip.input",
        RawVals::new()
            .set_cell("company_id", Cell::Id(company))
            .set_cell("run_id", Cell::Id(run))
            .set_cell("employee_id", Cell::Id(contract.get(1)))
            .set_cell("contract_id", Cell::Id(contract.get(0)))
            .set_cell("code", Cell::Str("SUPPLEMENT".into()))
            .set_cell("amount", Cell::Decimal(Decimal::from(500))),
    )
    .await;
    super::create(
        tx,
        "hr.payroll.compute.request",
        RawVals::new().set_cell("run_id", Cell::Id(run)),
    )
    .await;
    let key = format!("batch:{run}");
    let result = tx.enqueue(&tx.env(), request(run, &key)).await.unwrap();
    assert!(!result.is_new());
    let job = result.job().uuid();
    tx.commit().await.unwrap();
    drop(begun);
    let entry = client
        .query_one(
            "SELECT expires_at,octet_length(envelope) FROM erp_vault_job_ticket WHERE job_uuid=$1",
            &[&job],
        )
        .await
        .unwrap();
    let expiry: i64 = entry.get(0);
    assert!(entry.get::<_, i32>(1) > 32);
    let mut duplicate = auth
        .begin_session(other, CredentialOptions::new())
        .await
        .unwrap();
    let env = duplicate.tx.env();
    assert!(
        duplicate
            .tx
            .enqueue(&env, request(run, &key))
            .await
            .is_err()
    );
    duplicate.tx.rollback().await.unwrap();
    drop(duplicate);
    assert_eq!(
        client
            .query_one(
                "SELECT expires_at FROM erp_vault_job_ticket WHERE job_uuid=$1",
                &[&job]
            )
            .await
            .unwrap()
            .get::<_, i64>(0),
        expiry
    );

    run_claim(auth, job).await;
    assert_eq!(
        client
            .query_one("SELECT state FROM hr_payslip_run WHERE id=$1", &[&run])
            .await
            .unwrap()
            .get::<_, String>(0),
        "computed"
    );
    assert!(
        client
            .query_opt(
                "SELECT 1 FROM erp_vault_job_ticket WHERE job_uuid=$1",
                &[&job]
            )
            .await
            .unwrap()
            .is_none()
    );
    let mut finance = auth
        .begin_session(other, CredentialOptions::new())
        .await
        .unwrap();
    let batch = finance
        .tx
        .env()
        .records("hr.payslip.run")
        .unwrap()
        .browse([run])
        .unwrap();
    batch
        .call::<_, ()>(&mut finance.tx, "action_approve", ())
        .await
        .unwrap();
    batch
        .call::<_, erp_fields::Value>(&mut finance.tx, "action_post_payroll", ())
        .await
        .unwrap();
    let posting = batch.related(&mut finance.tx, "posting_ids").await.unwrap();
    assert_eq!(posting.len(), 1);
    finance.tx.commit().await.unwrap();
    drop(finance);

    let mut again = auth
        .begin_session(member, CredentialOptions::new())
        .await
        .unwrap();
    let env = again.tx.env();
    let waiting = again
        .tx
        .enqueue(&env, request(run, "ticket-revocation"))
        .await
        .unwrap();
    again.tx.commit().await.unwrap();
    waiting.job().uuid()
}

pub(super) async fn check_revoked(db: &TestDb, auth: &Auth, job: Uuid) {
    let client = db.client().await.unwrap();
    assert!(
        client
            .query_opt(
                "SELECT 1 FROM erp_vault_job_ticket WHERE job_uuid=$1",
                &[&job]
            )
            .await
            .unwrap()
            .is_none()
    );
    run_claim(auth, job).await;
    let row = client
        .query_one(
            "SELECT state,last_error FROM erp_job WHERE job_uuid=$1",
            &[&job],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, String>(0), "dead");
    assert!(row.get::<_, String>(1).contains("hr_payroll.payroll"));
}
