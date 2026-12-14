// SPDX-License-Identifier: MIT OR Apache-2.0
//! Scoped edits to installed reports. Only the server can select XML ranges.
//! Bindings, expressions, loops and access conditions never enter the patch language.
mod blueprint;
use super::Design;
use base64::{Engine, engine::general_purpose::STANDARD};
use erp_addon_base::{
    report_job,
    report_print::{self, PrintReport},
};
use erp_sdk::prelude::*;
use erp_sdk::report::{Language, ReportLimits, ReportProgram, TemplateSource};
use erp_sdk::serde_json::{self, Value as Json, json};
use erp_sdk::{Operation, PrincipalKind};
use sha2::{Digest, Sha256};
use std::ops::Range;

pub(super) const TARGET: &str = "ir.actions.report";
type Sources = Vec<(String, String)>;
struct Part {
    at: usize,
    width_call: Option<Range<usize>>,
    source: usize,
    label: String,
    kind: String,
    text: Option<Range<usize>>,
    style: Option<usize>,
    item: Option<(String, Range<usize>)>,
}
struct Template {
    sources: Sources,
    parts: Vec<Part>,
    digest: String,
}
fn invalid() -> Error {
    Error::validation("Invalid report changes. Reopen the installed report.")
}

fn info_column(sources: &Sources) -> Option<(usize, Range<usize>)> {
    let index = sources
        .iter()
        .position(|(name, _)| name == "web.document_info_item")?;
    let doc = roxmltree::Document::parse(&sources[index].1).ok()?;
    let mut columns = doc
        .descendants()
        .filter(|n| n.has_tag_name("div") && n.attribute("class") == Some("col-3"));
    let col = columns.next()?;
    if columns.next().is_some() || col.ancestors().any(|n| n.has_attribute("groups")) {
        return None;
    }
    Some((index, col.attribute_node("class")?.range_value()))
}

