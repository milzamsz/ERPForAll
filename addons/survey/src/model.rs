// SPDX-License-Identifier: MIT OR Apache-2.0
//! Managers edit the questionnaire. Only the completion service records answers.
use erp_addon_mail::MailThread;
use erp_sdk::prelude::*;
use erp_sdk::{Operation, ValueMap, serde_json::json};
use std::collections::BTreeMap;

#[model(
    name = "survey.survey", description = "Survey", rec_name = "title", order = "id desc",
    inherit = [MailThread],
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [
        ("_title", "CHECK (btrim(title) <> '')", "Enter a survey title."),
        ("_mark", "CHECK (pass_mark BETWEEN 0 AND 100)", "The pass mark must be between 0 and 100."),
        ("_certification", "CHECK (NOT certification OR scoring)", "Enable scoring to issue certificates.")
    ]
)]
pub struct Survey {
    #[field(char, required)]
    pub title: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        required,
        index,
        ondelete = "restrict"
    )]
    pub company_id: Option<RecId>,
    #[field(boolean, required, default = true)]
    pub active: bool,
    #[field(selection, selection = [("public", "Reusable public link"), ("invite", "One response per invitation")], required, default = "invite")]
    pub access_mode: Option<Arc<str>>,
    #[field(boolean, required, default = false, string = "Score answers")]
    pub scoring: bool,
    #[field(integer, required, default = 80, string = "Pass mark (%)")]
    pub pass_mark: i32,
    #[field(
        boolean,
        required,
        default = false,
        string = "Issue a certificate on passing"
    )]
    pub certification: bool,
    #[field(
        one2many,
        comodel = "survey.question",
        inverse_name = "survey_id",
        copy = true,
        string = "Questions"
    )]
    pub question_ids: Vec<RecId>,
    #[field(
        one2many,
        comodel = "survey.invite",
        inverse_name = "survey_id",
        readonly,
        copy = false,
        string = "Invitations"
    )]
    pub invite_ids: Vec<RecId>,
    #[field(
        one2many,
        comodel = "survey.input",
        inverse_name = "survey_id",
        readonly,
        copy = false,
        string = "Responses"
    )]
    pub input_ids: Vec<RecId>,
}

#[model(
    name = "survey.question", description = "Survey Question", rec_name = "title", order = "sequence, id",
    company_access = parent(edge = "survey_id"),
    constraints = [("_title", "CHECK (btrim(title) <> '')", "Enter a question.")]
)]
pub struct Question {
    #[field(
        many2one,
        comodel = "survey.survey",
        required,
        index,
        ondelete = "cascade"
    )]
    pub survey_id: Option<RecId>,
    #[field(char, required, string = "Question")]
    pub title: Option<Arc<str>>,
    #[field(integer, default = 10, required)]
    pub sequence: i32,
    #[field(selection, selection = [
        ("text", "Text"), ("number", "Number"), ("single", "Single choice"),
        ("multiple", "Multiple choice"), ("matrix", "Matrix"), ("file", "File upload")
    ], required, default = "text", string = "Answer type")]
    pub kind: Option<Arc<str>>,
    #[field(boolean, required, default = false)]
    pub required: bool,
    #[field(
        one2many,
        comodel = "survey.option",
        inverse_name = "question_id",
        copy = true,
        string = "Answer options"
    )]
    pub option_ids: Vec<RecId>,
}

#[model(
    name = "survey.option", description = "Survey Option", rec_name = "title", order = "sequence, id",
    company_access = parent(edge = "question_id"),
    constraints = [("_title", "CHECK (btrim(title) <> '')", "Enter an option label.")]
)]
pub struct OptionChoice {
    #[field(
        many2one,
        comodel = "survey.question",
        required,
        index,
        ondelete = "cascade"
    )]
    pub question_id: Option<RecId>,
    #[field(char, required, string = "Label")]
    pub title: Option<Arc<str>>,
    #[field(integer, default = 10, required)]
    pub sequence: i32,
    #[field(
        boolean,
        required,
        default = false,
        string = "Matrix row",
        help = "For matrix questions, leave this off for a column."
    )]
    pub is_row: bool,
    #[field(boolean, required, default = false, string = "Correct answer")]
    pub correct: bool,
    #[field(
        integer,
        compute = "_compute_count",
        string = "Responses selecting this option"
    )]
    pub count: i32,
}

