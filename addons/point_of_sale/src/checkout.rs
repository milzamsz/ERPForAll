// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{
    events::{self, Fact},
    finance, inventory,
    models::PosOrder,
    operations::{advance, response, scope, session_env, state},
    pricing,
    wire::*,
};
use erp_sdk::{
    Operation,
    money::Increment,
    prelude::*,
    serde_json::{Value as J, json},
};
use std::collections::BTreeSet;
pub(crate) async fn lookup(
    env: &Env,
    tx: &mut Transaction,
    session: i64,
    key: &str,
) -> Result<Records> {
    env.records("pos.order")?
        .search(
            tx,
            &(Domain::condition("session_id", Operator::Eq, session)?
                & Domain::condition("key", Operator::Eq, key)?),
        )
        .await
}
async fn receipt_result(r: &Records, tx: &mut Transaction) -> Result<J> {
    let mut result = json!({"order_id":r.int()?,"state":text(r.cell(tx,"state").await?)?,"receipt":text(r.cell(tx,"name").await?)?,"total":amount(r.cell(tx,"total").await?)?.to_string(),"change":amount(r.cell(tx,"change").await?)?.to_string()});
    let adjustment = amount(r.cell(tx, "cash_rounding").await?)?;
    if !adjustment.is_zero() {
        result["cash_rounding"] = json!(adjustment.to_string());
    }
    if let Cell::Id(id) = r.cell(tx, "voucher_id").await? {
        let name = text(r.cell(tx, "name").await?)?;
        let voucher = r.env().records("membership.voucher")?.browse([id])?;
        let code: String = voucher.call(tx, "_pos_issued_code_v1", (name,)).await?;
        result["issued_voucher"] = json!({"id":id,"code":code});
    }
    Ok(result)
}
fn fingerprint(j: &J) -> String {
    j.to_string()
}
pub(crate) async fn replay(r: &Records, tx: &mut Transaction, payload: &J) -> Result<J> {
    if text(r.sudo(true).cell(tx, "payload").await?)? != fingerprint(payload) {
        return Err(Error::conflict(
            "Request key already used with a different receipt.",
        ));
    }
    receipt_result(r, tx).await
}
async fn payments(
    tx: &mut Transaction,
    cfg: &Records,
    cart: &J,
    quote: &J,
    refund: bool,
) -> Result<(Vec<RawVals>, Decimal)> {
    let total = crate::rounding::payable(quote)?;
    let cash_step = if quote.get("cash_rounding").is_some() {
        Some(Increment::new(decimal(&quote["cash_rule"]["step"])?)?)
    } else {
        None
    };
    let mut vals = Vec::new();
    let mut paid = Decimal::ZERO;
    let mut cash = Decimal::ZERO;
    let mut cash_rows = Vec::new();
    let inc = Increment::new(amount(
        cfg.related(tx, "currency_id")
            .await?
            .cell(tx, "rounding")
            .await?,
    )?)?;
    for p in array(&cart["payments"], 16)? {
        let method = pricing::method(cfg.env(), tx, cfg.int()?, id(&p["method_id"])?).await?;
        let n = positive(&p["amount"])?;
        let voucher = optional_id(&p["voucher_id"])?;
        if (method.cell(tx, "kind").await? == Cell::Str("voucher".into())) != voucher.is_some() {
            return Err(invalid(
                "A voucher tender must reference the actual voucher.",
            ));
        }
        if voucher.is_some() {
            crate::operations::check_voucher_account(cfg, tx, &method).await?;
        }
        if inc.quantize(n, erp_sdk::money::RoundingMode::HalfAwayFromZero)? != n {
            return Err(invalid("Tender must be rounded to the currency increment."));
        }
        if let Some(step) = &cash_step {
            if method.cell(tx, "kind").await? != Cell::Str("cash".into()) {
                return Err(invalid("Refund a cash-rounded receipt in cash."));
            }
            if step.quantize(n, erp_sdk::money::RoundingMode::HalfAwayFromZero)? != n {
                return Err(invalid(
                    "Use cash amounts that are multiples of the cash rounding step.",
                ));
            }
        }
        paid = add(paid, n)?;
        if method.cell(tx, "kind").await? == Cell::Str("cash".into()) {
            cash = add(cash, n)?;
            cash_rows.push((vals.len(), n));
        }
        let signed = if refund { -n } else { n };
        vals.push(
            RawVals::new()
                .set_cell("method_id", Cell::Id(method.int()?))
                .set_cell("amount", Cell::Decimal(signed))
                .set_cell("net_amount", Cell::Decimal(signed))
                .set_cell(
                    "voucher_id",
                    optional_id(&p["voucher_id"])?.map_or(Cell::Null, Cell::Id),
                ),
        );
    }
    let change = paid - total;
    if change < Decimal::ZERO || change > cash || refund && !change.is_zero() {
        return Err(invalid(
            "Payment must cover the receipt. Only cash can produce change; refunds must match exactly.",
        ));
    }
    let mut left = change;
    for (row, n) in cash_rows.into_iter().rev() {
        let back = left.min(n);
        if back.is_zero() {
            break;
        }
        vals[row].insert("net_amount".into(), Cell::Decimal(n - back));
        left -= back;
    }
    Ok((vals, change))
}
async fn save_lines(tx: &mut Transaction, r: &Records, rows: &[J], refund: bool) -> Result<()> {
    let mut vals = Vec::new();
    for l in rows {
        let mut v = RawVals::new()
            .set_cell("order_id", Cell::Id(r.int()?))
            .set_cell(
                "name",
                Cell::Str(
                    l["name"]
                        .as_str()
                        .ok_or_else(|| invalid("Missing item description."))?
                        .into(),
                ),
            )
            .set_cell(
                "key",
                Cell::Str(
                    l["key"]
                        .as_str()
                        .ok_or_else(|| invalid("Missing receipt line key."))?
                        .into(),
                ),
            )
            .set_cell("product_id", Cell::Id(id(&l["product_id"])?))
            .set_cell("uom_id", Cell::Id(id(&l["uom_id"])?))
            .set_cell(
                "supplier_id",
                optional_id(&l["supplier_id"])?.map_or(Cell::Null, Cell::Id),
            )
            .set_cell(
                "original_line_id",
                optional_id(&l["original_line_id"])?.map_or(Cell::Null, Cell::Id),
            )
            .set_cell("is_gift", Cell::Bool(l["is_gift"] == true));
        for f in ["qty", "net", "tax", "total", "discount", "unit_price"] {
            let n = decimal(&l[f])?;
            v.insert(
                f.into(),
                Cell::Decimal(if refund && f != "unit_price" { -n } else { n }),
            );
        }
        vals.push(v);
    }
    r.env()
        .sudo(true)
        .records("pos.order.line")?
        .create(tx, vals)
        .await?;
    Ok(())
}
async fn record(
    tx: &mut Transaction,
    s: &Records,
    cart: &J,
    q: &J,
    status: &str,
    original: Option<i64>,
    change: Decimal,
) -> Result<Records> {
    let key = key(&cart["key"])?;
    let company = relation(s.cell(tx, "company_id").await?)?;
    let sid = s.int()?;
    let name = format!("POS/{company}/{sid}/{key}");
    let mut v = RawVals::new()
        .set_cell("name", Cell::Str(name.into()))
        .set_cell("key", Cell::Str(key.into()))
        .set_cell("company_id", Cell::Id(company))
        .set_cell("session_id", Cell::Id(sid))
        .set_cell("currency_id", s.cell(tx, "currency_id").await?)
        .set_cell(
            "partner_id",
            optional_id(&q["partner_id"])?.map_or(Cell::Null, Cell::Id),
        )
        .set_cell(
            "member_id",
            optional_id(&cart["member_id"])?.map_or(Cell::Null, Cell::Id),
        )
        .set_cell("original_id", original.map_or(Cell::Null, Cell::Id))
        .set_cell("payload", Cell::Str(fingerprint(cart).into()))
        .set_cell("pricing", Cell::Str(q.to_string().into()))
        .set_cell(
            "business_date",
            Cell::Date(
                Date::parse_odoo(
                    q["business_date"]
                        .as_str()
                        .ok_or_else(|| invalid("Missing receipt date."))?,
                )
                .ok_or_else(|| invalid("Invalid receipt date."))?,
            ),
        )
        .set_cell("change", Cell::Decimal(change))
        .set_cell("state", Cell::Str(status.into()));
    if let Some(value) = q.get("cash_rounding") {
        let n = decimal(value)?;
        v.insert(
            "cash_rounding".into(),
            Cell::Decimal(if status == "refund" { -n } else { n }),
        );
    }
    for f in ["total", "tax", "discount"] {
        let n = decimal(&q[f])?;
        v.insert(
            f.into(),
            Cell::Decimal(if status == "refund" { -n } else { n }),
        );
    }
    let r = s
        .env()
        .sudo(true)
        .records("pos.order")?
        .create(tx, vec![v])
        .await?;
    save_lines(tx, &r, array(&q["lines"], 512)?, status == "refund").await?;
    Ok(r.with_env(s.env().clone()))
}
async fn settle(
    tx: &mut Transaction,
    s: &Records,
    r: &Records,
    cart: &J,
    q: &J,
    pay: Vec<RawVals>,
    refund: bool,
) -> Result<()> {
    let env = s.env();
    let svc = env.sudo(true);
    let name = text(r.cell(tx, "name").await?)?;
    let cfg = s.related(tx, "config_id").await?;
    let currency = relation(s.cell(tx, "currency_id").await?)?;
    let orig = r.related(tx, "original_id").await?;
    let original = if refund {
        Some(text(orig.cell(tx, "name").await?)?)
    } else {
        None
    };
    for p in array(&cart["payments"], 16)? {
        if let Some(id) = optional_id(&p["voucher_id"])? {
            let voucher = env.records("membership.voucher")?.browse([id])?;
            let n = positive(&p["amount"])?;
            if let Some(o) = &original {
                voucher
                    .call::<_, i64>(
                        tx,
                        "_pos_restore_v1",
                        (name.clone(), o.clone(), n, currency),
                    )
                    .await?;
            } else {
                let reservation = p["reservation"]
                    .as_str()
                    .ok_or_else(|| invalid("Provide the voucher reservation."))?;
                voucher
                    .call::<_, i64>(
                        tx,
                        "_pos_consume_v1",
                        (name.clone(), reservation.to_owned(), n, currency),
                    )
                    .await?;
            }
        }
    }
    if !pay.is_empty() {
        svc.records("pos.payment")?
            .create(
                tx,
                pay.into_iter()
                    .map(|v| v.set_cell("order_id", Cell::Id(r.ids()[0])))
                    .collect(),
            )
            .await?;
    }
    let mut write = RawVals::new().set_cell("settlement_session_id", Cell::Id(s.int()?));
    let merch = (decimal(&q["total"])? - decimal(&q["tax"])?).max(Decimal::ZERO);
    if let (Some(card), true) = (optional_id(&cart["member_id"])?, merch > Decimal::ZERO) {
        let m = env.records("membership.card")?.browse([card])?;
        if let Some(o) = original {
            m.call::<_, i64>(tx, "_pos_refund_v1", (name.clone(), o, merch, currency))
                .await?;
        } else {
            m.call::<_, i64>(tx, "_pos_earn_v1", (name.clone(), merch, currency))
                .await?;
        }
    }
    if let Some(id) = inventory::fulfil(tx, &cfg, r, array(&q["lines"], 512)?, refund).await? {
        write.insert("picking_id".into(), Cell::Id(id));
    }
    if cart["invoice"] == true {
        write.insert(
            "invoice_id".into(),
            Cell::Id(finance::invoice(tx, &cfg, r, q, refund).await?),
        );
    }
    r.sudo(true).write(tx, write).await?;
    let field = if refund { "refunds" } else { "sales" };
    let n = add(amount(s.cell(tx, field).await?)?, decimal(&q["total"])?)?;
    s.sudo(true)
        .write(tx, RawVals::new().set_cell(field, Cell::Decimal(n)))
        .await
}
pub(crate) async fn submit(s: &Records, tx: &mut Transaction, j: &J) -> Result<J> {
    let env = session_env(s, tx, false).await?;
    let s = s.with_env(env.clone());
    advance(&s, tx).await?;
    let k = key(&j["key"])?;
    let existing = lookup(&env, tx, s.int()?, k).await?;
    if !existing.is_empty() {
        return replay(&existing, tx, j).await;
    }
    let status = state(&s, tx).await?;
    let late = status == "closed" && !j["catalog_id"].is_null();
    if status != "open" && !late {
        return Err(invalid("Sales require an open shift."));
    }
    let name = format!(
        "POS/{}/{}/{k}",
        relation(s.cell(tx, "company_id").await?)?,
        s.int()?
    );
    let q = pricing::quote(&s, tx, j, (!late).then_some(name.as_str())).await?;
    let cfg = s.related(tx, "config_id").await?;
    let (pay, change) = payments(tx, &cfg, j, &q, false).await?;
    let r = record(
        tx,
        &s,
        j,
        &q,
        if late { "review" } else { "paid" },
        None,
        change,
    )
    .await?;
    if late {
        crate::reviews::submit(tx, &r).await?;
    } else {
        settle(tx, &s, &r, j, &q, pay, false).await?;
    }
    let fact = if late {
        Fact::ReviewRequired(r.int()?)
    } else {
        Fact::Paid(r.int()?)
    };
    events::append(tx, &s, fact).await?;
    receipt_result(&r, tx).await
}