impl Template {
    fn parse(mut sources: Sources) -> Result<Self> {
        sources.sort_by(|a, b| a.0.cmp(&b.0));
        let mut hash = Sha256::new();
        let mut parts = Vec::new();
        let mut titles = Vec::new();
        let resizable = info_column(&sources).is_some();
        for (source, (key, xml)) in sources.iter().enumerate() {
            hash.update(key.as_bytes());
            hash.update([0]);
            hash.update(xml.as_bytes());
            hash.update([0]);
            let doc = roxmltree::Document::parse(xml).map_err(|_| invalid())?;
            for node in doc.descendants().filter(roxmltree::Node::is_element) {
                if node.tag_name().namespace().is_some()
                    || node.ancestors().any(|p| p.has_attribute("groups"))
                {
                    continue;
                }
                let at = node.range().start;
                if node.has_attribute("t-call") {
                    for (attr, kind) in [("title.translate", "Title"), ("party.translate", "Label")]
                    {
                        if let Some(label) = node.attribute_node(attr) {
                            titles.push(Part {
                                source,
                                at,
                                width_call: None,
                                label: label.value().into(),
                                kind: kind.into(),
                                text: Some(label.range_value()),
                                style: None,
                                item: None,
                            });
                        }
                    }
                }
                if let Some(label) = node.attribute_node("label.translate") {
                    parts.push(Part {
                        source,
                        at,
                        width_call: node
                            .attribute_node("t-call")
                            .filter(|a| resizable && a.value() == "web.document_info_item")
                            .map(|a| a.range_value()),
                        label: label.value().into(),
                        kind: "Label".into(),
                        text: Some(label.range_value()),
                        style: None,
                        // Move complete, independent info items. Never split conditional chains,
                        // detach a label from its value, or move a field into another scope.
                        item: node
                            .parent_element()
                            .filter(|parent| {
                                parent.attribute("t-call") == Some("web.document_info")
                                    && node.attribute("t-call") == Some("web.document_info_item")
                                    && parent.children().filter(|n| n.is_element()).all(|n| {
                                        n.attribute("t-call") == Some("web.document_info_item")
                                            && !n.has_attribute("t-elif")
                                            && !n.has_attribute("t-else")
                                            && !n.has_attribute("groups")
                                            && !n.descendants().any(|e| {
                                                e.has_attribute("t-set")
                                                    || e.attribute("t-call")
                                                        == Some("web.document_info")
                                            })
                                    })
                            })
                            .map(|parent| {
                                (format!("{}-{}", source, parent.id().get()), node.range())
                            }),
                    });
                }
                let tag = node.tag_name().name();
                let literal = node
                    .children()
                    .find(|n| n.is_text() && n.text().is_some_and(|s| !s.trim().is_empty()));
                if tag == "t"
                    && let Some(name @ ("done_label" | "party")) = node.attribute("t-set")
                    && let Some(text) = literal
                {
                    titles.push(Part {
                        source,
                        at,
                        width_call: None,
                        label: text.text().unwrap_or_default().trim().to_owned(),
                        kind: if name == "done_label" {
                            "Column".into()
                        } else {
                            "Label".into()
                        },
                        text: Some(text.range()),
                        style: None,
                        item: None,
                    });
                }
                let bound = node.attribute("t-field");
                let title = tag == "t"
                    && matches!(
                        node.attribute("t-set"),
                        Some("kind" | "date_label" | "title" | "status")
                    );
                let visual = matches!(
                    tag,
                    "th" | "td"
                        | "p"
                        | "span"
                        | "strong"
                        | "b"
                        | "div"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "small"
                        | "li"
                );
                if !(visual || title) || (literal.is_none() && bound.is_none()) {
                    continue;
                }
                let style = if visual
                    && !node.has_attribute("style")
                    && !node.has_attribute("t-att-style")
                    && !node.has_attribute("t-attf-style")
                {
                    Some(node.range().start + 1 + tag.len())
                } else {
                    None
                };
                let (kind, label, text) = if let Some(field) = bound {
                    if style.is_none() {
                        continue;
                    }
                    ("Field", field.to_owned(), None)
                } else if let Some(t) = literal {
                    (
                        if title {
                            "Title"
                        } else if tag == "th" {
                            "Column"
                        } else {
                            "Text"
                        },
                        t.text().unwrap_or_default().trim().to_owned(),
                        Some(t.range()),
                    )
                } else {
                    continue;
                };
                parts.push(Part {
                    source,
                    at,
                    width_call: None,
                    label,
                    kind: kind.into(),
                    text,
                    style,
                    item: None,
                });
            }
        }
        // Schema 1 uses positional IDs. Keep existing publications valid.
        parts.extend(titles);
        Ok(Self {
            sources,
            parts,
            digest: STANDARD.encode(hash.finalize()),
        })
    }
    fn describe(&self) -> Json {
        Json::Array(self.parts.iter().enumerate().map(|(i,p)|json!({
            "id":i.to_string(),"source":self.sources[p.source].0,"kind":p.kind,"label":p.label,
            "width":p.width_call.is_some(),"text":p.text.is_some(),"style":p.style.is_some(),"group":p.item.as_ref().map(|(name,_)|name)
        })).collect())
    }
    fn apply(mut self, raw: &str) -> Result<Sources> {
        if raw.len() > 512_000 {
            return Err(invalid());
        }
        let patch: Json = serde_json::from_str(raw).map_err(|_| invalid())?;
        if patch["schema"] != 1 || patch["digest"] != self.digest {
            return Err(Error::validation(
                "The installed report changed. Review its current content in Report Designer.",
            ));
        }
        let changes = patch["changes"].as_object().ok_or_else(invalid)?;
        if changes.len() > 500 {
            return Err(invalid());
        }
        let mut widths = std::collections::BTreeMap::new();
        let mut edits = Vec::new();
        for (id, change) in changes {
            let index = id.parse::<usize>().map_err(|_| invalid())?;
            if id != &index.to_string() {
                return Err(invalid());
            }
            let part = self.parts.get(index).ok_or_else(invalid)?;
            let mut css = String::new();
            for (k, v) in change.as_object().ok_or_else(invalid)? {
                match k.as_str() {
                    "text" => {
                        let range = part.text.clone().ok_or_else(invalid)?;
                        let value = v
                            .as_str()
                            .filter(|s| {
                                !s.trim().is_empty()
                                    && s.len() <= 1024
                                    && !s.chars().any(char::is_control)
                            })
                            .ok_or_else(invalid)?;
                        let original = &self.sources[part.source].1[range.clone()];
                        let text = value
                            .replace('&', "&amp;")
                            .replace('<', "&lt;")
                            .replace('>', "&gt;")
                            .replace('"', "&quot;")
                            .replace('\'', "&apos;");
                        let lead = original.len() - original.trim_start().len();
                        let end = original.trim_end().len();
                        edits.push((
                            part.source,
                            range,
                            format!("{}{}{}", &original[..lead], text, &original[end..]),
                        ));
                    }
                    "span" => {
                        let range = part.width_call.clone().ok_or_else(invalid)?;
                        let width = v
                            .as_u64()
                            .filter(|n| (2..=12).contains(n))
                            .ok_or_else(invalid)?;
                        let key = widths
                            .entry(width)
                            .or_insert_with(|| format!("report_designer.info_width_{width}"));
                        edits.push((part.source, range, key.clone()));
                    }
                    "align" => {
                        let align = v
                            .as_str()
                            .filter(|s| matches!(*s, "left" | "center" | "right"))
                            .ok_or_else(invalid)?;
                        css.push_str(&format!("text-align:{align};"));
                    }
                    "size" => {
                        let pt = v
                            .as_u64()
                            .filter(|v| (6..=48).contains(v))
                            .ok_or_else(invalid)?;
                        css.push_str(&format!("font-size:{pt}pt;"));
                    }
                    "bold" if v.is_boolean() => css.push_str(if v == true {
                        "font-weight:bold;"
                    } else {
                        "font-weight:normal;"
                    }),
                    "color" => {
                        let color = v
                            .as_str()
                            .filter(|s| {
                                s.len() == 7
                                    && s.starts_with('#')
                                    && s.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
                            })
                            .ok_or_else(invalid)?;
                        css.push_str(&format!("color:{color};"));
                    }
                    _ => return Err(invalid()),
                }
            }
            if !css.is_empty() {
                let at = part.style.ok_or_else(invalid)?;
                edits.push((part.source, at..at, format!(" style=\"{css}\"")));
            }
        }
        edits.sort_by_key(|(source, range, _)| (*source, range.start));
        for (source, range, value) in edits.iter().rev() {
            self.sources[*source].1.replace_range(range.clone(), value);
        }
        if !widths.is_empty() {
            // Derive only the grid class from the trusted shared component. Keep its
            // body, translations and any field styles, without changing other calls.
            let (source, range) = info_column(&self.sources).ok_or_else(invalid)?;
            for (width, key) in widths {
                if self.sources.iter().any(|(name, _)| name == &key) {
                    return Err(invalid());
                }
                let mut xml = self.sources[source].1.clone();
                xml.replace_range(range.clone(), &format!("col-{width}"));
                self.sources.push((key, xml));
            }
        }
        if let Some(request) = patch.get("order") {
            let groups = request.as_object().ok_or_else(invalid)?;
            if groups.len() > 100 {
                return Err(invalid());
            }
            if !groups.is_empty() {
                // A newly styled field no longer qualifies as an unstyled part.
                // Translate the original byte offsets instead of assigning IDs again.
                let offset = |source: usize, pos: usize| {
                    edits
                        .iter()
                        .filter(|(s, r, _)| *s == source && r.end <= pos)
                        .fold(pos, |x, (_, r, value)| x - r.len() + value.len())
                };
                let mut moves = Vec::new();
                for (group, ids) in groups {
                    let items: Vec<_> = self
                        .parts
                        .iter()
                        .enumerate()
                        .filter_map(|(id, part)| {
                            let (name, range) = part.item.as_ref()?;
                            (group == name).then(|| {
                                (
                                    id.to_string(),
                                    part.source,
                                    offset(part.source, range.start)
                                        ..offset(part.source, range.end),
                                )
                            })
                        })
                        .collect();
                    let ids = ids.as_array().ok_or_else(invalid)?;
                    if items.is_empty() || items.len() != ids.len() {
                        return Err(invalid());
                    }
                    let mut seen = std::collections::BTreeSet::new();
                    for (slot, id) in items.iter().zip(ids) {
                        let key = id.as_str().ok_or_else(invalid)?;
                        if !seen.insert(key) {
                            return Err(invalid());
                        }
                        let from = items.iter().find(|i| i.0 == key).ok_or_else(invalid)?;
                        moves.push((
                            slot.1,
                            slot.2.clone(),
                            self.sources[from.1].1[from.2.clone()].to_owned(),
                        ));
                    }
                }
                moves.sort_by_key(|(source, range, _)| (*source, range.start));
                for (source, range, value) in moves.into_iter().rev() {
                    self.sources[source].1.replace_range(range, &value);
                }
                return Ok(self.sources);
            }
        }
        Ok(self.sources)
    }
}
fn json_value(v: Json) -> Value {
    Value::Json(Arc::new(v))
}
async fn original(tx: &mut Transaction, reference: &str) -> Result<(PrintReport, Template)> {
    let report = report_print::find(tx, reference).await?;
    if !matches!(report.report_type.as_str(), "qweb-pdf" | "qweb-html") {
        return Err(invalid());
    }
    let sources = report_print::template_sources(tx, &report).await?;
    Ok((report, Template::parse(sources)?))
}
pub(super) async fn validate(tx: &mut Transaction, series: &str, patch: &str) -> Result<()> {
    let (report, template) = original(tx, series).await?;
    if report.id.to_string() != series {
        return Err(invalid());
    }
    let updated = template.apply(patch)?;
    let refs: Vec<_> = updated
        .iter()
        .map(|(k, xml)| TemplateSource::new(k, xml))
        .collect();
    let lang = Language::new("en_US").map_err(|_| invalid())?;
    ReportProgram::compile(&report.report_name, &refs, &lang, ReportLimits::default())
        .map_err(|_| Error::validation("The report compiler rejected these changes."))?;
    Ok(())
}

