// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::Load;
use erp_sdk::prelude::*;

use crate::operations::{current_company, folder_scope};

const LIMIT: u64 = 20;

#[model(
    name = "documents.rule",
    description = "Document Upload Rule",
    order = "sequence, id",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [("_action", "CHECK (tag_id IS NOT NULL OR destination_id IS NOT NULL)", "A rule must tag or move the document.")]
)]
pub struct UploadRule {
    #[field(char, required, size = 100)]
    pub name: Option<Arc<str>>,
    #[field(many2one, comodel = "res.company", required, ondelete = "restrict")]
    pub company_id: Option<RecId>,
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
        comodel = "documents.folder",
        ondelete = "restrict",
        check_company
    )]
    pub destination_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "documents.tag",
        ondelete = "restrict",
        check_company
    )]
    pub tag_id: Option<RecId>,
    #[field(char, size = 100)]
    pub mimetype: Option<Arc<str>>,
    #[field(integer, default = 10)]
    pub sequence: i32,
    #[field(boolean, default = true)]
    pub active: bool,
}

#[model(
    name = "documents.rule.event",
    description = "Document Rule History",
    order = "id desc",
    company_access = parent(edge = "version_id"),
    constraints = [("_once", "UNIQUE (version_id, rule_id)", "The rule already ran on this version.")]
)]
pub(crate) struct RuleEvent {
    #[field(
        many2one,
        comodel = "documents.version",
        required,
        readonly,
        ondelete = "cascade",
        index
    )]
    version_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "documents.rule",
        required,
        readonly,
        ondelete = "restrict"
    )]
    rule_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "documents.folder",
        readonly,
        ondelete = "restrict"
    )]
    destination_id: Option<RecId>,
    #[field(many2one, comodel = "documents.tag", readonly, ondelete = "restrict")]
    tag_id: Option<RecId>,
}

#[derive(Default)]
struct RuleExecution(bool);

#[methods(RuleEvent, addon = "documents")]
impl RuleEvent {
    #[method(override)]
    async fn create(
        this: &RecordSet<RuleEvent>,
        tx: &mut Transaction,
        vals: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if !tx.extension::<RuleExecution>().0 {
            return Err(Error::access(
                "Only an upload rule can record a rule event.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
}

#[methods(UploadRule, addon = "documents")]
impl UploadRule {
    #[method(override)]
    async fn create(
        this: &RecordSet<UploadRule>,
        tx: &mut Transaction,
        mut vals: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for rule in &mut vals {
            if !rule.contains("company_id") {
                *rule = std::mem::take(rule)
                    .set_cell("company_id", Cell::Id(current_company(this.env())?));
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    /// A rule runs with the rights of whoever uploads, so a destination that some of them cannot
    /// use would refuse their files.
    #[constrains("folder_id", "destination_id", "active")]
    async fn _check_destination(this: &RecordSet<UploadRule>, tx: &mut Transaction) -> Result<()> {
        for row in this
            .as_records()
            .read_with(tx, &["folder_id", "destination_id", "active"], Load::Raw)
            .await?
        {
            let (Some(folder), Some(destination), Some(Value::Bool(true))) = (
                id(row.get("folder_id")),
                id(row.get("destination_id")),
                row.get("active"),
            ) else {
                continue;
            };
            if folder == destination {
                continue;
            }
            let origin = folder_scope(tx, this.env(), folder).await?;
            let target = folder_scope(tx, this.env(), destination).await?;
            if !target.active
                || origin.private
                || target.private
                || origin.confidential != target.confidential
            {
                return Err(Error::validation(
                    "A rule can only move files to an active folder that is not private and has \
                     the same confidentiality as the folder of the rule. Choose another \
                     destination or switch the rule off.",
                ));
            }
        }
        Ok(())
    }
}

fn id(value: Option<&Value>) -> Option<i64> {
    if let Some(Value::Int(value)) = value {
        Some(*value)
    } else {
        None
    }
}

/// Apply matching rules in order. The first rule with a destination decides the move. The
/// original folder decides which rules run, so one upload cannot cascade indefinitely.
pub(crate) async fn after_upload(
    tx: &mut Transaction,
    document: &Records,
    folder_id: i64,
    version: i64,
    mimetype: &str,
) -> Result<()> {
    let env = document.env();
    let rules = env
        .records("documents.rule")?
        .search_with(
            tx,
            &Domain::and([
                Domain::condition("folder_id", Operator::Eq, folder_id)?,
                // The workspace reads archived records too, so the filter is not automatic.
                Domain::condition("active", Operator::Eq, true)?,
                Domain::or([
                    Domain::condition("mimetype", Operator::Eq, false)?,
                    Domain::condition("mimetype", Operator::Eq, mimetype)?,
                ]),
            ]),
            &SearchOptions::new().limit(LIMIT + 1),
        )
        .await?;
    let rows = rules
        .read_with(tx, &["id", "destination_id", "tag_id"], Load::Raw)
        .await?;
    if rows.len() as u64 > LIMIT {
        return Err(Error::validation(
            "Too many matching upload rules are enabled for this folder.",
        ));
    }
    let history = env.records("documents.rule.event")?;
    let mut moved = false;
    for row in rows {
        let rule =
            id(row.get("id")).ok_or_else(|| Error::invariant("The matched rule has no ID."))?;
        let destination = (!moved).then(|| id(row.get("destination_id"))).flatten();
        let tag = id(row.get("tag_id"));
        if destination.is_none() && tag.is_none() {
            continue;
        }
        let mut changes = RawVals::new();
        if let Some(destination) = destination {
            changes = changes.set_cell("folder_id", Cell::Id(destination));
            moved = true;
        }
        if let Some(tag) = tag {
            let tag = RecId::from_real(tag)
                .ok_or_else(|| Error::invariant("The matched rule has an invalid tag."))?;
            changes = changes.set_commands("tag_ids", [Command::Link(tag)]);
        }
        document.write(tx, changes).await?;
        tx.extension::<RuleExecution>().0 = true;
        let event = history
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("rule_id", Cell::Id(rule))
                        .set_cell("version_id", Cell::Id(version))
                        .set_cell("destination_id", destination.map_or(Cell::Null, Cell::Id))
                        .set_cell("tag_id", tag.map_or(Cell::Null, Cell::Id)),
                ],
            )
            .await;
        tx.extension::<RuleExecution>().0 = false;
        event?;
    }
    Ok(())
}