#[model(
    name = "survey.invite", description = "Survey Invitation", rec_name = "id", order = "id desc",
    company_access = parent(edge = "survey_id"),
    constraints = [("_token", "UNIQUE (token_hash)", "This invitation already exists.")]
)]
pub struct Invite {
    #[field(
        many2one,
        comodel = "survey.survey",
        required,
        index,
        ondelete = "restrict",
        readonly
    )]
    pub survey_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        required,
        ondelete = "restrict",
        readonly,
        string = "Issued by"
    )]
    pub issuer_id: Option<RecId>,
    #[field(char, size = 254, readonly, string = "Recipient")]
    pub email: Option<Arc<str>>,
    #[field(selection, selection = [("public", "Public"), ("invite", "Single use")], required, readonly)]
    pub access_mode: Option<Arc<str>>,
    #[field(char, required, readonly, copy = false, secret = true, groups = ".")]
    pub token_hash: Option<Arc<str>>,
    #[field(
        boolean,
        required,
        default = false,
        readonly,
        string = "Single-use link used"
    )]
    pub used: bool,
    #[field(boolean, required, default = false, readonly)]
    pub revoked: bool,
}

#[model(
    name = "survey.input", description = "Survey Response", rec_name = "id", order = "id desc",
    company_access = parent(edge = "survey_id"),
    constraints = [("_certificate", "UNIQUE (certificate)", "Certificate references must be unique.")]
)]
pub struct Input {
    #[field(
        many2one,
        comodel = "survey.survey",
        required,
        index,
        ondelete = "restrict",
        readonly
    )]
    pub survey_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "survey.invite",
        required,
        index,
        ondelete = "restrict",
        readonly,
        string = "Invitation"
    )]
    pub invite_id: Option<RecId>,
    #[field(selection, selection = [("done", "Completed")], required, default = "done", readonly)]
    pub state: Option<Arc<str>>,
    #[field(float, digits = 0, readonly, aggregator = "avg", string = "Score (%)")]
    pub score: Decimal,
    #[field(boolean, readonly)]
    pub passed: bool,
    #[field(boolean, readonly)]
    pub certified: bool,
    #[field(char, readonly, string = "Certificate reference")]
    pub certificate: Option<Arc<str>>,
    #[field(
        one2many,
        comodel = "survey.input.line",
        inverse_name = "input_id",
        readonly,
        copy = false,
        string = "Answers"
    )]
    pub line_ids: Vec<RecId>,
}

#[model(
    name = "survey.input.line", description = "Survey Answer", rec_name = "question_id", order = "input_id desc, id",
    company_access = parent(edge = "input_id"),
    constraints = [("_one_answer", "UNIQUE (input_id, question_id)", "Each question accepts one answer per response.")]
)]
pub struct InputLine {
    #[field(
        many2one,
        comodel = "survey.input",
        required,
        index,
        ondelete = "restrict",
        readonly,
        string = "Response"
    )]
    pub input_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "survey.question",
        required,
        index,
        ondelete = "restrict",
        readonly
    )]
    pub question_id: Option<RecId>,
    #[field(selection, selection = [
        ("text", "Text"), ("number", "Number"), ("single", "Single choice"),
        ("multiple", "Multiple choice"), ("matrix", "Matrix"), ("file", "File upload")
    ], related = "question_id.kind", readonly, string = "Answer type")]
    pub kind: Option<Arc<str>>,
    #[field(text, readonly, string = "Text answer")]
    pub text_value: Option<Arc<str>>,
    #[field(float, digits = 0, readonly, string = "Number")]
    pub number_value: Decimal,
    #[field(
        many2many,
        comodel = "survey.option",
        readonly,
        string = "Selected options"
    )]
    pub option_ids: Vec<RecId>,
    #[field(json, readonly)]
    pub matrix_value: Option<erp_sdk::serde_json::Value>,
    #[field(char, readonly, string = "Uploaded file")]
    pub file_name: Option<Arc<str>>,
    #[field(
        binary,
        readonly,
        groups = "survey.group_survey_manager",
        string = "File"
    )]
    pub file_data: Option<Blob>,
}

