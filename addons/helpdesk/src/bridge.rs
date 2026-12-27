// SPDX-License-Identifier: MIT OR Apache-2.0
//! Only native domain bridges may link a customer document or publish its progress.
//! Portal access is checked on the ticket before calling its private milestone method.
use crate::Ticket;
use erp_sdk::Operation;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use erp_sdk::sql_objects::{
    SqlDep, SqlFunctionDecl, SqlLanguage, SqlObjectDecl, SqlObjectManifest, SqlResult,
};

#[model(name = "helpdesk.followup", description = "Ticket follow-up", company_access = direct(field = "company_id", branch = "exact", empty = "deny", parent = "ticket_id"), keys = [
    key(name = "_operation", fields = ["ticket_id","kind","source_key"], message = "This ticket already has a follow-up for this operation."),
    key(name = "_document", fields = ["ticket_id","kind","target_model","document_id"], message = "This ticket already links this document.")
])]
pub struct Followup {
    #[field(
        many2one,
        comodel = "helpdesk.ticket",
        required = true,
        ondelete = "cascade",
        index = true
    )]
    pub ticket_id: Option<RecId>,
    #[field(char, required = true)]
    pub kind: Option<Arc<str>>,
    #[field(bigint, required = true)]
    pub source_key: BigInt,
    #[field(char, required = true)]
    pub target_model: Option<Arc<str>>,
    #[field(bigint, required = true, index = true)]
    pub document_id: BigInt,
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.partner",
        required = true,
        ondelete = "restrict"
    )]
    pub organization_id: Option<RecId>,
}

#[model(
    name = "helpdesk.followup.event",
    description = "Ticket document progress",
    company_access = parent(edge = "followup_id"),
    order = "id"
)]
pub struct FollowupEvent {
    #[field(
        many2one,
        comodel = "helpdesk.followup",
        required = true,
        ondelete = "cascade",
        index = true
    )]
    pub followup_id: Option<RecId>,
    #[field(char, required = true)]
    pub document_state: Option<Arc<str>>,
    #[field(datetime, required = true)]
    pub happened_at: Option<DateTime>,
}

/// Domain bridges attach this trigger to the state of their source documents. Both raw
/// SQL domain operations and ordinary ORM writes therefore publish in the same transaction.
pub static BRIDGE_SQL: SqlObjectManifest = SqlObjectManifest::new("helpdesk", &["record_followup"]);
#[erp_sdk::sql_objects::linkme::distributed_slice(erp_sdk::sql_objects::SQL_OBJECT_DECLS)]
#[linkme(crate = erp_sdk::sql_objects::linkme)]
static RECORD_PROGRESS: SqlObjectDecl = SqlObjectDecl::function(
    "helpdesk",
    "record_followup",
    SqlFunctionDecl::new(
        "helpdesk_record_followup",
        SqlLanguage::PlPgSql,
        SqlResult::Trigger,
        r#"
BEGIN
    INSERT INTO public.helpdesk_followup_event (followup_id, document_state, happened_at)
    SELECT f.id, n.state, transaction_timestamp() AT TIME ZONE 'UTC'
      FROM new_rows n JOIN old_rows o ON o.id = n.id
      JOIN public.helpdesk_followup f ON f.document_id = n.id
        AND f.target_model = replace(TG_TABLE_NAME, '_', '.')
      JOIN public.res_partner p ON p.id = n.partner_id
     WHERE n.state IS DISTINCT FROM o.state AND n.state IS NOT NULL
       AND f.company_id = COALESCE(n.company_id, f.company_id) AND f.organization_id = p.commercial_partner_id;
    RETURN NULL;
END
"#,
    )
    .deps(&[
        SqlDep::Model("helpdesk.followup"),
        SqlDep::Model("helpdesk.followup.event"),
        SqlDep::Model("res.partner"),
    ]),
);

/// A ticket retains its customer organization when its reporter moves to another business.
async fn ticket_scope(tx: &mut Transaction, ticket: &Records) -> Result<Option<(i64, i64)>> {
    match (
        ticket.cell(tx, "company_id").await?,
        ticket.cell(tx, "organization_id").await?,
    ) {
        (Cell::Id(company), Cell::Id(customer)) => Ok(Some((company, customer))),
        _ => Ok(None),
    }
}

/// The company and customer of a document. One without a company is shared by every company, and
/// so it also serves the `shared` one, the ticket's.
async fn document_scope(
    tx: &mut Transaction,
    records: &Records,
    shared: i64,
) -> Result<Option<(i64, i64)>> {
    let company = match records.cell(tx, "company_id").await? {
        Cell::Id(company) => company,
        _ => shared,
    };
    let customer = records.related(tx, "partner_id").await?;
    if customer.is_empty() {
        return Ok(None);
    }
    match customer.cell(tx, "commercial_partner_id").await? {
        Cell::Id(org) => Ok(Some((company, org))),
        _ => Ok(None),
    }
}

