// SPDX-License-Identifier: MIT OR Apache-2.0
//! The anonymous portal has only two commands. No answer key or respondent data leaves it.
use crate::{Input, invite};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{self, Value as Json, json};
use erp_sdk::{Context, Operation};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

mod answers;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PublicAction {
    Preview,
    Submit { answers: Vec<Answer> },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    question_id: i64,
    value: Json,
}

struct Link {
    id: i64,
    user: i64,
    company: i64,
    single_use: bool,
    survey: i64,
    title: String,
    scoring: bool,
    pass_mark: i32,
    certification: bool,
}

struct Question {
    id: i64,
    title: String,
    kind: String,
    required: bool,
    choices: Vec<(i64, String)>,
    rows: Vec<(i64, String)>,
    correct: BTreeSet<i64>,
}

fn unavailable() -> Error {
    Error::access("This survey link is unavailable.")
}

fn inconsistent() -> Error {
    Error::invariant("Invalid survey configuration.")
}

// Resolve by digest, never by a client-supplied record id. On submission, lock the
// invitation against concurrent use or revocation and the definition against editing.
async fn resolve(tx: &mut Transaction, token: &str, lock: bool) -> Result<Link> {
    if token.len() != 43
        || !token
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err(unavailable());
    }
    // Include revocations and single-use consumption buffered by this transaction.
    tx.flush().await?;
    let hash = invite::token_hash(token);
    let sql = "SELECT i.id::bigint,i.issuer_id::bigint,s.company_id::bigint,i.access_mode='invite',
                      s.id::bigint,s.title,s.scoring,s.pass_mark,s.certification
               FROM survey_invite i JOIN survey_survey s ON s.id=i.survey_id
               WHERE i.token_hash=$1 AND s.active AND NOT i.revoked AND NOT i.used
                 AND i.access_mode=s.access_mode AND i.access_mode IN ('invite','public')";
    let rows = if lock {
        tx.query(&format!("{sql} FOR SHARE OF s FOR UPDATE OF i"), &[&hash])
            .await?
    } else {
        tx.query(sql, &[&hash]).await?
    };
    let [row] = rows.as_slice() else {
        return Err(unavailable());
    };
    Ok(Link {
        id: row.try_get(0).map_err(|_| inconsistent())?,
        user: row.try_get(1).map_err(|_| inconsistent())?,
        company: row.try_get(2).map_err(|_| inconsistent())?,
        single_use: row.try_get(3).map_err(|_| inconsistent())?,
        survey: row.try_get(4).map_err(|_| inconsistent())?,
        title: row.try_get(5).map_err(|_| inconsistent())?,
        scoring: row.try_get(6).map_err(|_| inconsistent())?,
        pass_mark: row.try_get(7).map_err(|_| inconsistent())?,
        certification: row.try_get(8).map_err(|_| inconsistent())?,
    })
}

/// Determine the issuer for a fresh company-scoped transaction; execute checks it again.
pub async fn issuer(
    tx: &mut Transaction,
    token: &str,
    _action: &PublicAction,
) -> Result<(i64, i64)> {
    let link = resolve(tx, token, false).await?;
    Ok((link.user, link.company))
}

async fn questions(tx: &mut Transaction, survey: i64, scoring: bool) -> Result<Vec<Question>> {
    let rows = tx
        .query(
            "SELECT q.id::bigint,q.title,q.kind,q.required,o.id::bigint,o.title,o.is_row,o.correct
         FROM survey_question q LEFT JOIN survey_option o ON o.question_id=q.id
         WHERE q.survey_id=$1 ORDER BY q.sequence,q.id,o.sequence,o.id",
            &[&survey],
        )
        .await?;
    let mut list = Vec::<Question>::new();
    for row in rows {
        let id: i64 = row.try_get(0).map_err(|_| inconsistent())?;
        if list.last().is_none_or(|q| q.id != id) {
            list.push(Question {
                id,
                title: row.try_get(1).map_err(|_| inconsistent())?,
                kind: row.try_get(2).map_err(|_| inconsistent())?,
                required: row.try_get(3).map_err(|_| inconsistent())?,
                choices: Vec::new(),
                rows: Vec::new(),
                correct: BTreeSet::new(),
            });
        }
        let q = list.last_mut().ok_or_else(inconsistent)?;
        if let Some(option) = row
            .try_get::<_, Option<i64>>(4)
            .map_err(|_| inconsistent())?
        {
            let label: String = row.try_get(5).map_err(|_| inconsistent())?;
            let is_row: bool = row.try_get(6).map_err(|_| inconsistent())?;
            let correct: bool = row.try_get(7).map_err(|_| inconsistent())?;
            if is_row {
                q.rows.push((option, label));
            } else {
                q.choices.push((option, label));
            }
            if correct {
                q.correct.insert(option);
            }
        }
    }
    if list.is_empty() {
        return Err(Error::validation(
            "Add a question before sharing the survey.",
        ));
    }
    // A deployment may restrict individual questions or choices. Never publish
    // a partial questionnaire or evaluate a hidden answer key for that issuer.
    let env = tx.env();
    env.records("survey.question")?
        .browse(list.iter().map(|q| q.id))?
        .check_access(tx, Operation::Read)
        .await?;
    let options = list
        .iter()
        .flat_map(|q| q.choices.iter().chain(&q.rows).map(|(id, _)| *id));
    env.records("survey.option")?
        .browse(options)?
        .check_access(tx, Operation::Read)
        .await?;
    for q in &list {
        let valid = match q.kind.as_str() {
            "single" | "multiple" => {
                q.rows.is_empty()
                    && !q.choices.is_empty()
                    && (q.kind != "single" || q.correct.len() <= 1)
            }
            "matrix" => !q.rows.is_empty() && !q.choices.is_empty() && q.correct.is_empty(),
            "text" | "number" | "file" => q.choices.is_empty() && q.rows.is_empty(),
            _ => false,
        };
        if !valid {
            return Err(Error::validation(format!(
                "Check the options, matrix rows and answer keys of the question \"{}\".",
                q.title
            )));
        }
    }
    if scoring && list.iter().all(|q| q.correct.is_empty()) {
        return Err(Error::validation(
            "Select a correct answer on at least one scored question.",
        ));
    }
    Ok(list)
}

