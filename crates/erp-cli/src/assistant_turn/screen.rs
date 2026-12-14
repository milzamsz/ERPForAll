// SPDX-License-Identifier: MIT OR Apache-2.0
//! Suggest one locally bound control. No routes, record values or executable commands cross this boundary.
use erp_fields::{Error, Result};
use erp_sdk::ai::{ToolCall, ToolName, ToolSpec};
use serde_json::{Value as Json, json};

pub(super) const NAME: &str = "suggest_screen_action";
const ACTIONS: &[&str] = &[
    "view_list",
    "view_pivot",
    "view_graph",
    "view_kanban",
    "view_gantt",
    "view_calendar",
    "view_hierarchy",
    "view_activity",
    "view_map",
    "view_grid",
    "focus_search",
    "report_unfold",
    "report_fold",
    "report_hide_zero",
    "report_show_zero",
    "customize_dashboard",
    "focus_chatter",
    "check_form",
];

pub(super) fn spec(controls: &[String]) -> Result<Option<ToolSpec>> {
    if controls.is_empty() {
        return Ok(None);
    }
    if controls
        .iter()
        .enumerate()
        .any(|(i, key)| !ACTIONS.contains(&key.as_str()) || controls[..i].contains(key))
    {
        return Err(Error::validation(
            "erp.ai.message_invalid: Invalid screen controls.",
        ));
    }
    let Json::Object(schema) = json!({
        "type":"object", "additionalProperties":false,
        "properties":{"action":{"type":"string","enum":controls}},
        "required":["action"]
    }) else {
        return Err(Error::programming("Invalid screen tool schema."));
    };

    ToolSpec::new(
        ToolName::new(NAME).map_err(|e| Error::programming(e.to_string()))?,
        "For a request to change the current ERP view, focus search or a form, customize a dashboard or change report display, propose one listed control. Call alone as the last step. The user must click to activate it. Never use for business operations or data analysis.",
        schema,
    ).map(Some).map_err(|e| Error::programming(e.to_string()))
}

pub(super) fn proposal(call: &ToolCall, controls: &[String], alone: bool) -> Result<String> {
    if alone
        && let Some(args) = call.arguments().as_object()
        && args.len() == 1
        && let Some(action) = args.get("action").and_then(Json::as_str)
        && controls.iter().any(|id| id == action)
    {
        return Ok(action.to_owned());
    }
    Err(Error::validation(
        "Propose one available screen action alone with no extra arguments.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use erp_sdk::ai::ToolCallId;

    #[test]
    fn screen_controls_are_closed_and_scoped_to_one_submission() {
        assert!(spec(&[]).unwrap().is_none());
        assert!(spec(&["run_action".into()]).is_err());
        assert!(spec(&["view_list".into(), "view_list".into()]).is_err());
        let controls = ["view_graph".to_string()];
        let call =
            |args| ToolCall::new(ToolCallId::new("choice").unwrap(), NAME.into(), args).unwrap();
        for invalid in [
            json!({"action":"view_list"}),
            json!({"action":"view_graph","id":42}),
            json!({"url":"/erp"}),
        ] {
            assert!(proposal(&call(invalid), &controls, true).is_err());
        }
        let graph = call(json!({"action":"view_graph"}));
        assert!(proposal(&graph, &controls, false).is_err());
        assert_eq!(proposal(&graph, &controls, true).unwrap(), "view_graph");
    }
}
