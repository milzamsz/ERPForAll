// SPDX-License-Identifier: MIT OR Apache-2.0
//! Company-scoped document folders, files, and immutable versions.
erp_sdk::addon!(name = "documents", depends = ["base", "web"]);

mod actions;
mod favorites;
mod models;
mod operations;
mod processing;
pub mod public;
mod requests;
mod rules;

pub use models::{Document, Folder, Tag, Version};
pub use operations::{FilingCopy, VersionReceipt, append_file, create_file};
pub use processing::job_kinds;
pub use requests::FileRequest;

#[erp_sdk::__private::linkme::distributed_slice(erp_sdk::views::FIELD_WIDGETS)]
#[linkme(crate = erp_sdk::__private::linkme)]
static PREVIEW: erp_sdk::views::WidgetDecl =
    erp_sdk::views::WidgetDecl::new("documents.preview", &["many2one", "char"]);

erp_sdk::mcp_business_model!(
    "documents.document",
    [
        "id",
        "name",
        "folder_id",
        "company_id",
        "description",
        "mimetype",
        "file_size",
        "active"
    ],
    ["name", "description"],
    ["write"]
);

erp_sdk::mcp_business_model!(
    "documents.folder",
    ["id", "name", "company_id", "active", "private"],
    [],
    []
);

erp_sdk::mcp_business_model!(
    "documents.tag",
    ["id", "name", "company_id", "color"],
    ["name", "color"],
    [
        "default_get",
        "onchange",
        "create",
        "write",
        "copy",
        "unlink"
    ]
);
