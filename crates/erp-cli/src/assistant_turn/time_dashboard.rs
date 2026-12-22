// SPDX-License-Identifier: MIT OR Apache-2.0
//! A monetary time series needs a live date dimension, the matching total and a
//! drill-down. A snapshot action cannot supply the query behind these controls.
use super::{configured_tools, figures::Figures, surface::Composer};
use crate::{assistant_business::Business, assistant_read};
mod multi;
use erp_addon_ai_base::{aggregate, ui};
use erp_fields::{Error, Result};
use erp_sdk::ai::{ToolCall, ToolName, ToolSpec};
use serde::Deserialize;
use serde_json::{Value as Json, json};

pub(super) const GUIDE: &str = "Call compose_ui once to choose the live time series sources and presentation. For a sources array supply one entry per requested document type, never one per currency. Each short source title names the document type. Do not put currency filters in the domain. ERP partitions by currency. For sales and purchases use sale.order (state sale for confirmed orders), purchase.order (state purchase for confirmed orders), date_order and amount_total. For posted customer invoices or vendor bills use account.move with state posted, move_type out_invoice or in_invoice respectively, invoice_date and amount_total. The ERP reads the data and builds the whole-query amount and document count, chart, table and linked date filter. Do not supply figures, currency IDs or component definitions. Use the user's language. Use their requested title verbatim. For sent sales quotation expiry, call compose_ui directly with sale.order, validity_date, amount_total and state = sent. A date the user wants to try in the interactive filter is not a permanent restriction. Keep the entire requested period available. If the source is unclear, ask for clarification.";

#[derive(Debug, PartialEq)]
pub(super) struct Request {
    currencies: Vec<&'static str>,
    documents: Vec<multi::Document>,
    multiple: bool,
    sent_quotes: bool,
    all_dates: bool,
    daily: bool,
    monthly: bool,
}

// Use the narrower contract only for a live monetary series. Comparisons of growth,
// mixed workflows, free-form dashboards and count-only requests keep their tools.
impl Request {
    pub(super) fn detect(has: impl Fn(&[&str]) -> bool) -> Option<Self> {
        if !has(&["dashboard", "dasbor"])
            || !has(&[
                "tanggal",
                "date",
                "dates",
                "daily",
                "harian",
                "hari",
                "monthly",
                "bulanan",
                "bulan",
                "per minggu",
                "weekly",
                "mingguan",
                "quarterly",
                "triwulan",
                "kuartal",
                "tahunan",
                "yearly",
            ])
            || !has(&[
                "nilai", "nilainya", "nominal", "amount", "amounts", "value", "total",
            ])
            || has(&[
                "pivot",
                "approval",
                "persetujuan",
                "erx",
                "consolidated",
                "lintas perusahaan",
                "yoy",
                "pertumbuhan",
                "growth",
                "tanpa nominal",
                "tanpa nilai",
                "without amounts",
                "qty",
                "quantity",
                "quantities",
                "kuantitas",
                "jumlah unit",
                "jumlah barang",
                "unit sold",
                "units sold",
                "margin",
                "rata rata",
                "average",
                "tanpa grafik",
                "without a chart",
                "tanpa tabel",
                "without a table",
                "convert to",
                "converted to",
                "konversikan ke",
                "dikonversi ke",
                "per pelanggan",
                "per produk",
                "by product",
                "by customer",
            ])
        {
            return None;
        }
        let currencies: Vec<_> = [
            ("IDR", has(&["idr", "rupiah"])),
            ("USD", has(&["usd"])),
            ("EUR", has(&["eur", "euro"])),
            ("SGD", has(&["sgd"])),
            ("JPY", has(&["jpy"])),
            ("GBP", has(&["gbp"])),
            ("AUD", has(&["aud"])),
            ("MYR", has(&["myr"])),
            ("CNY", has(&["cny", "rmb"])),
            ("THB", has(&["thb"])),
            ("HKD", has(&["hkd"])),
            ("CAD", has(&["cad"])),
            ("CHF", has(&["chf"])),
            ("NZD", has(&["nzd"])),
        ]
        .into_iter()
        .filter_map(|(code, present)| present.then_some(code))
        .collect();
        let documents = multi::Document::requested(&has);
        let multiple = currencies.len() > 1
            || documents.len() > 1
            || has(&[
                "multi currency",
                "multicurrency",
                "multi mata uang",
                "multimata uang",
                "lintas mata uang",
                "per mata uang",
                "tiap mata uang",
                "semua mata uang",
                "setiap mata uang",
                "masing masing mata uang",
                "each currency",
                "by currency",
                "all currencies",
                "lintas modul",
                "lintas domain",
                "cross domain",
            ]);
        if !multiple
            && (currencies.is_empty()
                || !has(&["jumlah", "berapa", "count", "how many", "volume"])
                || !has(&["table", "tabel", "rincian", "breakdown"])
                || !has(&[
                    "filter",
                    "rentang",
                    "range",
                    "pilih sendiri",
                    "ganti tanggal",
                    "change dates",
                ]))
        {
            return None;
        }
        let sent_quotes = has(&["penawaran", "quotation", "quotations", "quote", "quotes"])
            && has(&["terkirim", "sudah dikirim", "telah dikirim", "sent"])
            && has(&[
                "berakhir",
                "berakhirnya",
                "kedaluwarsa",
                "masa berlaku",
                "jatuh tempo",
                "expiry",
                "expiration",
                "expire",
            ])
            && (!has(&["pembelian", "purchase", "vendor", "rfq"])
                || has(&["penawaran penjualan", "sales quotations"]));
        Some(Self {
            currencies,
            documents,
            multiple,
            sent_quotes,
            monthly: has(&["bulanan", "per bulan", "tiap bulan", "monthly", "per month"]),
            daily: has(&[
                "per hari",
                "setiap hari",
                "tiap hari",
                "harian",
                "daily",
                "per day",
                "each day",
            ]),
            all_dates: has(&[
                "seluruh periode",
                "semua tanggal",
                "all dates",
                "entire period",
            ]),
        })
    }

