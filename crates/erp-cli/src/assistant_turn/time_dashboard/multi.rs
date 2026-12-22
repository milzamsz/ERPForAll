// SPDX-License-Identifier: MIT OR Apache-2.0
//! A dashboard compares document populations. A total always belongs to one
//! source and one currency, even when two populations happen to share a date.
use super::{
    Business, Error, Json, Request, Result, Source, ToolCall, assistant_read, invalid, json, ui,
};
use serde::Deserialize;
use std::collections::BTreeMap;

// Each series needs one time axis and one whole-query total in the eight-panel catalog.
const MAX_SERIES: usize = 4;

#[derive(Debug, PartialEq)]
pub(super) enum Document {
    Sales,
    Purchases,
    Invoice,
    Bill,
}

impl Document {
    pub(super) fn requested(has: impl Fn(&[&str]) -> bool) -> Vec<Self> {
        let both = has(&[
            "penjualan dan pembelian",
            "pembelian dan penjualan",
            "sales and purchases",
            "sales vs purchases",
            "penjualan vs pembelian",
        ]);
        [
            (
                Self::Sales,
                both || has(&[
                    "pesanan penjualan",
                    "order penjualan",
                    "penawaran penjualan",
                    "sales orders",
                    "sales order",
                    "sales quotations",
                ]),
            ),
            (
                Self::Purchases,
                both || has(&[
                    "pesanan pembelian",
                    "order pembelian",
                    "purchase orders",
                    "purchase order",
                ]),
            ),
            (
                Self::Invoice,
                has(&[
                    "faktur pelanggan",
                    "invoice pelanggan",
                    "faktur penjualan",
                    "customer invoices",
                    "customer invoice",
                ]),
            ),
            (
                Self::Bill,
                has(&[
                    "tagihan vendor",
                    "tagihan pemasok",
                    "faktur pembelian",
                    "vendor bills",
                    "vendor bill",
                ]),
            ),
        ]
        .into_iter()
        .filter_map(|(kind, wanted)| wanted.then_some(kind))
        .collect()
    }

