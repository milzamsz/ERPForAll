// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::prelude::*;
use erp_sdk::{Load, Operation, PrincipalKind};

use crate::Document;

const LIMIT: u64 = 500;
const MODEL: &str = "documents.favorite";

#[model(
    name = "documents.favorite",
    description = "Favorite Document",
    order = "id desc",
    company_access = parent(edge = "document_id"),
    constraints = [("_unique_favorite", "UNIQUE (user_id, document_id)", "The document is already a favorite.")]
)]
pub(crate) struct Favorite {
    #[field(
        many2one,
        comodel = "res.users",
        required,
        readonly,
        ondelete = "cascade"
    )]
    user_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "documents.document",
        required,
        readonly,
        ondelete = "cascade",
        index
    )]
    document_id: Option<RecId>,
}

fn interactive(env: &Env) -> Result<()> {
    let principal = env.principal();
    if env.su()
        || principal.kind() != PrincipalKind::User
        || principal.scope().is_some()
        || principal.actor().is_some()
    {
        return Err(Error::access("Sign in to manage document favorites."));
    }
    Ok(())
}

#[methods(Document, addon = "documents")]
impl Document {
    #[method]
    #[rpc(effect = write)]
    async fn erp_favorite(
        this: &RecordSet<Document>,
        tx: &mut Transaction,
        enabled: bool,
    ) -> Result<bool> {
        let document = this.as_records();
        let document_id = document.ensure_one()?.int()?;
        interactive(this.env())?;
        document.check_access(tx, Operation::Read).await?;
        let user_id = this.env().uid();
        // Favorites grant no document access. This idempotent insert/delete affects only the
        // current user and the authorized document above. Read access remains ORM-scoped.
        if enabled {
            tx.execute(
                "INSERT INTO documents_favorite (user_id, document_id, create_uid, write_uid, create_date, write_date)
                 VALUES ($1,$2,$1,$1,now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC') ON CONFLICT(user_id, document_id) DO NOTHING",
                &[&user_id, &document_id],
            ).await?;
        } else {
            tx.execute(
                "DELETE FROM documents_favorite WHERE user_id=$1 AND document_id=$2",
                &[&user_id, &document_id],
            )
            .await?;
        }
        Ok(enabled)
    }

    #[method]
    #[rpc(effect = read, model)]
    async fn erp_favorites(this: &RecordSet<Document>, tx: &mut Transaction) -> Result<Value> {
        interactive(this.env())?;
        let rows = this
            .env()
            .records(MODEL)?
            .search_with(tx, &Domain::TRUE, &SearchOptions::new().limit(LIMIT))
            .await?
            .read_with(tx, &["document_id"], Load::Raw)
            .await?;
        let ids = rows
            .into_iter()
            .map(|mut row| {
                row.remove("document_id")
                    .filter(|value| matches!(value, Value::Int(id) if *id > 0))
                    .ok_or_else(|| Error::invariant("A favorite does not reference a document."))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Value::list(ids))
    }
}
