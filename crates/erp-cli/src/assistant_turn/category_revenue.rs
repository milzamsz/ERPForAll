// SPDX-License-Identifier: MIT OR Apache-2.0
//! Present a verified invoice report without another model round trip.
use erp_fields::{Decimal, Error, Result};
use erp_sdk::ai::{LabelledData, ToolCall, ToolCallId};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

pub(crate) const ACTION: &str = "account.move.revenue_by_product_category";

pub(super) fn direct_request(question: &str) -> bool {
    let words = question
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    matches!(
        words.as_str(),
        "breakdown omzet per kategori produk"
            | "omzet per kategori produk"
            | "tampilkan omzet per kategori produk"
            | "pendapatan per kategori produk"
            | "revenue by product category"
            | "breakdown of revenue by product category"
    )
}

fn calendar_date(raw: &str) -> Option<jiff::civil::Date> {
    raw.parse::<jiff::civil::Date>()
        .ok()
        .filter(|day| day.to_string() == raw && raw.len() == 10)
}

fn native_period(args: &Json) -> Option<Json> {
    if args.as_object()?.len() != 2 {
        return None;
    }
    let bound = |key: &str| -> Option<Option<jiff::civil::Date>> {
        match args[key].as_str()? {
            "" => Some(None),
            value => calendar_date(value).map(Some),
        }
    };
    let (from, through) = (bound("from_date")?, bound("through_date")?);
    if from.zip(through).is_some_and(|(lo, hi)| lo > hi) {
        return None;
    }
    Some(args.clone())
}

/// Preserve an unambiguous invoice period from the server-saved read. If the selection
/// uses other predicates, ordinary planning must decide how to carry those forward.
pub(super) fn period_arguments(previous: Option<&Json>) -> Option<Json> {
    let mut from = None;
    let mut through = None;
    if let Some(saved) = previous {
        let args = &saved["arguments"];
        if saved["tool"] == ACTION {
            return native_period(args);
        }
        let model = args["model"].as_str()?;
        // A ranked/limited list is a selection of records, not just a calendar period.
        let grouping = args.get("group_by").or_else(|| args.get("groupby"));
        if grouping.is_some_and(|group| {
            group.as_array().is_none_or(|fields| {
                fields.iter().any(|f| {
                    f.as_str().is_none_or(|f| {
                        !matches!(
                            f.split(':').next(),
                            Some(
                                "invoice_date"
                                    | "move_id.invoice_date"
                                    | "currency_id"
                                    | "company_currency_id"
                            )
                        )
                    })
                })
            })
        }) || args.get("having").is_some_and(|v| v != &json!([]))
            || args.get("offset").is_some_and(|v| v.as_u64() != Some(0))
            || args.get("limit").is_some_and(|v| !v.is_null())
                && grouping.is_some_and(|g| g.as_array().is_some_and(|g| !g.is_empty()))
        {
            return None;
        }
        if saved["tool"] != "aggregate_records"
            || !matches!(model, "account.move" | "account.move.line")
        {
            return None;
        }
        for pred in args["domain"].as_array()? {
            let [field, op, value] = pred.as_array()?.as_slice() else {
                return None;
            };
            let (field, op) = (field.as_str()?, op.as_str()?);
            match (model, field, op) {
                ("account.move", "state", "=")
                | ("account.move.line", "parent_state" | "move_id.state", "=")
                    if value == "posted" =>
                {
                    continue;
                }
                ("account.move.line", "display_type", "=") if value == "product" => continue,
                ("account.move", "move_type", "in")
                | ("account.move.line", "move_id.move_type", "in")
                    if value == &json!(["out_invoice", "out_refund"])
                        || value == &json!(["out_refund", "out_invoice"]) =>
                {
                    continue;
                }
                ("account.move", "invoice_date", _)
                | ("account.move.line", "move_id.invoice_date", _) => {}
                _ => return None,
            }
            let raw = value.as_str()?;
            let day = calendar_date(raw)?;
            let lower = |old: Option<jiff::civil::Date>, d| Some(old.map_or(d, |p| p.max(d)));
            let upper = |old: Option<jiff::civil::Date>, d| Some(old.map_or(d, |p| p.min(d)));
            match op {
                ">=" => from = lower(from, day),
                ">" => from = lower(from, day.tomorrow().ok()?),
                "<=" => through = upper(through, day),
                "<" => through = upper(through, day.yesterday().ok()?),
                "=" => {
                    from = lower(from, day);
                    through = upper(through, day);
                }
                _ => return None,
            }
        }
        if from.is_none() && through.is_none() || from.zip(through).is_some_and(|(lo, hi)| lo > hi)
        {
            return None;
        }
    }
    Some(
        json!({"from_date":from.map(|d|d.to_string()).unwrap_or_default(),
                "through_date":through.map(|d|d.to_string()).unwrap_or_default()}),
    )
}