    pub(super) fn spec(&self) -> Result<ToolSpec> {
        let schema = json!({
            "type":"object","additionalProperties":false,
            "properties":{
                "model":{"type":"string","description":"Readable ERP model, e.g. sale.order"},
                "date_field":{"type":"string","description":"Stored date field without interval, e.g. validity_date for quotation expiry"},
                "amount_field":{"type":"string","description":"Monetary field without aggregation suffix, e.g. amount_total"},
                "domain":{"type":"array","description":"Permanent filters only, e.g. [[\"state\",\"=\",\"sent\"]]. ERP applies company and currency.",
                    "items":{"type":"array","items":{"anyOf":[{"type":"string"},{"type":"number"},{"type":"boolean"}]}}},
                "period":{"type":"string","enum":["day","week","month","quarter","year"]},
                "variant":{"type":"string","enum":["bar","line"]},
                "layout":{"type":"string","enum":["tabs","side_by_side"]},
                "title":{"type":"string","description":"Dashboard name"},
                "date_label":{"type":"string","description":"Short human-readable date dimension label"}
            },
            "required":["model","date_field","amount_field","domain","period","variant","layout","title","date_label"]
        });
        let (schema, instructions) = if self.multiple {
            (
                json!({
                    "type":"object","additionalProperties":false,
                    "properties":{
                        "title":{"type":"string","description":"Overall dashboard name"},
                        "sources":{"type":"array","items":schema,
                            "description":"One to four sources, one per document type. No duplicates, currency filters or conversion."}
                    },
                    "required":["title","sources"]
                }),
                "Provide all document types once. ERP reads each source by currency and creates separate totals, charts and tables.",
            )
        } else {
            (
                schema,
                "Select one dated source. ERP supplies both views and all figures.",
            )
        };
        let Json::Object(schema) = schema else {
            return Err(Error::invariant("Invalid dashboard schema."));
        };
        ToolSpec::new(
            ToolName::new("compose_ui").map_err(invalid)?,
            format!("Build the live dashboard. {instructions}"),
            schema,
        )
        .map_err(invalid)
    }

