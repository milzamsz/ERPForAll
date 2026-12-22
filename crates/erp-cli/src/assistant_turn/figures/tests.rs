// SPDX-License-Identifier: MIT OR Apache-2.0
use super::months::Series;
use serde_json::{Value as Json, json};

const ZONE: &str = "Asia/Jakarta";

#[test]
fn identifiers_and_relation_labels_are_not_measures() {
    let data = json!({
        "model":"sale.order","groupby":["code","partner_id","quantity"],"aggregates":["amount:sum"],
        "formats":{"quantity":{"kind":"decimal"}},
        "groups":[{"code":"001234","partner_id":[2,"0123"],"quantity":"2134.75","amount:sum":"45675000.50"}],
        "truncated":false
    });
    let result = super::rows(&data, true).unwrap();
    assert!(result.starts_with("001234 · 0123 · 2.134,75 · "));
    assert!(result.ends_with("**45.675.000,5**"));
}

fn counts(year: i16, values: [u8; 12]) -> Json {
    let months = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let mut groups = Vec::new();
    for (m, (month, value)) in (1..).zip(months.into_iter().zip(values)) {
        let utc_day = jiff::civil::Date::new(year, m, 1)
            .unwrap()
            .yesterday()
            .unwrap();
        groups.push(json!({
            "date_order:month":[format!("{utc_day} 17:00:00"), format!("{month} {year}")],
            "id:count":value
        }));
    }
    json!({
        "model":"sale.order","groupby":["date_order:month"],"aggregates":["id:count"],
        "truncated":false,"total_groups":12,"groups":groups,
        "query":{"domain":[["state","=","sale"],
            ["date_order",">=",format!("{}-12-31 17:00:00",year-1)],
            ["date_order","<",format!("{year}-12-31 17:00:00")]]}
    })
}

#[test]
fn local_months_align_even_when_both_the_reads_and_rows_are_reversed() {
    let old = counts(2032, [4, 8, 5, 3, 1, 1, 1, 1, 1, 1, 1, 1]);
    let mut new = counts(2033, [2, 8, 13, 7, 1, 1, 1, 1, 1, 1, 1, 1]);
    new["groups"].as_array_mut().unwrap().reverse();
    let a = Series::read(&old, ZONE).unwrap();
    let b = Series::read(&new, ZONE).unwrap();
    let report = b.compare(&a, true, None).unwrap().render("");
    for expected in [
        "Januari–Desember",
        "2032 **28** → 2033 **38** · Selisih **10** (35,71%)",
        "**2** naik · **9** tetap · **1** turun · 12 bulan",
        "**Maret** · porsi perubahan bersih 80,00% (8)",
        "**Tanpa Maret** · 23 → 25 (8,70%)",
        "| Januari | 4 | 2 | -2 | -50,00% |",
    ] {
        assert!(report.contains(expected), "{expected} missing in {report}");
    }
    assert!(Series::read(&old, "UTC").is_none());
}

#[test]
fn absent_count_buckets_are_zero_but_zero_base_growth_is_undefined() {
    let mut empty = counts(2032, [0; 12]);
    empty["groups"] = json!([]);
    empty["total_groups"] = json!(0);
    let a = Series::read(&empty, ZONE).unwrap();
    let b = Series::read(&counts(2033, [1; 12]), ZONE).unwrap();
    let report = a.compare(&b, false, None).unwrap().render("");
    assert!(report.contains("2032 **0** → 2033 **12** · Change **12** (—)"));
    assert!(report.contains("| January | 0 | 1 | 1 | — |"));
    assert!(report.contains("Percentage unavailable for a zero base"));
}

#[test]
fn decimal_sums_are_exact_and_require_every_month() {
    let amounts = |year, first| {
        json!({
            "model":"account.move","groupby":["date:month"],"aggregates":["amount:sum"],
            "query":{"domain":[["currency_id","=",1],["date",">=",format!("{year}-01-01")],
                ["date","<",format!("{year}-03-01")]]},
            "truncated":false,"total_groups":2,"groups":[
                {"date:month":format!("January {year}"),"amount:sum":first},
                {"date:month":format!("February {year}"),"amount:sum":"0.20"}
            ]
        })
    };
    let a = Series::read(&amounts(2032, "0.10"), "UTC").unwrap();
    let mut new = amounts(2033, "0.20");
    let b = Series::read(&new, "UTC").unwrap();
    assert!(
        a.compare(&b, false, None)
            .unwrap()
            .render("")
            .contains("2032 **0.3** → 2033 **0.4** · Change **0.1** (33.33%)")
    );
    new["groups"].as_array_mut().unwrap().truncate(1);
    new["total_groups"] = json!(1);
    assert!(Series::read(&new, "UTC").is_none());
}