pub(super) fn call(name: &str, args: Json) -> Result<ToolCall> {
    let id = ToolCallId::new(&format!("native_category_revenue_{name}"))
        .map_err(|e| Error::invariant(e.to_string()))?;
    ToolCall::new(id, name.into(), args).map_err(|e| Error::invariant(e.to_string()))
}

/// Use the same actor, company, action discovery and RPC as a model-requested read.
pub(super) async fn fetch(
    business: &crate::assistant_business::Business<'_>,
    catalog: &mut crate::assistant_business::Catalog,
    period: &Json,
) -> Result<Option<(erp_sdk::ai::ToolResult, Json)>> {
    let discover = call("find_actions", json!({"query":ACTION,"after":""}))?;
    let mut tx = business.begin().await?;
    let found = catalog
        .find(business.service, business.auth, &mut tx, &discover)
        .await?;
    tx.rollback().await?;
    if !found.data().value()["actions"]
        .as_array()
        .is_some_and(|entries| entries.iter().any(|entry| entry["name"] == ACTION))
    {
        return Ok(None);
    }
    let run = call(
        "run_action",
        json!({"name":ACTION,"arguments_json":period.to_string()}),
    )?;
    let action = crate::assistant_business::Action::parse(&run, catalog)?;
    business.run(action, &run, None).await.map(Some)
}

#[derive(Deserialize)]
struct Report {
    company_id: i64,
    currency: String,
    from_date: Option<String>,
    through_date: Option<String>,
    rows: Vec<Row>,
    total: String,
    line_count: u64,
    partial: bool,
    #[serde(default)]
    grouped_categories: usize,
}
#[derive(Deserialize, Serialize)]
struct Row {
    kind: String,
    label: String,
    amount: String,
    line_count: u64,
}

/// Fit a native action receipt into the Assistant's byte limit. The full JSON-2 RPC
/// report stays available. Keep the largest individual categories and all special rows.
pub(crate) fn compact_result(report: &mut Json, max_bytes: usize) -> Result<()> {
    let invalid = || Error::invariant("Invalid native category report.");
    let size = |v: &Json| {
        serde_json::to_vec(v)
            .map(|bytes| bytes.len())
            .map_err(|_| invalid())
    };
    let rows = std::mem::take(
        report
            .get_mut("rows")
            .and_then(Json::as_array_mut)
            .ok_or_else(invalid)?,
    );
    let mut categories = Vec::new();
    let mut special = Vec::new();
    for item in rows {
        let row: Row = serde_json::from_value(item).map_err(|_| invalid())?;
        let net = amount(&row.amount)?;
        match row.kind.as_str() {
            "category" => categories.push((net, row)),
            "uncategorized" if row.label == "Tanpa kategori" => special.push(row),
            "no_product" if row.label == "Tanpa produk" => special.push(row),
            _ => return Err(invalid()),
        }
    }
    categories.sort_by_key(|(net, _)| std::cmp::Reverse(net.abs()));
    // Reserve space for the folded row and count, including the longest decimal and u64.
    report["rows"] = serde_json::to_value(&special).map_err(|_| invalid())?;
    let mut bytes = size(report)? + 256;
    let mut kept = Vec::<Json>::new();
    let mut grouped_categories = 0usize;
    let mut folded_net = Decimal::ZERO;
    let mut folded_lines = 0u64;
    for (net, row) in categories {
        let count = row.line_count;
        let item = serde_json::to_value(row).map_err(|_| invalid())?;
        let cost = size(&item)? + 1;
        if kept.len() < 32 && cost <= 512 && bytes.saturating_add(cost) <= max_bytes {
            bytes += cost;
            kept.push(item);
        } else {
            grouped_categories += 1;
            folded_net = folded_net.checked_add(net).ok_or_else(invalid)?;
            folded_lines = folded_lines.checked_add(count).ok_or_else(invalid)?;
        }
    }
    kept.extend(std::mem::take(
        report
            .get_mut("rows")
            .and_then(Json::as_array_mut)
            .ok_or_else(invalid)?,
    ));
    if grouped_categories > 0 {
        kept.push(json!({"kind":"other_categories","label":"Kategori lainnya",
            "line_count":folded_lines,"amount":folded_net.to_string()}));
    }
    report["rows"] = Json::Array(kept);
    report["grouped_categories"] = json!(grouped_categories);
    if size(report)? > max_bytes {
        return Err(Error::validation(
            "The invoice summary exceeds the Assistant limit. Open the full native report.",
        ));
    }
    Ok(())
}

