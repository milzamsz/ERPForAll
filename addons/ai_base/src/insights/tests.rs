// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use serde_json::json;

fn valid_panel() -> Json {
    json!({"title":"Orders by stage","model":"sale.order","groupby":["state"],"aggregates":["id:count"],"order":"","domain":[],"limit":10})
}

#[test]
fn surface_metrics_need_a_whole_query_total() {
    let mut def = json!({"surface":{"version":ui::VERSION,"catalogId":ui::CATALOG_ID,
        "components":[{"id":"root","component":"Metric","panel":0}],"panels":[valid_panel()]}});
    assert!(parse(&def.to_string()).is_err());
    def["surface"]["panels"][0]["groupby"] = json!([]);
    assert!(parse(&def.to_string()).is_ok());
}

#[test]
fn surface_templates_only_keep_layout_and_queries() {
    let mut def = json!({"surface":{"version":ui::VERSION,"catalogId":ui::CATALOG_ID,
        "components":[{"id":"root","component":"Table","panel":0}],"panels":[valid_panel()]}});
    assert!(parse(&def.to_string()).is_ok());
    for (key, value) in [
        ("version", json!("0.9")),
        ("catalogId", json!("foreign")),
        ("panels", json!(vec![valid_panel(); 9])),
        ("panels", json!([])),
        ("data", json!([])),
        ("context", json!({})),
    ] {
        let mut invalid = def.clone();
        invalid["surface"][key] = value;
        assert!(parse(&invalid.to_string()).is_err(), "{key}");
    }
    def["surface"]["panels"][0]["rows"] = json!([]);
    assert!(parse(&def.to_string()).is_err());
    def["surface"]["panels"] = json!([]);
    def["surface"]["components"] =
        json!([{"id":"root","component":"ActionForm","name":"sale.order.action_confirm"}]);
    assert!(parse(&def.to_string()).is_ok());
    for key in ["target", "arguments", "inputs", "receipt", "html"] {
        let mut invalid = def.clone();
        invalid["surface"]["components"][0][key] = json!("test");
        assert!(parse(&invalid.to_string()).is_err(), "{key}");
    }
    assert!(parse(&(def.to_string() + &" ".repeat(MAX_DEFINITION_BYTES))).is_err());
    def["surface"]["components"] = json!([{"id":"root","component":"Text","text":"Report note"}]);
    assert!(parse(&def.to_string()).is_err());
    def["surface"]["components"] = json!([{"id":"root","component":"Artifact","index":0}]);
    assert!(parse(&def.to_string()).is_err());
}

#[test]
fn stored_definitions_reject_embedded_numbers_and_override_contexts() {
    let panel = valid_panel();
    assert!(parse(&json!({"panels":[panel]}).to_string()).is_ok());
    for key in ["context", "rows", "data", "html", "url"] {
        let mut panel = valid_panel();
        panel[key] = json!("test");
        assert!(
            parse(&json!({"panels":[panel]}).to_string()).is_err(),
            "{key}"
        );
    }
    assert!(parse(&json!({"panels":[]}).to_string()).is_err());
    assert!(parse(&json!({"panels":vec![panel.clone();9]}).to_string()).is_err());
    assert!(parse(&json!({"report_id":0}).to_string()).is_err());
    assert!(parse(&json!({"report_id":1,"panels":[panel]}).to_string()).is_err());
    assert!(parse(&json!({"report_id":1}).to_string()).is_ok());
}

#[test]
fn mixed_currency_aggregates_require_a_currency_axis_or_filter() {
    let mut panel: Panel = serde_json::from_value(valid_panel()).unwrap();
    assert!(!crate::aggregate::single_currency(
        &panel.groupby,
        &panel.domain,
        "currency_id"
    ));
    panel.domain = vec![json!(["currency_id", "!=", 1])];
    assert!(!crate::aggregate::single_currency(
        &panel.groupby,
        &panel.domain,
        "currency_id"
    ));
    panel.domain = vec![json!(["currency_id", "=", 1])];
    assert!(crate::aggregate::single_currency(
        &panel.groupby,
        &panel.domain,
        "currency_id"
    ));
    panel.domain.clear();
    panel.groupby = vec!["currency_id".to_owned()];
    assert!(crate::aggregate::single_currency(
        &panel.groupby,
        &panel.domain,
        "currency_id"
    ));
}
