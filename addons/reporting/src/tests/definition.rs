// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

fn line(
    code: &str,
    parent: Option<usize>,
    children: Vec<usize>,
    formulas: &[(&str, &str)],
) -> LineDef {
    LineDef {
        code: code.to_owned(),
        name: code.to_owned(),
        parent,
        children,
        groupby: Vec::new(),
        group: Vec::new(),
        foldable: Foldable::OnDemand,
        hide_if_zero: false,
        optional: false,
        exprs: formulas
            .iter()
            .map(|(label, text)| ExprDef {
                label: (*label).to_owned(),
                engine: Engine::Formula {
                    term: formula::parse(text).unwrap(),
                    zero_empty: false,
                },
            })
            .collect(),
    }
}

#[test]
fn formulas_are_ordered_and_cycles_name_their_lines() {
    let lines = vec![
        line("NET", None, vec![], &[("qty", "IN.qty - OUT.qty")]),
        line("IN", None, vec![], &[("qty", "2")]),
        line("OUT", None, vec![], &[("qty", "1")]),
    ];
    let order = evaluation_order(&lines).unwrap();
    let net = order.iter().position(|(l, _)| *l == 0).unwrap();
    assert!(order.iter().position(|(l, _)| *l == 1).unwrap() < net);
    assert!(order.iter().position(|(l, _)| *l == 2).unwrap() < net);

    let cycle = vec![
        line("A", None, vec![], &[("qty", "B.qty + 1")]),
        line("B", None, vec![], &[("qty", "A.qty")]),
        line("C", None, vec![], &[("qty", "1")]),
    ];
    assert_eq!(
        evaluation_order(&cycle).unwrap_err(),
        "the formulas of A.qty, B.qty form a cycle."
    );
    let own = vec![
        line("P", None, vec![1], &[("qty", "sum_children")]),
        line("K", Some(0), vec![], &[("qty", "P.qty")]),
    ];
    assert!(evaluation_order(&own).unwrap_err().contains("P.qty, K.qty"));
}

#[test]
fn codes_and_labels() {
    assert!(is_code("STOCK_1") && !is_code("stock") && !is_code("1A") && !is_code(""));
    assert!(is_label("on_hand") && !is_label("OnHand") && !is_label("1a"));
}

#[test]
fn requested_sections_reuse_the_evaluated_tree_and_preserve_visibility() {
    let mut fixed = line("FIXED", Some(0), vec![2], &[]);
    fixed.foldable = Foldable::Always;
    let mut never = line("NEVER", Some(0), vec![4], &[]);
    never.foldable = Foldable::Never;
    let def = ReportDef {
        id: 7,
        name: "Sections".to_owned(),
        provider: DEFINITION.to_owned(),
        date_mode: DateMode::Single,
        date_default: Preset::Today,
        current_only: false,
        comparison: false,
        multi_company: false,
        unfold_all: true,
        hide_zero: HideZero::Never,
        search_bar: false,
        totals_below: false,
        load_more_limit: 10,
        columns: vec![],
        order: vec![],
        lines: vec![
            line("TOP", None, vec![1, 3, 5], &[]),
            fixed,
            line("LEAF", Some(1), vec![], &[]),
            never,
            line("INSIDE", Some(3), vec![], &[]),
            line("OPTIONAL", Some(0), vec![], &[]),
            line("NEXT", None, vec![7], &[]),
            line("LAST", Some(6), vec![], &[]),
        ],
    };
    let values = [(0..8)
        .filter(|x| *x != 5)
        .map(|x| (x, Values::new()))
        .collect()];
    let root = LineId::root(7);
    let render = |requested: &dyn Fn(&LineId) -> bool| {
        let mut rows = Vec::new();
        definition_lines(&def, &root, None, &values, (0, None), requested, &mut rows);
        rows
    };
    assert_eq!(render(&|_| false).len(), 2);
    let rows = render(&|id| id == &root.child(Segment::line("TOP")));
    assert_eq!(
        rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
        ["TOP", "FIXED", "LEAF", "NEVER", "NEXT"]
    );
    assert!(rows[0].unfolded && rows[0].unfoldable);
    assert!(rows[1].unfolded && !rows[1].unfoldable);
    assert!(!rows[3].unfolded && !rows[3].unfoldable);
    assert!(!rows[4].unfolded && rows[4].unfoldable);
    assert_eq!(render(&|_| true).last().unwrap().name, "LAST");
}

#[test]
fn grouped_values_preserve_offsets_nulls_and_typed_comparison_keys() {
    let groups = Groups::from_rows(
        vec!["bucket".to_owned()],
        vec!["qty:sum".to_owned(), "__count".to_owned()],
        vec![
            vec![GroupValue::Null, GroupValue::Int(5), GroupValue::Int(2)],
            vec![GroupValue::Int(0), GroupValue::Null, GroupValue::Int(1)],
            vec![GroupValue::Int(8), GroupValue::Int(-3), GroupValue::Int(6)],
        ],
    )
    .unwrap();
    let group = GroupField {
        name: "bucket".to_owned(),
        comodel: None,
        integer: true,
    };
    let labels = ["qty", "count"];
    let indexed = rows_by_key(&groups, &labels, &group).unwrap();
    assert_eq!(indexed[&Key::Int(None)]["qty"], Some(Decimal::from(5)));
    assert_eq!(indexed[&Key::Int(Some(0))]["qty"], Some(Decimal::ZERO));
    let last = group_values(&groups, &labels, 2).unwrap();
    assert_eq!(last, indexed[&Key::Int(Some(8))]);
    assert_eq!(last["qty"], Some(Decimal::from(-3)));
    assert_eq!(last["count"], Some(Decimal::from(6)));
}

#[test]
fn negated_same_line_aggregates_keep_their_drill_domain() {
    let mut income = line(
        "INCOME",
        None,
        vec![],
        &[
            ("flipped", "0 - booked"),
            ("negative", "-booked"),
            ("remote", "0 - OTHER.booked"),
            ("offset", "1 - booked"),
            ("arithmetic", "0 - (booked + booked)"),
        ],
    );
    income.exprs.push(ExprDef {
        label: "booked".into(),
        engine: Engine::Aggregate(Agg {
            model: "account.move.line".into(),
            domain_text: "[]".into(),
            domain: Domain::from_json(&json!([])).unwrap(),
            field: Some("balance".into()),
            date: Some(("date".into(), false)),
            date_scope: DateScope::StrictRange,
        }),
    });
    for expr in &income.exprs {
        assert_eq!(
            expr.engine.drill_source(&income).is_some(),
            matches!(expr.label.as_str(), "booked" | "flipped" | "negative"),
            "{}",
            expr.label
        );
    }
}