pub(crate) async fn settle_late(tx: &mut Transaction, r: &Records, to: &Records) -> Result<()> {
    let from = r.related(tx, "session_id").await?;
    advance(to, tx).await?;
    let cart = json(&text(r.sudo(true).cell(tx, "payload").await?)?)?;
    let name = text(r.cell(tx, "name").await?)?;
    let q = pricing::quote(&from, tx, &cart, Some(&name)).await?;
    let stored: J = erp_sdk::serde_json::from_str(&text(r.sudo(true).cell(tx, "pricing").await?)?)
        .map_err(|_| invalid("Invalid stored receipt."))?;
    if q["lines"] != stored["lines"]
        || q["cash_rounding"] != stored["cash_rounding"]
        || q["cash_rule"] != stored["cash_rule"]
    {
        return Err(invalid(
            "Offline receipt allocations differ from its original quote.",
        ));
    }
    let cfg = to.related(tx, "config_id").await?;
    let (pay, _) = payments(tx, &cfg, &cart, &q, false).await?;
    settle(tx, to, r, &cart, &q, pay, false).await?;
    r.sudo(true)
        .write(
            tx,
            RawVals::new().set_cell("state", Cell::Str("paid".into())),
        )
        .await?;
    events::append(tx, to, Fact::Paid(r.int()?)).await?;
    Ok(())
}

