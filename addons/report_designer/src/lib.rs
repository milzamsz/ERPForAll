// SPDX-License-Identifier: MIT OR Apache-2.0
//! Immutable company-specific print layouts. Publishing appends a revision and
//! preserves the installed source, business records and receipt amounts.
mod native;
use erp_addon_base::report_job::ReportJob;
use erp_sdk::client_actions::ClientActionDecl;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Map, Value as Json};
use erp_sdk::{BoxFuture, Operation, PrincipalKind};
use std::collections::BTreeSet;

erp_sdk::addon!(name = "report_designer", depends = ["base", "web"]);

fn actions() -> Result<Vec<ClientActionDecl>> {
    Ok(vec![ClientActionDecl::new(
        "report_designer.studio",
        "Report Designer",
        admit,
    )?])
}
erp_sdk::client_action_declarations!(actions);

fn admit<'a>(
    env: &'a Env,
    tx: &'a mut Transaction,
    params: &'a Map<String, Json>,
) -> BoxFuture<'a, Result<Map<String, Json>>> {
    Box::pin(async move {
        if !params.is_empty() {
            return Err(Error::validation(
                "The designer does not accept action parameters.",
            ));
        }
        if env.principal().kind() != PrincipalKind::User
            || env.principal().actor().is_some()
            || env.principal().scope().is_some()
        {
            return Err(Error::access("Open the designer as an authorized user."));
        }
        env.records("report.design")?
            .check_access(tx, Operation::Create)
            .await?;
        Ok(Map::new())
    })
}

#[model(name="report.design", description="Print Layout Revision", order="id desc",
company_access=direct(field="company_id",branch="exact",empty="deny"),
constraints=[
    ("_revision", "UNIQUE(company_id, target, series, revision)", "Someone saved a newer revision. Reopen the layout before editing."),
    ("_positive", "CHECK(revision > 0)", "Revision numbers start at one.")
])]
pub struct Design {
    #[field(char, required, size = 120)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        required,
        index,
        ondelete = "restrict"
    )]
    pub company_id: Option<RecId>,
    #[field(char, required, size = 96, index)]
    pub target: Option<Arc<str>>,
    #[field(char, required, size = 48)]
    pub series: Option<Arc<str>>,
    #[field(integer, required)]
    pub revision: i32,
    #[field(selection,selection=[("draft","Draft"),("published","Published"),("retired","Retired")],required,default="draft")]
    pub state: Option<Arc<str>>,
    #[field(text, required)]
    pub layout: Option<Arc<str>>,
}

fn text<'a>(values: &'a RawVals, key: &str) -> Result<&'a str> {
    match values.get(key) {
        Some(Cell::Str(s)) if !s.trim().is_empty() => Ok(s),
        _ => Err(Error::validation(format!("Missing layout {key}."))),
    }
}

