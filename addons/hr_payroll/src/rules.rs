// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::engine::{FormulaContext, formula};
use crate::models::Rule;
use crate::workflow::pay_rounding;
use erp_sdk::{
    Operation, ValueMap,
    money::{Increment, RoundingMode},
    prelude::*,
    serde_json::{self, Value as Json},
};
use std::collections::BTreeMap;

#[model(name="hr.salary.rule.category", description="Salary rule category", company_access=direct(field="company_id",branch="exact",empty="deny"), unique_indexes=[("_code","(company_id,code)","Salary category codes must be unique per company.")], constraints=[("_code_format","CHECK(code ~ '^[A-Za-z][A-Za-z0-9_]{0,63}$')","Use letters, digits and underscores in the category code.")])]
struct Category {
    #[field(char, required)]
    name: Option<Arc<str>>,
    #[field(char, required)]
    code: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        required,
        index,
        ondelete = "restrict"
    )]
    company_id: Option<RecId>,
}

#[model(name="hr.payroll.formula.preview",kind="transient",description="Test salary formula",rec_name="rule_id",company_access=parent(edge="rule_id"))]
struct Preview {
    #[field(many2one, comodel = "hr.salary.rule", required, ondelete = "cascade")]
    rule_id: Option<RecId>,
    #[field(text, required, string = "Sample context (JSON)")]
    sample: Option<Arc<str>>,
}

