// SPDX-License-Identifier: MIT OR Apache-2.0
//! A closed patch vocabulary over the already authorized arena. An index is
//! meaningful only for the exact installed layout that produced it.
use base64::{Engine, engine::general_purpose::STANDARD};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{self, Map, Value as Json, json};
use erp_sdk::views::wire::{self, FieldKind, FieldOptions, View, ViewNode as Node};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

type Fields = BTreeMap<String, wire::FieldDescription>;

fn invalid() -> Error {
    Error::validation(
        "This edit is incompatible with the installed view. Reopen it and check the selected field.",
    )
}

pub fn id(view: &View) -> Option<i64> {
    match (view.identity.clone(), view.nodes.get(view.root as usize)?) {
        (
            wire::ViewIdentity::Stored { id },
            Node::Form {
                record_mode: wire::RecordMode::Record,
                ..
            }
            | Node::List { .. },
        ) => i64::try_from(u64::from(id)).ok(),
        _ => None,
    }
}

// Per-action limits and create/edit/delete rights belong to the caller. They
// may differ without changing the layout and never come from an editor.
pub fn digest(view: &View) -> Result<String> {
    let mut hash = Sha256::new();
    hash.update(id(view).ok_or_else(invalid)?.to_be_bytes());
    hash.update(view.view_type.as_str());
    for node in &view.nodes {
        let bytes = match node {
            Node::Form { children, .. } | Node::List { children, .. } => {
                serde_json::to_vec(children)
            }
            _ => serde_json::to_vec(node),
        }
        .map_err(|_| invalid())?;
        hash.update(bytes);
    }
    Ok(STANDARD.encode(hash.finalize()))
}

fn widgets(kind: FieldKind, widget: &str, options: &FieldOptions) -> Vec<&'static str> {
    let choices: &[&str] = match kind {
        FieldKind::Char => &["char", "email", "phone", "url", "CopyClipboardChar"],
        FieldKind::Boolean => &[
            "boolean",
            "boolean_checkbox",
            "boolean_toggle",
            "boolean_favorite",
        ],
        FieldKind::Selection => &[
            "selection",
            "radio",
            "badges_selection",
            "filterable_selection",
        ],
        FieldKind::Integer => &["integer", "percentage", "progressbar"],
        FieldKind::Float => &["float", "percentage", "progressbar"],
        FieldKind::Many2one => &["many2one", "many2one_avatar"],
        FieldKind::Many2many => &["many2many", "many2many_tags"],
        _ => &[],
    };
    if !choices.contains(&widget)
        || matches!(options, FieldOptions::Presentation(p) if p.password == Some(true))
    {
        return Vec::new();
    }
    let keys = match options {
        FieldOptions::Empty(_) => json!({}),
        FieldOptions::Presentation(p) => json!(p),
        _ => return Vec::new(),
    };
    choices
        .iter()
        .copied()
        .filter(|choice| {
            keys.as_object().is_some_and(|o| {
                o.keys()
                    .all(|key| wire::field_option_kind(choice, key).is_some())
            })
        })
        .collect()
}

fn movable(node: &Node) -> bool {
    matches!(
        node,
        Node::Field { .. }
            | Node::Group { .. }
            | Node::Separator { .. }
            | Node::Notebook { .. }
            | Node::Page { .. }
    )
}

