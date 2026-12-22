// SPDX-License-Identifier: MIT OR Apache-2.0
//! Principal-filtered assistant discovery. Execution shares the JSON-2 RPC transaction.
use super::*;
use erp_orm::{Operation, rpc::Offered};
use erp_registry::tool_schema::{ToolSchema, params_schema};

pub(super) fn offered<'a>(orm: &'a Orm, route: &Route) -> Option<&'a Offered> {
    let model = orm.registry().model_id(route.model())?;
    orm.exposure().assistant_offered(model, route.method()).ok()
}

pub(super) fn input_schema(tool: &Offered) -> Result<ToolSchema> {
    schema_for(tool, false)
}

fn schema_for(tool: &Offered, form: bool) -> Result<ToolSchema> {
    let mut schema = params_schema(tool.model(), tool.method(), tool.params())
        .map_err(|error| Error::programming(error.to_string()))?;
    if tool.receiver() == Receiver::Records {
        let ToolSchema::Object(object) = &mut schema else {
            return Err(Error::programming("Tool schema must be an object."));
        };
        let ids = ToolSchema::Array {
            items: Box::new(ToolSchema::Integer {
                minimum: Some(1),
                maximum: None,
            }),
            min_items: form.then_some(1),
            max_items: form.then_some(100),
        };
        if !object.insert("ids", ids, Some("Record IDs"), form) {
            return Err(Error::programming(
                "Offered method has a reserved ids parameter.",
            ));
        }
    }
    Ok(schema)
}

impl RpcService {
    /// Obtain the live schema of a single offered action, including record access checks
    /// when preparing a concrete operation. Execution repeats these checks inside its RPC.
    ///
    /// # Errors
    /// Rejects stale registries and unavailable or unauthorized actions.
    pub async fn assistant_action_schema(
        &self,
        orm: &Orm,
        tx: &mut Transaction,
        route: &Route,
        ids: &[i64],
    ) -> Result<(ToolSchema, Effect)> {
        let unavailable = || Error::access("This assistant action is unavailable.");
        if !Arc::ptr_eq(orm.registry(), tx.registry())
            || !self.assistant_access(orm, tx, route, ids, None).await?
        {
            return Err(unavailable());
        }
        let tool = offered(orm, route).ok_or_else(unavailable)?;
        if let Some(gate) = &self.attempt_gate
            && !gate
                .assistant_visible(tx, tool.model(), tool.method(), tool.effect())
                .await?
        {
            return Err(unavailable());
        }
        Ok((schema_for(tool, true)?, tool.effect()))
    }

    pub(super) async fn assistant_access(
        &self,
        orm: &Orm,
        tx: &mut Transaction,
        route: &Route,
        ids: &[i64],
        key: Option<&IdempotencyKey>,
    ) -> Result<bool> {
        let Some(model) = orm.registry().model_id(route.model()) else {
            return Ok(false);
        };
        let Ok(tool) = orm.exposure().assistant_offered(model, route.method()) else {
            return Ok(false);
        };
        let env = tx.env();
        let principal = env.principal();
        if !matches!(principal.kind(), PrincipalKind::Agent | PrincipalKind::User)
            || crate::PasswordOperation::lookup(tool.model(), tool.method()).is_some()
        {
            return Ok(false);
        }
        if principal.kind() == PrincipalKind::Agent && self.attempt_gate.is_none() {
            return Ok(false);
        }
        if let Some(scope) = principal.scope()
            && (!scope.models().allows(tool.model())
                || !scope.methods().allows(tool.method())
                || (scope.read_only() && tool.effect() != Effect::Read))
        {
            return Ok(false);
        }
        match self.gates_check(route, principal, tool.effect(), key) {
            Ok(()) => {}
            Err(refusal) if matches!(refusal.status(), 401 | 403 | 404) => return Ok(false),
            Err(refusal) => {
                return Err(Error::internal(format!(
                    "Tool gate failed (HTTP {}).",
                    refusal.status()
                )));
            }
        }
        let operation = match tool.effect() {
            Effect::Read => Operation::Read,
            Effect::Write => Operation::Write,
            Effect::Destructive => Operation::Unlink,
            Effect::External => return Ok(false),
        };
        tx.env()
            .records(tool.model())?
            .browse(ids.iter().copied())?
            .has_access(tx, operation)
            .await
    }

    /// Build a bounded page from the active registry and a freshly authenticated caller transaction.
    /// The cursor is the last returned qualified tool name.
    /// # Errors
    /// Returns a database or schema error when discovery cannot establish the caller's authority.
    pub async fn assistant_tools(
        &self,
        orm: &Orm,
        tx: &mut Transaction,
        after: Option<&str>,
    ) -> Result<(Vec<Json>, Option<String>)> {
        self.search_assistant_tools(orm, tx, after, "", 64).await
    }