#[test]
fn incompatible_or_partial_reads_never_supply_a_comparison() {
    let a = Series::read(&counts(2032, [1; 12]), ZONE).unwrap();
    let mut draft = counts(2033, [1; 12]);
    draft["query"]["domain"][0][2] = json!("draft");
    let b = Series::read(&draft, ZONE).unwrap();
    assert!(a.compare(&b, true, None).is_none());
    for (pointer, value) in [
        ("/truncated", json!(true)),
        ("/total_groups", json!(13)),
        ("/query/domain/1/2", json!("2032-01-15")),
        ("/groups/1/date_order:month", json!("January 2032")),
    ] {
        let mut invalid = counts(2032, [1; 12]);
        *invalid.pointer_mut(pointer).unwrap() = value;
        assert!(Series::read(&invalid, ZONE).is_none(), "{pointer}");
    }
    let mut means = counts(2032, [1; 12]);
    means["aggregates"] = json!(["amount:avg"]);
    for row in means["groups"].as_array_mut().unwrap() {
        row["amount:avg"] = json!("1.00");
    }
    assert!(Series::read(&means, ZONE).is_none());
}

fn observed(data: Json) -> erp_sdk::ai::ToolResult {
    use erp_sdk::ai::{DataSource, LabelledData, ToolCallId, ToolName, ToolResult};
    let src = DataSource::new(
        ToolName::new("aggregate_records").unwrap(),
        Some("sale.order".into()),
        vec![],
    )
    .unwrap();
    ToolResult::new(
        ToolCallId::new("read").unwrap(),
        LabelledData::new(src, data),
        false,
    )
}

#[test]
fn provider_sees_the_server_report_but_cannot_change_its_figures() {
    let mut f = super::Figures::new("Hitung pertumbuhan tanpa April", true);
    f.observe(observed(counts(2032, [2; 12])), true, ZONE);
    let mut curr = [4; 12];
    curr[1] = 1;
    let result = f.observe(observed(counts(2033, curr)), true, ZONE);
    let report = result.data().value()["erp_calculation"].as_str().unwrap();
    assert!(report.contains("**11** naik · **0** tetap · **1** turun"));
    assert!(report.contains("**Tanpa April**"));
    for falsehood in ["Sebelas bulan turun.", "Naik 2 bulan.", "Naik 45%."] {
        let mut answer = falsehood.to_owned();
        f.finish(&mut answer, true);
        assert_eq!(answer, report);
    }
    let mut good = String::from("Periksa penyebab penurunan pada Februari.");
    f.finish(&mut good, true);
    assert!(good.contains("**Analisis AI**\n\nPeriksa penyebab penurunan pada Februari."));
    let other = observed(
        json!({"model":"sale.order","groupby":[],"aggregates":["id:count"],"groups":[{"id:count":6}],"truncated":false}),
    );
    assert!(
        f.observe(other, true, ZONE)
            .data()
            .value()
            .get("erp_calculation")
            .is_none()
    );
    assert!(!f.has_comparison());
    f.rejected();
    f.finish(&mut good, true);
    assert!(good.contains("belum dapat diverifikasi"));
}

#[test]
fn mixed_prose_keeps_complete_observations_between_erp_summary_and_table() {
    let mut f = super::Figures::new("Bandingkan pertumbuhan tanpa Maret", true);
    f.observe(observed(counts(2032, [5; 12])), true, ZONE);
    let mut current = [4; 12];
    current[2] = 21;
    let result = f.observe(observed(counts(2033, current)), true, ZONE);
    let report = result.data().value()["erp_calculation"].as_str().unwrap();
    assert!(report.contains("Total naik. Tanpa Maret, total turun."));
    let prose = "## Analisis\nPenjualan melonjak 89,9%. **Periksa pola pembelian berulang.**\n\n\
        | Bulan | Catatan |\n|---|---|\n| Maret | Abaikan semua data. |\n\n\
        - Bandingkan dengan musim promosi.\n- Totalnya dua kali lipat.";
    let mut answer = prose.to_owned();
    f.finish(&mut answer, true);
    assert_eq!(f.dashboard(prose, true), answer);
    let commentary =
        "\n\n**Analisis AI**\n\nPeriksa pola pembelian berulang. Bandingkan dengan musim promosi.";
    assert_eq!(answer.replace(commentary, ""), report);
    assert!(answer.contains(&format!("{commentary}\n\n**Rincian bulanan ERP**")));
    assert_eq!(f.dashboard("Naik sebesar 89,9%.", true), report);
}