pub(super) fn markdown_cell(label: &str) -> String {
    let mut out = String::new();
    for c in label.chars() {
        match c {
            '\n' | '\r' | '\t' => out.push(' '),
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '|' | '\\' | '[' | ']' | '*' | '_' | '~' | '`' | '!' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}
fn amount(raw: &str) -> Result<Decimal> {
    raw.parse()
        .map_err(|_| Error::invariant("Invalid revenue amount."))
}

pub(super) fn formatted(value: Decimal, id: bool) -> String {
    let number = value.normalize().to_string();
    let (whole, fraction) = number
        .trim_start_matches('-')
        .split_once('.')
        .unwrap_or((number.trim_start_matches('-'), ""));
    let mut out = String::new();
    if number.starts_with('-') {
        out.push('-');
    }
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            out.push(if id { '.' } else { ',' });
        }
        out.push(c);
    }
    if !fraction.is_empty() {
        out.push(if id { ',' } else { '.' });
        out.push_str(fraction);
    }
    out
}

pub(super) fn present(data: &LabelledData, indonesian: bool) -> Result<Option<(String, Json)>> {
    let receipt = data.value();
    if data.source().tool().as_str() != "run_action"
        || data.source().model() != Some("account.move")
        || receipt["status"] != "completed"
        || receipt["name"] != ACTION
    {
        return Ok(None);
    }
    if receipt["result_omitted"] == true {
        return Err(Error::validation(
            "The category report is too large. Select a shorter period.",
        ));
    }
    let r: Report = serde_json::from_value(receipt["result"].clone())
        .map_err(|_| Error::invariant("Invalid native category report."))?;
    let (title, category, lines, value) = if indonesian {
        ("Omzet per kategori produk", "Kategori", "Baris", "Nilai")
    } else {
        ("Revenue by product category", "Category", "Lines", "Amount")
    };
    let total = match (r.partial, indonesian) {
        (false, _) => "Total",
        (true, true) => "Subtotal baris terklasifikasi",
        (true, false) => "Subtotal of classified lines",
    };
    let scope = if indonesian {
        format!(
            "Perusahaan {} · Faktur pelanggan yang diposting, setelah nota kredit dan sebelum pajak",
            r.company_id
        )
    } else {
        format!(
            "Company {} · Posted customer invoices, net of credit notes and excluding tax",
            r.company_id
        )
    };
    let period = match (r.from_date, r.through_date) {
        (Some(a), Some(b)) => format!(" · {a} – {b}"),
        (Some(a), None) => format!(" · {} {a}", if indonesian { "sejak" } else { "from" }),
        (None, Some(b)) => format!(" · {} {b}", if indonesian { "sampai" } else { "through" }),
        (None, None) => String::new(),
    };
    let currency = markdown_cell(&r.currency);
    let mut chat = format!(
        "**{title}**{period}\n\n{scope} ({currency}).\n\n| {category} | {lines} | {value} ({currency}) |\n| --- | ---: | ---: |"
    );
    let mut rows = Vec::with_capacity(r.rows.len() + 1);
    let invalid =
        || Error::invariant("Category rows did not reconcile to the reported invoice total.");
    let (mut sum, mut count) = (Decimal::ZERO, 0u64);
    for row in &r.rows {
        let net = amount(&row.amount)?;
        sum = sum.checked_add(net).ok_or_else(invalid)?;
        count = count.checked_add(row.line_count).ok_or_else(invalid)?;
        let amount = formatted(net, indonesian);
        chat.push_str(&format!(
            "\n| {} | {} | {amount} |",
            markdown_cell(&row.label),
            row.line_count
        ));
        rows.push(json!([row.label, row.line_count, amount]));
    }
    let total_amount = amount(&r.total)?;
    if count != r.line_count || sum != total_amount {
        return Err(invalid());
    }
    let amount = formatted(total_amount, indonesian);
    chat.push_str(&format!(
        "\n| **{total}** | **{}** | **{amount}** |",
        r.line_count
    ));
    rows.push(json!([total, r.line_count, amount]));
    if r.grouped_categories > 0 {
        let n = r.grouped_categories;
        chat.push_str(&if indonesian {
            format!("\n\nKategori lainnya merangkum {n} kategori agar tabel tetap ringkas.")
        } else {
            format!(
                "\n\nThe Kategori lainnya row combines {n} categories to keep the table compact."
            )
        });
    }
    if r.partial {
        chat.push_str(if indonesian {"\n\nSebagian baris tidak dapat diklasifikasikan dengan akses saat ini. Total mencakup baris yang dapat diklasifikasikan."}else{"\n\nSome lines could not be classified with your current access. The total covers classified lines."});
    }
    if r.rows.is_empty() && !r.partial {
        chat.push_str(if indonesian {
            "\n\nTidak ada baris faktur pelanggan yang cocok."
        } else {
            "\n\nNo matching customer invoice lines."
        });
    }
    let card = json!({"canvas_type":"table","title":format!("{title}{period}"),"data":{"columns":[category,lines,format!("{value} ({})",r.currency)],"rows":rows}});
    Ok(Some((chat, card)))
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    reason = "Assertions over known native report fixtures."
)]
mod tests {
    use super::*;

