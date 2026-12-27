// SPDX-License-Identifier: MIT OR Apache-2.0
//! What an open form shows after the user changed one of its fields.
use erp_sdk::prelude::*;

pub fn dict(entries: Vec<(&str, Value)>) -> Value {
    let mut map = erp_sdk::ValueMap::new();
    for (name, value) in entries {
        map.insert(name.to_owned(), value);
    }
    Value::Map(std::sync::Arc::new(map))
}

/// The value of each of `fields` that the change of `changed` proposes, or `None` when the form
/// keeps what it shows. `values` is what the form holds, the change included.
pub async fn onchange<const N: usize>(
    model: &Records,
    tx: &mut Transaction,
    values: Vec<(&str, Value)>,
    changed: &str,
    fields: [&str; N],
) -> [Option<Value>; N] {
    let spec = fields.iter().map(|field| (*field, dict(vec![]))).collect();
    let args = dict(vec![
        ("values", dict(values)),
        ("field_names", Value::list([Value::str(changed)])),
        ("fields_spec", dict(spec)),
    ]);
    let result = model.web_call(tx, "onchange", &args).await.unwrap();
    let shown = result.dict().unwrap().get("value").unwrap();
    fields.map(|field| shown.dict().unwrap().get(field).ok())
}