/// Issue the invoice of a receipt that was paid without one. The shift books its revenue when it
/// closes, so it has to be open: the closing entry then settles this invoice instead.
async fn invoice_receipt(r: &Records, tx: &mut Transaction, partner: i64) -> Result<Records> {
    let env = scope(r, tx, false).await?;
    let r = r.with_env(env.clone());
    let customer = env.records("res.partner")?.browse([partner])?;
    customer.check_access(tx, Operation::Read).await?;
    if customer.cell(tx, "active").await? != Cell::Bool(true) {
        return Err(invalid("Choose a customer that is not archived."));
    }
    if state(&r, tx).await? != "paid" {
        return Err(invalid("Choose a paid receipt to invoice."));
    }
    let s = r.related(tx, "settlement_session_id").await?;
    session_env(&s, tx, false).await?;
    advance(&s, tx).await?;
    advance(&r, tx).await?;
    if !r.cell(tx, "invoice_id").await?.is_null() {
        return Err(invalid("This receipt already has a customer invoice."));
    }
    if state(&s, tx).await? != "open" {
        return Err(invalid(
            "The shift of this receipt is closed and its revenue is booked. Return the items and sell them again with an invoice.",
        ));
    }
    for line in r.related(tx, "line_ids").await?.iter() {
        if !amount(line.cell(tx, "returned_qty").await?)?.is_zero() {
            return Err(invalid(
                "Items of this receipt were returned without a credit note. Return the other items and sell them again with an invoice.",
            ));
        }
    }
    let customer = r.cell(tx, "partner_id").await?;
    if !r.cell(tx, "member_id").await?.is_null() && customer != Cell::Id(partner) {
        return Err(invalid("The member card belongs to another customer."));
    }
    let service = r.sudo(true);
    let q: J = erp_sdk::serde_json::from_str(&text(service.cell(tx, "pricing").await?)?)
        .map_err(|_| invalid("Invalid stored receipt."))?;
    service
        .write(tx, RawVals::new().set_cell("partner_id", Cell::Id(partner)))
        .await?;
    let cfg = s.related(tx, "config_id").await?;
    let invoice = finance::invoice(tx, &cfg, &r, &q, false).await?;
    service
        .write(tx, RawVals::new().set_cell("invoice_id", Cell::Id(invoice)))
        .await?;
    service.related(tx, "invoice_id").await
}

