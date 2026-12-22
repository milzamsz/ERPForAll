// SPDX-License-Identifier: MIT OR Apache-2.0
//! Guard against repeated reads and provider tool syntax leaking into replies.
use erp_sdk::ai::ToolCall;
use serde_json::Value;

/// Some compatible providers emit DSML tool tags as ordinary assistant text.
/// Never interpret their payload as an ERP request. Only typed ToolCall parts can run.
pub(super) fn tool_markup(text: &str) -> bool {
    text.split('<').skip(1).any(|fragment| {
        let tag = fragment.split('>').next().unwrap_or_default();
        let marker = tag.trim_start_matches(['/', ' ', '｜', '|']);
        marker
            .strip_prefix("DSML")
            .is_some_and(|suffix| suffix.trim_start().starts_with(['｜', '|']))
    })
}

/// Only single-call rounds participate. A successful read, a different call or a batch
/// breaks the sequence. Provider-issued call IDs change on every round and are irrelevant.
#[derive(Default)]
pub(super) struct RejectedRead {
    last: Option<(String, Value, String)>,
}
impl RejectedRead {
    pub(super) fn reset(&mut self) {
        self.last = None;
    }

    pub(super) fn repeated(&mut self, call: &ToolCall, reason: &str) -> bool {
        if self.last.as_ref().is_some_and(|(name, args, last_reason)| {
            name == call.name() && args == call.arguments() && last_reason == reason
        }) {
            return true;
        }
        self.last = Some((
            call.name().to_owned(),
            call.arguments().clone(),
            reason.to_owned(),
        ));
        false
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test fixtures and assertions")]
mod tests {
    use super::*;
    use erp_sdk::ai::ToolCallId;
    use serde_json::json;

    #[test]
    fn provider_tags_are_neither_prose_nor_authorized_actions() {
        assert!(tool_markup("Plan\n<｜DSML｜tool_calls>"));
        assert!(tool_markup("Result <|DSML|invoke name=\"run_action\">"));
        assert!(tool_markup("< | | DSML | | calls>"));
        assert!(tool_markup("</｜DSML｜parameter>"));
        assert!(!tool_markup("DSML sales < 5, costs > 10"));
        assert!(!tool_markup("<strong>DSML</strong>"));
    }

    #[test]
    fn repeating_rejected_arguments_ignores_call_id_but_allows_a_corrected_query() {
        let call = |id: &str, field: &str| {
            ToolCall::new(
                ToolCallId::new(id).unwrap(),
                "search_records".to_owned(),
                json!({"fields":[field]}),
            )
            .unwrap()
        };
        let mut guard = RejectedRead::default();
        assert!(!guard.repeated(&call("a", "wrong"), "missing field"));
        assert!(guard.repeated(&call("b", "wrong"), "missing field"));
        assert!(!guard.repeated(&call("c", "name"), "different issue"));
        guard.reset();
        assert!(!guard.repeated(&call("d", "name"), "different issue"));
    }
}
