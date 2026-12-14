// SPDX-License-Identifier: MIT OR Apache-2.0
//! Company-scoped presentation revisions for installed web views.
mod layout;

use erp_sdk::client_actions::ClientActionDecl;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Map, Value as Json, json};
use erp_sdk::views::wire;
use erp_sdk::{BoxFuture, Operation, PrincipalKind};
use std::collections::BTreeMap;

erp_sdk::addon!(name = "view_editor", depends = ["base", "web"]);

const MODEL: &str = "view.editor.revision";

fn actions() -> Result<Vec<ClientActionDecl>> {
    Ok(vec![ClientActionDecl::new(
        "view_editor.studio",
        "View Editor",
        admit,
    )?])
}
erp_sdk::client_action_declarations!(actions);

async fn author(env: &Env, tx: &mut Transaction) -> Result<i64> {
    let user = env.principal();
    if user.kind() != PrincipalKind::User || user.actor().is_some() || user.scope().is_some() {
        return Err(Error::access("Open View Editor as an authorized user."));
    }
    env.records(MODEL)?
        .check_access(tx, Operation::Create)
        .await?;
    env.company_id()?
        .ok_or_else(|| Error::validation("Select a company first."))
}

fn admit<'a>(
    env: &'a Env,
    tx: &'a mut Transaction,
    params: &'a Map<String, Json>,
) -> BoxFuture<'a, Result<Map<String, Json>>> {
    Box::pin(async move {
        if !params.is_empty() {
            return Err(Error::validation(
                "View Editor does not accept action parameters.",
            ));
        }
        author(env, tx).await?;
        Ok(Map::new())
    })
}

#[model(name="view.editor.revision", description="View Layout Revision", order="id desc",
company_access=direct(field="company_id",branch="exact",empty="deny"),
constraints=[
    ("_revision", "UNIQUE(company_id, view_id, revision)", "Another editor saved a revision. Reopen this view."),
    ("_positive", "CHECK(revision > 0)", "Revision numbers start at one.")
])]
pub struct Revision {
    #[field(char, required, size = 200)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        required,
        index,
        ondelete = "restrict"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "ir.ui.view",
        required,
        index,
        ondelete = "cascade"
    )]
    pub view_id: Option<RecId>,
    #[field(integer, required)]
    pub revision: i32,
    #[field(selection,selection=[("draft","Draft"),("published","Published"),("retired","Original")],required)]
    pub state: Option<Arc<str>>,
    #[field(text, required)]
    pub layout: Option<Arc<str>>,
}

fn missing() -> Error {
    Error::validation("Choose an active form, wizard or list you can read.")
}

struct Source {
    name: String,
    view: wire::View,
    fields: BTreeMap<String, wire::FieldDescription>,
}

async fn source(env: &Env, tx: &mut Transaction, id: i64) -> Result<Source> {
    let rows = tx
        .query(
            "SELECT name, model, type FROM ir_ui_view WHERE id=$1 AND active IS TRUE
         AND mode='primary' AND type IN ('form','list') AND model IS NOT NULL
         AND NOT EXISTS (SELECT 1 FROM ir_ui_view_group_rel g WHERE g.view_id=ir_ui_view.id)",
            &[&id],
        )
        .await?;
    let row = rows.first().ok_or_else(missing)?;
    let name: String = row.try_get(0).map_err(|_| missing())?;
    let model: String = row.try_get(1).map_err(|_| missing())?;
    let kind: String = row.try_get(2).map_err(|_| missing())?;
    let mut description = erp_addon_web::installed_view(env, tx, &model, id, &kind).await?;
    let view = description.views.pop().ok_or_else(missing)?;
    if layout::id(&view) != Some(id) {
        return Err(missing());
    }
    Ok(Source {
        name,
        view,
        fields: description.fields.remove(&model).ok_or_else(missing)?,
    })
}

#[methods(Revision, addon = "view_editor")]
impl Revision {
    #[method]
    #[rpc(effect=read,model)]
    async fn erp_editor_catalogue(
        this: &RecordSet<Revision>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let env = this.env();
        let company = author(env, tx).await?;
        let rows = tx
            .query(
                "SELECT v.id, v.name, v.model, v.type, r.state
             FROM ir_ui_view v
             LEFT JOIN LATERAL (SELECT state FROM view_editor_revision
                 WHERE company_id=$1 AND view_id=v.id ORDER BY revision DESC LIMIT 1) r ON true
             WHERE v.active IS TRUE AND v.mode='primary' AND v.type IN ('form','list')
               AND v.model IS NOT NULL AND NOT EXISTS
               (SELECT 1 FROM ir_ui_view_group_rel g WHERE g.view_id=v.id)
             ORDER BY v.model, v.type, v.priority, v.id",
                &[&company],
            )
            .await?;
        let mut models = BTreeMap::new();
        let mut views = Vec::new();
        for row in rows {
            let model: String = row.try_get(2).map_err(|_| missing())?;
            if env.registry().model(&model).is_none() {
                continue;
            }
            if !models.contains_key(&model) {
                let records = env.records(&model)?;
                models.insert(
                    model.clone(),
                    (
                        records.has_access(tx, Operation::Read).await?,
                        records.spec().transient_policy.is_some(),
                    ),
                );
            }
            let Some(&(true, transient)) = models.get(&model) else {
                continue;
            };
            let id: i64 = row.try_get(0).map_err(|_| missing())?;
            let name: String = row.try_get(1).map_err(|_| missing())?;
            let kind: String = row.try_get(3).map_err(|_| missing())?;
            let state: Option<String> = row.try_get(4).map_err(|_| missing())?;
            let kind = if transient && kind == "form" {
                "wizard"
            } else {
                &kind
            };
            views.push(json!({"id":id,"name":name,"model":model,"kind":kind,"state":state}));
        }
        Ok(Value::Json(Arc::new(
            json!({"company":company,"views":views}),
        )))
    }