// Called only by the print pipeline, after resolving the action and record company.
// Fetch one publication, without opening private drafts or granting layout ACLs to print workers.
pub(super) async fn published(
    tx: &mut Transaction,
    action: i64,
    company: i64,
) -> Result<Option<Value>> {
    if company <= 0 {
        return Ok(None);
    }
    let series = action.to_string();
    let results = tx
        .query(
            "SELECT state, layout FROM report_design
         WHERE company_id = $1 AND target = 'ir.actions.report' AND series = $2
           AND state IN ('published','retired') ORDER BY revision DESC LIMIT 1",
            &[&company, &series],
        )
        .await?;
    let Some(row) = results.first() else {
        return Ok(None);
    };
    let state: String = row.try_get(0).map_err(|_| invalid())?;
    if state == "retired" {
        return Ok(None);
    }
    let raw: String = row.try_get(1).map_err(|_| invalid())?;
    let (_, template) = original(tx, &series).await?;
    Ok(Some(json_value(json!(template.apply(&raw)?))))
}
async fn author(this: &RecordSet<Design>, tx: &mut Transaction) -> Result<()> {
    let user = this.env().principal();
    if user.kind() != PrincipalKind::User || user.actor().is_some() || user.scope().is_some() {
        return Err(Error::access("Open Report Designer as an authorized user."));
    }
    this.as_records().check_access(tx, Operation::Create).await
}

