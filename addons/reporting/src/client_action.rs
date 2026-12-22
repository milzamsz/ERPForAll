// SPDX-License-Identifier: MIT OR Apache-2.0
//! The client action tag `reporting.report`: a menu or an action result opens the
//! report screen for the `reporting.report` named by the action's `params`: `{"report": <id>}`,
//! optionally with initial `options` (a JSON object forwarded to `get_report_information`).
//! The screen itself is `static/src/client.ts`.
use erp_sdk::client_actions::ClientActionDecl;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Map, Value as Json, json};

/// The tag the screen registers in the browser.
pub const TAG: &str = "reporting.report";

fn tags() -> Result<Vec<ClientActionDecl>> {
    Ok(vec![
        ClientActionDecl::new(TAG, "Dynamic report", check)?,
        ClientActionDecl::new("reporting.center", "Report Center", |env, tx, params| {
            Box::pin(async move {
                if !params.is_empty() {
                    return Err(Error::validation("Report Center takes no parameters."));
                }
                env.records("reporting.report")?
                    .check_access(tx, erp_sdk::Operation::Read)
                    .await?;
                Ok(Map::new())
            })
        })?,
    ])
}
erp_sdk::client_action_declarations!(tags);

/// The validated params of a `reporting.report` client action: required positive `report` id
/// and optional `options` object. Any unknown member or wrong type is refused.
fn report_params_of(params: &Map<String, Json>) -> Result<(i64, Option<Map<String, Json>>)> {
    if let Some(unknown) = params
        .keys()
        .find(|k| k.as_str() != "report" && k.as_str() != "options")
    {
        return Err(Error::validation(format!(
            "A report action takes only 'report' and optional 'options' in its params, not '{unknown}'."
        )));
    }
    let id = match params.get("report").and_then(Json::as_i64) {
        Some(id) if id >= 1 => id,
        _ => {
            return Err(Error::validation(
                "A report action needs the id of its report as an integer 'report' in its params.",
            ));
        }
    };
    let options = match params.get("options") {
        None => None,
        Some(Json::Object(map)) => Some(map.clone()),
        Some(_) => {
            return Err(Error::validation(
                "A report action's 'options' param must be a JSON object.",
            ));
        }
    };
    Ok((id, options))
}

/// Runs as the caller: reading the report's name is the read-access check.
fn check<'a>(
    env: &'a Env,
    tx: &'a mut Transaction,
    params: &'a Map<String, Json>,
) -> erp_sdk::BoxFuture<'a, Result<Map<String, Json>>> {
    Box::pin(async move {
        let (id, options) = report_params_of(params)?;
        crate::runtime::require_viewer(env, tx, id).await?;
        let name = env
            .records("reporting.report")?
            .browse([id])?
            .values(tx, "name")
            .await?;
        if name.is_empty() {
            return Err(Error::validation(format!(
                "Report {id} does not exist or is not readable by you."
            )));
        }
        let mut normalized = Map::new();
        normalized.insert("report".to_owned(), json!(id));
        if let Some(options) = options {
            normalized.insert("options".to_owned(), Json::Object(options));
        }
        Ok(normalized)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_name_one_positive_report_id_and_optional_options_object() {
        let object = |value: Json| match value {
            Json::Object(map) => map,
            other => panic!("not an object: {other}"),
        };
        assert_eq!(
            report_params_of(&object(json!({"report": 7}))).unwrap(),
            (7, None)
        );
        let scoped = object(json!({
            "report": 7,
            "options": {"provider": {"product_tmpl_id": 1}, "hide_zero": false}
        }));
        let (id, opts) = report_params_of(&scoped).unwrap();
        assert_eq!(id, 7);
        assert_eq!(
            opts,
            Some(object(
                json!({"provider": {"product_tmpl_id": 1}, "hide_zero": false})
            ))
        );
        for bad in [
            json!({}),
            json!({"report": 0}),
            json!({"report": "base.partner"}),
            json!({"report": 7, "extra": 1}),
            json!({"report": 7, "options": 42}),
            json!({"report": 7, "options": ["bad"]}),
        ] {
            assert!(report_params_of(&object(bad)).is_err());
        }
    }
}