    #[method]
    #[rpc(effect=read,model)]
    async fn erp_editor_open(
        this: &RecordSet<Revision>,
        tx: &mut Transaction,
        view_id: i64,
    ) -> Result<Value> {
        let company = author(this.env(), tx).await?;
        let installed = source(this.env(), tx, view_id).await?;
        let rows = tx
            .query(
                "SELECT id, revision::bigint, state FROM view_editor_revision
            WHERE company_id=$1 AND view_id=$2 ORDER BY revision DESC LIMIT 50",
                &[&company, &view_id],
            )
            .await?;
        let mut history = Vec::new();
        for row in rows {
            let id: i64 = row.try_get(0).map_err(|_| missing())?;
            let revision: i64 = row.try_get(1).map_err(|_| missing())?;
            let state: String = row.try_get(2).map_err(|_| missing())?;
            history.push(json!({"id":id,"revision":revision,"state":state}));
        }
        Ok(Value::Json(Arc::new(json!({
            "company":company, "root":installed.view.root, "history":history,
            "digest":layout::digest(&installed.view)?, "nodes":layout::describe(&installed.view, &installed.fields)?
        }))))
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<Revision>,
        tx: &mut Transaction,
        mut values: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let company = author(this.env(), tx).await?;
        let [row] = values.as_mut_slice() else {
            return Err(Error::validation("Save one layout at a time."));
        };
        if row
            .get("company_id")
            .is_some_and(|c| *c != Cell::Id(company))
        {
            return Err(Error::access("Switch to the view's company first."));
        }
        let Some(Cell::Id(view)) = row.get("view_id") else {
            return Err(missing());
        };
        let mut installed = source(this.env(), tx, *view).await?;
        let previous = tx
            .query(
                "SELECT COALESCE(MAX(revision),0)::bigint FROM view_editor_revision
            WHERE company_id=$1 AND view_id=$2",
                &[&company, view],
            )
            .await?;
        let last: i64 = previous
            .first()
            .ok_or_else(missing)?
            .try_get(0)
            .map_err(|_| missing())?;
        if row.get("revision") != Some(&Cell::Int(i32::try_from(last + 1).map_err(|_| missing())?))
        {
            return Err(Error::validation(
                "A newer revision exists. Reopen this view.",
            ));
        }
        let (Some(Cell::Str(state)), Some(Cell::Str(patch))) =
            (row.get("state"), row.get("layout"))
        else {
            return Err(missing());
        };
        layout::apply(
            &mut installed.view,
            &installed.fields,
            patch,
            state.as_ref() == "retired",
        )?;
        row.insert("company_id".into(), Cell::Id(company));
        row.insert("name".into(), Cell::Str(installed.name.into()));
        sup.call(
            tx,
            &this
                .as_records()
                .with_env(this.env().without_default_overrides()),
            (values,),
        )
        .await
    }
}

#[erp_sdk::__private::linkme::distributed_slice(erp_addon_web::VIEW_LAYOUTS)]
#[linkme(crate = erp_sdk::__private::linkme)]
static LAYOUTS: erp_addon_web::ViewLayoutExtension = erp_addon_web::ViewLayoutExtension {
    model: MODEL,
    apply: published,
};

// Read only the effective patch. Giving all readers access to the revision model
// would also expose authors' drafts. The caller's authorized arena is the boundary.
fn published<'a>(
    env: &'a Env,
    tx: &'a mut Transaction,
    views: &'a mut [wire::View],
    fields: &'a BTreeMap<String, wire::FieldDescription>,
) -> BoxFuture<'a, Result<()>> {
    Box::pin(async move {
        let Some(company) = env.company_id()? else {
            return Ok(());
        };
        let ids: Vec<i64> = views.iter().filter_map(layout::id).collect();
        if ids.is_empty() {
            return Ok(());
        }
        let rows = tx
            .query(
                "SELECT DISTINCT ON (view_id) view_id, state, layout FROM view_editor_revision
            WHERE company_id=$1 AND view_id=ANY($2) AND state IN ('published','retired')
            ORDER BY view_id, revision DESC",
                &[&company, &ids],
            )
            .await?;
        for row in rows {
            let id: i64 = row.try_get(0).map_err(|_| missing())?;
            let state: &str = row.try_get(1).map_err(|_| missing())?;
            if state != "published" {
                continue;
            }
            let patch: &str = row.try_get(2).map_err(|_| missing())?;
            if let Some(view) = views.iter_mut().find(|v| layout::id(v) == Some(id))
                && layout::apply(view, fields, patch, false).is_err()
            {
                tracing::warn!(target: "erp::views", view_id=id, "Using installed layout because the published revision does not match this view");
            }
        }
        Ok(())
    })
}
