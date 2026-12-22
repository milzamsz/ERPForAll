// SPDX-License-Identifier: MIT OR Apache-2.0
//! Resolve declarative names to installed, authorized tools. Uploaded content cannot define code.
use crate::assistant_business::Catalog;
use erp_addon_ai_base::capabilities::{Effective, UploadedTool};
use erp_fields::{Error, Result};
use erp_orm::Transaction;
use erp_rpc::RpcService;
use erp_sdk::ai::{ToolCall, ToolName, ToolSpec};
use erp_security::auth::Auth;
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;

pub(super) type Aliases = BTreeMap<String, UploadedTool>;

pub(super) async fn install(
    policy: &Effective,
    tools: &mut Vec<ToolSpec>,
    actions: &mut Catalog,
    rpc: &RpcService,
    auth: &Auth,
    tx: &mut Transaction,
) -> Result<Aliases> {
    let mut aliases = Aliases::new();
    let mut registered = BTreeMap::<String, Option<Json>>::new();
    for tool in &policy.tools {
        let schema = if tool.model.is_some() {
            let Some(spec) = tools.iter().find(|t| t.name().as_str() == tool.target) else {
                continue;
            };
            let mut schema = spec.input_schema().clone();
            if let Some(fields) = schema.get_mut("properties").and_then(Json::as_object_mut) {
                fields.remove("model");
            }
            if let Some(required) = schema.get_mut("required").and_then(Json::as_array_mut) {
                required.retain(|f| f != "model");
            }
            schema
        } else {
            if !policy.enabled("tool", "run_action") || !policy.enabled("tool", &tool.target) {
                continue;
            }
            if !registered.contains_key(&tool.target) {
                let find = super::category_revenue::call(
                    "find_actions",
                    json!({"query":tool.target,"after":""}),
                )?;
                let found = actions
                    .find_with_policy(rpc, auth, tx, &find, policy)
                    .await?;
                let entry = found.data().value()["actions"]
                    .as_array()
                    .and_then(|items| items.iter().find(|item| item["name"] == tool.target))
                    .cloned();
                registered.insert(tool.target.clone(), entry);
            }
            let Some(Some(entry)) = registered.get(&tool.target) else {
                continue;
            };
            if entry["annotations"]["readOnlyHint"].as_bool() != Some(!tool.requires_approval) {
                continue;
            }
            entry["inputSchema"]
                .as_object()
                .cloned()
                .ok_or_else(|| Error::invariant("Missing registered action schema."))?
        };
        let name = ToolName::new(&tool.key).map_err(|e| Error::validation(e.to_string()))?;
        tools.push(
            ToolSpec::new(name, tool.description.clone(), schema)
                .map_err(|e| Error::validation(e.to_string()))?,
        );
        aliases.insert(tool.key.clone(), tool.clone());
    }
    Ok(aliases)
}

/// Check the configuration again after a provider exchange or a long-running turn.
pub(super) async fn revalidate(
    tx: &mut Transaction,
    requested: &str,
    resolved: &str,
    alias: Option<&UploadedTool>,
) -> Result<()> {
    use erp_addon_ai_base::capabilities;
    let enabled = if let Some(alias) = alias {
        let live = capabilities::effective(tx).await?;
        live.enabled("tool", resolved) && live.tools.contains(alias)
    } else {
        capabilities::disabled_actions(tx, &[requested, resolved])
            .await?
            .is_empty()
    };
    if !enabled {
        return Err(Error::validation(
            "The assistant tool configuration changed. Repeat the request.",
        ));
    }
    Ok(())
}

pub(super) fn expand(call: &ToolCall, alias: Option<&UploadedTool>) -> Result<ToolCall> {
    let Some(alias) = alias else {
        return Ok(call.clone());
    };
    let mut args = call
        .arguments()
        .as_object()
        .cloned()
        .ok_or_else(|| Error::validation("Tool arguments must be an object."))?;
    let (target, arguments) = if let Some(model) = &alias.model {
        if args.contains_key("model") {
            return Err(Error::validation("This tool has a fixed model."));
        }
        args.insert("model".into(), json!(model));
        (alias.target.as_str(), Json::Object(args))
    } else {
        (
            "run_action",
            json!({"name":alias.target,"arguments_json":Json::Object(args).to_string()}),
        )
    };
    ToolCall::new(call.id().clone(), target.to_owned(), arguments)
        .map_err(|e| Error::validation(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use erp_sdk::ai::ToolCallId;

    fn example(model: Option<&str>) -> UploadedTool {
        UploadedTool {
            key: "company_lookup".into(),
            description: "Look up product metadata.".into(),
            target: if model.is_some() {
                "describe_model"
            } else {
                "test.record.approve"
            }
            .into(),
            model: model.map(str::to_owned),
            version: 3,
            requires_approval: model.is_none(),
        }
    }

    #[test]
    fn erx_reports_are_recognized_before_executing_a_tool_batch() {
        let mut alias = example(None);
        alias.target = "erx.work.agent_brief".into();
        let aliases = Aliases::from([(alias.key.clone(), alias)]);
        let check = |key: &str, args: Json| {
            let call = ToolCall::new(ToolCallId::new("review").unwrap(), key.into(), args).unwrap();
            super::super::erx::is_report(&call, &aliases)
        };
        assert!(check("company_lookup", json!({})));
        assert!(check("run_action", json!({"name":"erx.execution.preview"})));
        assert!(!check(
            "run_action",
            json!({"name":"sale.order.action_confirm"})
        ));
        assert!(!check("find_actions", json!({"query":"erx"})));
    }

    #[test]
    fn model_alias_fixes_the_target_and_retains_the_provider_call_id() -> Result<()> {
        let alias = example(Some("product.template"));
        let id = ToolCallId::new("lookup_1").unwrap();
        let valid =
            ToolCall::new(id.clone(), alias.key.clone(), json!({"field":"categ_id"})).unwrap();
        let canonical = expand(&valid, Some(&alias))?;
        assert_eq!(canonical.id(), &id);
        assert_eq!(canonical.name(), "describe_model");
        assert_eq!(
            canonical.arguments(),
            &json!({"field":"categ_id","model":"product.template"})
        );
        let other = ToolCall::new(id, alias.key.clone(), json!({"model":"res.users"})).unwrap();
        assert!(expand(&other, Some(&alias)).is_err());
        Ok(())
    }

    #[test]
    fn business_alias_can_only_invoke_its_registered_target() -> Result<()> {
        let alias = example(None);
        let call = ToolCall::new(
            ToolCallId::new("action_1").unwrap(),
            alias.key.clone(),
            json!({"ids":[3]}),
        )
        .unwrap();
        let canonical = expand(&call, Some(&alias))?;
        assert_eq!(canonical.name(), "run_action");
        assert_eq!(canonical.arguments()["name"], "test.record.approve");
        assert_eq!(canonical.arguments()["arguments_json"], r#"{"ids":[3]}"#);
        Ok(())
    }
}
