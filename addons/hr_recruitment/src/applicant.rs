// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

#[model(name="hr.applicant",description="Applicant",inherit=[MailThread, MailActivityMixin, UtmMixin], order="id desc",
company_access=direct(field="company_id",branch="exact",empty="deny"),check_company_auto=true,
constraints=[("_cv_input", "CHECK (cv IS NULL)", "A submitted CV must be stored as a private attachment."),("_hire_link","CHECK ((state='hired') = (employee_id IS NOT NULL))","A hired applicant must have exactly one employee.")])]
pub struct Applicant {
    /// A create-only input. Only the field-bound attachment persists.
    #[field(
        binary,
        copy = false,
        groups = "hr.group_hr_user,hr_recruitment.group_intake",
        string = "CV (PDF)"
    )]
    pub cv: Option<Blob>,
    #[field(
        many2one,
        comodel = "ir.attachment",
        ondelete = "set null",
        copy = false,
        readonly,
        groups = "hr.group_hr_user",
        string = "Private CV"
    )]
    pub cv_attachment_id: Option<RecId>,
    #[field(char, required, string = "Candidate name")]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        required,
        index,
        ondelete = "restrict"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.job",
        required,
        index,
        ondelete = "restrict",
        check_company,
        string = "Position"
    )]
    pub job_id: Option<RecId>,
    #[field(char, groups = "hr.group_hr_user,hr_recruitment.group_intake")]
    pub email: Option<Arc<str>>,
    #[field(char, groups = "hr.group_hr_user,hr_recruitment.group_intake")]
    pub phone: Option<Arc<str>>,
    #[field(
        char,
        groups = "hr.group_hr_user,hr_recruitment.group_intake",
        string = "Referral or source"
    )]
    pub source: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.users",
        index,
        ondelete = "set null",
        string = "Recruiter"
    )]
    pub recruiter_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        index,
        ondelete = "set null",
        string = "Assigned interviewer"
    )]
    pub interviewer_id: Option<RecId>,
    #[field(char, string = "Next action")]
    pub next_action: Option<Arc<str>>,
    #[field(date, string = "Next action due")]
    pub next_action_date: Option<Date>,
    #[field(selection,selection=[("applied","Applied"),("screening","Screening"),("interview","Interview"),("offer","Offer"),("hired","Hired"),("rejected","Rejected")],required,default="applied",readonly,index,string="Stage")]
    pub state: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "hr.employee",
        ondelete = "restrict",
        index,
        readonly,
        copy = false,
        groups = "hr.group_hr_user",
        string = "Hired employee"
    )]
    pub employee_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.employee",
        ondelete = "set null",
        copy = false,
        check_company,
        groups = "hr.group_hr_user",
        string = "Existing employee",
        help = "The record of a candidate who works here or worked here before. Hire gives this person the new position. Leave it empty to create a new employee."
    )]
    pub existing_employee_id: Option<RecId>,
    #[field(
        one2many,
        comodel = "hr.onboarding.task",
        inverse_name = "applicant_id",
        readonly,
        copy = false,
        groups = "hr.group_hr_user"
    )]
    pub onboarding_task_ids: Vec<RecId>,
}

const INTAKE_FIELDS: &[&str] = &[
    "name",
    "company_id",
    "job_id",
    "email",
    "phone",
    "source",
    "source_id",
    "medium_id",
    "campaign_id",
    "cv",
];