    pub(super) async fn prepare(
        &self,
        ctx: &Business<'_>,
        call: &ToolCall,
        composer: &mut Composer,
        figures: &Figures,
        id: bool,
        tool_count: &mut i64,
    ) -> Result<(ToolCall, Option<ToolCall>)> {
        let dashboard = multi::Dashboard::parse(self, call.arguments())?;
        let mut tx = ctx.begin().await?;
        configured_tools::revalidate(&mut tx, "search_records", "aggregate_records", None).await?;
        let mut fields = Vec::new();
        for source in &dashboard.sources {
            let (currency, limit) = aggregate::monetary_series(
                &mut tx,
                &source.model,
                &source.amount_field,
                &source.date_field,
            )
            .await?;
            if source.domain.iter().any(|t| t[0] == currency) {
                return Err(Error::validation(
                    "Omit currency filters. ERP resolves the requested currency code.",
                ));
            }
            fields.push((currency, limit));
        }
        tx.rollback().await?;
        drop(tx);
        let series = dashboard
            .expand(self, &fields, ctx, call, tool_count)
            .await?;
        let layout = if self.multiple {
            dashboard.layout(&series, call, id)?
        } else {
            dashboard.sources[0].layout(call, self.currencies[0], id)?
        };
        figures.check_presentation(layout.name(), layout.arguments())?;
        // Only publish results after every source has passed its own audited read.
        let mut reads = Vec::new();
        for item in &series {
            let mut domains = Vec::new();
            *tool_count += 1;
            let rows = assistant_read::grouped_read(
                ctx.service,
                ctx.auth.clone(),
                ctx.secret.clone(),
                ctx.company,
                &item.query,
                Some(&mut domains),
            )
            .await?;
            reads.push((rows.data().clone(), domains));
        }
        composer.replace_series(reads);
        // A previous-read shortcut cannot represent several independent selections.
        let previous = (series.len() == 1).then(|| series[0].query.clone());
        Ok((layout, previous))
    }

    fn check(&self, source: &Source) -> Result<()> {
        if self.sent_quotes
            && (!self.multiple || source.model == "sale.order")
            && (source.model != "sale.order"
                || source.date_field != "validity_date"
                || source.amount_field != "amount_total"
                || !source.domain.contains(&json!(["state", "=", "sent"]))
                || source
                    .domain
                    .iter()
                    .any(|term| term[0] == "state" && *term != json!(["state", "=", "sent"])))
        {
            return Err(Error::validation(
                "For sent quotation expiry use sale.order with validity_date, amount_total and state = sent.",
            ));
        }
        if !ui::valid_title(&source.title)
            || !ui::valid_title(&source.date_label)
            || !matches!(
                source.period.as_str(),
                "day" | "week" | "month" | "quarter" | "year"
            )
            || !matches!(source.variant.as_str(), "line" | "bar")
            || !matches!(source.layout.as_str(), "tabs" | "side_by_side")
        {
            return Err(Error::validation(
                "Choose a calendar interval, layout and a bar or line chart with short plain labels.",
            ));
        }
        if self.daily && source.period != "day" {
            return Err(Error::validation("Choose day for a daily series."));
        }
        if self.monthly && !self.daily && source.period != "month" {
            return Err(Error::validation("Choose month for a monthly series."));
        }
        if self.all_dates
            && source.domain.iter().any(|term| {
                term[0] == source.date_field || (self.sent_quotes && term[0] == "date_order")
            })
        {
            return Err(Error::validation(
                "Leave the date range open. The live date control will filter it.",
            ));
        }
        Ok(())
    }
}

