// SPDX-License-Identifier: MIT OR Apache-2.0
//! An account owner may inspect and revoke their MCP connections without possessing a bearer.
use crate::ir_approval_policy::{ApprovalCall, agent_verdict};
use erp_sdk::Operation;
use erp_sdk::prelude::*;
use erp_sdk::rpc::{Effect, Exposure, McpModel};
use erp_sdk::serde_json::{Value as Json, json};

#[extend(ResUsers)]
struct McpConnections {}

#[methods(ResUsers, addon = "base")]
impl McpConnections {
    #[method(sealed)]
    #[rpc(effect = read, model)]
    async fn erp_mcp_connections(
        _this: &RecordSet<ResUsers>,
        tx: &mut Transaction,
        before: Option<i64>,
    ) -> Result<Value> {
        erp_sdk::auth::apikey_manage::require_connection_owner(tx)?;
        let uid = tx.env().user_id().get();
        if before.is_some_and(|id| id <= 0) {
            return Err(Error::validation("Invalid MCP connection cursor."));
        }
        let expires = erp_sdk::auth::apikey_manage::connection_expiry(tx).await?;
        let companies = tx
            .env()
            .principal()
            .resolution()
            .all_companies()
            .iter()
            .map(|c| c.get())
            .collect::<Vec<_>>();
        let identity = tx
            .query(
                r#"SELECT current_database()::text,login::text,
                (SELECT coalesce(jsonb_agg(jsonb_build_object('id',id,'name',name) ORDER BY id),'[]'::jsonb)
                  FROM res_company WHERE id=ANY($2)),
                to_char($3::timestamp,'YYYY-MM-DD"T"HH24:MI:SS"Z"')
                FROM res_users WHERE id=$1 AND active"#,
                &[&uid,&companies,&expires],
            )
            .await?;
        let missing = || Error::access("A signed-in account is required.");
        let identity = identity.first().ok_or_else(missing)?;
        let shape = |e| Error::db("Invalid MCP connection metadata").with_source(e);
        let db: String = identity.try_get(0).map_err(shape)?;
        let login: String = identity.try_get(1).map_err(shape)?;
        let companies: Json = identity.try_get(2).map_err(shape)?;
        let expires: String = identity.try_get(3).map_err(shape)?;
        let rows = tx.query("SELECT jsonb_build_object('id',id,'name',name,'read_only',read_only,'models',models,
              'methods',methods,'expires_at',to_char(expiration_date,'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'),
              'last_used_at',to_char(last_used_at,'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'),
              'activity',coalesce(mcp_activity,'[]'::jsonb),'company_ids',mcp_companies,
              'expired',coalesce(expiration_date < now() AT TIME ZONE 'utc',false))
              FROM res_users_apikeys WHERE user_id=$1 AND scope='mcp' AND kind='agent' AND capabilities='none'
              AND digest IS NOT NULL AND legacy_hash IS NULL AND ($2::bigint IS NULL OR id<$2)
              ORDER BY id DESC LIMIT 51", &[&uid,&before]).await?;
        let more = rows.len() > 50;
        let items = rows
            .iter()
            .take(50)
            .map(|r| r.try_get::<_, Json>(0).map_err(shape))
            .collect::<Result<Vec<_>>>()?;
        let next = if more {
            items.last().and_then(|v| v["id"].as_i64())
        } else {
            None
        };
        Ok(Value::Json(Arc::new(
            json!({"db":db,"login":login,"companies":companies,"expires_at":expires,"items":items,"next":next}),
        )))
    }

    #[method(sealed)]
    #[rpc(effect = read, model)]
    async fn erp_mcp_review(
        _this: &RecordSet<ResUsers>,
        tx: &mut Transaction,
        models: Vec<String>,
        methods: Vec<String>,
    ) -> Result<Value> {
        erp_sdk::auth::apikey_manage::require_connection_owner(tx)?;
        if models.is_empty()
            || methods.is_empty()
            || models.len().saturating_mul(methods.len()) > 64
        {
            return Err(Error::validation(
                "Review 1 to 64 model and method pairs at a time.",
            ));
        }
        let mut policies = Vec::new();
        for model in &models {
            for method in &methods {
                let policy = tool_policy(tx, model, method).await?;
                policies.push(json!({"model":model,"method":method,"policy":policy}));
            }
        }
        Ok(Value::Json(Arc::new(Json::Array(policies))))
    }

    #[method(sealed)]
    #[rpc(effect = write, model)]
    async fn erp_revoke_mcp_connection(
        _this: &RecordSet<ResUsers>,
        tx: &mut Transaction,
        connection_id: i64,
    ) -> Result<bool> {
        erp_sdk::auth::apikey_manage::revoke_mcp_connection(tx, connection_id).await
    }
}

// Only evaluate a route the account can use. Resolve agent policy without creating
// a request, authorizing a write, or disclosing any policy revision details.
async fn tool_policy(tx: &mut Transaction, model: &str, method: &str) -> Result<&'static str> {
    let unavailable = "Unavailable";
    let Some(id) = tx.registry().model_id(model) else {
        return Ok(unavailable);
    };
    let Some(Exposure::Exposed(call)) = tx.exposure().get(id, method) else {
        return Ok(unavailable);
    };
    let effect = call.effect();
    let business = McpModel::for_registry(tx.registry(), model).is_some_and(|m| {
        m.methods.contains(&method)
            || matches!(
                method,
                "read"
                    | "search"
                    | "search_read"
                    | "search_count"
                    | "formatted_read_group"
                    | "has_access"
            )
    });
    if !business && tx.exposure().assistant_offered(id, method).is_err() {
        return Ok(unavailable);
    }
    let operation = match (effect, method) {
        (Effect::Read, _) => Operation::Read,
        (Effect::Write, "create" | "copy") => Operation::Create,
        (Effect::Write, _) => Operation::Write,
        (Effect::Destructive, _) => Operation::Unlink,
        _ => return Ok(unavailable),
    };
    if !tx.env().records(model)?.has_access(tx, operation).await? {
        return Ok(unavailable);
    }
    agent_verdict(tx, &ApprovalCall::model_level(model, method)?).await
}
