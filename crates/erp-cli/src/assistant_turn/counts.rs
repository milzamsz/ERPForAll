// SPDX-License-Identifier: MIT OR Apache-2.0
//! Record counts constrain the read itself, including a replay of a previous selection.
use erp_fields::{Error, FieldType, Result};
use erp_orm::Transaction;
use erp_sdk::ai::{ToolCall, ToolSpec};
use serde_json::{Value as Json, json};

pub(super) fn requested(words: &[String]) -> bool {
    let words: Vec<_> = words.iter().map(String::as_str).collect();
    let order = words
        .iter()
        .any(|w| matches!(*w, "pesanan" | "order" | "orders"));
    let counting = words.windows(2).any(|pair| {
        matches!(
            pair,
            ["hitungan", "agregat"]
                | ["aggregate", "counts"]
                | ["count" | "counts", "only" | "by"]
                | ["only", "count" | "counts"]
                | ["record", "count" | "counts"]
        ) || order
            && matches!(
                pair,
                [
                    "jumlah" | "banyaknya" | "berapa" | "volume" | "hitung",
                    "pesanan" | "order"
                ] | ["hitung", "hanya" | "jumlah"]
                    | ["berapa", "banyak"]
                    | ["total", "pesanan" | "order"]
                    | ["jumlah", "sales"]
                    | ["jumlah", "total"]
                    | ["order", "volume" | "count" | "counts"]
                    | ["count", "of" | "orders" | "sales" | "confirmed" | "the"]
                    | ["number", "of"]
                    | ["how", "many"]
            )
    });
    // A second requested measure or supporting rows must remain possible. A negated
    // mention (e.g. "tanpa nilai uang") must never opt the user into reading that measure.
    counting
        && !words.iter().enumerate().any(|(i, word)| {
            matches!(
                *word,
                "omzet"
                    | "pendapatan"
                    | "nilai"
                    | "nominal"
                    | "harga"
                    | "rupiah"
                    | "amount"
                    | "amounts"
                    | "value"
                    | "values"
                    | "revenue"
                    | "turnover"
                    | "price"
                    | "prices"
                    | "quantity"
                    | "margin"
                    | "laba"
                    | "profit"
                    | "pendukung"
                    | "detail"
                    | "details"
                    | "underlying"
                    | "supporting"
                    | "rincian"
            ) && !words[i.saturating_sub(9)..i].iter().any(|w| {
                matches!(
                    *w,
                    "tanpa" | "jangan" | "bukan" | "without" | "no" | "not" | "exclude"
                )
            })
        })
}

pub(super) fn spec() -> Result<ToolSpec> {
    let base = erp_addon_ai_base::aggregate::aggregate_records_spec()?;
    let mut schema = base.input_schema().clone();
    let fields = schema
        .get_mut("properties")
        .ok_or_else(|| Error::programming("Missing aggregation tool properties."))?;
    fields["aggregates"] = json!({"type":"array","items":{"type":"string","enum":["id:count"]},
        "description":"Exactly one measure: id:count."});
    fields["groupby"]["description"] = json!(
        "Only requested dimensions such as state or date_order:month. Use [] for the total count."
    );
    fields["order"]["description"] = json!("Sort by a group field or id:count, or leave empty.");
    ToolSpec::new(
        base.name().clone(),
        "Count matching records once each. Use only id:count. Never read amounts, individual records or identities.",
        schema,
    )
    .map_err(|e| Error::programming(e.to_string()))
}

// Numeric amounts must not come back as grouping keys either. Text and relation
// labels can identify people. Only allow categories named in the question.
fn dimension(field: &str, ty: &FieldType, question: &str) -> bool {
    match ty {
        FieldType::Date
        | FieldType::Datetime
        | FieldType::Boolean
        | FieldType::Selection { .. } => true,
        FieldType::Char { .. } | FieldType::Many2one { .. } => {
            let key = field.trim_end_matches("_id");
            let lower = question.to_lowercase();
            !matches!(key, "name" | "display_name" | "email" | "phone" | "mobile")
                && lower.split(|c: char| !c.is_alphanumeric()).any(|word| {
                    word == key
                        || matches!(
                            (key, word),
                            ("country", "negara") | ("city", "kota") | ("region", "wilayah")
                        )
                })
        }
        _ => false,
    }
}

pub(super) fn check(tx: &Transaction, call: &ToolCall, question: &str) -> Result<()> {
    let invalid = || {
        Error::validation(
            "Use aggregate_records with only id:count, grouped by requested dates, status or named categories. Omit other measures and identifying fields.",
        )
    };
    match call.name() {
        "find_models" | "describe_model" | "render_canvas" | "compose_ui" => return Ok(()),
        "aggregate_records" if call.arguments()["aggregates"] == json!(["id:count"]) => {}
        _ => return Err(invalid()),
    }
    let args = call.arguments();
    let env = tx.env();
    let model = args["model"]
        .as_str()
        .and_then(|m| env.registry().model(m))
        .ok_or_else(invalid)?;
    let groups = args
        .get("groupby")
        .or_else(|| args.get("group_by"))
        .and_then(Json::as_array)
        .ok_or_else(invalid)?;
    for group in groups {
        let key = group.as_str().ok_or_else(invalid)?;
        let field = key.split_once(':').map_or(key, |(name, _)| name);
        if !model
            .field(field)
            .is_some_and(|f| dimension(field, &f.ty, question))
        {
            return Err(invalid());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant_turn::analysis::Analysis;
    use erp_fields::OnDelete;

    #[test]
    fn restrict_volume_but_preserve_explicitly_mixed_requests() {
        for question in [
            "Buat dasbor jumlah pesanan terkonfirmasi per bulan.",
            "Hitung hanya pesanan penjualan. Pakai hitungan agregat saja.",
            "Volume pesanan per bulan. Jangan ambil atau tampilkan nilai uang, nama maupun rincian dokumen.",
            "Berapa pesanan yang sudah dikonfirmasi, tanpa nominal?",
            "Berapa banyak pesanan yang terkonfirmasi?",
            "Berapa jumlah sales order bulan lalu?",
            "Total pesanan selama September tanpa nilai uang",
            "Monthly sales order volume, no amounts or names",
            "Compare sales order counts by status",
            "How many orders were confirmed in July?",
            "Count by country",
        ] {
            assert!(Analysis::new(question).counts_only, "{question}");
        }
        for question in [
            "Jumlah pesanan dan nilai penjualan per bulan.",
            "Bandingkan omzet dengan jumlah pesanan",
            "Show monthly revenue alongside our order counts",
            "Order volume with the supporting records",
            "How many quotations expire this week?",
            "Buat pesanan dengan jumlah unit lima",
        ] {
            assert!(!Analysis::new(question).counts_only, "{question}");
        }
    }

    #[test]
    fn grouped_counts_accept_requested_categories_but_not_amounts_or_record_ids() {
        let country = FieldType::Many2one {
            comodel: "res.country".into(),
            ondelete: OnDelete::SetNull,
        };
        let question = "Jumlah pesanan per negara tanpa nominal dan identitas";
        assert!(dimension("country_id", &country, question));
        assert!(dimension("country_id", &country, "Count by country"));
        assert!(dimension("date_order", &FieldType::Datetime, question));
        assert!(!dimension("id", &FieldType::Id, question));
        assert!(!dimension(
            "name",
            &FieldType::Char { size: None },
            "Only counts, no name"
        ));
        assert!(!dimension("partner_id", &country, question));
        assert!(!dimension(
            "amount_total",
            &FieldType::Monetary {
                currency_field: None
            },
            question
        ));
    }
}