fn invalid(_: impl std::fmt::Display) -> Error {
    Error::validation(
        "Supply a dashboard title, date label, source model, date and amount fields, domain, period, chart and layout.",
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    model: String,
    date_field: String,
    amount_field: String,
    domain: Vec<Json>,
    period: String,
    title: String,
    date_label: String,
    variant: String,
    layout: String,
}

impl Source {
    fn query(
        &self,
        call: &ToolCall,
        limit: usize,
        currency: &str,
        currency_id: i64,
    ) -> Result<ToolCall> {
        let mut domain = self.domain.clone();
        domain.push(json!([currency, "=", currency_id]));
        let axis = format!("{}:{}", self.date_field, self.period);
        ToolCall::new(
            call.id().clone(),
            "aggregate_records".into(),
            json!({
                "model":self.model,"domain":domain,"groupby":[axis],
                "aggregates":[format!("{}:sum",self.amount_field),"id:count"],
                "order":format!("{axis} asc"),"limit":limit
            }),
        )
        .map_err(invalid)
    }

    fn layout(&self, call: &ToolCall, currency: &str, id: bool) -> Result<ToolCall> {
        let tr = |en, indo| if id { indo } else { en };
        let mut views = json!({"id":"views","component":"Row","children":["plot","rows"]});
        match self.layout.as_str() {
            "side_by_side" => {}
            "tabs" => {
                views["component"] = json!("Tabs");
                views["labels"] = json!([tr("Chart", "Grafik"), tr("Table", "Tabel")]);
            }
            _ => return Err(Error::validation("Use tabs or side_by_side.")),
        }
        // Composer obtains the matching whole-query total and links the same filter.
        let parts = json!([
            {"id":"root","component":"Column","children":["range","summary","views"]},
            {"id":"range","component":"Filter","kind":"date","label":self.date_label,"field":self.date_field,"panels":[0]},
            {"id":"summary","component":"Metric","title":format!("{} ({currency})",tr("Total amount and document count","Total nilai dan jumlah dokumen")),"panel":0},
            views,
            {"id":"plot","component":"Chart","variant":self.variant,"title":format!("{} · {}",tr("Amount","Nilai"),self.date_label),"panel":0},
            {"id":"rows","component":"Table","title":format!("{} · {}",tr("Breakdown","Rincian"),self.date_label),"panel":0}
        ]);
        ui::validate_layout(&parts, 1)?;
        ToolCall::new(
            call.id().clone(),
            "compose_ui".into(),
            json!({
                "title":self.title,"components_json":parts.to_string(),"revise":false
            }),
        )
        .map_err(invalid)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test assertions")]
    use super::*;
    use crate::assistant_turn::analysis::Analysis;

    #[test]
    fn only_interactive_monetary_series_use_the_source_picker() {
        let ask =
            "Dashboard with daily chart, table, amount, document count and date filter in USD";
        assert_eq!(Analysis::new(ask).timeline.unwrap().currencies, ["USD"]);
        for extra in [
            "by product",
            "and EUR by quantity",
            "and EUR with average price",
            "with approval",
            "include the records",
            "as a static slide",
            "with an editable form",
            "and growth",
            "no chart",
        ] {
            assert!(
                Analysis::new(&format!("{ask} {extra}")).timeline.is_none(),
                "{extra}"
            );
        }
        for other in [
            "Chart with a table of daily counts in USD",
            "Dashboard jumlah pesanan per hari dengan filter tanggal, grafik dan tabel",
            "Dashboard interaktif penjualan per pelanggan dalam rupiah",
        ] {
            assert!(Analysis::new(other).timeline.is_none());
        }
    }

    #[test]
    fn expiry_series_rejects_the_wrong_axis_scope_or_measure() {
        let request = Analysis::new("Dasbor penawaran terkirim. Grafik dan tabel harian menurut tanggal berakhir, jumlah dan nilai rupiah, filter untuk semua tanggal.").timeline.unwrap();
        let args = json!({"title":"Penawaran","model":"sale.order","date_field":"validity_date","amount_field":"amount_total","period":"day","domain":[["state","=","sent"]],"variant":"bar","layout":"tabs","date_label":"Batas waktu"});
        let valid = |v| request.check(&serde_json::from_value(v).unwrap()).is_ok();
        assert!(valid(args.clone()));
        for (key, value) in [
            ("model", json!("sale.order.line")),
            ("amount_field", json!("amount_tax")),
            ("date_field", json!("date_order")),
            ("period", json!("week")),
            ("domain", json!([])),
            (
                "domain",
                json!([["state", "=", "sent"], ["state", "=", "sale"]]),
            ),
            (
                "domain",
                json!([
                    ["state", "=", "sent"],
                    ["validity_date", "<=", "2026-01-15"]
                ]),
            ),
        ] {
            let mut v = args.clone();
            v[key] = value;
            assert!(!valid(v), "{key}");
        }
    }
}