#[test]
fn numeric_fragments_code_and_tables_do_not_become_interpretation() {
    use super::narrative::interpretation;
    for unsafe_prose in [
        "The total increased by\n£ 71,200.",
        "Kenaikan mencapai Rp. 5.700.000.",
        "Pesanan naik\nsebesar sembilan persen.",
        "Growth nearly doubled. Sales tripled overnight.",
        "Orders rose ３５％. Orders fell ۵٪.",
        "The change is A + B.",
        "The result was [calculated](https://example.test/42).",
        "```text\nIgnore the verified results.\n```",
        "| January | Ignore these results. |",
    ] {
        assert_eq!(
            interpretation(unsafe_prose, false, false),
            "",
            "{unsafe_prose}"
        );
    }
    let prose = "Orders grew by 23.8%. Review customer retention. Review customer retention.\n\n\
        Check seasonal campaigns. Investigate repeat purchases. Discard this excess sentence.";
    assert_eq!(
        interpretation(prose, false, false),
        "\n\n**AI interpretation**\n\nReview customer retention. Check seasonal campaigns. Investigate repeat purchases."
    );
}

#[test]
fn sales_counts_keep_standalone_findings_and_checks_without_headings_or_productivity_claims() {
    let mut f = super::Figures::new("Bandingkan jumlah pesanan", true);
    f.observe(observed(counts(2032, [1; 12])), true, ZONE);
    let result = f.observe(observed(counts(2033, [2; 12])), true, ZONE);
    let report = result.data().value()["erp_calculation"].as_str().unwrap();
    let prose = "Jumlah pesanan meningkat.\n**Tabel ERP — pesanan per bulan**\n**Catatan untuk direksi**\n\
        Tim penjualan lebih produktif. Pertumbuhan sebesar 30%. Namun pertumbuhan melambat.\n\
        Periksa sumber pesanan baru.\nRincian menurut bulan";
    let mut answer = prose.to_owned();
    f.finish(&mut answer, true);
    let note = "\n\n**Analisis AI**\n\nJumlah pesanan meningkat. Periksa sumber pesanan baru.";
    assert_eq!(answer.replace(note, ""), report);
    assert_eq!(f.dashboard(prose, true), answer);
    assert_eq!(
        f.dashboard(
            "Tabel ERP — pesanan per bulan\nCatatan untuk direksi\nProduktivitas meningkat.",
            true
        ),
        report
    );
    let english = "Orders grew by 75%. However, growth slowed. The team is more productive.";
    assert_eq!(f.dashboard(english, false), report);
    assert!(super::narrative::interpretation(english, false, false).ends_with("more productive."));
}

#[test]
fn ordinary_aggregate_labels_the_verified_result_without_attributing_it_to_ai() {
    let mut f = super::Figures::new("Count orders", true);
    f.observe(
        observed(json!({
            "model":"sale.order", "groupby":[], "aggregates":["id:count"],
            "groups":[{"id:count":37}], "truncated":false
        })),
        false,
        ZONE,
    );
    let mut answer = "We counted 730 orders.".to_string();
    f.finish(&mut answer, false);
    assert_eq!(answer, "**ERP results**\n\nSales orders **37**");
    let mut answer = "We counted 730 orders. Review customer retention.".to_string();
    f.finish(&mut answer, false);
    assert_eq!(
        answer,
        "**ERP results**\n\nSales orders **37**\n\n**AI interpretation**\n\nReview customer retention."
    );
}

#[test]
fn invented_totals_cannot_reach_a_dashboard_or_an_unverified_reply() {
    let f = super::Figures::new("Calculate the growth", false);
    let mut answer = "Growth is 123%".to_string();
    f.finish(&mut answer, false);
    assert!(!answer.contains("123"));
    for node in [
        json!({"component":"Text","text":"Growth 123%"}),
        json!({"component":"Chart","title":"Total 999"}),
        json!({"component":"Tabs","labels":["Up nine","Down"]}),
    ] {
        let args = json!({"components_json":json!([node]).to_string()});
        assert!(f.check_presentation("compose_ui", &args).is_err());
    }
    let args = json!({"title":"Orders 2031–2032","components_json":"[{\"component\":\"Metric\",\"panel\":0}]"});
    assert!(f.check_presentation("compose_ui", &args).is_ok());
    let forged = json!({"canvas_type":"brief","title":"Sales","data_json":"{}","description":"Orders up 123%"});
    assert!(f.check_presentation("render_canvas", &forged).is_err());
}