/// A child edit and link issuance must conflict even when neither changes a survey
/// field. Publish a new parent tuple so a stale repeatable-read snapshot retries.
pub(crate) async fn lock_survey(tx: &mut Transaction, surveys: &Records) -> Result<()> {
    surveys.check_access(tx, Operation::Write).await?;
    surveys.lock_for_update(tx, true).await?;
    tx.flush().await?;
    // No field value changes. The tuple version alone fences edits under repeatable read.
    tx.execute(
        "UPDATE survey_survey SET write_date = write_date WHERE id = ANY($1::bigint[])",
        &[&surveys.ids()],
    )
    .await?;
    Ok(())
}

async fn check_editable(tx: &mut Transaction, surveys: &Records) -> Result<()> {
    lock_survey(tx, surveys).await?;
    // Check existence on the authorized parents even when an extra record rule hides
    // individual responses or invitations. No respondent data leaves this check.
    if !tx.query(
        "SELECT 1 WHERE EXISTS (SELECT FROM survey_invite WHERE survey_id = ANY($1::bigint[]) AND NOT revoked)
                       OR EXISTS (SELECT FROM survey_input WHERE survey_id = ANY($1::bigint[]))",
        &[&surveys.ids()],
    ).await?.is_empty() {
        return Err(Error::validation(
            "Revoke outstanding links before editing. A survey with responses can only be archived.",
        ));
    }
    Ok(())
}

macro_rules! reject_upsert {
    ($ty:ident) => {
        #[methods($ty, addon = "survey")]
        impl $ty {
            #[method(override)]
            async fn upsert(
                _this: &RecordSet<$ty>,
                _tx: &mut Transaction,
                _call: UpsertCall,
                _sup: Super,
            ) -> Result<UpsertResult> {
                Err(Error::validation(
                    "Use the survey workflow to change these records.",
                ))
            }
        }
    };
}