async fn advance(tx: &mut Transaction, row: &Records, target: &'static str) -> Result<()> {
    let row = row.ensure_one()?;
    require_hr(tx, row.env()).await?;
    lock_for_write(tx, row, &["state", "employee_id"]).await?;
    let current = state(tx, row).await?;
    if current.as_ref() == target {
        return Ok(());
    }
    let allowed = matches!(
        (current.as_ref(), target),
        ("applied", "screening")
            | ("screening", "interview")
            | ("interview", "offer")
            | ("offer", "hired")
            | ("applied" | "screening" | "interview" | "offer", "rejected")
            | ("rejected", "screening")
    );
    if !allowed {
        return Err(Error::validation(format!(
            "An applicant cannot move from {current} to {target}."
        )));
    }
    // One savepoint also protects callers that catch a failed action and continue their transaction.
    let row = row.clone();
    tx.savepoint(async move |tx| {
        let mut vals = RawVals::new().set_cell("state", Cell::Str(target.into()));
        let employee = if target == "hired" {
            let emp = hire(tx, &row).await?;
            vals.insert("employee_id".into(), Cell::Id(emp));
            Some(emp)
        } else {
            None
        };
        let id = row.int()?;
        tx.extension::<HireWrite>().0 = Some(id);
        let result = row.write(tx, vals).await;
        tx.extension::<HireWrite>().0 = None;
        result?;
        if employee.is_some() {
            let env = row.env().without_default_overrides();
            let mut task = RawVals::new()
                .set_cell("name", Cell::Str("Complete employee onboarding".into()))
                .set_cell("applicant_id", Cell::Id(id));
            if let Cell::Id(user) = row.cell(tx, "recruiter_id").await? {
                task.insert("assignee_id".into(), Cell::Id(user));
            } else if !system(&env) {
                task.insert("assignee_id".into(), Cell::Id(env.uid()));
            }
            env.records("hr.onboarding.task")?
                .create(tx, vec![task])
                .await?;
        }
        Ok(())
    })
    .await
}

async fn hire(tx: &mut Transaction, row: &Records) -> Result<i64> {
    let job = row.related(tx, "job_id").await?;
    lock_for_write(
        tx,
        &job,
        &[
            "no_of_recruitment",
            "active",
            "recruitment_open",
            "company_id",
            "department_id",
            "name",
            "employee_type_id",
        ],
    )
    .await?;
    let Cell::Int(left) = job.cell(tx, "no_of_recruitment").await? else {
        return Err(Error::invariant("Missing number of openings."));
    };
    if left <= 0
        || job.cell(tx, "recruitment_open").await? != Cell::Bool(true)
        || job.cell(tx, "active").await? != Cell::Bool(true)
    {
        return Err(Error::validation(
            "Reopen the position with a remaining opening before hiring.",
        ));
    }
    let company = row.cell(tx, "company_id").await?;
    if job.cell(tx, "company_id").await? != company {
        return Err(Error::validation(
            "The position and applicant must belong to the same company.",
        ));
    }
    let employees = row
        .env()
        .without_default_overrides()
        .records("hr.employee")?;
    let existing = row.related(tx, "existing_employee_id").await?;
    let existing = employees.browse(existing.ids())?;
    if !existing.is_empty() {
        lock_for_write(
            tx,
            &existing,
            &[
                "company_id",
                "departure_date",
                "private_email",
                "private_phone",
            ],
        )
        .await?;
        if existing.cell(tx, "company_id").await? != company {
            return Err(Error::validation(
                "The existing employee works in another company. Choose a record of this company or leave the field empty.",
            ));
        }
    }
    let profile = profile(tx, row, &job, &existing).await?;
    let employee = if existing.is_empty() {
        let profile = profile
            .set_cell("name", row.cell(tx, "name").await?)
            .set_cell("company_id", company);
        employees.create(tx, vec![profile]).await?.int()?
    } else {
        rejoin(tx, &existing, profile).await?;
        existing.int()?
    };
    let mut capacity = RawVals::new().set_cell("no_of_recruitment", Cell::Int(left - 1));
    if left == 1 {
        capacity.insert("recruitment_open".into(), Cell::Bool(false));
        capacity.insert("is_published".into(), Cell::Bool(false));
    }
    job.write(tx, capacity).await?;
    Ok(employee)
}