    fn accepts(&self, source: &Source) -> bool {
        match self {
            Self::Sales => source.model == "sale.order",
            Self::Purchases => source.model == "purchase.order",
            Self::Invoice | Self::Bill => {
                let kind = if *self == Self::Invoice {
                    "out_invoice"
                } else {
                    "in_invoice"
                };
                source.model == "account.move"
                    && source.domain.contains(&json!(["move_type", "=", kind]))
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Dashboard {
    title: String,
    pub(super) sources: Vec<Source>,
}

pub(super) struct Series {
    index: usize,
    label: String,
    pub(super) query: ToolCall,
}

fn too_many() -> Error {
    Error::validation(
        "Select up to four document and currency combinations. Ask which to include rather than omitting a source.",
    )
}

impl Dashboard {
    pub(super) fn parse(request: &Request, args: &Json) -> Result<Self> {
        let dashboard: Self = if request.multiple {
            serde_json::from_value(args.clone()).map_err(invalid)?
        } else {
            let source: Source = serde_json::from_value(args.clone()).map_err(invalid)?;
            Self {
                title: source.title.clone(),
                sources: vec![source],
            }
        };
        let sources = &dashboard.sources;
        if !ui::valid_title(&dashboard.title) || sources.is_empty() {
            return Err(invalid("title or sources"));
        }
        if sources.len() * request.currencies.len().max(1) > MAX_SERIES {
            return Err(too_many());
        }
        if request
            .documents
            .iter()
            .any(|kind| !sources.iter().any(|s| kind.accepts(s)))
            || (request.sent_quotes && !sources.iter().any(|s| s.model == "sale.order"))
        {
            return Err(Error::validation(
                "Include each requested document type, with separate move_type filters for invoices and bills.",
            ));
        }
        for (i, source) in sources.iter().enumerate() {
            request.check(source)?;
            if sources[..i].iter().any(|other| {
                other.title.trim().eq_ignore_ascii_case(source.title.trim())
                    || (source.model == other.model
                        && source.amount_field == other.amount_field
                        && source.date_field == other.date_field
                        && source.domain.iter().all(|d| other.domain.contains(d))
                        && other.domain.iter().all(|d| source.domain.contains(d)))
            }) {
                return Err(Error::validation(
                    "Give each distinct source its own title. ERP splits currencies automatically.",
                ));
            }
        }
        Ok(dashboard)
    }

    pub(super) async fn expand(
        &self,
        request: &Request,
        fields: &[(String, usize)],
        ctx: &Business<'_>,
        call: &ToolCall,
        tools: &mut i64,
    ) -> Result<Vec<Series>> {
        let mut selected = Vec::new();
        for &code in &request.currencies {
            let currency = lookup(ctx, call, json!(["name", "=", code]), tools).await?;
            if currency.0 != code {
                return Err(missing_currency());
            }
            selected.push(currency);
        }
        let mut items = Vec::new();
        let mut known = BTreeMap::new();
        for (index, (source, (field, limit))) in self.sources.iter().zip(fields).enumerate() {
            let discovered;
            let currencies = if selected.is_empty() {
                discovered = discover(ctx, call, source, field, *limit, tools, &mut known).await?;
                &discovered
            } else {
                &selected
            };
            if items.len() + currencies.len() > MAX_SERIES {
                return Err(too_many());
            }
            for (code, id) in currencies {
                items.push(Series {
                    index,
                    label: format!("{} · {code}", source.title.trim()),
                    query: source.query(call, *limit, field, *id)?,
                });
            }
        }
        Ok(items)
    }

    pub(super) fn layout(&self, series: &[Series], call: &ToolCall, id: bool) -> Result<ToolCall> {
        let mut children = Vec::new();
        let mut nodes = Vec::new();
        let mut metrics = Vec::new();
        let mut pages = Vec::new();
        let mut labels = Vec::new();
        let mut ranges = BTreeMap::<&str, Vec<usize>>::new();
        for (panel, item) in series.iter().enumerate() {
            let source = &self.sources[item.index];
            ranges.entry(&source.date_field).or_default().push(panel);
            let metric = format!("total{panel}");
            let chart = format!("chart{panel}");
            let table = format!("table{panel}");
            let page = format!("views{panel}");
            metrics.push(metric.clone());
            pages.push(page.clone());
            labels.push(&item.label);
            nodes.push(json!({"id":metric,"component":"Metric","panel":panel,"title":item.label}));
            nodes.push(json!({"id":chart,"component":"Chart","panel":panel,"title":item.label,"variant":source.variant}));
            nodes.push(json!({"id":table,"component":"Table","panel":panel,"title":format!("{} · {}",source.date_label,item.label)}));
            let mut views = json!({"id":page,"component":"Row","children":[chart,table]});
            if source.layout == "tabs" {
                views["component"] = json!("Tabs");
                views["labels"] = if id {
                    json!(["Grafik", "Tabel"])
                } else {
                    json!(["Chart", "Table"])
                };
            }
            nodes.push(views);
        }
        for (i, (field, panels)) in ranges.into_iter().enumerate() {
            let filter = format!("range{i}");
            children.push(filter.clone());
            let first = series[panels[0]].index;
            let label = if panels.iter().any(|&i| series[i].index != first) {
                if id {
                    "Tanggal dokumen"
                } else {
                    "Document date"
                }
            } else {
                &self.sources[first].date_label
            };
            nodes.push(json!({"id":filter,"component":"Filter","field":field,"kind":"date","panels":panels,"label":label}));
        }
        nodes.push(json!({"id":"totals","component":"Grid","children":metrics}));
        children.push("totals".into());
        if series.len() == 1 {
            children.extend(pages);
        } else {
            nodes.push(json!({"id":"sources","component":"Tabs","labels":labels,"children":pages}));
            children.push("sources".into());
        }
        nodes.insert(
            0,
            json!({"id":"root","component":"Column","children":children}),
        );
        let parts = Json::Array(nodes);
        ui::validate_layout(&parts, series.len())?;
        ToolCall::new(
            call.id().clone(),
            "compose_ui".into(),
            json!({"title":self.title,"components_json":parts.to_string(),"revise":false}),
        )
        .map_err(invalid)
    }
}

fn missing_currency() -> Error {
    Error::validation(
        "The selected currency is missing or unavailable. Ask for an available currency.",
    )
}

async fn lookup(
    ctx: &Business<'_>,
    call: &ToolCall,
    term: Json,
    tools: &mut i64,
) -> Result<(String, i64)> {
    let query = ToolCall::new(
        call.id().clone(),
        "search_records".into(),
        json!({
            "model":"res.currency","domain":[term],"fields":["name"],"limit":1,"order":"name asc"
        }),
    )
    .map_err(invalid)?;
    *tools += 1;
    let found = assistant_read::search_records(
        ctx.service,
        ctx.auth.clone(),
        ctx.secret.clone(),
        ctx.company,
        &query,
    )
    .await?;
    let [id] = found.data().source().ids() else {
        return Err(missing_currency());
    };
    let data = found.data().value();
    let code = data["records"][0]["name"]
        .as_str()
        .filter(|code| code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase()))
        .ok_or_else(missing_currency)?;
    if data["truncated"] != false {
        return Err(missing_currency());
    }
    Ok((code.to_owned(), *id))
}

// Discover only the currencies of records visible under the permanent domain.
// Counts can be grouped before currency selection. Monetary sums cannot.
async fn discover(
    ctx: &Business<'_>,
    call: &ToolCall,
    source: &Source,
    field: &str,
    limit: usize,
    tools: &mut i64,
    known: &mut BTreeMap<i64, String>,
) -> Result<Vec<(String, i64)>> {
    let query = ToolCall::new(
        call.id().clone(),
        "aggregate_records".into(),
        json!({
            "model":source.model,"domain":source.domain,"groupby":[field],"aggregates":["id:count"],
            "order":"","limit":limit.min(MAX_SERIES)
        }),
    )
    .map_err(invalid)?;
    *tools += 1;
    let result = assistant_read::grouped_read(
        ctx.service,
        ctx.auth.clone(),
        ctx.secret.clone(),
        ctx.company,
        &query,
        None,
    )
    .await?;
    let data = result.data().value();
    if data["truncated"] != false {
        return Err(too_many());
    }
    let groups = data["groups"]
        .as_array()
        .filter(|g| !g.is_empty())
        .ok_or_else(missing_currency)?;
    let mut currencies = Vec::new();
    for row in groups {
        let id = row[field][0]
            .as_i64()
            .or_else(|| row[field].as_i64())
            .filter(|i| *i > 0)
            .ok_or_else(missing_currency)?;
        let code = if let Some(code) = known.get(&id) {
            code.clone()
        } else {
            let (code, found) = lookup(ctx, call, json!(["id", "in", [id]]), tools).await?;
            if found != id {
                return Err(missing_currency());
            }
            known.insert(id, code.clone());
            code
        };
        currencies.push((code, id));
    }
    currencies.sort();
    Ok(currencies)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant_turn::analysis::Analysis;
    use erp_sdk::ai::ToolCallId;

    fn source(title: &str, model: &str, date: &str, domain: Json) -> Json {
        json!({"title":title,"model":model,"date_field":date,"date_label":date,"domain":domain,
            "amount_field":"amount_total","variant":"line","period":"month","layout":"side_by_side"})
    }

    #[test]
    fn never_drop_a_currency_or_source_to_fit_the_catalog() {
        let request = Analysis::new("Dashboard grafik nilai bulanan pesanan penjualan dan pesanan pembelian dalam rupiah dan USD").timeline.unwrap();
        assert_eq!(request.currencies, ["IDR", "USD"]);
        let spec = request.spec().unwrap();
        erp_addon_ai_base::encoding::validate_openai_tool_schema(spec.input_schema()).unwrap();
        let sale = source(
            "Jual",
            "sale.order",
            "date_order",
            json!([["state", "=", "sale"]]),
        );
        let buy = source(
            "Beli",
            "purchase.order",
            "date_order",
            json!([["state", "=", "purchase"]]),
        );
        let parse = |sources: Json| {
            Dashboard::parse(&request, &json!({"title":"Perbandingan","sources":sources}))
        };
        assert!(parse(json!([sale, buy])).is_ok());
        assert!(parse(json!([sale])).is_err());
        let invoice = source(
            "Faktur",
            "account.move",
            "invoice_date",
            json!([["move_type", "=", "out_invoice"]]),
        );
        assert!(parse(json!([sale, buy, invoice])).is_err());
        assert!(
            Analysis::new("Grafik dashboard nilai IDR dan USD bulanan tanpa nominal")
                .timeline
                .is_none()
        );
    }

    #[test]
    fn distinct_date_axes_have_separate_controls() {
        let request = Analysis::new(
            "Dashboard grafik nilai pesanan penjualan dan faktur pelanggan per bulan dalam IDR",
        )
        .timeline
        .unwrap();
        let sale = source(
            "Pesanan",
            "sale.order",
            "date_order",
            json!([["state", "=", "sale"]]),
        );
        let invoice = source(
            "Faktur",
            "account.move",
            "invoice_date",
            json!([["move_type", "=", "out_invoice"]]),
        );
        let parse = |sources: Json| {
            Dashboard::parse(&request, &json!({"title":"Penjualan","sources":sources}))
        };
        let mut bill = invoice.clone();
        bill["domain"][0][2] = json!("in_invoice");
        assert!(parse(json!([sale, bill])).is_err());
        let mut repeated = sale.clone();
        repeated["title"] = json!("Salinan");
        assert!(parse(json!([sale, invoice, repeated])).is_err());
        let dashboard = parse(json!([sale, invoice])).unwrap();
        let call = ToolCall::new(
            ToolCallId::new("views").unwrap(),
            "compose_ui".into(),
            json!({}),
        )
        .unwrap();
        let series: Vec<_> = dashboard
            .sources
            .iter()
            .enumerate()
            .map(|(index, s)| Series {
                index,
                label: format!("{} · IDR", s.title),
                query: s.query(&call, 50, "currency_id", 1).unwrap(),
            })
            .collect();
        let layout = dashboard.layout(&series, &call, true).unwrap();
        let layout: Json =
            serde_json::from_str(layout.arguments()["components_json"].as_str().unwrap()).unwrap();
        for (name, slots) in [("date_order", json!([0])), ("invoice_date", json!([1]))] {
            assert!(
                layout
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|n| n["field"] == name && n["panels"] == slots)
            );
        }
    }
}