async fn ensure_agent(tx: &mut Transaction, ticket: &Records) -> Result<()> {
    ticket
        .ensure_one()?
        .check_access(tx, Operation::Write)
        .await?;
    if !ticket.env().su()
        && !tx
            .has_group(ticket.env(), "helpdesk.group_helpdesk_agent")
            .await?
    {
        return Err(Error::access("Only Helpdesk agents may manage follow-ups."));
    }
    Ok(())
}

async fn validate(
    tx: &mut Transaction,
    ticket: &Records,
    doc: &Records,
    op: Operation,
) -> Result<(i64, i64)> {
    doc.ensure_one()?.check_access(tx, op).await?;
    let scoped = ticket_scope(tx, ticket)
        .await?
        .ok_or_else(|| Error::user("Choose a ticket customer and company first."))?;
    if document_scope(tx, doc, scoped.0).await? != Some(scoped) {
        return Err(Error::validation(
            "The document must belong to the ticket's customer organization and company.",
        ));
    }
    Ok(scoped)
}

fn open(doc: &Records) -> Result<Value> {
    Ok(Value::Json(Arc::new(json!({
        "type":"ir.actions.act_window", "res_model":doc.model_name(), "res_id":doc.ensure_one()?.ids()[0],
        "name":doc.spec().description, "target":"current", "views":[[false,"form"]]
    }))))
}
fn db(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Could not read ticket follow-up progress.").with_source(e)
}

#[methods(Ticket, addon = "helpdesk")]
impl Followup {
    /// Use a row version as well as a lock so a concurrent repeatable-read caller must retry.
    #[method]
    async fn _helpdesk_begin_followup(
        this: &RecordSet<Ticket>,
        tx: &mut Transaction,
        kind: String,
        source_key: i64,
    ) -> Result<Option<Value>> {
        let ticket = this.as_records();
        ensure_agent(tx, ticket).await?;
        ticket.lock_for_update(tx, true).await?;
        let id = ticket.ids()[0];
        tx.execute(
            "UPDATE helpdesk_ticket SET write_date = write_date WHERE id = $1",
            &[&id],
        )
        .await?;
        let rows = tx.query("SELECT target_model, document_id, id FROM helpdesk_followup WHERE ticket_id=$1 AND kind=$2 AND source_key=$3",&[&id,&kind,&source_key]).await?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        let model: &str = row.try_get(0).map_err(db)?;
        let document: i64 = row.try_get(1).map_err(db)?;
        let link: i64 = row.try_get(2).map_err(db)?;
        let doc = ticket.env().records(model)?.browse([document])?;
        if doc.exists(tx).await?.is_empty() {
            tx.execute("DELETE FROM helpdesk_followup WHERE id=$1", &[&link])
                .await?;
            return Ok(None);
        }
        doc.check_access(tx, Operation::Read).await?;
        // A cancelled document, or one that went to another customer, makes room for a new one. Its
        // link stays, under the key of a document that the agent selects, with what was published.
        let state = doc.cell(tx, "state").await?;
        let closed = matches!(&state, Cell::Str(s) if matches!(s.as_ref(), "cancel" | "cancelled"));
        let scoped = ticket_scope(tx, ticket).await?;
        let company = scoped.map_or(0, |(company, _)| company);
        let moved = document_scope(tx, &doc, company).await? != scoped;
        if source_key != document && (closed || moved) {
            tx.execute(
                "UPDATE helpdesk_followup SET source_key=document_id WHERE id=$1",
                &[&link],
            )
            .await?;
            return Ok(None);
        }
        validate(tx, ticket, &doc, Operation::Read).await?;
        Ok(Some(open(&doc)?))
    }

    #[method]
    async fn _helpdesk_validate_document(
        this: &RecordSet<Ticket>,
        tx: &mut Transaction,
        doc: Records,
    ) -> Result<()> {
        ensure_agent(tx, this.as_records()).await?;
        validate(tx, this.as_records(), &doc, Operation::Read).await?;
        Ok(())
    }