fn valid_name(s: &str) -> bool {
    s.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn validate(target: &str, series: &str, layout: &str) -> Result<()> {
    let bad =
        || Error::validation("Invalid print layout. Check its paper, blocks and data fields.");
    if layout.len() > 512_000
        || !target.split('.').all(valid_name)
        || !series
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        || series.is_empty()
    {
        return Err(bad());
    }
    let data: Json = erp_sdk::serde_json::from_str(layout).map_err(|_| bad())?;
    let paper = data["paper"].as_str().ok_or_else(bad)?;
    let (mut width, mut height) = match paper {
        "A4" => (210., 297.),
        "A5" => (148., 210.),
        "Letter" => (216., 279.),
        "58" => (58., 200.),
        "80" => (80., 200.),
        _ => return Err(bad()),
    };
    let thermal = matches!(paper, "58" | "80");
    let landscape = data["landscape"].as_bool().ok_or_else(bad)?;
    if thermal != (target == "pos.receipt")
        || (thermal && (landscape || series != paper))
        || data["schema"] != 1
    {
        return Err(bad());
    }
    if landscape {
        std::mem::swap(&mut width, &mut height);
    }
    let blocks = data["blocks"].as_array().ok_or_else(bad)?;
    if blocks.is_empty() || blocks.len() > 150 {
        return Err(bad());
    }
    let mut ids = BTreeSet::new();
    let mut tables = 0;
    let mut receipts = 0;
    let mut protected = None;
    for b in blocks {
        let id = b["id"].as_str().ok_or_else(bad)?;
        let kind = b["type"].as_str().ok_or_else(bad)?;
        if id.is_empty()
            || id.len() > 64
            || !ids.insert(id)
            || !matches!(
                kind,
                "text"
                    | "field"
                    | "line"
                    | "box"
                    | "image"
                    | "qr"
                    | "barcode"
                    | "table"
                    | "receipt"
                    | "page"
            )
        {
            return Err(bad());
        }
        let num = |k: &str| b[k].as_f64().ok_or_else(bad);
        let (x, y, w, h) = (num("x")?, num("y")?, num("w")?, num("h")?);
        if x < 0. || y < 0. || w < 1. || h < 0.3 || x + w > width + 0.001 || y + h > height + 0.001
        {
            return Err(bad());
        }
        if kind == "receipt" {
            if x != 0.0
                || w != width
                || b["locked"] != true
                || b["hidden"] != false
                || b["when"] != ""
            {
                return Err(bad());
            }
            protected = Some((y, y + h));
        }
        if let Some(field) = b.get("field") {
            let field = field.as_str().ok_or_else(bad)?;
            if !field.is_empty() && !field.split('.').all(valid_name) && !thermal {
                return Err(bad());
            }
        }
        if kind == "image" {
            let url = b["text"].as_str().ok_or_else(bad)?;
            if !url.starts_with("data:image/png;base64,")
                && !url.starts_with("data:image/jpeg;base64,")
            {
                return Err(bad());
            }
        }
        tables += usize::from(kind == "table");
        receipts += usize::from(kind == "receipt");
    }
    if tables > usize::from(!thermal) || receipts != usize::from(thermal) {
        return Err(bad());
    }
    if let Some((top, bottom)) = protected {
        for block in blocks.iter().filter(|b| b["type"] != "receipt") {
            let y = block["y"].as_f64().ok_or_else(bad)?;
            if y < bottom && y + block["h"].as_f64().ok_or_else(bad)? > top + 0.001 {
                return Err(bad());
            }
        }
    }
    Ok(())
}

#[methods(Design, addon = "report_designer")]
impl Design {
    #[method(override)]
    async fn create(
        this: &RecordSet<Design>,
        tx: &mut Transaction,
        mut values: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let company = this
            .env()
            .company_id()?
            .ok_or_else(|| Error::validation("Select a company first."))?;
        for row in &mut values {
            if let Some(id) = row.get("company_id")
                && *id != Cell::Id(company)
            {
                return Err(Error::access("Switch to the layout's company first."));
            }
            row.insert("company_id".into(), Cell::Id(company));
            let target = text(row, "target")?;
            let series = text(row, "series")?;
            let layout = text(row, "layout")?;
            if target == native::TARGET {
                this.as_records()
                    .check_access(tx, Operation::Create)
                    .await?;
                native::validate(tx, series, layout).await?;
            } else {
                validate(target, series, layout)?;
            }
        }
        sup.call(
            tx,
            &this
                .as_records()
                .with_env(this.env().without_default_overrides()),
            (values,),
        )
        .await
    }
}

#[extend(ReportJob, addon = "report_designer")]
struct LayoutCatalogue {}

#[methods(ReportJob, addon = "report_designer")]
impl LayoutCatalogue {
    #[method(override)]
    async fn _print_template_sources(
        this: &RecordSet<ReportJob>,
        tx: &mut Transaction,
        action: i64,
        company: i64,
        sup: Super,
    ) -> Result<Value> {
        if let Some(value) = native::published(tx, action, company).await? {
            return Ok(value);
        }
        sup.call(tx, this.as_records(), (action, company)).await
    }

    #[method(override)]
    #[rpc(effect = read, model)]
    async fn erp_print_layouts(
        this: &RecordSet<ReportJob>,
        tx: &mut Transaction,
        res_model: String,
        sup: Super,
    ) -> Result<Value> {
        if res_model == native::TARGET {
            return sup.call(tx, this.as_records(), (res_model,)).await;
        }
        let Value::Json(mut result) = sup
            .call(tx, this.as_records(), (res_model.clone(),))
            .await?
        else {
            return Err(Error::invariant("Invalid print layout catalogue."));
        };
        let out = Arc::make_mut(&mut result)
            .as_array_mut()
            .ok_or_else(|| Error::invariant("Invalid print layout catalogue."))?;
        let company = this
            .env()
            .company_id()?
            .ok_or_else(|| Error::validation("Select a company first."))?;
        let rows = this
            .env()
            .records("report.design")?
            .search_with(
                tx,
                &(Domain::field("company_id")?.eq(company)
                    & Domain::field("target")?.eq(res_model.clone())
                    & (Domain::field("state")?.eq("published")
                        | Domain::field("state")?.eq("retired"))),
                &erp_sdk::SearchOptions::new()
                    .order("revision desc, id desc")
                    .limit(10001)
                    .fetch_fields(["series", "revision", "state", "name"]),
            )
            .await?;
        if rows.len() > 10000 {
            return Err(Error::validation(
                "Too many published layout revisions for this model.",
            ));
        }
        let mut seen = BTreeSet::new();
        for row in rows.iter() {
            let Cell::Str(series) = row.cell(tx, "series").await? else {
                return Err(Error::invariant("Missing layout series."));
            };
            if !seen.insert(series.clone())
                || row.cell(tx, "state").await? != Cell::Str("published".into())
            {
                continue;
            }
            let (Cell::Str(name), Cell::Int(revision)) =
                (row.cell(tx, "name").await?, row.cell(tx, "revision").await?)
            else {
                return Err(Error::invariant("Missing layout metadata."));
            };
            out.push(erp_sdk::serde_json::json!({"id": row.int()?, "name": name.as_ref(), "target": res_model, "series": series.as_ref(), "state":"published", "revision":revision}));
        }
        Ok(Value::Json(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_contract_rejects_invalid_paper_geometry_and_receipt_replacement() {
        let data = r#"{"schema":1,"paper":"80","landscape":false,"blocks":[{"id":"a","type":"receipt","locked":true,"hidden":false,"when":"","x":0,"y":5,"w":80,"h":100}]}"#;
        assert!(validate("pos.receipt", "80", data).is_ok());
        assert!(validate("pos.receipt", "58", data).is_err());
        assert!(validate("pos.receipt", "80", &data.replace("true", "false")).is_err());
        assert!(validate("pos.receipt", "80", &data.replace("receipt", "text")).is_err());
        assert!(validate("pos.receipt", "80", &data.replace("100", "196")).is_err());
        assert!(validate("sale.order", "a", &data.replace("80", "A4")).is_err());
    }
}