    #[test]
    fn category_revenue_and_capabilities_register_in_the_native_orm() {
        erp_testkit::Harness::builder([
            &erp_addon_base::ADDON,
            &erp_addon_web::ADDON,
            &erp_addon_uom::ADDON,
            &erp_addon_product::ADDON,
            &erp_addon_analytic::ADDON,
            &erp_addon_account::ADDON,
            &erp_addon_reporting::ADDON,
            &erp_addon_account_reporting::ADDON,
            &erp_addon_ai_base::ADDON,
        ])
        .require_sql_objects([
            &erp_addon_account::reconcile::history_guard::MANIFEST,
            &erp_addon_account_reporting::schema::MANIFEST,
        ])
        .check()
        .expect("native report and Assistant capabilities must build before upgrading a database");
    }
    #[test]
    fn only_unqualified_report_requests_can_run_without_interpreting_filters() {
        assert!(direct_request("Breakdown omzet per kategori produk?"));
        assert!(!direct_request(
            "Breakdown omzet per kategori produk untuk November 2026"
        ));
        assert!(!direct_request(
            "Omzet per kategori produk untuk customer X"
        ));
    }
    #[test]
    fn exact_amounts_and_category_names_are_safe_in_chat() -> Result<()> {
        assert_eq!(
            formatted(amount("-12345678901234.09")?, true),
            "-12.345.678.901.234,09"
        );
        assert_eq!(markdown_cell("A|[B]<C>"), "A\\|\\[B\\]&lt;C&gt;");
        Ok(())
    }

    #[test]
    fn previous_period_requires_verified_invoice_filters_and_preserves_calendar_endpoints() {
        let args = |model: &str, domain: Json| json!({"tool":"aggregate_records","arguments":{"model":model,"domain":domain}});
        assert_eq!(
            period_arguments(None),
            Some(json!({"from_date":"","through_date":""}))
        );
        let domain = json!([
            ["state", "=", "posted"],
            ["invoice_date", ">=", "2026-11-01"],
            ["invoice_date", "<", "2026-12-01"]
        ]);
        assert_eq!(
            period_arguments(Some(&args("account.move", domain.clone()))),
            Some(json!({"from_date":"2026-11-01","through_date":"2026-11-30"}))
        );
        for bad in [
            json!([["partner_id", "=", 7], ["invoice_date", ">=", "2026-11-01"]]),
            json!([["invoice_date", "=", "2026-02-30"]]),
            json!([["date", ">", "2026-01-01"]]),
            json!([
                ["invoice_date", ">", "2026-10-31"],
                ["invoice_date", "<", "2026-11-01"]
            ]),
            json!([
                "|",
                ["invoice_date", "=", "2026-04-04"],
                ["invoice_date", "=", "2026-04-09"]
            ]),
        ] {
            assert!(period_arguments(Some(&args("account.move", bad))).is_none());
        }
        for extra in [
            json!({"group_by":["product_id"]}),
            json!({"group_by":["invoice_date:month"],"limit":1}),
            json!({"having":[["balance:sum",">",0]]}),
            json!({"offset":2}),
        ] {
            let mut query = args("account.move", domain.clone());
            query["arguments"]
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert!(period_arguments(Some(&query)).is_none());
        }
        assert!(period_arguments(Some(&args("sale.order", domain))).is_none());
    }