fn describe_node(node: &Node, fields: &Fields, list: bool) -> Result<Json> {
    let mut value = match node {
        Node::Form { children, .. } => json!({"kind":"form","order":children}),
        Node::List { children, .. } => json!({"kind":"list","order":children}),
        Node::Sheet { children } => json!({"kind":"sheet","order":children}),
        Node::Title { children } => json!({"kind":"title","order":children}),
        Node::Heading { children, .. } => json!({"kind":"heading","order":children}),
        Node::Aside { children } => json!({"kind":"aside","order":children}),
        Node::Group {
            label,
            columns,
            colspan,
            children,
        } => {
            json!({"kind":"group","label":label,"columns":columns,"span":colspan,"order":children})
        }
        Node::Page {
            label, children, ..
        } => json!({"kind":"page","label":label,"order":children}),
        Node::Notebook { children } => json!({"kind":"notebook","order":children}),
        Node::Separator { label } => json!({"kind":"separator","label":label}),
        Node::Header { children } => json!({"kind":"header","order":children}),
        Node::Footer { children } => json!({"kind":"footer","order":children}),
        Node::Button { label, .. }
        | Node::ActionButton { label, .. }
        | Node::CancelButton { label, .. } => json!({"kind":"action","caption":label}),
        Node::ButtonBox { .. } => json!({"kind":"actions","caption":"Smart buttons"}),
        Node::Chatter { .. } => json!({"kind":"chatter","caption":"Chatter"}),
        Node::Field {
            field,
            label,
            widget,
            options,
            width,
            default_hidden,
            modifiers,
            ..
        } => {
            let desc = fields.get(&field.name).ok_or_else(invalid)?;
            let mut info = json!({"kind":"field","name":field.name,"label":label,"type":desc.field_type,
                "widget":widget,"required":desc.required,"readonly":desc.readonly,"conditional":modifiers.invisible.is_some()});
            info["widgets"] = json!(widgets(desc.field_type, widget, options));
            if list {
                info["width"] = json!(width.as_ref().map_or(0, |w| w.min));
                info["visibility"] = json!(match default_hidden {
                    None => "fixed",
                    Some(true) => "hide",
                    Some(false) => "show",
                });
            } else {
                if matches!(
                    options,
                    FieldOptions::Empty(_) | FieldOptions::Presentation(_)
                ) {
                    let p = match options {
                        FieldOptions::Presentation(p) => Some(p.as_ref()),
                        _ => None,
                    };
                    info["help"] = json!(p.and_then(|p| p.help.as_deref()).unwrap_or_default());
                    if wire::field_option_kind(widget, "placeholder").is_some() {
                        info["placeholder"] =
                            json!(p.and_then(|p| p.placeholder.as_deref()).unwrap_or_default());
                    }
                    if widget == "text" {
                        info["rows"] = json!(p.and_then(|p| p.rows).unwrap_or(3));
                    }
                }
            }
            info
        }
        _ => json!({"kind":"system","caption":"System component"}),
    };
    value["movable"] = json!(movable(node));
    Ok(value)
}

pub fn describe(view: &View, fields: &Fields) -> Result<Vec<Json>> {
    view.nodes
        .iter()
        .map(|n| describe_node(n, fields, view.view_type == wire::ViewType::List))
        .collect()
}

fn number(v: &Json, min: u32, max: u32) -> Result<u32> {
    v.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(invalid)
}

fn text(v: &Json, limit: usize) -> Result<&str> {
    v.as_str()
        .filter(|s| s.chars().count() <= limit && !s.chars().any(char::is_control))
        .ok_or_else(invalid)
}

// An author can move fields between plain sibling groups. Verify the
// complete set per parent, including siblings omitted from the patch. This
// forbids duplicates and prevents moving a field out of a conditional page.
fn field_group(view: &View, children: &[u32]) -> bool {
    !children.is_empty()
        && children
            .iter()
            .all(|&i| matches!(view.nodes.get(i as usize), Some(Node::Field { .. })))
}

fn verify_groups(view: &View, pending: &BTreeMap<usize, Node>) -> Result<()> {
    for parent in &view.nodes {
        let children = match parent {
            Node::Group { children, .. }
            | Node::Page { children, .. }
            | Node::Form { children, .. }
            | Node::Sheet { children }
            | Node::Aside { children } => children,
            _ => continue,
        };
        let mut before = Vec::new();
        let mut after = Vec::new();
        for &id in children {
            let i = id as usize;
            if let Some(Node::Group { children: old, .. }) = view.nodes.get(i)
                && field_group(view, old)
            {
                before.extend_from_slice(old);
                match pending.get(&i) {
                    Some(Node::Group { children: new, .. }) => after.extend_from_slice(new),
                    _ => after.extend_from_slice(old),
                }
            }
        }
        before.sort_unstable();
        after.sort_unstable();
        if before != after {
            return Err(invalid());
        }
    }
    Ok(())
}

fn reorder(view: &View, children: &mut [u32], value: &Json) -> Result<()> {
    let indices = value
        .as_array()
        .filter(|a| a.len() == children.len())
        .ok_or_else(invalid)?;
    let mut remaining: BTreeSet<_> = children.iter().copied().collect();
    for (slot, target) in children.iter_mut().zip(indices) {
        let next = number(target, 0, u32::MAX)?;
        if !remaining.remove(&next)
            || (*slot != next && !movable(view.nodes.get(*slot as usize).ok_or_else(invalid)?))
        {
            return Err(invalid());
        }
        *slot = next;
    }
    Ok(())
}