#[methods(Design, addon = "report_designer")]
impl Design {
    #[method]
    #[rpc(effect=read,model)]
    async fn erp_installed_reports(
        this: &RecordSet<Design>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        author(this, tx).await?;
        let models=tx.query("SELECT DISTINCT model FROM ir_act_report_xml WHERE report_type IN ('qweb-pdf','qweb-html') ORDER BY model",&[]).await?;
        let mut out = Vec::new();
        for row in models {
            let model: String = row.try_get(0).map_err(|_| invalid())?;
            if this.env().registry().model(&model).is_none() {
                continue;
            }
            for (report, name) in report_print::printable(tx, &model).await? {
                out.push(json!({"model":model,"report":report,"name":name}));
            }
        }
        Ok(json_value(Json::Array(out)))
    }

    #[method]
    #[rpc(effect=read,model)]
    async fn erp_template_parts(
        this: &RecordSet<Design>,
        tx: &mut Transaction,
        report: String,
    ) -> Result<Value> {
        author(this, tx).await?;
        let (original, t) = original(tx, &report).await?;
        Ok(json_value(
            json!({"series":original.id.to_string(),"name":original.name,"model":original.model,"digest":t.digest,"parts":t.describe(),"blueprint":t.blueprint(&original.report_name)?}),
        ))
    }

    #[method]
    #[rpc(effect=read,model)]
    async fn erp_preview_template(
        this: &RecordSet<Design>,
        tx: &mut Transaction,
        report: String,
        record_id: i64,
        patch: String,
    ) -> Result<Value> {
        author(this, tx).await?;
        let (report, t) = original(tx, &report).await?;
        let sources = t.apply(&patch)?;
        let document = report_print::preview_template(tx, &report, record_id, sources).await?;
        let pdf = report_job::layout(document).await?;
        if pdf.len() > 5_000_000 {
            return Err(Error::validation("Preview a smaller document."));
        }
        Ok(json_value(json!(STANDARD.encode(pdf))))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "fixture assertions")]
