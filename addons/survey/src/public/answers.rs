// SPDX-License-Identifier: MIT OR Apache-2.0
//! Validate a whole submission before writing the first record.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

const MAX_FILE_BYTES: usize = 512 * 1024;

pub(super) struct Submission {
    pub score: Option<Decimal>,
    pub passed: Option<bool>,
    pub lines: Vec<RawVals>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MatrixCell {
    row_id: i64,
    option_id: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Upload {
    name: String,
    data: String,
}

fn invalid() -> Error {
    Error::validation("Check the answer type and the choices for each question.")
}

fn file(line: RawVals, value: Json, remaining: &mut usize) -> Result<RawVals> {
    let Upload { name, data } = serde_json::from_value(value).map_err(|_| invalid())?;
    if name.len() > 255
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
        || data.len() > MAX_FILE_BYTES.div_ceil(3) * 4
    {
        return Err(invalid());
    }
    let (stem, ext) = name.rsplit_once('.').ok_or_else(invalid)?;
    let bytes = STANDARD.decode(data).map_err(|_| invalid())?;
    let matches = match ext.to_ascii_lowercase().as_str() {
        "pdf" => bytes.starts_with(b"%PDF-") && bytes.trim_ascii_end().ends_with(b"%%EOF"),
        "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.ends_with(b"IEND\xaeB`\x82"),
        "jpeg" | "jpg" => bytes.starts_with(&[0xff, 0xd8, 0xff]) && bytes.ends_with(&[0xff, 0xd9]),
        _ => false,
    };
    if !matches || stem.trim().is_empty() || bytes.len() > *remaining {
        return Err(Error::validation(
            "Upload PDF, PNG or JPEG files totalling at most 512 KiB.",
        ));
    }
    *remaining -= bytes.len();
    Ok(line
        .set_cell("file_name", Cell::Str(name.into()))
        .set_cell("file_data", Cell::Bytes(bytes.into())))
}

fn selection(q: &Question, value: Json, line: RawVals) -> Result<(RawVals, bool)> {
    let mut selected = BTreeSet::new();
    let mut line = line;
    match q.kind.as_str() {
        "single" => {
            selected.insert(value.as_i64().ok_or_else(invalid)?);
        }
        "multiple" => {
            let ids = serde_json::from_value::<Vec<i64>>(value).map_err(|_| invalid())?;
            if ids.into_iter().any(|id| !selected.insert(id)) {
                return Err(invalid());
            }
        }
        "matrix" => {
            let cells = serde_json::from_value::<Vec<MatrixCell>>(value).map_err(|_| invalid())?;
            let mut matrix = BTreeMap::new();
            let rows: BTreeSet<_> = q.rows.iter().map(|(id, _)| *id).collect();
            for cell in cells {
                if !rows.contains(&cell.row_id)
                    || matrix.insert(cell.row_id, cell.option_id).is_some()
                {
                    return Err(invalid());
                }
                selected.insert(cell.option_id);
            }
            if q.required && matrix.len() != rows.len() {
                return Err(invalid());
            }
            let columns: BTreeMap<_, _> =
                q.choices.iter().map(|(id, label)| (*id, label)).collect();
            let mut descriptions = Vec::new();
            for (id, label) in &q.rows {
                if let Some(column) = matrix.get(id) {
                    let selected = columns.get(column).ok_or_else(invalid)?;
                    descriptions.push(format!("{label} → {selected}"));
                }
            }
            line = line
                .set_cell("matrix_value", Cell::Json(Arc::new(json!(matrix))))
                .set_cell("text_value", Cell::Str(descriptions.join("\n").into()));
        }
        _ => return Err(invalid()),
    }
    let choices = BTreeSet::from_iter(q.choices.iter().map(|(id, _)| *id));
    if selected.is_empty() || !selected.is_subset(&choices) {
        return Err(invalid());
    }
    let correct = selected == q.correct;
    let ids = selected
        .into_iter()
        .map(|id| RecId::from_real(id).ok_or_else(inconsistent))
        .collect::<Result<Vec<_>>>()?;
    Ok((
        line.set_commands("option_ids", [Command::Set(ids)]),
        correct,
    ))
}

pub(super) fn validate(
    questions: &[Question],
    answers: Vec<Answer>,
    link: &Link,
) -> Result<Submission> {
    let mut pending = BTreeMap::new();
    if answers.is_empty() || answers.len() > questions.len() {
        return Err(invalid());
    }
    for answer in answers {
        if pending.insert(answer.question_id, answer.value).is_some() {
            return Err(invalid());
        }
    }
    let mut remaining = MAX_FILE_BYTES;
    let mut lines = Vec::with_capacity(pending.len());
    let mut total = 0i64;
    let mut correct = 0i64;
    for q in questions {
        if !q.correct.is_empty() {
            total += 1;
        }
        let Some(value) = pending.remove(&q.id) else {
            if q.required {
                return Err(Error::validation("Answer all required questions."));
            }
            continue;
        };
        let line = RawVals::new().set_cell("question_id", Cell::Id(q.id));
        let answer = match q.kind.as_str() {
            "text" => {
                let text = value.as_str().ok_or_else(invalid)?;
                if text.trim().is_empty() || text.len() > 8192 || text.contains('\0') {
                    return Err(invalid());
                }
                line.set_cell("text_value", Cell::Str(text.into()))
            }
            "number" => {
                let Json::Number(number) = value else {
                    return Err(invalid());
                };
                let decimal =
                    Decimal::from_str_exact(&number.to_string()).map_err(|_| invalid())?;
                line.set_cell("number_value", Cell::Decimal(decimal))
            }
            "file" => file(line, value, &mut remaining)?,
            _ => {
                let (answer, hit) = selection(q, value, line)?;
                correct += i64::from(hit);
                answer
            }
        };
        lines.push(answer);
    }
    if !pending.is_empty() {
        return Err(invalid());
    }
    let (score, passed) = if link.scoring {
        if total == 0 {
            return Err(inconsistent());
        }
        // Compare the exact ratio. Rounding the displayed percentage must not turn a fail into a pass.
        (
            Some((Decimal::from(correct * 100) / Decimal::from(total)).round_dp(2)),
            Some(correct * 100 >= i64::from(link.pass_mark) * total),
        )
    } else {
        (None, None)
    };
    Ok(Submission {
        score,
        passed,
        lines,
    })
}