/// What the position, its department and the application say about the hired person. A create in
/// code runs no onchange, so these are the defaults of the employee form.
async fn profile(
    tx: &mut Transaction,
    row: &Records,
    job: &Records,
    existing: &Records,
) -> Result<RawVals> {
    let mut vals = RawVals::new().set_cell("job_id", Cell::Id(job.int()?));
    for (field, source) in [
        ("job_title", "name"),
        ("employee_type_id", "employee_type_id"),
        ("department_id", "department_id"),
    ] {
        let value = job.cell(tx, source).await?;
        if value != Cell::Null {
            vals.insert(field.into(), value);
        }
    }
    for (field, source) in [("private_email", "email"), ("private_phone", "phone")] {
        let value = row.cell(tx, source).await?;
        if value != Cell::Null
            && (existing.is_empty() || existing.cell(tx, field).await? == Cell::Null)
        {
            vals.insert(field.into(), value);
        }
    }
    let department = job.related(tx, "department_id").await?;
    if !department.is_empty()
        && let Cell::Id(manager) = department.cell(tx, "manager_id").await?
        && !existing.ids().contains(&manager)
    {
        // A shared department can name a manager who left or who works in another company.
        let Cell::Id(company) = row.cell(tx, "company_id").await? else {
            return Err(Error::invariant("The application needs a company."));
        };
        let found = existing
            .search(
                tx,
                &(Domain::field("id")?.eq(manager) & Domain::field("company_id")?.eq(company)),
            )
            .await?;
        if !found.is_empty() {
            vals.insert("parent_id".into(), Cell::Id(manager));
        }
    }
    Ok(vals)
}

/// Give the new position to somebody who works here or worked here before.
async fn rejoin(tx: &mut Transaction, employee: &Records, mut vals: RawVals) -> Result<()> {
    vals.insert("active".into(), Cell::Bool(true));
    if employee.cell(tx, "departure_date").await? != Cell::Null {
        // Clearing the departure reopens the contracts it closed. This is a new employment: they
        // stay closed and HR adds a new contract.
        let closed = employee
            .env()
            .records("hr.employee.version")?
            .search(
                tx,
                &(Domain::field("employee_id")?.eq(employee.int()?)
                    & Domain::field("closed_by_departure")?.ne(false)),
            )
            .await?;
        if !closed.is_empty() {
            closed
                .write(
                    tx,
                    RawVals::new()
                        .set_cell("closed_by_departure", Cell::Null)
                        .set_cell("end_before_departure", Cell::Null),
                )
                .await?;
        }
        for field in [
            "departure_date",
            "departure_reason_id",
            "departure_description",
        ] {
            vals.insert(field.into(), Cell::Null);
        }
    }
    employee.write(tx, vals).await
}

#[methods(Applicant, addon = "hr_recruitment")]
impl Applicant {
    /// The position decides the company and proposes its recruiter.
    #[onchange("job_id")]
    async fn _onchange_job_id(
        this: &RecordSet<Applicant>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let row = this.as_records();
        let job = row.related(tx, "job_id").await?;
        if !job.is_empty() {
            let mut vals = RawVals::new();
            for field in ["company_id", "recruiter_id"] {
                let value = job.cell(tx, field).await?;
                if value != Cell::Null {
                    vals.insert(field.into(), value);
                }
            }
            row.write_base(tx, vals).await?;
        }
        Ok(OnchangeResult::none())
    }