#[methods(Survey, addon = "survey")]
impl Survey {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<Survey>,
        tx: &mut Transaction,
        fields: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let company = fields.iter().any(|s| s == "company_id");
        let mut values: ValueMap = sup.call(tx, this.as_records(), (fields,)).await?;
        if company && let Some(id) = this.env().company_id()? {
            values
                .entry("company_id".to_owned())
                .or_insert(Value::Int(id));
        }
        Ok(values)
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<Survey>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("company_id") {
            return Err(Error::validation(
                "Create a separate survey for another company.",
            ));
        }
        if vals.commands("question_ids").is_some()
            || [
                "title",
                "access_mode",
                "scoring",
                "pass_mark",
                "certification",
            ]
            .iter()
            .any(|name| vals.contains(name))
        {
            check_editable(tx, this.as_records()).await?;
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    // Nested one2many fields are read-only in a line editor. Open the full
    // question form so managers can maintain options in the current survey.
    #[method]
    #[rpc(effect = read)]
    async fn action_manage_questions(
        this: &RecordSet<Survey>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let survey = this.ensure_one()?.as_records();
        survey.check_access(tx, Operation::Write).await?;
        let id = survey.int()?;
        Ok(Value::Json(Arc::new(json!({
            "type":"ir.actions.act_window", "name":"Questions and options", "res_model":"survey.question",
            "target":"current", "views":[[false,"list"],[false,"form"]],
            "domain":[["survey_id","=",id]], "context":{"default_survey_id":id}
        }))))
    }

    #[method]
    #[rpc(effect = read)]
    async fn action_results(this: &RecordSet<Survey>, tx: &mut Transaction) -> Result<Value> {
        drilldown(
            tx,
            this.as_records(),
            "Answers",
            "survey.input.line",
            "input_id.survey_id",
        )
        .await
    }

    #[method]
    #[rpc(effect = read)]
    async fn action_responses(this: &RecordSet<Survey>, tx: &mut Transaction) -> Result<Value> {
        drilldown(
            tx,
            this.as_records(),
            "Responses",
            "survey.input",
            "survey_id",
        )
        .await
    }

    #[method]
    #[rpc(effect = read)]
    async fn action_option_counts(this: &RecordSet<Survey>, tx: &mut Transaction) -> Result<Value> {
        let survey = this.ensure_one()?.as_records();
        survey.check_access(tx, Operation::Read).await?;
        Ok(Value::Json(Arc::new(json!({
            "type":"ir.actions.act_window", "name":"Responses by option", "res_model":"survey.option",
            "target":"current", "views":[[false,"list"],[false,"form"]], "context":{"create":false},
            "domain":[["question_id.survey_id","=",survey.int()?], ["is_row","=",false]]
        }))))
    }
}

async fn drilldown(
    tx: &mut Transaction,
    record: &Records,
    name: &str,
    model: &str,
    field: &str,
) -> Result<Value> {
    record
        .ensure_one()?
        .check_access(tx, Operation::Read)
        .await?;
    Ok(Value::Json(Arc::new(json!({
        "type":"ir.actions.act_window", "name":name, "res_model":model, "target":"current",
        "views":[[false,"list"],[false,"form"]], "domain":[[field,"=",record.int()?]]
    }))))
}

async fn guard_parent(tx: &mut Transaction, parent: &Records) -> Result<()> {
    if parent.model_name() == "survey.question" {
        parent.check_access(tx, Operation::Write).await?;
        let surveys = parent.related(tx, "survey_id").await?;
        check_editable(tx, &surveys).await
    } else {
        check_editable(tx, parent).await
    }
}

macro_rules! survey_detail {
    ($ty:ident, $parent:literal, $field:literal) => {
        #[methods($ty, addon = "survey")]
        impl $ty {
            #[method(override)]
            async fn create(
                this: &RecordSet<$ty>,
                tx: &mut Transaction,
                rows: Vec<RawVals>,
                sup: Super,
            ) -> Result<Records> {
                let ids = rows
                    .iter()
                    .map(|row| match row.get($field) {
                        Some(Cell::Id(id)) => Ok(*id),
                        _ => Err(Error::validation(
                            "Choose the parent record of the survey item.",
                        )),
                    })
                    .collect::<Result<Vec<_>>>()?;
                let parent = this.env().records($parent)?.browse(ids)?;
                guard_parent(tx, &parent).await?;
                sup.call(tx, this.as_records(), (rows,)).await
            }

            #[method(override)]
            async fn write(
                this: &RecordSet<$ty>,
                tx: &mut Transaction,
                vals: RawVals,
                sup: Super,
            ) -> Result<()> {
                let records = this.as_records();
                records.check_access(tx, Operation::Write).await?;
                if vals.contains($field) {
                    return Err(Error::validation(
                        "Survey items cannot move between records.",
                    ));
                }
                let parent = records.related(tx, $field).await?;
                guard_parent(tx, &parent).await?;
                sup.call(tx, records, (vals,)).await
            }

            #[method(override)]
            async fn unlink(this: &RecordSet<$ty>, tx: &mut Transaction, sup: Super) -> Result<()> {
                let records = this.as_records();
                records.check_access(tx, Operation::Unlink).await?;
                let parent = records.related(tx, $field).await?;
                guard_parent(tx, &parent).await?;
                sup.call(tx, records, ()).await
            }
        }
        reject_upsert!($ty);
    };
}
survey_detail!(Question, "survey.survey", "survey_id");
survey_detail!(OptionChoice, "survey.question", "question_id");
reject_upsert!(Survey);

#[methods(Question, addon = "survey")]
impl Question {
    #[constrains("kind", "option_ids")]
    async fn _check_options(this: &RecordSet<Question>, tx: &mut Transaction) -> Result<()> {
        for item in this.as_records().iter() {
            let (Cell::Str(kind), Cell::Str(title)) =
                (item.cell(tx, "kind").await?, item.cell(tx, "title").await?)
            else {
                return Err(Error::validation("Choose an answer type."));
            };
            if matches!(kind.as_ref(), "text" | "number" | "file")
                && !item.related(tx, "option_ids").await?.is_empty()
            {
                return Err(Error::validation(format!(
                    "Remove the answer options of \"{title}\" before you change its answer type."
                )));
            }
        }
        Ok(())
    }
}

#[methods(OptionChoice, addon = "survey")]
impl OptionChoice {
    #[constrains("question_id", "is_row", "correct")]
    async fn _check_kind(this: &RecordSet<OptionChoice>, tx: &mut Transaction) -> Result<()> {
        for item in this.as_records().iter() {
            let question = item.related(tx, "question_id").await?;
            let Cell::Str(kind) = question.cell(tx, "kind").await? else {
                return Err(Error::validation("Choose an answer type."));
            };
            match kind.as_ref() {
                "single" | "multiple" if item.cell(tx, "is_row").await? != Cell::Bool(true) => {}
                "matrix" if item.cell(tx, "correct").await? != Cell::Bool(true) => {}
                _ => {
                    return Err(Error::validation(
                        "Use rows only for matrix questions and correct answers only for single or multiple choice.",
                    ));
                }
            }
        }
        Ok(())
    }