fn sample_decimal(value: &Json, key: &str) -> Result<Decimal> {
    value
        .as_str()
        .and_then(|s| Decimal::from_str_exact(s).ok())
        .ok_or_else(|| Error::validation(format!("Enter {key} as an exact decimal string.")))
}
fn sample(source: &str) -> Result<FormulaContext> {
    let obj = serde_json::from_str::<serde_json::Map<String, Json>>(source)
        .map_err(|_| Error::validation("Enter a JSON object with sample payroll values."))?;
    let mut data = FormulaContext {
        run_kind: "regular".into(),
        ..Default::default()
    };
    for (key, v) in &obj {
        match key.as_str() {
            "wage" => data.wage = sample_decimal(v, key)?,
            "net_so_far" => data.net_so_far = sample_decimal(v, key)?,
            "worked_hours" => data.worked_hours = sample_decimal(v, key)?,
            "scheduled_days" => data.scheduled_days = sample_decimal(v, key)?,
            "scheduled_hours" => data.scheduled_hours = sample_decimal(v, key)?,
            "worked_days" => data.worked_days = sample_decimal(v, key)?,
            "leave_hours" => data.leave_hours = sample_decimal(v, key)?,
            "unpaid_leave_hours" => data.unpaid_leave_hours = sample_decimal(v, key)?,
            "inputs" | "results" | "categories" | "parameters" | "contract_values" => {
                let map = v
                    .as_object()
                    .ok_or_else(|| Error::validation(format!("{key} must be a JSON object.")))?
                    .iter()
                    .map(|(k, v)| Ok((k.clone(), sample_decimal(v, k)?)))
                    .collect::<Result<BTreeMap<_, _>>>()?;
                match key.as_str() {
                    "parameters" => data.parameters = map,
                    "contract_values" => data.contract_values = map,
                    "inputs" => data.inputs = map,
                    "results" => data.results = map,
                    _ => data.categories = map,
                }
            }
            "run_kind" | "date_from" | "date_to" => {
                let s = v
                    .as_str()
                    .ok_or_else(|| Error::validation(format!("{key} must be text.")))?;
                if key == "run_kind" {
                    if !["regular", "thr", "adjustment"].contains(&s) {
                        return Err(Error::validation("Unknown payroll run kind."));
                    }
                    data.run_kind = s.into();
                } else {
                    Date::parse_odoo(s)
                        .ok_or_else(|| Error::validation("Enter a sample date as YYYY-MM-DD."))?;
                    if key == "date_from" {
                        data.date_from = s.into()
                    } else {
                        data.date_to = s.into()
                    }
                }
            }
            _ => return Err(Error::validation(format!("Unknown sample variable {key}."))),
        }
    }
    Ok(data)
}
#[methods(Rule, addon = "hr_payroll")]
impl Rule {
    #[method(override)]
    async fn create(
        this: &RecordSet<Rule>,
        tx: &mut Transaction,
        vals: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        // A previous version can have been closed earlier in this transaction. Publish
        // this model's pending dates before PostgreSQL checks the new period exclusion.
        tx.flush_model(this.as_records().model_id()).await?;
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_open_preview(this: &RecordSet<Rule>, tx: &mut Transaction) -> Result<Value> {
        let rule = this.as_records();
        rule.check_access(tx, Operation::Read).await?;
        if rule.cell(tx, "kind").await? != Cell::Str("luau".into()) {
            return Err(Error::validation("Choose a Luau salary rule."));
        }
        let context = ValueMap::from([
            ("default_rule_id".into(), Value::Int(rule.int()?)),
            (
                "default_sample".into(),
                Value::str(
                    r#"{"wage":"10000000","inputs":{},"results":{},"categories":{},"parameters":{}}"#,
                ),
            ),
        ]);
        Ok(Value::Map(
            ValueMap::from([
                ("type".into(), Value::str("ir.actions.act_window")),
                ("name".into(), Value::str("Test salary formula")),
                ("res_model".into(), Value::str("hr.payroll.formula.preview")),
                ("target".into(), Value::str("new")),
                (
                    "views".into(),
                    Value::list([Value::list([Value::False, Value::str("form")])]),
                ),
                ("context".into(), Value::Map(context.into())),
            ])
            .into(),
        ))
    }
}

#[methods(Preview, addon = "hr_payroll")]
impl Preview {
    #[method]
    #[rpc(effect=read)]
    async fn action_simulate(this: &RecordSet<Preview>, tx: &mut Transaction) -> Result<Value> {
        let r = this.as_records();
        r.check_access(tx, Operation::Read).await?;
        let rule = r.related(tx, "rule_id").await?;
        rule.check_access(tx, Operation::Read).await?;
        if rule.cell(tx, "kind").await? != Cell::Str("luau".into()) {
            return Err(Error::validation("Choose a Luau salary rule to simulate."));
        }
        let (Cell::Str(source), Cell::Str(input)) =
            (rule.cell(tx, "formula").await?, r.cell(tx, "sample").await?)
        else {
            return Err(Error::validation("Provide a salary formula and a sample."));
        };
        let currency = rule.related(tx, "currency_id").await?;
        let affects = rule.cell(tx, "affects_net").await? == Cell::Bool(true);
        let rounding = pay_rounding(tx, &currency, affects).await?;
        let raw = formula(&source, &sample(&input)?)?;
        let result = Increment::new(rounding)?.quantize(raw, RoundingMode::HalfAwayFromZero)?;
        Ok(Value::Map(
            ValueMap::from([
                ("type".into(), Value::str("ir.actions.client")),
                ("tag".into(), Value::str("display_notification")),
                (
                    "params".into(),
                    Value::Map(
                        ValueMap::from([
                            ("title".into(), Value::str("Salary formula result")),
                            ("message".into(), Value::str(result.to_string())),
                            ("sticky".into(), Value::Bool(true)),
                        ])
                        .into(),
                    ),
                ),
            ])
            .into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_uses_exact_previous_categories_and_rejects_typographical_errors() {
        let ctx =
            sample(r#"{"wage":"1.01","categories":{"EARN":"3.12"},"inputs":{"BONUS":"0.03"}}"#)
                .unwrap();
        assert_eq!(
            formula("return money.add(categories.EARN, inputs.BONUS)", &ctx)
                .unwrap()
                .to_string(),
            "3.15"
        );
        assert!(sample(r#"{"wgae":"5"}"#).is_err());
        assert!(sample(r#"{"wage":1.01}"#).is_err());
    }
}
