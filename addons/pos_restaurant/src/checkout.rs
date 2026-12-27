// SPDX-License-Identifier: MIT OR Apache-2.0
use super::service::{
    bump, cashier, children, linked, lock_check, number, parsed, privileged, result, session,
    string, visible,
};
use super::{bills, kitchen, models::Check};
use erp_sdk::{
    prelude::*,
    serde_json::{Value as Json, json},
};

pub(super) fn returned(value: Value) -> Result<Json> {
    if let Value::Json(v) = value {
        Ok((*v).clone())
    } else {
        Err(Error::invariant("The POS did not return a JSON receipt."))
    }
}

/// Join the restaurant's quantities to the retail engine. Prices, tax, line IDs and receipt keys
/// are server owned; changing any quantities requires a new permitted check revision.
async fn cart(tx: &mut Transaction, c: &Records, options: &Json, submit: bool) -> Result<Json> {
    const OPTIONS: &[&str] = &[
        "payments",
        "member_id",
        "partner_id",
        "invoice",
        "code",
        "expected_total",
        "expected_cash_rounding",
    ];
    let mut payload = options
        .as_object()
        .ok_or_else(|| Error::validation("Specify checkout options as an object."))?
        .clone();
    if let Some(unknown) = payload.keys().find(|key| !OPTIONS.contains(&key.as_str())) {
        return Err(Error::validation(format!(
            "Unknown restaurant checkout option {unknown}."
        )));
    }
    let mut rows = Vec::new();
    for l in children(tx, c, "pos.restaurant.line", "check_id")
        .await?
        .iter()
    {
        let qty = number(tx, &l, "qty").await?;
        if qty.is_zero() {
            continue;
        }
        if submit && kitchen::dispatched(tx, &l).await? != qty {
            return Err(Error::validation(
                "Send every outstanding portion to its station before checkout.",
            ));
        }
        let Cell::Id(product_id) = l.cell(tx, "product_id").await? else {
            return Err(Error::invariant("A check item has no product."));
        };
        rows.push(json!({
            "key": format!("item-{}", l.int()?),
            "product_id": product_id,
            "qty": qty.normalize().to_string(),
        }));
    }
    payload.insert("key".into(), json!(format!("restaurant-{}", c.int()?)));
    payload.insert("lines".into(), json!(rows));
    payload.entry("payments").or_insert_with(|| json!([]));
    Ok(Json::Object(payload))
}

async fn currency(tx: &mut Transaction, s: &Records) -> Result<(i64, Decimal)> {
    let currency = linked(tx, s, "currency_id", "res.currency").await?;
    Ok((currency.int()?, number(tx, &currency, "rounding").await?))
}

async fn persist_bills(
    tx: &mut Transaction,
    c: &Records,
    rows: &[Json],
    currency_id: i64,
) -> Result<()> {
    let name = string(tx, c, "name").await?;
    let mut values = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        let sequence = (i + 1) as i32;
        let mut vals = RawVals::new()
            .set_cell("check_id", Cell::Id(c.int()?))
            .set_cell("sequence", Cell::Int(sequence))
            .set_cell("name", Cell::Str(format!("{name} / {sequence}").into()))
            .set_cell("currency_id", Cell::Id(currency_id))
            .set_cell("allocation", Cell::Str(row["items"].to_string().into()));
        for key in ["net", "tax", "total", "discount"] {
            vals.insert(
                key.into(),
                Cell::Decimal(bills::dec(
                    row[key]
                        .as_str()
                        .ok_or_else(|| Error::invariant("Incomplete bill allocation."))?,
                )?),
            );
        }
        values.push(vals);
    }
    privileged(c)
        .records("pos.restaurant.bill")?
        .create(tx, values)
        .await?;
    Ok(())
}

async fn receipt_quote(tx: &mut Transaction, order: &Records) -> Result<Json> {
    let mut lines = Vec::new();
    for l in children(tx, order, "pos.order.line", "order_id")
        .await?
        .iter()
    {
        let mut line = json!({"key":string(tx,&l,"key").await?});
        for k in ["qty", "net", "tax", "total", "discount"] {
            line[k] = json!(number(tx, &l, k).await?.normalize().to_string());
        }
        lines.push(line);
    }
    Ok(json!({"total":number(tx,order,"total").await?.normalize().to_string(),"lines":lines}))
}

/// With no explicit bill split, allocate every purchased item and every gift to one diner.
fn plan_for(quote: &Json, spec: &Json) -> Result<Json> {
    if !spec.is_null() {
        return Ok(spec.clone());
    }
    let mut items = erp_sdk::serde_json::Map::new();
    for l in quote["lines"]
        .as_array()
        .ok_or_else(|| Error::invariant("Missing POS receipt lines."))?
    {
        let key = l["key"]
            .as_str()
            .ok_or_else(|| Error::invariant("Missing POS line key."))?;
        items.insert(key.to_owned(), l["qty"].clone());
    }
    Ok(json!({"items":[items]}))
}