    #[compute(depends = [], depends_context = ["uid", "allowed_company_ids"])]
    async fn _compute_count(
        this: &RecordSet<OptionChoice>,
        tx: &mut Transaction,
        out: &mut Assign<'_, OptionChoice>,
    ) -> Result<()> {
        let ids = this.as_records().ids();
        let mut counts = BTreeMap::new();
        if !ids.is_empty() {
            let groups = this
                .env()
                .records("survey.input.line")?
                ._read_group(
                    tx,
                    ReadGroup::new(Domain::field("option_ids")?.in_(ids))
                        .groupby(["option_ids"])
                        .aggregates(["__count"]),
                )
                .await?;
            for row in groups.rows() {
                let (Some(id), Some(GroupValue::Int(total))) = (row[0].record_id(), row.get(1))
                else {
                    return Err(Error::invariant("Unexpected survey result grouping."));
                };
                counts.insert(
                    id.get(),
                    i32::try_from(*total).map_err(|_| {
                        Error::validation("This option has more responses than can be displayed.")
                    })?,
                );
            }
        }
        for (index, id) in this.rec_ids().iter().enumerate() {
            out.set(
                index,
                Self::COUNT,
                id.as_real()
                    .or(id.origin())
                    .and_then(|row| counts.get(&row.get()))
                    .copied()
                    .unwrap_or(0),
            )?;
        }
        Ok(())
    }

    #[method]
    #[rpc(effect = read)]
    async fn action_answers(this: &RecordSet<OptionChoice>, tx: &mut Transaction) -> Result<Value> {
        drilldown(
            tx,
            this.as_records(),
            "Answers for this option",
            "survey.input.line",
            "option_ids",
        )
        .await
    }
}

// The public adapter may create responses and consume a token after authorization.
// Neither the manager nor an elevated completion hook may rewrite the evidence.
macro_rules! evidence {
    ($ty:ident) => {
        #[methods($ty, addon = "survey")]
        impl $ty {
            #[method(override)]
            async fn write(
                this: &RecordSet<$ty>,
                tx: &mut Transaction,
                vals: RawVals,
                sup: Super,
            ) -> Result<()> {
                if this.as_records().model_name() == "survey.invite"
                    && this.env().su()
                    && vals.len() == 1
                    && ["revoked", "used"]
                        .iter()
                        .any(|flag| vals.get(flag) == Some(&Cell::Bool(true)))
                {
                    return sup.call(tx, this.as_records(), (vals,)).await;
                }
                Err(Error::access(
                    "Survey invitations and completed answers cannot be edited.",
                ))
            }

            #[method(override)]
            async fn unlink(
                _this: &RecordSet<$ty>,
                _tx: &mut Transaction,
                _sup: Super,
            ) -> Result<()> {
                Err(Error::access(
                    "Survey invitations and completed answers cannot be deleted.",
                ))
            }
        }
        reject_upsert!($ty);
    };
}
evidence!(Invite);
evidence!(Input);
evidence!(InputLine);
