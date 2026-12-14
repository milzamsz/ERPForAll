// SPDX-License-Identifier: MIT OR Apache-2.0
//! The data-free editing surface follows the call order of the installed document.
//! Only known layout roles and opaque part IDs cross the wire.
use super::{Json, Result, Template, invalid, json};
use std::collections::{BTreeMap, BTreeSet};

impl Template {
    pub(super) fn blueprint(&self, root: &str) -> Result<Vec<Json>> {
        let mut layout = Layout {
            template: self,
            visited: BTreeSet::new(),
            ids: BTreeMap::new(),
            labels: BTreeMap::new(),
        };
        for (id, part) in self.parts.iter().enumerate() {
            layout
                .ids
                .entry((part.source, part.at))
                .or_default()
                .push(id);
        }
        layout.expand(root, 0)
    }
}

struct Layout<'a> {
    template: &'a Template,
    visited: BTreeSet<usize>,
    labels: BTreeMap<String, Json>,
    ids: BTreeMap<(usize, usize), Vec<usize>>,
}

impl Layout<'_> {
    fn expand(&mut self, key: &str, depth: usize) -> Result<Vec<Json>> {
        let Ok(index) = self
            .template
            .sources
            .binary_search_by(|(k, _)| k.as_str().cmp(key))
        else {
            return Ok(Vec::new());
        };
        // Show one instance of each shared definition, even in a repeated call graph.
        if !self.visited.insert(index) {
            return Ok(Vec::new());
        }
        let doc =
            roxmltree::Document::parse(&self.template.sources[index].1).map_err(|_| invalid())?;
        self.walk(index, doc.root_element(), depth)
    }

    fn walk(
        &mut self,
        source: usize,
        node: roxmltree::Node<'_, '_>,
        depth: usize,
    ) -> Result<Vec<Json>> {
        let mut children = Vec::new();
        if depth > 64 || node.has_attribute("groups") || node.tag_name().namespace().is_some() {
            return Ok(children);
        }
        // Move only literal defaults into known slots. Keep conditional alternatives
        // separate on the canvas. The real renderer still evaluates all expressions.
        let call = node.attribute("t-call");
        let forwarded = call.filter(|key| !key.starts_with("web."));
        let outer = forwarded.map(|_| self.labels.clone());
        if let Some(ids) = self.ids.get(&(source, node.range().start)) {
            for &id in ids {
                let part = json!({"kind":"part","id":id.to_string()});
                let literal = &self.template.parts[id];
                if let Some(name @ ("kind" | "title" | "date_label" | "done_label" | "party")) =
                    node.attribute("t-set")
                    && !["t-if", "t-elif", "t-else"]
                        .iter()
                        .any(|&key| node.has_attribute(key))
                {
                    self.labels.insert(name.to_owned(), part);
                } else if forwarded.is_some()
                    && let Some((name, _)) =
                        [("title", "title.translate"), ("party", "party.translate")]
                            .into_iter()
                            .find(|(_, attr)| {
                                node.attribute_node(*attr).is_some_and(|a| {
                                    literal.text.as_ref() == Some(&a.range_value())
                                })
                            })
                {
                    self.labels.insert(name.to_owned(), part);
                } else {
                    children.push(part);
                }
            }
        }
        if let (Some(key), Some(scope)) = (forwarded, outer) {
            children.extend(self.expand(key, depth + 1)?);
            self.labels = scope;
        }
        let slot = match call {
            Some("web.document_title") => node.attribute("title"),
            Some("web.document_address" | "web.document_info_item") => node.attribute("label"),
            _ if node.has_tag_name("th") => node.attribute("t-out"),
            _ => None,
        };
        if children.is_empty()
            && let Some(part) = slot.and_then(|key| self.labels.get(key))
        {
            children.push(part.clone());
        }
        for child in node.children().filter(roxmltree::Node::is_element) {
            children.extend(self.walk(source, child, depth + 1)?);
        }
        let kind = match call {
            Some("web.document_title") => "title",
            Some("web.document_addresses") => "addresses",
            Some("web.document_address") => "address",
            Some("web.document_info") => "info",
            Some("web.document_info_item") => "item",
            Some("web.document_lines") => "table",
            Some("web.document_totals") => "totals",
            Some("web.document_total_row" | "web.document_total_grand") => "total",
            Some("web.document_signatures") => "signatures",
            Some("web.document_signature") => "signature",
            Some("web.document_note") => "note",
            _ => match node.tag_name().name() {
                "table" => "table",
                "tr" => "row",
                "td" => "cell",
                "th" => "heading",
                "p" => "note",
                "t" if node.has_attribute("t-set") => "variant",
                _ => return Ok(children),
            },
        };
        if children.is_empty() && !matches!(kind, "cell" | "heading" | "address" | "title") {
            return Ok(children);
        }
        Ok(vec![json!({"kind":kind,"children":children})])
    }
}