    #[constrains("interviewer_id")]
    async fn _check_interviewer(this: &RecordSet<Applicant>, tx: &mut Transaction) -> Result<()> {
        for row in this.as_records().iter() {
            let Cell::Id(user) = row.cell(tx, "interviewer_id").await? else {
                continue;
            };
            if !available(tx, &row, user).await? {
                return Err(Error::validation(
                    "Choose an active interviewer with access to the application's company.",
                ));
            }
            let user = erp_sdk::UserId::new(user)?;
            if !tx
                .user_has_group(row.env(), user, "hr_recruitment.group_interviewer")
                .await?
                && !tx.user_has_group(row.env(), user, HR).await?
            {
                return Err(Error::validation(
                    "This interviewer cannot open applications yet. Ask an administrator for the Interviewer role in Settings, Users, or choose somebody else.",
                ));
            }
        }
        Ok(())
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<Applicant>,
        tx: &mut Transaction,
        mut rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let env = this.env().without_default_overrides();
        let human = hr(tx, &env).await?;
        if !human && !tx.has_group(&env, "hr_recruitment.group_intake").await? {
            return Err(Error::access(
                "Applicant creation requires recruitment intake or HR authority.",
            ));
        }
        tx.flush_model(env.records("hr.job")?.model_id()).await?;
        let mut uploads = Vec::new();
        for (index, vals) in rows.iter_mut().enumerate() {
            if !human
                && (vals.iter().any(|(name, _)| !INTAKE_FIELDS.contains(&name))
                    || vals.iter_commands().next().is_some())
            {
                return Err(Error::access(
                    "Application intake accepts only candidate contact, position and acquisition fields.",
                ));
            }
            if vals.contains("cv_attachment_id") {
                return Err(Error::access(
                    "An application can receive only its own submitted CV.",
                ));
            }
            if let Some(bytes) = super::resume::take_upload(vals)? {
                uploads.push((index, bytes));
            }
            if vals
                .get("state")
                .is_some_and(|s| *s != Cell::Str("applied".into()))
            {
                return Err(Error::validation("New applications start in Applied."));
            }
            if vals.contains("employee_id") || vals.commands("onboarding_task_ids").is_some() {
                return Err(Error::validation(
                    "Hire the applicant to link an employee and onboarding tasks.",
                ));
            }
            let Some(Cell::Id(job)) = vals.get("job_id") else {
                return Err(Error::validation("Choose an open position."));
            };
            let positions=tx.query("SELECT company_id,recruiter_id FROM hr_job WHERE id=$1 AND active AND recruitment_open AND no_of_recruitment>0 AND ($2 OR is_published) FOR SHARE",&[job,&human]).await?;
            let Some(position) = positions.first() else {
                return Err(Error::validation("The selected position is unavailable."));
            };
            let company: i64 = position
                .try_get(0)
                .map_err(|_| Error::invariant("The open position needs a company."))?;
            if vals
                .get("company_id")
                .is_some_and(|c| *c != Cell::Id(company))
            {
                return Err(Error::validation(
                    "The position and applicant must belong to the same company.",
                ));
            }
            vals.insert("company_id".into(), Cell::Id(company));
            vals.insert("state".into(), Cell::Str("applied".into()));
            if !vals.contains("recruiter_id")
                && let Some(user) = position
                    .try_get::<_, Option<i64>>(1)
                    .map_err(|_| Error::invariant("Invalid recruiter."))?
            {
                vals.insert("recruiter_id".into(), Cell::Id(user));
            }
        }
        let model = this.as_records().with_env(env);
        if uploads.is_empty() {
            return sup.call(tx, &model, (rows,)).await;
        }
        tx.savepoint(async move |tx| {
            let created: Records = sup.call(tx, &model, (rows,)).await?;
            super::resume::attach(tx, &created, uploads).await?;
            Ok(created)
        })
        .await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Applicant>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let r = this.as_records();
        require_hr(tx, this.env()).await?;
        if vals.contains("cv") || vals.contains("cv_attachment_id") {
            return Err(Error::access(
                "A submitted application retains its original CV.",
            ));
        }
        if vals.contains("company_id") || vals.contains("job_id") {
            return Err(Error::validation(
                "A submitted application retains its position and company.",
            ));
        }
        if (vals.contains("state") || vals.contains("employee_id"))
            && !(r.len() == 1 && tx.extension::<HireWrite>().0 == Some(r.int()?))
        {
            return Err(Error::validation(
                "Use the recruitment stage actions to update the applicant.",
            ));
        }
        sup.call(tx, r, (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Applicant>, tx: &mut Transaction, sup: Super) -> Result<()> {
        let r = this.as_records();
        require_hr(tx, this.env()).await?;
        lock_for_write(tx, r, &["state"]).await?;
        for row in r.iter() {
            if state(tx, &row).await?.as_ref() == "hired" {
                return Err(Error::validation(
                    "Keep the application of a hired employee.",
                ));
            }
        }
        sup.call(tx, r, ()).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_screen(this: &RecordSet<Applicant>, tx: &mut Transaction) -> Result<()> {
        advance(tx, this.as_records(), "screening").await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_interview(this: &RecordSet<Applicant>, tx: &mut Transaction) -> Result<()> {
        advance(tx, this.as_records(), "interview").await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_offer(this: &RecordSet<Applicant>, tx: &mut Transaction) -> Result<()> {
        advance(tx, this.as_records(), "offer").await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_hire(this: &RecordSet<Applicant>, tx: &mut Transaction) -> Result<()> {
        advance(tx, this.as_records(), "hired").await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_reject(this: &RecordSet<Applicant>, tx: &mut Transaction) -> Result<()> {
        advance(tx, this.as_records(), "rejected").await
    }
}