#[methods(Check, addon = "pos_restaurant")]
impl Check {
    #[method]
    #[rpc(effect=read)]
    async fn quote_bills_v1(
        this: &RecordSet<Check>,
        tx: &mut Transaction,
        expected_revision: i64,
        options: String,
        split: Option<String>,
    ) -> Result<Value> {
        let c = this.as_records();
        cashier(tx, c).await?;
        if c.cell(tx, "revision").await?
            != Cell::Int(
                i32::try_from(expected_revision)
                    .map_err(|_| Error::validation("Invalid check revision."))?,
            )
        {
            return Err(Error::conflict(
                "Reload the changed check before splitting.",
            ));
        }
        if string(tx, c, "state").await? != "open" {
            return Err(Error::validation(
                "Read the saved bills for a settled check.",
            ));
        }
        let s = session(tx, c).await?;
        let payload = cart(tx, c, &parsed(&options)?, false).await?;
        let quote = returned(s.call(tx, "quote_v1", (payload.to_string(),)).await?)?;
        let split = split
            .as_deref()
            .map(parsed)
            .transpose()?
            .unwrap_or(Json::Null);
        let bills = bills::split(
            &quote,
            &plan_for(&quote, &split)?,
            currency(tx, &s).await?.1,
        )?;
        Ok(result(
            json!({"revision":expected_revision,"quote":quote,"bills":bills}),
        ))
    }

    #[method]
    #[rpc(effect=write)]
    async fn checkout_v1(
        this: &RecordSet<Check>,
        tx: &mut Transaction,
        expected_revision: i64,
        options: String,
        split: Option<String>,
    ) -> Result<Value> {
        let c = this.as_records();
        cashier(tx, c).await?;
        let options = parsed(&options)?;
        let spec = split
            .as_deref()
            .map(parsed)
            .transpose()?
            .unwrap_or(Json::Null);
        let request = json!({"options":options,"split":spec,"expected_revision":expected_revision})
            .to_string();
        tx.savepoint(async |tx| settle(tx, c, expected_revision, &options, &spec, &request).await)
            .await
    }
}

async fn receipt_link(tx: &mut Transaction, check: &Records, order_id: i64) -> Result<Value> {
    let bills = children(tx, check, "pos.restaurant.bill", "check_id").await?;
    Ok(result(
        json!({"order_id": order_id, "bill_ids": bills.ids()}),
    ))
}

async fn settle(
    tx: &mut Transaction,
    check: &Records,
    expected_revision: i64,
    options: &Json,
    spec: &Json,
    request: &str,
) -> Result<Value> {
    check.lock_for_update(tx, true).await?;
    if let Cell::Id(id) = check.cell(tx, "order_id").await? {
        let scoped = check.with_env(privileged(check));
        if scoped.cell(tx, "checkout_request").await? != Cell::Str(request.into()) {
            return Err(Error::validation(
                "This check has already been settled with different instructions.",
            ));
        }
        return receipt_link(tx, check, id).await;
    }

    let revision = lock_check(tx, check, expected_revision, false).await?;
    let shift = session(tx, check).await?;
    let payload = cart(tx, check, options, true).await?;
    // A first settlement must create its own receipt. A register client could already have used
    // the same request key for a sale. Only the link persisted on this check authorizes replay.
    let key = payload["key"]
        .as_str()
        .ok_or_else(|| Error::invariant("Missing check receipt key."))?;
    let existing = check
        .env()
        .records("pos.order")?
        .search_with(
            tx,
            &(Domain::field("session_id")?.eq(shift.int()?) & Domain::field("key")?.eq(key)),
            &erp_sdk::SearchOptions::new().limit(1),
        )
        .await?;
    if !existing.is_empty() {
        return Err(Error::conflict(
            "The register receipt key for this check is already in use.",
        ));
    }
    let output = returned(shift.call(tx, "submit_v1", (payload.to_string(),)).await?)?;
    let id = output["order_id"]
        .as_i64()
        .ok_or_else(|| Error::invariant("POS checkout did not return a receipt ID."))?;
    let receipt = visible(tx, check.env(), "pos.order", id).await?;
    if receipt.cell(tx, "session_id").await? != Cell::Id(shift.int()?)
        || string(tx, &receipt, "state").await? != "paid"
    {
        return Err(Error::validation(
            "A restaurant check requires a paid receipt in the same session.",
        ));
    }
    let quote = receipt_quote(tx, &receipt).await?;
    let (currency_id, rounding) = currency(tx, &shift).await?;
    let rows = bills::split(&quote, &plan_for(&quote, spec)?, rounding)?;
    persist_bills(tx, check, &rows, currency_id).await?;
    let state = if kitchen::finished(tx, check).await? {
        "closed"
    } else {
        "paid"
    };
    let vals = RawVals::new()
        .set_cell("state", Cell::Str(state.into()))
        .set_cell("order_id", Cell::Id(id))
        .set_cell("checkout_request", Cell::Str(request.into()));
    bump(tx, check, revision, vals).await?;
    receipt_link(tx, check, id).await
}
