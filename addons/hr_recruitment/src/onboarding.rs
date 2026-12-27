// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

#[model(
    name = "hr.onboarding.task",
    description = "Employee Onboarding Task",
    order = "due_date, id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny", parent = "applicant_id")
)]
pub struct OnboardingTask {
    #[field(char, required)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "hr.applicant",
        required,
        index,
        ondelete = "restrict",
        string = "Application"
    )]
    pub applicant_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "applicant_id.company_id",
        store = true,
        readonly
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.employee",
        related = "applicant_id.employee_id",
        store = true,
        readonly
    )]
    pub employee_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        ondelete = "set null",
        index,
        string = "Assigned to"
    )]
    pub assignee_id: Option<RecId>,
    #[field(date, string = "Due date")]
    pub due_date: Option<Date>,
    #[field(selection,selection=[("todo","To Do"),("done","Done")],required,default="todo",readonly)]
    pub state: Option<Arc<str>>,
}
#[methods(OnboardingTask, addon = "hr_recruitment")]
impl OnboardingTask {
    #[constrains("assignee_id")]
    async fn _check_assignee(this: &RecordSet<OnboardingTask>, tx: &mut Transaction) -> Result<()> {
        for task in this.as_records().iter() {
            let Cell::Id(user) = task.cell(tx, "assignee_id").await? else {
                continue;
            };
            let applicant = task.related(tx, "applicant_id").await?;
            if !available(tx, &applicant, user).await?
                || !tx
                    .user_has_group(task.env(), erp_sdk::UserId::new(user)?, "base.group_user")
                    .await?
            {
                return Err(Error::validation(
                    "Assign onboarding to an active internal user with access to the application's company. For the initial task, check the recruiter.",
                ));
            }
        }
        Ok(())
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<OnboardingTask>,
        tx: &mut Transaction,
        rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let env = this.env().without_default_overrides();
        require_hr(tx, &env).await?;
        for vals in &rows {
            let Some(Cell::Id(id)) = vals.get("applicant_id") else {
                return Err(Error::validation(
                    "Select a hired applicant for onboarding.",
                ));
            };
            let applicant = env.records("hr.applicant")?.browse([*id])?;
            if state(tx, &applicant).await?.as_ref() != "hired" {
                return Err(Error::validation(
                    "Onboarding starts once the applicant has been hired.",
                ));
            }
            if vals
                .get("state")
                .is_some_and(|s| *s != Cell::Str("todo".into()))
                || vals.contains("company_id")
                || vals.contains("employee_id")
            {
                return Err(Error::validation(
                    "A new task starts in To Do and takes its employee and company from the hire.",
                ));
            }
        }
        sup.call(tx, &this.as_records().with_env(env), (rows,))
            .await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<OnboardingTask>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        // The assignee completes the own task; everything else about it is for HR.
        if vals.len() != 1 || vals.get("state") != Some(&Cell::Str("done".into())) {
            require_hr(tx, this.env()).await?;
        }
        if vals.contains("applicant_id")
            || vals.contains("employee_id")
            || vals.contains("company_id")
        {
            return Err(Error::validation("The task belongs to the original hire."));
        }
        if vals
            .get("state")
            .is_some_and(|s| *s != Cell::Str("done".into()))
        {
            return Err(Error::validation(
                "Only completion can change the status of an existing task.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_done(this: &RecordSet<OnboardingTask>, tx: &mut Transaction) -> Result<()> {
        this.as_records()
            .write(
                tx,
                RawVals::new().set_cell("state", Cell::Str("done".into())),
            )
            .await
    }
}
