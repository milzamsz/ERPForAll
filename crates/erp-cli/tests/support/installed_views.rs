// SPDX-License-Identifier: MIT OR Apache-2.0
use std::sync::Arc;

use erp_fields::Value;
use erp_orm::rpc::{Exposure, RpcArgs};
use erp_orm::{Orm, SUPERUSER_ID};

pub(super) async fn get_views(orm: &Orm, model: &str, types: &[&str]) -> serde_json::Value {
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let records = tx.env().records(model).unwrap();
    let Exposure::Exposed(method) = tx
        .exposure()
        .get(records.model_id(), "get_views")
        .unwrap()
        .clone()
    else {
        panic!("get_views is exposed on {model}")
    };
    let views = types
        .iter()
        .map(|t| Value::List(vec![Value::False, Value::str(*t)].into()))
        .collect::<Vec<_>>();
    let args = erp_fields::ValueMap::from_iter([
        ("views".into(), Value::List(views.into())),
        ("wire_major".into(), Value::Int(1)),
        (
            "options".into(),
            Value::Map(Arc::new(erp_fields::ValueMap::from_iter([(
                "mobile".into(),
                Value::Bool(false),
            )]))),
        ),
    ]);
    let value = method
        .call(&mut tx, records, RpcArgs::new(args))
        .await
        .unwrap_or_else(|e| panic!("{model} get_views: {e:?}"));
    tx.rollback().await.unwrap();
    erp_fields::convert::value_to_json(&value).unwrap()
}