mod tests {
    use super::*;
    #[test]
    fn canvas_keeps_ids_and_reorders_styled_fields_with_their_labels() {
        let source = || {
            Template::parse(vec![
            ("sale.root".into(),r#"<t><t t-call="sale.header" title.translate="Order"/><div groups="restricted"><span>Hidden</span></div></t>"#.into()),
            ("sale.header".into(),r#"<t><t t-call="web.document_title" title="title"/><t t-call="web.document_info"><t t-call="web.document_info_item" label.translate="First"><span t-field="o.date"/></t><t t-if="o.ok" t-call="web.document_info_item" label.translate="Second"><span t-field="o.name"/></t></t></t>"#.into()),
            ("web.document_info_item".into(),r#"<div class="col-3"><t t-out="0"/></div>"#.into())
        ]).unwrap()
        };
        let template = source();
        let tree = template.blueprint("sale.root").unwrap();
        assert_eq!(tree[0]["kind"], "title");
        assert_eq!(tree[0]["children"][0]["id"], "4");
        assert_eq!(tree[1]["children"][1]["children"][0]["id"], "2");
        assert!(!template.describe().to_string().contains("Hidden"));
        assert!(!json!(tree).to_string().contains("o.ok"));
        let group = &template.parts[0].item.as_ref().unwrap().0;
        let patch = |changes: Json| {
            json!({"schema":1,"digest":template.digest,"changes":changes,"order":{(group):["2","0"]}}).to_string()
        };
        let xml=source().apply(&patch(json!({"0":{"text":"Reference & date","span":6},"1":{"size":17},"4":{"text":"Purchase"}}))).unwrap();
        let header = &xml[0].1;
        assert!(header.find("Second").unwrap() < header.find("Reference &amp; date").unwrap());
        assert!(header.contains(r#"style="font-size:17pt;" t-field="o.date""#));
        assert!(header.contains(r#"t-if="o.ok""#));
        assert!(xml[1].1.contains(r#"title.translate="Purchase""#));
        for change in [
            json!({"0":{"span":13}}),
            json!({"1":{"span":6}}),
            json!({"1":{"align":"left;color:red"}}),
        ] {
            assert!(source().apply(&patch(change)).is_err());
        }
    }

    #[test]
    fn static_defaults_are_shown_in_their_slots_and_alternatives_remain_editable() {
        let t=Template::parse(vec![("a.b".into(),r#"<t><t t-set="kind">Invoice</t><t t-set="kind" t-if="o.credit">Credit</t><t t-set="done_label">Delivered</t><t t-call="web.document_title" title="kind"/><th t-out="done_label"/></t>"#.into())]).unwrap();
        let tree = t.blueprint("a.b").unwrap();
        assert_eq!(tree[0]["kind"], "variant");
        assert_eq!(tree[0]["children"][0]["id"], "1");
        assert_eq!(tree[1]["children"][0]["id"], "0");
        assert_eq!(tree[2]["children"][0]["id"], "2");
        let patch = json!({"schema":1,"digest":t.digest,"changes":{"2":{"text":"Sent"}}});
        let result = t.apply(&patch.to_string()).unwrap();
        assert!(result[0].1.contains(r#"t-set="done_label">Sent"#));
        assert!(result[0].1.contains(r#"t-out="done_label""#));
    }

    #[test]
    fn edits_are_escaped_and_bound_expressions_stay_intact() {
        let t = || {
            Template::parse(vec![("a.b".into(),r#"<t><t t-set="kind">Quotation</t><t t-call="web.x" label.translate="Name"/><span t-field="o.name"/></t>"#.into())]).unwrap()
        };
        let patch =
            |changes: Json| json!({"schema":1,"digest":t().digest,"changes":changes}).to_string();
        let result = t()
            .apply(&patch(
                json!({"0":{"text":"Quote & <t/>"},"1":{"text":"A\"B"},"2":{"size":18}}),
            ))
            .unwrap();
        assert!(result[0].1.contains("Quote &amp; &lt;t/&gt;"));
        assert!(result[0].1.contains("label.translate=\"A&quot;B\""));
        assert!(
            result[0]
                .1
                .contains(r#"<span style="font-size:18pt;" t-field="o.name"/>"#)
        );
        assert!(t().apply(&patch(json!({"2":{"text":"o.salary"}}))).is_err());
        assert!(
            t().apply(&patch(json!({"2":{"color":"url(bad)"}})))
                .is_err()
        );
        assert!(t().apply("{}").is_err());
    }
}