#[methods(PosOrder, addon = "point_of_sale")]
impl PosOrder {
    #[method]
    #[rpc(effect=write)]
    async fn create_invoice_v1(
        this: &RecordSet<PosOrder>,
        tx: &mut Transaction,
        partner_id: i64,
    ) -> Result<Value> {
        tx.savepoint(async |tx| {
            let r = this.ensure_one()?.as_records();
            let invoice = invoice_receipt(r, tx, partner_id).await?;
            Ok(response(
                json!({"order_id":r.int()?,"invoice_id":invoice.int()?,"invoice":text(invoice.cell(tx,"name").await?)?}),
            ))
        })
        .await
    }
    /// Resolve a reprint from the accepted allocations even after a campaign or product changes.
    #[method]
    #[rpc(effect=read)]
    async fn receipt_v1(this: &RecordSet<PosOrder>, tx: &mut Transaction) -> Result<Value> {
        let r = this.ensure_one()?.as_records();
        let env = scope(r, tx, false).await?;
        let r = r.with_env(env);
        let data: J =
            erp_sdk::serde_json::from_str(&text(r.sudo(true).cell(tx, "pricing").await?)?)
                .map_err(|_| invalid("Invalid stored receipt."))?;
        let mut display = pricing::public_quote(data)?;
        if display.get("cash_rounding").is_some() {
            display["cash_rounding"] =
                json!(amount(r.cell(tx, "cash_rounding").await?)?.to_string());
        }
        display["order_id"] = json!(r.int()?);
        display["receipt"] = json!(text(r.cell(tx, "name").await?)?);
        display["state"] = json!(state(&r, tx).await?);
        display["currency_id"] = json!(relation(r.cell(tx, "currency_id").await?)?);
        display["signed_total"] = json!(amount(r.cell(tx, "total").await?)?.to_string());
        display["change"] = json!(amount(r.cell(tx, "change").await?)?.to_string());
        let mut tenders = Vec::new();
        for payment in r.related(tx, "payment_ids").await?.iter() {
            tenders.push(json!({"method_id":relation(payment.cell(tx,"method_id").await?)?,"amount":amount(payment.cell(tx,"amount").await?)?.to_string()}));
        }
        display["payments"] = json!(tenders);
        Ok(response(display))
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_promotion_usage(
        this: &RecordSet<PosOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let r = this.ensure_one()?.as_records();
        scope(r, tx, true).await?;
        Ok(response(
            json!({"type":"ir.actions.act_window","name":"Receipt promotions","res_model":"promotion.usage","views":[[false,"list"]],"target":"current","domain":[["receipt_key","=",text(r.cell(tx,"name").await?)?],["company_id","=",relation(r.cell(tx,"company_id").await?)?]]}),
        ))
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_member_entries(
        this: &RecordSet<PosOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let r = this.ensure_one()?.as_records();
        scope(r, tx, false).await?;
        Ok(response(
            json!({"type":"ir.actions.act_window","name":"Membership transactions","res_model":"membership.entry","views":[[false,"list"],[false,"form"]],"target":"current","domain":[["name","=",text(r.cell(tx,"name").await?)?],["company_id","=",relation(r.cell(tx,"company_id").await?)?]]}),
        ))
    }

    #[method]
    #[rpc(effect=write)]
    async fn accept_late_v1(
        this: &RecordSet<PosOrder>,
        tx: &mut Transaction,
        session_id: i64,
    ) -> Result<Value> {
        tx.savepoint(async |tx| {
            let r = this.ensure_one()?.as_records();
            let env = scope(r, tx, true).await?;
            let r = r.with_env(env.clone());
            r.lock_for_update(tx, true).await?;
            let from = r.related(tx, "session_id").await?;
            let to = env.records("pos.session")?.browse([session_id])?;
            session_env(&to, tx, true).await?;
            if state(&r, tx).await? == "paid"
                && r.cell(tx, "settlement_session_id").await? == Cell::Id(session_id)
            {
                return Ok(response(receipt_result(&r, tx).await?));
            }
            if state(&r, tx).await? != "review"
                || from.cell(tx, "config_id").await? != to.cell(tx, "config_id").await?
                || state(&to, tx).await? != "open"
            {
                return Err(invalid(
                    "Reconcile a pending receipt to an open shift of its original register.",
                ));
            }
            if !crate::reviews::decide(tx, &r).await? {
                settle_late(tx, &r, &to).await?;
            }
            if r.cell(tx, "settlement_session_id").await? != Cell::Id(session_id) {
                return Err(invalid("The open shift changed. Reopen the receipt."));
            }
            Ok(response(receipt_result(&r, tx).await?))
        })
        .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn refund_v1(
        this: &RecordSet<PosOrder>,
        tx: &mut Transaction,
        payload: String,
    ) -> Result<Value> {
        let j = json(&payload)?;
        validate_tenders(&j["payments"])?;
        if let Some(v) = j.get("issue_voucher")
            && !v.is_boolean()
        {
            return Err(invalid("issue_voucher must be a boolean."));
        }
        object(
            &j,
            &[
                "key",
                "session_id",
                "lines",
                "payments",
                "issue_voucher",
                "refund_method_id",
                "reason",
            ],
        )?;
        tx.savepoint(async |tx| {
            refund(this.ensure_one()?.as_records(), tx, j)
                .await
                .map(response)
        })
        .await
    }
}
async fn refund(orig: &Records, tx: &mut Transaction, mut cart: J) -> Result<J> {
    let env = crate::operations::return_env(orig, tx).await?;
    let orig = orig.with_env(env.clone());
    let s = env
        .records("pos.session")?
        .browse([id(&cart["session_id"])?])?;
    session_env(&s, tx, false).await?;
    if orig.cell(tx, "company_id").await? != s.cell(tx, "company_id").await? {
        return Err(invalid("Process a refund within the original company."));
    }
    if !cart["reason"]
        .as_str()
        .is_some_and(|reason| !reason.trim().is_empty() && reason.len() <= 256)
    {
        return Err(invalid("Enter a refund reason."));
    }
    let member = orig.cell(tx, "member_id").await?;
    if let Cell::Id(m) = member {
        cart["member_id"] = json!(m);
    }
    let invoiced = !orig.cell(tx, "invoice_id").await?.is_null();
    cart["invoice"] = json!(invoiced);
    cart["original_id"] = json!(orig.int()?);
    advance(&s, tx).await?;
    let found = lookup(&env, tx, s.int()?, key(&cart["key"])?).await?;
    if !found.is_empty() {
        return replay(&found, tx, &cart).await;
    }
    if state(&s, tx).await? != "open" || state(&orig, tx).await? != "paid" {
        return Err(invalid("Return a paid receipt through an open shift."));
    }
    advance(&orig, tx).await?;
    let old: J = erp_sdk::serde_json::from_str(&text(orig.sudo(true).cell(tx, "pricing").await?)?)
        .map_err(|_| invalid("Invalid stored receipt."))?;
    let inc = Increment::new(decimal(&old["rounding"])?)?;
    let digits = crate::operations::decimals(&env, tx, "Product Unit").await?;
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    let mut total = Decimal::ZERO;
    let mut tax = Decimal::ZERO;
    let mut disc = Decimal::ZERO;
    for req in array(&cart["lines"], 512)? {
        object(req, &["line_id", "qty"])?;
        let lid = id(&req["line_id"])?;
        if !seen.insert(lid) {
            return Err(invalid("Refund a line once per request."));
        }
        let line = env.records("pos.order.line")?.browse([lid])?;
        line.check_access(tx, Operation::Read).await?;
        if line.cell(tx, "order_id").await? != Cell::Id(orig.int()?) {
            return Err(invalid("Choose a line of the original receipt."));
        }
        line.lock_for_update(tx, true).await?;
        let prev = amount(line.cell(tx, "returned_qty").await?)?;
        let qty = positive(&req["qty"])?;
        let ordered = amount(line.cell(tx, "qty").await?)?;
        if qty.normalize().scale() > digits && add(prev, qty)? != ordered {
            return Err(invalid(format!(
                "Enter a return quantity with at most {digits} decimals."
            )));
        }
        let k = text(line.cell(tx, "key").await?)?;
        let mut l = array(&old["lines"], 512)?
            .iter()
            .find(|l| l["key"] == k)
            .ok_or_else(|| invalid("Missing original receipt allocation."))?
            .clone();
        let d = portion(decimal(&l["discount"])?, ordered, prev, qty, &inc)?;
        if l["is_gift"] != true {
            let part = pricing::returned(&env, tx, &l, prev, qty, &inc, invoiced).await?;
            for f in ["net", "tax", "total", "entries", "taxable_unit"] {
                l[f] = part[f].clone();
            }
        }
        let each_tax = decimal(&l["tax"])?;
        let sum = decimal(&l["total"])?;
        l["discount"] = json!(d.to_string());
        l["qty"] = json!(qty.to_string());
        l["original_line_id"] = json!(lid);
        rows.push(l);
        total = add(total, sum)?;
        tax = add(tax, each_tax)?;
        disc = add(disc, d)?;
        line.sudo(true)
            .write(
                tx,
                RawVals::new().set_cell("returned_qty", Cell::Decimal(add(prev, qty)?)),
            )
            .await?;
    }
    crate::bundles::whole_returns(array(&old["lines"], 512)?, &rows)?;
    // A partial return is described by the actual original component and quantity returned.
    for row in &mut rows {
        if let Some(group) = row.as_object_mut().and_then(|r| r.remove("bundle_group"))
            && group["mode"] == "pick"
        {
            row["name"] = json!(format!(
                "{} — {}",
                group["name"].as_str().unwrap_or("Bundle"),
                row["name"].as_str().unwrap_or("Component")
            ));
        }
    }
    if rows.is_empty() {
        return Err(invalid("Select receipt lines to return."));
    }
    let cfg = s.related(tx, "config_id").await?;
    let issue = cart["issue_voucher"] == true;
    let day = crate::operations::business_date(&s, tx).await?;
    // The receipt names the customer: an invoice issued after the sale can have added one.
    let partner = match orig.cell(tx, "partner_id").await? {
        Cell::Null => None,
        customer => Some(relation(customer)?),
    };
    let mut q = json!({"business_date":day.to_string(),"partner_id":partner,"lines":rows,"total":total.to_string(),"discount":disc.to_string(),"tax":tax.to_string(),"rounding":inc.as_decimal().to_string()});
    if old.get("cash_rounding").is_some() {
        if issue {
            return Err(invalid("Refund a cash-rounded receipt in cash."));
        }
        let refunds = env
            .sudo(true)
            .records("pos.order")?
            .search(
                tx,
                &Domain::condition("original_id", Operator::Eq, orig.int()?)?,
            )
            .await?;
        let mut prior = Decimal::ZERO;
        for previous in refunds.iter() {
            prior = add(prior, -amount(previous.cell(tx, "total").await?)?)?;
        }
        let adjustment = crate::rounding::adjustment(&old["cash_rule"], total, Some(prior))?;
        q["cash_rounding"] = json!(adjustment.to_string());
        q["cash_rule"] = old["cash_rule"].clone();
    }
    let request = cart.clone();
    if let Some(method_id) = optional_id(&cart["refund_method_id"])? {
        if issue || !array(&cart["payments"], 16)?.is_empty() {
            return Err(invalid(
                "Select one refund method or enter the individual tender amounts.",
            ));
        }
        let method = pricing::method(&env, tx, cfg.int()?, method_id).await?;
        if method.cell(tx, "kind").await? == Cell::Str("voucher".into()) {
            return Err(invalid("Choose cash or bank for an automatic refund."));
        }
        let due = crate::rounding::payable(&q)?;
        if !due.is_zero() {
            cart["payments"] = json!([{"method_id":method_id,"amount":due.to_string()}]);
        }
    }
    let (pay, change) = if issue {
        if !array(&cart["payments"], 16)?.is_empty() {
            return Err(invalid("Select voucher issuance or a refund tender."));
        }
        (vec![], Decimal::ZERO)
    } else {
        payments(tx, &cfg, &cart, &q, true).await?
    };
    let r = record(tx, &s, &request, &q, "refund", Some(orig.int()?), change).await?;
    if issue {
        let method = crate::operations::refund_voucher_method(&cfg, tx).await?;
        let clearing = method.cell(tx, "account_id").await?;
        let prog = cfg.related(tx, "membership_program_id").await?;
        let name = text(r.cell(tx, "name").await?)?;
        let cur = relation(s.cell(tx, "currency_id").await?)?;
        let vid: i64 = prog
            .call(
                tx,
                "_pos_issue_refund_v1",
                (name, total, cur, optional_id(&cart["member_id"])?),
            )
            .await?;
        r.sudo(true)
            .write(
                tx,
                RawVals::new()
                    .set_cell("voucher_id", Cell::Id(vid))
                    .set_cell("refund_clearing_id", clearing),
            )
            .await?;
    }
    let mut complete = true;
    for line in orig.related(tx, "line_ids").await?.iter() {
        if line.cell(tx, "qty").await? != line.cell(tx, "returned_qty").await? {
            complete = false;
            break;
        }
    }
    if complete {
        let key = text(orig.cell(tx, "name").await?)?;
        let company = relation(orig.cell(tx, "company_id").await?)?;
        env.records("promotion.campaign")?
            .call::<_, ()>(tx, "_reverse_v1", (key, company))
            .await?;
    }
    settle(tx, &s, &r, &cart, &q, pay, true).await?;
    events::append(tx, &s, Fact::Refunded(r.int()?)).await?;
    receipt_result(&r, tx).await
}
