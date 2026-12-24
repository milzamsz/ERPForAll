// SPDX-License-Identifier: MIT OR Apache-2.0
//! Exercise shipped XML with the installer, view inheritance, and native web renderer, offline.
use erp_data::{DataOperation, FieldValue, parse_xml_str};
use erp_sdk::Registry;
use erp_views::{
    GuardLookup, GuardedArch, OwnerBoundViewTypes, ViewCatalogue, ViewDescriptor, ViewLimits,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    sync::Arc,
};

/// A clean registry has no administrator overrides of field groups.
struct ShippedFields<'a>(&'a Registry);

impl GuardLookup for ShippedFields<'_> {
    fn registry_generation(&self) -> u64 {
        self.0.generation()
    }

    fn field_groups(&self, model: &str, field: &str) -> Option<&str> {
        self.0.model(model)?.field(field)?.groups
    }

    fn comodel(&self, model: &str, field: &str) -> Option<&str> {
        self.0.model(model)?.field(field)?.ty.comodel()
    }

    fn has_field(&self, model: &str, field: &str) -> bool {
        self.0.model(model).and_then(|m| m.field(field)).is_some()
    }
}

pub fn check(
    registry: Registry,
    sources: &[(&str, &str, &str)],
    expected_views: usize,
) -> Result<(), Box<dyn Error>> {
    check_matching(registry, sources, expected_views, |_| true)
}

pub fn check_matching(
    registry: Registry,
    sources: &[(&str, &str, &str)],
    expected_views: usize,
    include_view: impl Fn(&str) -> bool,
) -> Result<(), Box<dyn Error>> {
    check_layouts(
        registry,
        sources,
        Some(expected_views),
        include_view,
        |_| true,
    )
}

/// Filter by kind only after inheritance, so extensions need no root tag of their own.
pub fn check_layouts(
    registry: Registry,
    sources: &[(&str, &str, &str)],
    expected_views: Option<usize>,
    include_view: impl Fn(&str) -> bool,
    render_kind: impl Fn(&str) -> bool,
) -> Result<(), Box<dyn Error>> {
    let registry = Arc::new(registry);
    let renderers = OwnerBoundViewTypes::bind(
        Arc::clone(&registry),
        &erp_addon_web::view_type_contributions(),
    )?;
    let mut ids = BTreeMap::new();
    let mut views = Vec::new();
    let mut roots = Vec::new();
    let mut groups = BTreeSet::new();
    for &(addon, path, xml) in sources {
        for operation in parse_xml_str(xml, path, addon, false)? {
            let DataOperation::Record(record) = operation else {
                continue;
            };
            if record.model() == "res.groups" {
                groups.insert(
                    record
                        .id()
                        .ok_or("Missing group XML ID")?
                        .complete_name(addon),
                );
            }
            if record.model() != "ir.ui.view" {
                continue;
            }
            let xid = record.id().ok_or("Missing view XML ID")?;
            let name = xid.complete_name(addon);
            if !include_view(&name) {
                continue;
            }
            let field = |key| record.field(key).map(|f| f.value());
            let (Some(FieldValue::Xml(arch)), Some(FieldValue::Text(model))) =
                (field("arch"), field("model"))
            else {
                return Err(format!("Missing arch or model on {name}").into());
            };
            let id = i64::try_from(views.len())? + 1;
            let mut view = ViewDescriptor::new(id, &name, model, arch);
            if let Some(priority) = field("priority") {
                view = view.with_priority(match priority {
                    FieldValue::Eval { expr, .. } => expr.as_str().parse()?,
                    FieldValue::Text(value) => value.parse()?,
                    FieldValue::Int(Some(value)) => i32::try_from(*value)?,
                    _ => return Err(format!("Invalid view priority on {name}").into()),
                });
            }
            if let Some(FieldValue::Ref(parent)) = field("inherit_id") {
                let parent = parent.complete_name(addon);
                view = view.extension_of(
                    *ids.get(&parent)
                        .ok_or_else(|| format!("Missing parent {parent} of {name}"))?,
                );
            } else {
                roots.push((id, name.clone(), model.clone()));
            }
            ids.insert(name, id);
            views.push(view);
        }
    }

    let expected_views = expected_views.unwrap_or(views.len());
    assert_eq!(views.len(), expected_views, "Expected all shipped views");
    assert_eq!(ids.len(), expected_views, "Expected distinct view XML IDs");
    let catalogue = ViewCatalogue::new(views)?;
    let mut applied = BTreeSet::new();
    let mut errors = Vec::new();
    let mut checked = 0;
    for (id, name, model) in roots {
        let mut combined = catalogue.combine(id).map_err(|e| format!("{name}: {e}"))?;
        applied.extend(combined.applied_view_ids().iter().copied());
        // The host consumes feature guards after inheritance. Validate the enabled layout
        // so every optional control is checked against its native renderer.
        combined.take_feature_attributes();
        let arch = combined.arch();
        if !render_kind(arch.root().tag()) {
            continue;
        }
        checked += 1;
        for group in erp_views::validate::group_refs(arch)? {
            if !groups.contains(group) {
                return Err(format!("{name} references unknown group {group}").into());
            }
        }
        // As during a real open, capture access guards before lowering. The renderer
        // receives the guarded tree without raw groups attributes.
        let guarded = GuardedArch::capture(
            combined,
            &model,
            &[],
            &ShippedFields(&registry),
            &ViewLimits::default(),
        )
        .map_err(|e| format!("{name}: {e}"))?;
        let arch = guarded.arch();
        let kind = arch.root().tag();
        let spec = registry
            .model(&model)
            .ok_or_else(|| format!("Missing model {model}"))?;
        let (_, decl) = renderers
            .declarations()
            .find(|(_, decl)| decl.key() == kind)
            .ok_or_else(|| format!("Missing renderer for {kind}"))?;
        for dashboard in arch.root().children().filter(|n| n.tag() == "dashboard") {
            erp_views::validate_dashboard(dashboard, spec).map_err(|e| format!("{name}: {e}"))?;
        }
        if let Err(e) = erp_addon_web::metadata_test_support::test_native_layout(arch, spec, decl) {
            errors.push(format!("{name}: {e}"));
        }
    }
    assert_eq!(applied.len(), expected_views, "Unapplied inherited view");
    assert!(checked > 0, "Expected at least one rendered view");
    assert!(errors.is_empty(), "{}", errors.join("\n"));
    Ok(())
}