pub(crate) async fn validate_survey(
    tx: &mut Transaction,
    survey_id: i64,
    scoring: bool,
) -> Result<()> {
    questions(tx, survey_id, scoring).await.map(|_| ())
}

fn labels(options: &[(i64, String)]) -> Vec<Json> {
    options
        .iter()
        .map(|(id, label)| json!({"id":id,"label":label}))
        .collect()
}

fn preview(link: &Link, list: &[Question]) -> Json {
    let questions: Vec<_> = list
        .iter()
        .map(|q| {
            json!({
                "id":q.id,"title":q.title,"kind":q.kind,"required":q.required,
                "options":labels(&q.choices),"rows":labels(&q.rows)
            })
        })
        .collect();
    json!({"title":link.title,"questions":questions,"scored":link.scoring,
        "pass_mark":link.pass_mark,"certification":link.certification})
}

/// Only the portal adapter should call this method, under the original issuer.
pub async fn execute(tx: &mut Transaction, token: &str, action: PublicAction) -> Result<Json> {
    let link = resolve(tx, token, matches!(action, PublicAction::Submit { .. })).await?;
    let env = tx.env();
    if env.uid() != link.user
        || env.company_id()? != Some(link.company)
        || !tx.has_group(&env, "survey.group_survey_manager").await?
    {
        return Err(unavailable());
    }
    let survey = env.records("survey.survey")?.browse([link.survey])?;
    survey.check_access(tx, Operation::Read).await?;
    survey.check_access(tx, Operation::Write).await?;
    env.records("survey.invite")?
        .browse([link.id])?
        .check_access(tx, Operation::Read)
        .await?;
    let list = questions(tx, link.survey, link.scoring).await?;
    match action {
        PublicAction::Preview => Ok(preview(&link, &list)),
        PublicAction::Submit { answers } => {
            let submission = answers::validate(&list, answers, &link)?;
            tx.savepoint(async |tx| complete(tx, &link, submission).await)
                .await
        }
    }
}

async fn complete(
    tx: &mut Transaction,
    link: &Link,
    submission: answers::Submission,
) -> Result<Json> {
    let answers::Submission {
        score,
        passed,
        lines,
    } = submission;
    let certified = passed == Some(true) && link.certification;
    let certificate = certified.then(invite::new_token).transpose()?;
    let mut input = RawVals::new()
        .set_cell("survey_id", Cell::Id(link.survey))
        .set_cell("invite_id", Cell::Id(link.id))
        .set_cell("state", Cell::Str("done".into()))
        .set_cell("certified", Cell::Bool(certified));
    if let Some(value) = score {
        input = input
            .set_cell("score", Cell::Decimal(value))
            .set_cell("passed", Cell::Bool(passed == Some(true)));
    }
    if let Some(code) = &certificate {
        input = input.set_cell("certificate", Cell::Str(code.as_str().into()));
    }
    // Respondents have no CRUD grants. Only validated, company-local values are
    // written with elevation; completion extensions run as the original issuer.
    let env = tx
        .env()
        .with_context_replaced(Context::new())
        .sudo(true)
        .with_company(link.company)?;
    let created = env.records("survey.input")?.create(tx, vec![input]).await?;
    let id = created.ensure_one()?.id()?.ok_or_else(inconsistent)?.get();
    let values = lines
        .into_iter()
        .map(|line| line.set_cell("input_id", Cell::Id(id)))
        .collect();
    env.records("survey.input.line")?.create(tx, values).await?;
    if link.single_use {
        env.records("survey.invite")?
            .browse([link.id])?
            .write(tx, RawVals::new().set_cell("used", Cell::Bool(true)))
            .await?;
    }
    tx.env()
        .records("survey.input")?
        .browse([id])?
        .call::<_, ()>(tx, "_survey_completed", ())
        .await?;
    Ok(
        json!({"state":"done","scored":link.scoring,"score":score.map(|s|s.to_string()),
        "passed":passed,"certified":certified,"certificate":certificate}),
    )
}

#[methods(Input)]
impl Input {
    /// Override and call super to consume the saved lines inside the submission transaction.
    #[method]
    async fn _survey_completed(_this: &RecordSet<Input>, _tx: &mut Transaction) -> Result<()> {
        Ok(())
    }
}
