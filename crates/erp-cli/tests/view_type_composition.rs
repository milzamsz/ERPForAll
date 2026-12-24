//! Native composition must publish the installed web addon's H18 declarations.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test assertions")]

use erp_cli::node::Node;
use erp_sdk::Context;
use erp_sdk::views::PublishedViewTypes;

#[path = "../../../testdata/native_view_layouts.rs"]
#[allow(
    dead_code,
    reason = "shared fixture also supports individual addon suites"
)]
mod native_view_layouts;

/// Exercise the complete shipped composition without installing a database. The module loader
/// can accept an inheritance patch whose result the web renderer later refuses on first open.
#[test]
fn shipped_native_layouts_render() -> Result<(), Box<dyn std::error::Error>> {
    use erp_cli::native_addons;
    use erp_modules::{AddonIndex, LoadMode, ModuleGraph, ModuleState, base_models};
    use std::{collections::BTreeMap, fs, path::Path};

    let addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../addons");
    let mut index = AddonIndex::new(true);
    index.add_dev_path(&addons);
    let manifests = index.discover_all()?;
    let states = manifests
        .keys()
        .map(|name| (name.clone(), ModuleState::Installed))
        .collect::<BTreeMap<_, _>>();
    let (graph, dropped) = ModuleGraph::build(&manifests, &states, LoadMode::Load)?;
    assert!(dropped.is_empty(), "{dropped:?}");

    let mut descriptors = native_addons::descriptors()?.to_vec();
    let mut overlay = erp_registry::Overlay::new();
    let mut files = Vec::new();
    for node in graph.plain_load_order() {
        let addon = node.name().as_str();
        let folder = addons.join(addon);
        if !native_addons::LINKED.contains(&addon) {
            descriptors.push(erp_modules::addon_descriptor(node.manifest())?);
            overlay.add_addon_defs(erp_modules::read_model_files(&folder, node.name())?)?;
        }
        for file in node
            .manifest()
            .data()
            .iter()
            .filter(|p| p.ends_with(".xml"))
        {
            files.push((addon, file.as_str(), fs::read_to_string(folder.join(file))?));
        }
    }
    let registry = erp_sdk::RegistryBuilder::new(
        descriptors
            .into_iter()
            .chain([&erp_data::model_data::ADDON]),
    )
    .with_decls(
        base_models::DECLS
            .into_iter()
            .chain([&erp_data::IR_MODEL_DATA, &base_models::PRIVILEGE_CATEGORY]),
    )
    .require_sql_objects(native_addons::SQL_MANIFESTS.iter().copied())
    .overlay(&overlay)
    .build()?;
    let sources = files
        .iter()
        .map(|(addon, file, xml)| (*addon, *file, xml.as_str()))
        .collect::<Vec<_>>();
    native_view_layouts::check_layouts(
        registry,
        &sources,
        None,
        |_| true,
        // These three have dedicated addon renderers, not the built-in web layout schema.
        |kind| !matches!(kind, "gantt" | "grid" | "map"),
    )
}

/// declarations and binds the published table to that root's exact registry)
#[tokio::test]
async fn native_serving_root_publishes_web_view_types() {
    // Opening the composition does not connect; loading installed data is a separate operation.
    let pool = erp_orm::pool::create_pool(tokio_postgres::Config::new(), 1).unwrap();
    let addons = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("addons");
    let node = Node::open(pool, &[addons], None).unwrap();
    let env = node.system().system_env(Context::new());
    let published = env.generation_attachment::<PublishedViewTypes>().unwrap();
    published.require_registry(env.registry()).unwrap();
    let keys: Vec<_> = published
        .declarations()
        .map(|(_, declaration)| declaration.key())
        .collect();
    assert_eq!(
        keys,
        [
            "activity",
            "calendar",
            "form",
            "graph",
            "hierarchy",
            "kanban",
            "list",
            "pivot",
            "search"
        ]
    );
    for key in keys {
        assert!(std::ptr::eq(
            published.owner(key).unwrap(),
            &erp_addon_web::ADDON
        ));
    }
}

/// Opening a native composition outside `serve` binds the Settings addon catalogue, so a module toggle naming an
/// addon the install route does not know is refused on this load path too.
#[tokio::test]
async fn native_composition_binds_the_settings_addon_catalogue() {
    let pool = erp_orm::pool::create_pool(tokio_postgres::Config::new(), 1).unwrap();
    let addons = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("addons");
    let _node = Node::open(pool, &[addons], None).unwrap();
    let catalogue = erp_sdk::settings::addon_catalogue()
        .await
        .unwrap()
        .expect("opening the native composition binds the catalogue");
    assert!(catalogue.offered.contains("stock"));
    assert!(!catalogue.knows("no_such_addon"));
}
