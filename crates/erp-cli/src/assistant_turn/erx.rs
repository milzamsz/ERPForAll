// SPDX-License-Identifier: MIT OR Apache-2.0
//! Present the authorized ERX read in its original order, without another model pass.
use super::category_revenue::{formatted, markdown_cell};
use erp_fields::{Error, Result};
use erp_sdk::ai::LabelledData;
use serde_json::{Value as Json, json};
use std::fmt::Write;

pub(crate) const QUEUE: &str = "erx.execution.preview";
const BRIEF: &str = "erx.work.agent_brief";

/// A provider must not follow a native ranking with a second, unverified ranking.
pub(super) fn is_report(
    call: &erp_sdk::ai::ToolCall,
    aliases: &super::configured_tools::Aliases,
) -> bool {
    let name = if let Some(alias) = aliases.get(call.name()) {
        alias.model.is_none().then_some(alias.target.as_str())
    } else if call.name() == "run_action" {
        call.arguments()["name"].as_str()
    } else {
        None
    };
    matches!(name, Some(QUEUE | BRIEF))
}

fn invalid() -> Error {
    Error::invariant("Invalid ERX priority report.")
}

/// Keep the head of the queue and its full document count under the tool payload limit.
/// The native status subtotals apply to the original page, not this shorter excerpt.
pub(crate) fn compact(value: &mut Json, limit: usize) -> Result<()> {
    let object = value.as_object_mut().ok_or_else(invalid)?;
    for key in ["total", "ready", "scheduled", "recorded", "completed"] {
        object.remove(key);
    }
    let count = object
        .get("document_count")
        .and_then(Json::as_u64)
        .ok_or_else(invalid)?;
    let Some(Json::Array(mut rows)) = object.remove("rows") else {
        return Err(invalid());
    };
    if count < rows.len() as u64
        || object.get("truncated").and_then(Json::as_bool) != Some(count > rows.len() as u64)
    {
        return Err(invalid());
    }
    let size = |v: &Json| {
        serde_json::to_vec(v)
            .map(|b| b.len())
            .map_err(|_| invalid())
    };
    let mut bytes = size(value)? + 10;
    let mut keep = 0;
    for row in &mut rows {
        row.as_object_mut().ok_or_else(invalid)?.retain(|k, _| {
            matches!(
                k.as_str(),
                "name" | "priority_rank" | "status" | "validity_date"
            )
        });
        bytes += size(row)? + 1;
        if bytes > limit {
            break;
        }
        keep += 1;
    }
    if keep == 0 {
        return Err(Error::validation(
            "Open the ERX queue to review these quotations.",
        ));
    }
    rows.truncate(keep);
    value["rows"] = Json::Array(rows);
    value["truncated"] = Json::Bool(count > keep as u64);
    Ok(())
}

pub(super) fn present(data: &LabelledData, id: bool) -> Result<Option<(String, Option<Json>)>> {
    let receipt = data.value();
    if data.source().tool().as_str() != "run_action" || receipt["status"] != "completed" {
        return Ok(None);
    }
    let queue = match (data.source().model(), receipt["name"].as_str()) {
        (Some("erx.execution"), Some(QUEUE)) => true,
        (Some("erx.work"), Some(BRIEF)) => false,
        _ => return Ok(None),
    };
    report(&receipt["result"], queue, id).map(Some)
}