    /// Filter qualified names before running policy checks, using the same catalog as MCP.
    /// The next cursor is the last visible result when another authorized result exists.
    ///
    /// # Errors
    /// Refuses invalid bounds, stale registries and permission or schema lookup failures.
    pub async fn search_assistant_tools(
        &self,
        orm: &Orm,
        tx: &mut Transaction,
        after: Option<&str>,
        query: &str,
        limit: usize,
    ) -> Result<(Vec<Json>, Option<String>)> {
        if !(1..=64).contains(&limit) || query.len() > 128 {
            return Err(Error::validation("Invalid assistant tool search limits."));
        }
        if !Arc::ptr_eq(orm.registry(), tx.registry()) {
            return Err(Error::access("Tool registry changed; repeat discovery."));
        }
        let query = query.to_ascii_lowercase();
        let mut tools = Vec::new();
        let mut previous = None;
        let mut offers = orm
            .exposure()
            .assistant_offers()
            .into_iter()
            .map(|tool| (format!("{}.{}", tool.model(), tool.method()), tool))
            .collect::<Vec<_>>();
        offers.sort_unstable_by(|left, right| left.0.cmp(&right.0));
        for (name, tool) in offers {
            if !name.contains(&query)
                || name.len() > 128
                || after.is_some_and(|after| name.as_str() <= after)
            {
                continue;
            }
            let route = Route::parse_json2(&format!("/json/2/{}/{}", tool.model(), tool.method()))
                .map_err(|_| Error::programming("Invalid offered tool route."))?;
            if !self.assistant_access(orm, tx, &route, &[], None).await? {
                continue;
            }
            if let Some(gate) = &self.attempt_gate
                && !gate
                    .assistant_visible(tx, tool.model(), tool.method(), tool.effect())
                    .await?
            {
                continue;
            }
            if tools.len() == limit {
                return Ok((tools, previous));
            }
            let input = input_schema(tool)?.to_json();
            previous = Some(name.clone());
            tools.push(Json::Object(vec![
                ("name".into(), Json::Str(name.into())),
                ("inputSchema".into(), input),
                (
                    "annotations".into(),
                    Json::Object(vec![
                        (
                            "readOnlyHint".into(),
                            Json::Bool(tool.effect().read_only_hint()),
                        ),
                        (
                            "destructiveHint".into(),
                            Json::Bool(tool.effect().destructive_hint()),
                        ),
                        ("openWorldHint".into(), Json::Bool(false)),
                    ]),
                ),
            ]));
        }
        Ok((tools, None))
    }
}

impl RpcService {
    /// Apply the deployment's assistant read policy to report discovery and printing.
    /// The report backend checks its groups and every selected record separately.
    ///
    /// # Errors
    /// Returns an error if the current approval policy cannot be evaluated.
    pub async fn mcp_report_permitted(
        &self,
        tx: &mut Transaction,
        model: &str,
        method: &str,
        execute: bool,
    ) -> Result<bool> {
        let print = match method {
            "erp_print_reports" => false,
            "erp_print" => true,
            _ => return Ok(false),
        };
        let env = tx.env();
        let principal = env.principal();
        let Some(scope) = principal.scope() else {
            return Ok(false);
        };
        let Some(gate) = self.attempt_gate.as_deref() else {
            return Ok(false);
        };
        if env.su()
            || principal.kind() != PrincipalKind::Agent
            || !scope.models().allows(model)
            || !scope.models().allows("report.job")
            || !scope.methods().allows(method)
            || !scope.methods().allows("read")
            || !scope.methods().allows("erp_print_reports")
            || (print && !matches!(scope.models(), erp_orm::ModelAllow::All))
            || !self.report_deployment_allows(principal, model, method, Effect::Read)?
        {
            return Ok(false);
        }
        for (target, native) in [(model, "read"), ("report.job", "erp_print_reports")] {
            if !registered_effect(tx, target, native, Effect::Read)
                || !self.report_deployment_allows(principal, target, native, Effect::Read)?
                || !env.records(target)?.has_access(tx, Operation::Read).await?
                || !gate
                    .assistant_visible(tx, target, native, Effect::Read)
                    .await?
            {
                return Ok(false);
            }
            if execute {
                let call = AttemptGateCall {
                    model: target,
                    method: native,
                    effect: Effect::Read,
                    key: None,
                    request_digest: None,
                    binding_digest: None,
                };
                if !matches!(gate.check(tx, call).await?, AttemptAdmission::Dispatch) {
                    return Ok(false);
                }
            }
        }
        if print {
            if !registered_effect(tx, "report.job", "erp_print", Effect::Write)
                || !self.report_deployment_allows(
                    principal,
                    "report.job",
                    "erp_print",
                    Effect::Write,
                )?
            {
                return Ok(false);
            }
            return gate.allow_readonly_export(tx).await;
        }
        Ok(true)
    }

    fn report_deployment_allows(
        &self,
        principal: &Principal,
        model: &str,
        method: &str,
        effect: Effect,
    ) -> Result<bool> {
        let route = Route::parse_json2(&format!("/json/2/{model}/{method}"))
            .map_err(|_| Error::validation("Invalid report model."))?;
        match self.deployment_gates_check(&route, principal, effect, None) {
            Ok(()) => Ok(true),
            Err(failure) if (400..500).contains(&failure.status()) => Ok(false),
            Err(_) => Err(Error::internal("Report gate failed.")),
        }
    }
}

fn registered_effect(tx: &Transaction, model: &str, method: &str, effect: Effect) -> bool {
    let Some(id) = tx.registry().model_id(model) else {
        return false;
    };
    matches!(tx.exposure().get(id, method), Some(Exposure::Exposed(entry)) if entry.effect() == effect)
}
