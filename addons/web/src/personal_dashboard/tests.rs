// SPDX-License-Identifier: MIT OR Apache-2.0
use super::card::Card;
use serde_json::{Value, json};

fn sample() -> Value {
    json!({
        "id":"f68b1f73-8c6e-40a4-b94c-4ebc3303dc4f","title":"Orders",
        "model":"sale.order","width":6,"height":4,
        "route":{"action":"42","menu":"12","view_type":"pivot",
            "pivot_rows":"date_order:month","pivot_measures":"amount_total,__count",
            "search_groupby":"[\"partner_id\"]"},
        "mapping":{"Period":{"field":"date_order","mode":"replace"},"Owner":{"field":"","mode":"ignore"}},
        "chart":{"mode":"plot","groups":["date_order:month"],"details":["partner_id"],
            "series":[{"measure":"amount_total","kind":"line","axis":"right",
                       "label":"Sales","color":"#Ab34ed","digits":2}],
            "legend":"top","order":"default"}
    })
}

#[test]
fn route_preserves_pivot_settings_but_refuses_session_and_method_state() {
    let valid = sample();
    let card = Card::parse(&valid).unwrap();
    assert_eq!(card.route_id("action").unwrap(), Some(42));
    assert_eq!(card.view_type(), "pivot");
    for (key, value) in [
        ("action", "0"),
        ("action", "01"),
        ("menu", "-4"),
        ("model", "other.model"),
        ("view_type", "search"),
        ("id", "42"),
        ("method_action", "1"),
        ("cids", "1"),
        ("debug", "1"),
        ("context", "{}"),
        ("pivot_rows", "field:invalid"),
        ("pivot_measures", "price:day"),
        ("pivot_measures", "price,price"),
        ("search", "https://example.test"),
    ] {
        let mut bad = valid.clone();
        bad["route"][key] = json!(value);
        assert!(Card::parse(&bad).is_err(), "accepted {key}");
    }
    let mut large = valid.clone();
    large["route"]["search"] = json!("é".repeat(350));
    assert!(Card::parse(&large).is_err());
}

#[test]
fn structured_addresses_validate_before_the_board_is_saved() {
    for (key, good, bad) in [
        (
            "pivot_open",
            r#"{"r":[[1,{"text":"A%2F%2FB"}]]}"#,
            r#"{"r":[[{"text":"%ZZ"}]]}"#,
        ),
        (
            "pivot_sort",
            r#"["__count","asc",["Open"]]"#,
            r#"["__count","asc",[null]]"#,
        ),
        ("search_panel", r#"{"6":[2,"assigned"]}"#, r#"{"6":[2,2]}"#),
        (
            "kanban_fold",
            r#"{"by":"stage_id","f":[false],"o":[4]}"#,
            r#"{"by":"stage_id","f":[4],"o":[4]}"#,
        ),
    ] {
        let mut card = sample();
        card["route"][key] = json!(good);
        assert!(Card::parse(&card).is_ok(), "rejected {key}");
        card["route"][key] = json!(bad);
        assert!(Card::parse(&card).is_err(), "accepted malformed {key}");
    }
}

#[test]
fn card_shapes_and_chart_properties_are_closed() {
    let valid = sample();
    for (pointer, value) in [
        ("/id", json!("invalid")),
        ("/width", json!(0)),
        ("/height", json!(13)),
        ("/title", json!("A".repeat(129))),
        ("/mapping/Period/mode", json!("write")),
        ("/mapping/Period/field", json!("")),
        ("/chart/mode", json!("kpi")),
        ("/chart/series/0/kind", json!("scatter")),
        ("/chart/series/0/color", json!("url(#foo)")),
        ("/chart/series/0/digits", json!(7)),
        ("/chart/series/0/axis", json!("middle")),
        ("/chart/series/0/measure", json!("partner_id.name")),
    ] {
        let mut bad = valid.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        assert!(Card::parse(&bad).is_err(), "accepted {pointer}");
    }
    let mut injected = valid;
    injected["owner_id"] = json!(1);
    assert!(Card::parse(&injected).is_err());
}

#[test]
fn saved_reports_use_their_client_action_and_bounded_state() {
    let mut report = json!({
        "id":"f68b1f73-8c6e-40a4-b94c-4ebc3303dc4f","title":"Report",
        "model":"ir.actions.client","width":12,"height":5,"route":{"action":"4"},
        "state":{"options":{"hide_zero":false,"companies":[3]}}
    });
    assert!(Card::parse(&report).is_ok());
    report["route"]["view_type"] = json!("list");
    assert!(Card::parse(&report).is_err());
    report["route"] = json!({"action":"4"});
    report["state"]["options"]["__proto__"] = json!({"test":"no"});
    assert!(Card::parse(&report).is_err());
}