fn update(view: &View, fields: &Fields, node: &mut Node, edits: &Map<String, Json>) -> Result<()> {
    let list = view.view_type == wire::ViewType::List;
    for (key, v) in edits {
        match (key.as_str(), &mut *node) {
            (
                "label",
                Node::Field { label, .. }
                | Node::Group { label, .. }
                | Node::Page { label, .. }
                | Node::Separator { label },
            ) => {
                let name = text(v, 120)?.trim();
                if name.is_empty() {
                    return Err(invalid());
                }
                *label = name.to_owned();
            }
            ("order", Node::Group { children, .. }) if field_group(view, children) => {
                let indices = v
                    .as_array()
                    .filter(|a| !a.is_empty() && a.len() <= view.nodes.len())
                    .ok_or_else(invalid)?;
                *children = indices
                    .iter()
                    .map(|i| number(i, 0, u32::MAX))
                    .collect::<Result<_>>()?;
            }
            (
                "order",
                Node::List { children, .. }
                | Node::Form { children, .. }
                | Node::Sheet { children }
                | Node::Group { children, .. }
                | Node::Page { children, .. }
                | Node::Notebook { children }
                | Node::Title { children }
                | Node::Heading { children, .. }
                | Node::Aside { children },
            ) => reorder(view, children, v)?,
            ("columns", Node::Group { columns, .. })
            | (
                "span",
                Node::Group {
                    colspan: columns, ..
                },
            ) => {
                *columns = number(v, 2, 12)?;
                if !columns.is_multiple_of(2) {
                    return Err(invalid());
                }
            }
            ("width", Node::Field { width, .. }) if list => {
                let px = u16::try_from(number(v, 48, 1200)?).map_err(|_| invalid())?;
                *width = Some(wire::ColumnWidth::new(px, Some(px)).map_err(|_| invalid())?);
            }
            ("visibility", Node::Field { default_hidden, .. }) if list => {
                *default_hidden = match v.as_str() {
                    Some("fixed") => None,
                    Some("show") => Some(false),
                    Some("hide") => Some(true),
                    _ => return Err(invalid()),
                };
            }
            (
                "widget",
                Node::Field {
                    field,
                    widget,
                    options,
                    ..
                },
            ) => {
                let next = text(v, 48)?;
                if !widgets(
                    fields.get(&field.name).ok_or_else(invalid)?.field_type,
                    widget,
                    options,
                )
                .contains(&next)
                {
                    return Err(invalid());
                }
                *widget = next.to_owned();
            }
            (
                "help" | "placeholder" | "rows",
                Node::Field {
                    widget, options, ..
                },
            ) if !list => {
                if wire::field_option_kind(widget, key).is_none() {
                    return Err(invalid());
                }
                if let FieldOptions::Empty(_) = options {
                    *options = FieldOptions::Presentation(Box::new(
                        wire::FieldPresentationOptions::empty(),
                    ));
                }
                let FieldOptions::Presentation(p) = options else {
                    return Err(invalid());
                };
                match key.as_str() {
                    "rows" => p.rows = Some(i64::from(number(v, 1, 100)?)),
                    "help" => p.help = Some(text(v, 320)?.to_owned()),
                    _ => p.placeholder = Some(text(v, 120)?.to_owned()),
                }
            }
            _ => return Err(invalid()),
        }
    }
    Ok(())
}

// Validate every changed node against the unmodified arena before swapping any
// of them. A stale or corrupt patch must never leave a half-customized view.
pub fn apply(view: &mut View, fields: &Fields, patch: &str, retire: bool) -> Result<()> {
    if patch.len() > 65536 {
        return Err(invalid());
    }
    let doc: Json = serde_json::from_str(patch).map_err(|_| invalid())?;
    if doc.as_object().is_none_or(|d| d.len() != 2)
        || doc.get("digest").and_then(Json::as_str) != Some(&digest(view)?)
    {
        return Err(Error::validation(
            "The installed view changed. Reopen it before saving.",
        ));
    }
    let changes = doc
        .get("changes")
        .and_then(Json::as_object)
        .ok_or_else(invalid)?;
    if changes.len() > 512 || (retire && !changes.is_empty()) {
        return Err(invalid());
    }
    let mut pending = BTreeMap::new();
    for (index, edits) in changes {
        let i = index.parse::<usize>().map_err(|_| invalid())?;
        if i.to_string() != *index {
            return Err(invalid());
        }
        let mut node = view.nodes.get(i).ok_or_else(invalid)?.clone();
        update(
            view,
            fields,
            &mut node,
            edits.as_object().ok_or_else(invalid)?,
        )?;
        pending.insert(i, node);
    }
    if pending
        .values()
        .any(|node| matches!(node, Node::Group { .. }))
    {
        verify_groups(view, &pending)?;
    }
    if let Some(Node::List { children, .. }) = view.nodes.get(view.root as usize)
        && !children.iter().any(|&id| {
            let i = id as usize;
            matches!(
                pending.get(&i).or_else(|| view.nodes.get(i)),
                Some(Node::Field {
                    default_hidden: None | Some(false),
                    ..
                })
            )
        })
    {
        return Err(Error::validation(
            "Leave at least one list column visible by default.",
        ));
    }
    for (i, node) in pending {
        view.nodes[i] = node;
    }
    Ok(())
}