    #[method]
    async fn _helpdesk_finish_followup(
        this: &RecordSet<Ticket>,
        tx: &mut Transaction,
        kind: String,
        source_key: i64,
        document: Records,
    ) -> Result<Value> {
        let ticket = this.as_records();
        ensure_agent(tx, ticket).await?;
        let (company, org) = validate(tx, ticket, &document, Operation::Write).await?;
        for field in ["name", "state"] {
            if !tx
                .has_field_access(
                    document.env(),
                    document.spec().name,
                    field,
                    erp_sdk::FieldOp::Read,
                )
                .await?
            {
                return Err(Error::access(
                    "Publishing progress requires access to the document reference and status.",
                ));
            }
        }
        document.lock_for_update(tx, true).await?;
        let id = ticket.ids()[0];
        let doc_id = document.ids()[0];
        let already_linked = tx.query(
            "SELECT 1 FROM helpdesk_followup WHERE ticket_id=$1 AND kind=$2 AND target_model=$3 AND document_id=$4",
            &[&id,&kind,&document.model_name(),&doc_id],
        ).await?;
        if !already_linked.is_empty() {
            return open(&document);
        }
        // Publish a row version on the authorized document. A concurrent repeatable-read
        // writer that predates the link must retry and see it when recording the transition.
        let table = document.spec().table.replace('"', "\"\"");
        tx.execute(
            &format!("UPDATE \"{table}\" SET write_date=write_date WHERE id=$1"),
            &[&doc_id],
        )
        .await?;
        let link = ticket
            .env()
            .sudo(true)
            .without_default_overrides()
            .records("helpdesk.followup")?
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("ticket_id", Cell::Id(id))
                        .set_cell("kind", Cell::Str(kind.into()))
                        .set_cell("source_key", Cell::BigInt(BigInt::from_i64(source_key)))
                        .set_cell("target_model", Cell::Str(document.model_name().into()))
                        .set_cell("document_id", Cell::BigInt(BigInt::from_i64(doc_id)))
                        .set_cell("company_id", Cell::Id(company))
                        .set_cell("organization_id", Cell::Id(org)),
                ],
            )
            .await?;
        let Cell::Str(state) = document.cell(tx, "state").await? else {
            return Err(Error::invariant("The linked document has no state."));
        };
        tx.execute(
            "INSERT INTO helpdesk_followup_event (followup_id, document_state, happened_at)
             VALUES ($1, $2, transaction_timestamp() AT TIME ZONE 'UTC')",
            &[&link.ids()[0], &state.as_ref()],
        )
        .await?;
        open(&document)
    }

    /// The caller must have authorized this particular portal ticket immediately before calling.
    /// All source data remain private except the bridge's explicit per-state projection.
    #[method]
    async fn _helpdesk_public_milestones(
        this: &RecordSet<Ticket>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let ticket = this.as_records().ensure_one()?.sudo(true);
        let Some((company, org)) = ticket_scope(tx, &ticket).await? else {
            return Ok(Value::Json(Arc::new(json!([]))));
        };
        // Source ORM writes can be pending until commit. Materialize their state transitions
        // before reading the trigger history in this transaction.
        tx.flush().await?;
        let mut events = Vec::new();
        let rows=tx.query("SELECT f.kind, f.target_model, f.document_id, e.document_state, e.happened_at, f.id
            FROM helpdesk_followup f JOIN helpdesk_followup_event e ON e.followup_id=f.id
            WHERE f.ticket_id=$1 AND f.company_id=$2 AND f.organization_id=$3 ORDER BY e.happened_at,e.id",
            &[&ticket.ids()[0],&company,&org]).await?;
        let mut docs = std::collections::BTreeMap::new();
        let mut shown = std::collections::BTreeSet::new();
        for row in rows {
            let kind: String = row.try_get(0).map_err(db)?;
            let model: String = row.try_get(1).map_err(db)?;
            let id: i64 = row.try_get(2).map_err(db)?;
            // Removing an optional bridge removes access to its projections.
            let Some(spec) = tx.registry().model(&model) else {
                continue;
            };
            if !tx.has_method(spec.id, "_helpdesk_progress_label") {
                continue;
            }
            let doc = ticket.env().records(&model)?.browse([id])?;
            let valid = match docs.entry((model, id)) {
                std::collections::btree_map::Entry::Occupied(item) => *item.get(),
                std::collections::btree_map::Entry::Vacant(item) => *item.insert(
                    !doc.exists(tx).await?.is_empty()
                        && document_scope(tx, &doc, company).await? == Some((company, org)),
                ),
            };
            if !valid {
                continue;
            }
            let state: String = row.try_get(3).map_err(db)?;
            let link: i64 = row.try_get(5).map_err(db)?;
            // A draft that was cancelled before the customer saw anything stays private.
            if state == "cancel" && !shown.contains(&link) {
                continue;
            }
            let public: Option<(String, bool)> = doc
                .call(tx, "_helpdesk_progress_label", (kind.clone(), state))
                .await?;
            if let Some((body, show_reference)) = public {
                shown.insert(link);
                // Accounting assigns the credit number after posting, in the same transaction.
                // Publish the committed number from the already scope-checked source document.
                let reference = if show_reference {
                    match doc.cell(tx, "name").await? {
                        Cell::Str(number) => number.to_string(),
                        Cell::Null => String::new(),
                        _ => return Err(Error::invariant("Invalid document reference.")),
                    }
                } else {
                    String::new()
                };
                let at: DateTime = row.try_get(4).map_err(db)?;
                events.push(json!({
                    "kind": kind,
                    "body": body,
                    "reference": reference,
                    "at": format!("{}Z", at.to_string().replace(' ', "T")),
                }));
            }
        }
        Ok(Value::Json(Arc::new(json!(events))))
    }
}