fn report(input: &Json, queue: bool, id: bool) -> Result<(String, Option<Json>)> {
    let tr = |en: &'static str, ind: &'static str| if id { ind } else { en };
    let (title, columns, source) = if queue {
        (
            tr("My quotation follow-ups", "Tindak lanjut penawaran saya"),
            vec![
                tr("Rank", "Prioritas"),
                tr("Quotation", "Penawaran"),
                tr("Expires", "Berlaku hingga"),
                tr("Follow-up", "Tindak lanjut"),
            ],
            "rows",
        )
    } else {
        (
            tr("Operational priorities", "Prioritas operasional"),
            vec![
                tr("Rank", "Prioritas"),
                tr("Work", "Pekerjaan"),
                tr("Documents", "Dokumen"),
            ],
            "groups",
        )
    };
    let rows = input[source].as_array().ok_or_else(invalid)?;
    let scope = if queue {
        let count = input["document_count"].as_u64().ok_or_else(invalid)?;
        let shown = rows.len() as u64;
        if count < shown
            || (count > 0 && shown == 0)
            || input["truncated"].as_bool() != Some(count > shown)
        {
            return Err(invalid());
        }
        let from = input["from_date"].as_str().ok_or_else(invalid)?;
        let through = input["through_date"].as_str().ok_or_else(invalid)?;
        let unit = tr(if count == 1 { "document" } else { "documents" }, "dokumen");
        let mut scope = format!(
            "{} {unit} · {from} – {through}",
            formatted(count.into(), id)
        );
        if count > shown {
            if id {
                let _ = write!(scope, " · {shown} teratas ditampilkan");
            } else {
                let _ = write!(scope, " · Showing the first {shown}");
            }
        }
        scope
    } else {
        input["asOf"].as_str().ok_or_else(invalid)?.to_owned()
    };
    let mut text = format!("**{title}**\n\n{scope}");
    if rows.is_empty() {
        text.push_str(tr(
            "\n\nNo matching work.",
            "\n\nTidak ada pekerjaan yang sesuai.",
        ));
        return Ok((text, None));
    }
    let _ = write!(
        text,
        "\n\n| {} |\n|{}\n",
        columns.join(" | "),
        " --- |".repeat(columns.len())
    );
    let mut table = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        let rank = row["priority_rank"].as_u64().ok_or_else(invalid)?;
        if rank != index as u64 + 1 {
            return Err(invalid());
        }
        let name = row["name"].as_str().ok_or_else(invalid)?;
        let cells = if queue {
            let expires = row["validity_date"].as_str().ok_or_else(invalid)?;
            let status = match row["status"].as_str() {
                Some("ready") => tr("Needs follow-up", "Perlu tindak lanjut"),
                Some("scheduled") => tr("Scheduled", "Terjadwal"),
                Some("completed") => tr("Completed", "Selesai"),
                Some("recorded") => tr("In the log", "Tercatat"),
                _ => return Err(invalid()),
            };
            vec![
                rank.to_string(),
                name.to_string(),
                expires.to_string(),
                status.to_string(),
            ]
        } else {
            let count = row["document_count"].as_u64().ok_or_else(invalid)?;
            if row["count"] != count || count == 0 {
                return Err(invalid());
            }
            vec![
                rank.to_string(),
                name.to_string(),
                formatted(count.into(), id),
            ]
        };
        let _ = writeln!(
            text,
            "| {} |",
            cells
                .iter()
                .map(|v| markdown_cell(v))
                .collect::<Vec<_>>()
                .join(" | ")
        );
        table.push(cells);
    }
    Ok((
        text,
        Some(
            json!({"canvas_type":"table","title":format!("{title} · {scope}"),"data":{"columns":columns,"rows":table}}),
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use erp_sdk::ai::{DataSource, ToolName};

    fn receipt(tool: &str, model: &str, body: Json) -> LabelledData {
        let source =
            DataSource::new(ToolName::new(tool).unwrap(), Some(model.into()), vec![]).unwrap();
        LabelledData::new(source, body)
    }

    #[test]
    fn a_work_group_is_not_a_document_and_only_verified_reads_are_presented() -> Result<()> {
        let mut body = json!({"status":"completed","name":BRIEF,"result":{"asOf":"2026-12-19","groups":[
            {"name":"A|B","priority_rank":1,"count":2,"document_count":2}
        ]}});
        let render =
            |value: &Json| present(&receipt("run_action", "erx.work", value.clone()), true);
        let (text, card) = render(&body)?.unwrap();
        assert!(text.contains(r"| 1 | A\|B | 2 |"));
        assert_eq!(card.unwrap()["data"]["rows"], json!([["1", "A|B", "2"]]));
        assert!(present(&receipt("search_records", "erx.work", body.clone()), true)?.is_none());
        assert!(present(&receipt("run_action", "erx.execution", body.clone()), true)?.is_none());
        body["result"]["groups"][0]["count"] = json!(1);
        assert!(render(&body).is_err());
        body["status"] = json!("awaiting_approval");
        assert!(render(&body)?.is_none());
        Ok(())
    }

    fn queue(count: usize) -> Json {
        let rows: Vec<_> = (1..=count.min(100))
            .map(|rank| {
                json!({
                    "name": format!("Q{rank}"), "priority_rank":rank,
                    "validity_date":if rank == 1 {"2026-12-19"} else {"2026-12-22"},
                    "status":if rank == 1 {"scheduled"} else {"ready"},
                    "source_revision":"X".repeat(128)
                })
            })
            .collect();
        json!({"from_date":"2026-12-19","through_date":"2026-12-25",
            "document_count":count,"truncated":count>rows.len(),"total":rows.len(),"rows":rows})
    }

    #[test]
    fn a_later_unscheduled_quotation_cannot_jump_the_queue_in_either_view() -> Result<()> {
        let mut data = queue(2);
        let body = json!({"name":QUEUE, "status":"completed", "result":data});
        let (text, card) = present(&receipt("run_action", "erx.execution", body), true)?.unwrap();
        assert!(text.contains("2 dokumen ·"));
        assert!(text.contains(
            "| 1 | Q1 | 2026-12-19 | Terjadwal |\n| 2 | Q2 | 2026-12-22 | Perlu tindak lanjut |"
        ));
        assert_eq!(
            card.unwrap()["data"]["rows"],
            json!([
                ["1", "Q1", "2026-12-19", "Terjadwal"],
                ["2", "Q2", "2026-12-22", "Perlu tindak lanjut"]
            ])
        );
        data["rows"][1]["priority_rank"] = json!(1);
        assert!(report(&data, true, true).is_err());
        data = queue(2);
        data["document_count"] = json!(1);
        assert!(report(&data, true, true).is_err());
        let (empty, card) = report(&queue(0), true, false)?;
        assert!(empty.contains("0 documents ·"));
        assert!(card.is_none());
        Ok(())
    }

    #[test]
    fn full_counts_are_localized_even_when_rows_are_limited() -> Result<()> {
        let (text, card) = report(&queue(12345), true, true)?;
        assert!(text.contains("12.345 dokumen"));
        assert!(
            card.unwrap()["title"]
                .as_str()
                .unwrap()
                .contains("12.345 dokumen")
        );
        Ok(())
    }

    #[test]
    fn compacting_can_remove_fields_without_hiding_rows_or_losing_the_full_count() -> Result<()> {
        for (count, limit) in [(100, 16_384), (103, 1_024)] {
            let mut data = queue(count);
            assert!(serde_json::to_vec(&data).unwrap().len() > limit);
            compact(&mut data, limit)?;
            assert!(serde_json::to_vec(&data).unwrap().len() <= limit);
            assert_eq!(data["document_count"], count);
            assert!(data.get("total").is_none());
            assert!(data["rows"][0].get("source_revision").is_none());
            let shown = data["rows"].as_array().unwrap().len();
            assert_eq!(data["truncated"], count > 100);
            assert_eq!(shown == 100, count == 100);
            let (text, card) = report(&data, true, false)?;
            assert!(text.contains(&format!("{count} documents ·")));
            assert_eq!(text.contains("Showing the first"), count > 100);
            let card = card.unwrap();
            assert_eq!(
                card["title"]
                    .as_str()
                    .unwrap()
                    .contains("Showing the first"),
                count > 100
            );
            assert_eq!(card["data"]["rows"][shown - 1][0], shown.to_string());
        }
        assert!(compact(&mut queue(1), 1).is_err());
        Ok(())
    }
}
