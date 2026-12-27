// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
#[extend(Job, addon = "hr_recruitment")]
struct RecruitmentJob {
    #[field(
        boolean,
        default = false,
        copy = false,
        string = "Open for recruitment"
    )]
    pub recruitment_open: bool,
    #[field(
        boolean,
        default = false,
        copy = false,
        string = "Published for public applications"
    )]
    pub is_published: bool,
    #[field(
        one2many,
        comodel = "hr.applicant",
        inverse_name = "job_id",
        string = "Applicants",
        groups = "hr.group_hr_user",
        readonly,
        copy = false
    )]
    pub application_ids: Vec<RecId>,
}

#[methods(Job, addon = "hr_recruitment")]
impl Job {
    #[constrains(
        "recruitment_open",
        "is_published",
        "active",
        "no_of_recruitment",
        "company_id"
    )]
    async fn _check_vacancy(this: &RecordSet<Job>, tx: &mut Transaction) -> Result<()> {
        for row in this.as_records().iter() {
            let open = row.cell(tx, "recruitment_open").await? == Cell::Bool(true);
            let published = row.cell(tx, "is_published").await? == Cell::Bool(true);
            if !open && published {
                return Err(Error::validation("Open the position before publishing it."));
            }
            if open
                && (row.cell(tx, "active").await? != Cell::Bool(true)
                    || !matches!(row.cell(tx, "company_id").await?, Cell::Id(_))
                    || !matches!(row.cell(tx,"no_of_recruitment").await?,Cell::Int(n) if n>0))
            {
                return Err(Error::validation(
                    "An open position needs an active company job and at least one remaining opening.",
                ));
            }
        }
        Ok(())
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Job>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        if vals.contains("recruitment_open") || vals.contains("is_published") {
            require_hr(tx, this.env()).await?;
        }
        if let Some(company) = vals.get("company_id") {
            lock_for_write(tx, records, &["company_id"]).await?;
            for row in records.iter() {
                if row.cell(tx, "company_id").await? != *company
                    && !tx
                        .query(
                            "SELECT 1 FROM hr_applicant WHERE job_id=$1 LIMIT 1",
                            &[&row.int()?],
                        )
                        .await?
                        .is_empty()
                {
                    return Err(Error::validation(
                        "The company of a position with existing applicants cannot change.",
                    ));
                }
            }
        }
        sup.call(tx, records, (vals,)).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_open_recruitment(this: &RecordSet<Job>, tx: &mut Transaction) -> Result<()> {
        this.as_records()
            .write(
                tx,
                RawVals::new().set_cell("recruitment_open", Cell::Bool(true)),
            )
            .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_close_recruitment(this: &RecordSet<Job>, tx: &mut Transaction) -> Result<()> {
        this.as_records()
            .write(
                tx,
                RawVals::new()
                    .set_cell("recruitment_open", Cell::Bool(false))
                    .set_cell("is_published", Cell::Bool(false)),
            )
            .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_publish(this: &RecordSet<Job>, tx: &mut Transaction) -> Result<()> {
        this.as_records()
            .write(
                tx,
                RawVals::new().set_cell("is_published", Cell::Bool(true)),
            )
            .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_unpublish(this: &RecordSet<Job>, tx: &mut Transaction) -> Result<()> {
        this.as_records()
            .write(
                tx,
                RawVals::new().set_cell("is_published", Cell::Bool(false)),
            )
            .await
    }
}
