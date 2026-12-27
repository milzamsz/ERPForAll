// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::prelude::*;

#[model(
    name = "documents.folder",
    description = "Document Folder",
    order = "name, id",
    parent_store = true,
    parent_name = "parent_id",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    indexes = [("_parent_path_idx", "(parent_path, id)")],
    // Folders that one person may not see take no name away from the others.
    unique_indexes = [(
        "_name_in_scope",
        "(company_id, parent_id, name, confidential, (CASE WHEN private THEN owner_id END)) NULLS NOT DISTINCT",
        "A folder with this name already exists here."
    )]
)]
pub struct Folder {
    #[field(char, required, size = 255)]
    pub name: Option<Arc<str>>,
    #[field(many2one, comodel = "res.company", required, ondelete = "restrict")]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "documents.folder",
        ondelete = "restrict",
        check_company
    )]
    pub parent_id: Option<RecId>,
    #[field(char, index)]
    pub parent_path: Option<Arc<str>>,
    #[field(boolean, default = true)]
    pub active: bool,
    #[field(boolean, string = "Confidential")]
    pub confidential: bool,
    #[field(boolean, string = "Private")]
    pub private: bool,
    #[field(many2one, comodel = "res.users", readonly, ondelete = "restrict")]
    pub owner_id: Option<RecId>,
    #[field(
        many2many,
        comodel = "res.users",
        relation = "documents_folder_reader_rel",
        column1 = "folder_id",
        column2 = "user_id",
        string = "Shared With",
        readonly,
        copy = false
    )]
    pub reader_ids: Vec<RecId>,
    #[field(text)]
    pub description: Option<Arc<str>>,
}

#[model(
    name = "documents.document",
    description = "Document",
    order = "write_date desc, id desc",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    indexes = [("_active_folder_order", "(company_id, folder_id, write_date DESC, id DESC) WHERE active")]
)]
pub struct Document {
    #[field(char, required, size = 255, index = "trigram")]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "documents.folder",
        required,
        ondelete = "restrict",
        check_company,
        index
    )]
    pub folder_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        required,
        readonly,
        ondelete = "restrict"
    )]
    pub company_id: Option<RecId>,
    #[field(text)]
    pub description: Option<Arc<str>>,
    #[field(boolean, default = true)]
    pub active: bool,
    #[field(
        many2many,
        comodel = "documents.tag",
        relation = "documents_document_tag_rel",
        column1 = "document_id",
        column2 = "tag_id",
        check_company
    )]
    pub tag_ids: Vec<RecId>,
    #[field(
        many2one,
        comodel = "documents.version",
        readonly,
        copy = false,
        ondelete = "set null"
    )]
    pub current_version_id: Option<RecId>,
    #[field(
        one2many,
        comodel = "documents.version",
        inverse_name = "document_id",
        readonly,
        copy = false
    )]
    pub version_ids: Vec<RecId>,
    #[field(
        many2one,
        comodel = "documents.version",
        readonly,
        copy = false,
        ondelete = "restrict"
    )]
    pub source_version_id: Option<RecId>,
    #[field(char, readonly, related = "current_version_id.mimetype")]
    pub mimetype: Option<Arc<str>>,
    #[field(integer, readonly, related = "current_version_id.file_size")]
    pub file_size: i32,
}

#[model(
    name = "documents.version",
    description = "Document Version",
    order = "sequence desc, id desc",
    company_access = parent(edge = "document_id"),
    constraints = [
        ("_sequence_unique", "UNIQUE (document_id, sequence)", "This document version already exists."),
        ("_positive_sequence", "CHECK (sequence > 0)", "Version numbers start at one."),
        ("_sealed_content", "CHECK (NOT sealed OR attachment_id IS NOT NULL)", "A sealed version requires a file.")
    ]
)]
pub struct Version {
    #[field(
        many2one,
        comodel = "documents.document",
        readonly,
        required,
        ondelete = "cascade",
        index
    )]
    pub document_id: Option<RecId>,
    #[field(char, required, readonly, size = 255)]
    pub name: Option<Arc<str>>,
    #[field(integer, required, readonly)]
    pub sequence: i32,
    #[field(
        many2one,
        comodel = "ir.attachment",
        readonly,
        copy = false,
        ondelete = "restrict"
    )]
    pub attachment_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "documents.version",
        readonly,
        copy = false,
        ondelete = "restrict"
    )]
    pub restored_from_id: Option<RecId>,
    #[field(char, readonly, size = 64)]
    pub checksum: Option<Arc<str>>,
    #[field(char, readonly)]
    pub mimetype: Option<Arc<str>>,
    #[field(integer, readonly)]
    pub file_size: i32,
    #[field(boolean, readonly, copy = false)]
    pub sealed: bool,
    #[field(
        one2many,
        comodel = "documents.extraction",
        inverse_name = "version_id",
        readonly,
        copy = false
    )]
    pub extraction_ids: Vec<RecId>,
}

#[model(
    name = "documents.tag",
    description = "Document Tag",
    order = "name, id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [("_name_company", "UNIQUE (company_id, name)", "This company already has a tag with this name.")]
)]
pub struct Tag {
    #[field(char, required, size = 100)]
    pub name: Option<Arc<str>>,
    #[field(many2one, comodel = "res.company", required, ondelete = "restrict")]
    pub company_id: Option<RecId>,
    #[field(integer)]
    pub color: i32,
}