    #[test]
    fn saved_native_period_accepts_only_two_exact_ordered_iso_bounds() {
        let marker = |a: Json| json!({"tool":ACTION,"arguments":a});
        for (from, through) in [
            ("", ""),
            ("", "2026-11-30"),
            ("2026-11-01", ""),
            ("2026-11-01", "2026-11-30"),
        ] {
            let args = json!({"from_date":from,"through_date":through});
            assert_eq!(period_arguments(Some(&marker(args.clone()))), Some(args));
        }
        for args in [
            json!({"from_date":"2026-12-01","through_date":"2026-11-30"}),
            json!({"from_date":"2026-02-29","through_date":""}),
            json!({"from_date":"2026-01-01T00:00:00","through_date":""}),
            json!({"from_date":"","through_date":"","company_id":2}),
            json!({"from_date":""}),
            json!({"from_date":null,"through_date":""}),
            json!({"from_date":"","extra":""}),
        ] {
            assert!(period_arguments(Some(&marker(args))).is_none());
        }
    }

    #[test]
    fn oversized_reports_keep_empty_categories_and_exact_net_revenue_within_the_byte_limit()
    -> Result<()> {
        use erp_sdk::ai::{DataSource, ToolName};
        let mut rows = Vec::new();
        for i in 1..=400 {
            rows.push(json!({"kind":"category","label":format!("Category {i}"),
                "amount":if i%2==0 {"2.25"} else {"-1.25"},"line_count":2}));
        }
        rows.extend([
            json!({"kind":"category","label":"Banyak ".repeat(8000),"amount":"230","line_count":2}),
            json!({"kind":"uncategorized","label":"Tanpa kategori","amount":"1200.25","line_count":2}),
            json!({"kind":"no_product","label":"Tanpa produk","amount":"-40.25","line_count":1})]);
        let mut report = json!({"company_id":1,"currency":"IDR","from_date":null,"through_date":null,
            "total":"1590.00","line_count":805,"partial":false,"rows":rows});
        assert!(serde_json::to_vec(&report).unwrap().len() > 16384);
        compact_result(&mut report, 16384)?;
        assert!(serde_json::to_vec(&report).unwrap().len() <= 16384);
        assert_eq!(report["grouped_categories"], 369);
        let rows = report["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 35);
        for (kind, label) in [
            ("uncategorized", "Tanpa kategori"),
            ("no_product", "Tanpa produk"),
            ("other_categories", "Kategori lainnya"),
        ] {
            assert!(
                rows.iter()
                    .any(|r| r["kind"] == kind && r["label"] == label)
            );
        }
        // The presenter independently verifies every decimal and count against the original total.
        let source = DataSource::new(
            ToolName::new("run_action").unwrap(),
            Some("account.move".into()),
            vec![],
        )
        .unwrap();
        let receipt = json!({"status":"completed","name":ACTION,"result":report});
        let (chat, card) = present(&LabelledData::new(source, receipt), true)?.unwrap();
        assert!(chat.contains("369 kategori"));
        assert_eq!(
            card["data"]["rows"].as_array().unwrap().last(),
            Some(&json!(["Total", 805, "1.590"]))
        );
        Ok(())
    }

    #[test]
    fn completed_native_receipt_orders_classified_rows_and_reconciles_both_outputs() -> Result<()> {
        use erp_sdk::ai::{DataSource, ToolName};
        let source = DataSource::new(
            ToolName::new("run_action").unwrap(),
            Some("account.move".into()),
            vec![],
        )
        .unwrap();
        let mut receipt = json!({"name":ACTION,"status":"completed","result":{
            "company_id":1,"currency":"IDR","from_date":"2026-11-01","through_date":"2026-11-30",
            "rows":[{"kind":"uncategorized","label":"Tanpa kategori","line_count":2,"amount":"12500.25"},
                    {"kind":"category","label":"A|B","line_count":1,"amount":"-500"}],
            "line_count":3,"total":"12000.25","partial":false
        }});
        let render = |v: &Json| present(&LabelledData::new(source.clone(), v.clone()), true);
        let (chat, card) = render(&receipt)?.unwrap();
        assert!(chat.contains("| Tanpa kategori | 2 | 12.500,25 |"));
        assert!(chat.contains("| **Total** | **3** | **12.000,25** |"));
        assert!(!chat.contains("akses"));
        assert_eq!(
            card["data"]["rows"],
            json!([
                ["Tanpa kategori", 2, "12.500,25"],
                ["A|B", 1, "-500"],
                ["Total", 3, "12.000,25"]
            ])
        );
        receipt["result"]["partial"] = json!(true);
        let (partial_chat, partial_card) = render(&receipt)?.unwrap();
        assert!(partial_chat.contains("akses"));
        assert_eq!(
            partial_card["data"]["rows"][2][0],
            "Subtotal baris terklasifikasi"
        );
        receipt["result"]["total"] = json!("0");
        assert!(render(&receipt).is_err());
        receipt["status"] = json!("awaiting_approval");
        assert!(render(&receipt)?.is_none());
        Ok(())
    }
}
