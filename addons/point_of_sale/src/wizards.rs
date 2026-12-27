// SPDX-License-Identifier: MIT OR Apache-2.0
//! Backoffice dialogs delegate settlement, authorization and ledger effects to the POS methods.
use crate::models::{PosOrder, PosSession};
use crate::operations::{response, scope, session_env, state};
use crate::wire::{amount, invalid, relation, text};
use erp_sdk::{
    Operation,
    prelude::*,
    serde_json::{Value as Json, json},
};

#[model(name="pos.close.wizard", description="Close Register", kind="transient", company_access=parent(edge="session_id"))]
pub struct CloseWizard {
    #[field(
        many2one,
        comodel = "pos.session",
        required = true,
        ondelete = "cascade",
        string = "Register session"
    )]
    pub session_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "session_id.currency_id",
        store = true
    )]
    pub currency_id: Option<RecId>,
    #[field(
        monetary,
        currency_field = "currency_id",
        string = "Counted cash",
        required = true
    )]
    pub counted: Decimal,
    #[field(
        monetary,
        currency_field = "currency_id",
        string = "Expected cash",
        compute = "_expected",
        compute_sudo = false,
        readonly = true,
        groups = "point_of_sale.group_manager"
    )]
    pub expected: Decimal,
    #[field(
        monetary,
        currency_field = "currency_id",
        string = "Difference",
        compute = "_expected",
        compute_sudo = false,
        readonly = true,
        groups = "point_of_sale.group_manager"
    )]
    pub difference: Decimal,
    #[field(text, string = "Closing note")]
    pub note: Option<Arc<str>>,
}

#[model(name="pos.open.wizard", description="Open Register", kind="transient", company_access=parent(edge="session_id"))]
pub struct OpenWizard {
    #[field(
        many2one,
        comodel = "pos.session",
        required = true,
        ondelete = "cascade",
        string = "Register session"
    )]
    pub session_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "session_id.currency_id",
        store = true
    )]
    pub currency_id: Option<RecId>,
    #[field(
        monetary,
        currency_field = "currency_id",
        related = "session_id.expected_opening",
        string = "Expected in drawer"
    )]
    pub expected: Decimal,
    #[field(
        monetary,
        currency_field = "currency_id",
        string = "Counted cash",
        required = true
    )]
    pub counted: Decimal,
    #[field(text, string = "Reason for the difference")]
    pub reason: Option<Arc<str>>,
}

#[model(name="pos.cash.wizard", description="Cash In / Out", kind="transient", company_access=parent(edge="session_id"))]
pub struct CashWizard {
    #[field(
        many2one,
        comodel = "pos.session",
        required = true,
        ondelete = "cascade",
        string = "Register session"
    )]
    pub session_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "session_id.currency_id",
        store = true
    )]
    pub currency_id: Option<RecId>,
    #[field(selection, selection=[("in","Cash in"),("out","Cash out")], default="in", required=true)]
    pub direction: Option<Arc<str>>,
    #[field(monetary, currency_field = "currency_id", required = true)]
    pub amount: Decimal,
    #[field(char, required = true, size = 256)]
    pub reason: Option<Arc<str>>,
}

#[model(name="pos.return.wizard", description="Return Receipt Items", kind="transient", company_access=direct(field="company_id",branch="exact",empty="deny",parent="order_id"))]
pub struct ReturnWizard {
    #[field(
        many2one,
        comodel = "pos.order",
        required = true,
        ondelete = "cascade",
        string = "Original receipt"
    )]
    pub order_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "order_id.company_id",
        store = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "pos.session",
        ondelete = "cascade",
        string = "Refund session"
    )]
    pub session_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "pos.config",
        related = "session_id.config_id",
        store = true
    )]
    pub config_id: Option<RecId>,
    #[field(
        one2many,
        comodel = "pos.return.wizard.line",
        inverse_name = "wizard_id",
        string = "Receipt items"
    )]
    pub line_ids: Vec<RecId>,
    #[field(selection, selection=[("tender","Cash or bank"),("voucher","Issue a refund voucher")], required=true, default="tender", string="Refund to")]
    pub payout: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "pos.payment.method",
        ondelete = "cascade",
        string = "Payment method"
    )]
    pub method_id: Option<RecId>,
    #[field(char, size = 256)]
    pub reason: Option<Arc<str>>,
}

#[model(name="pos.return.wizard.line", description="Item to Return", kind="transient", company_access=parent(edge="wizard_id"))]
pub struct ReturnWizardLine {
    #[field(
        many2one,
        comodel = "pos.return.wizard",
        required = true,
        ondelete = "cascade"
    )]
    pub wizard_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "pos.order.line",
        required = true,
        ondelete = "cascade",
        string = "Original receipt line"
    )]
    pub line_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        related = "line_id.product_id",
        store = true
    )]
    pub product_id: Option<RecId>,
    #[field(
        float,
        digits = "Product Unit",
        string = "Available to return",
        required = true
    )]
    pub available_qty: Decimal,
    #[field(
        float,
        digits = "Product Unit",
        string = "Return quantity",
        default = 0
    )]
    pub qty: Decimal,
}

#[model(name="pos.review.wizard", description="Accept Late Receipt", kind="transient", company_access=parent(edge="order_id"))]
pub struct ReviewWizard {
    #[field(
        many2one,
        comodel = "pos.order",
        required = true,
        ondelete = "cascade",
        string = "Late receipt"
    )]
    pub order_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "pos.config",
        related = "order_id.session_id.config_id",
        store = true
    )]
    pub config_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "pos.session",
        required = true,
        ondelete = "cascade",
        string = "Settlement session"
    )]
    pub session_id: Option<RecId>,
}

#[model(name="pos.invoice.wizard", description="Invoice a Receipt", kind="transient", company_access=direct(field="company_id",branch="exact",empty="deny",parent="order_id"))]
pub struct InvoiceWizard {
    #[field(
        many2one,
        comodel = "pos.order",
        required = true,
        ondelete = "cascade",
        string = "Receipt"
    )]
    pub order_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "order_id.company_id",
        store = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.partner",
        required = true,
        ondelete = "cascade",
        string = "Customer"
    )]
    pub partner_id: Option<RecId>,
}

fn dialog(model: &str, title: &str, context: Json, record: Option<i64>) -> Value {
    let mut action = json!({
        "type": "ir.actions.act_window", "target": "new", "views": [[false, "form"]],
        "name": title, "res_model": model, "context": context,
    });
    if let Some(id) = record {
        action["res_id"] = json!(id);
    }
    response(action)
}

fn done(title: &str, message: &str) -> Value {
    response(json!({
        "type": "ir.actions.client", "tag": "display_notification",
        "params": { "type": "success", "title": title, "message": message, "next": { "type": "ir.actions.act_window_close" } }
    }))
}

async fn writable(tx: &mut Transaction, wizard: &Records) -> Result<Records> {
    wizard.ensure_one()?;
    wizard.check_access(tx, Operation::Write).await?;
    wizard.lock_for_update(tx, true).await?;
    Ok(wizard.with_env(wizard.env().without_default_overrides()))
}

async fn note(w: &Records, tx: &mut Transaction, field: &str) -> Result<String> {
    match w.cell(tx, field).await? {
        Cell::Null => Ok(String::new()),
        value => text(value),
    }
}

async fn session_dialog(
    tx: &mut Transaction,
    shift: &Records,
    model: &str,
    title: &str,
) -> Result<Value> {
    session_env(shift, tx, false).await?;
    if state(shift, tx).await? != "open" {
        return Err(invalid("Choose an open register session."));
    }
    Ok(dialog(
        model,
        title,
        json!({"default_session_id": shift.int()?}),
        None,
    ))
}

#[methods(PosSession, addon = "point_of_sale")]
impl PosSession {
    #[method]
    #[rpc(effect=read)]
    async fn action_open_wizard(
        this: &RecordSet<PosSession>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let shift = this.as_records();
        session_env(shift, tx, false).await?;
        if state(shift, tx).await? != "scheduled" {
            return Err(invalid("Open a scheduled session."));
        }
        let float = amount(shift.cell(tx, "opening_cash").await?)?;
        Ok(dialog(
            "pos.open.wizard",
            "Open shift",
            json!({"default_session_id": shift.int()?, "default_counted": float.to_string()}),
            None,
        ))
    }

    #[method]
    #[rpc(effect=read)]
    async fn action_close_wizard(
        this: &RecordSet<PosSession>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        session_dialog(tx, this.as_records(), "pos.close.wizard", "Close register").await
    }

    #[method]
    #[rpc(effect=read)]
    async fn action_cash_wizard(
        this: &RecordSet<PosSession>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        session_dialog(tx, this.as_records(), "pos.cash.wizard", "Cash in / out").await
    }
}

#[methods(OpenWizard, addon = "point_of_sale")]
impl OpenWizard {
    #[method]
    #[rpc(effect=write)]
    async fn action_confirm(this: &RecordSet<OpenWizard>, tx: &mut Transaction) -> Result<Value> {
        let w = writable(tx, this.as_records()).await?;
        let counted = amount(w.cell(tx, "counted").await?)?;
        let reason = note(&w, tx, "reason").await?;
        w.related(tx, "session_id")
            .await?
            .call::<_, ()>(tx, "open_v1", (counted.to_string(), reason))
            .await?;
        w.unlink(tx).await?;
        Ok(done("Shift opened", "The register is ready for sales."))
    }
}

#[methods(CloseWizard, addon = "point_of_sale")]
impl CloseWizard {
    /// Only a manager sees these figures; the cashier counts without them.
    #[compute(depends = ["session_id", "counted"], depends_context = ["uid", "allowed_company_ids"])]
    async fn _expected(
        this: &RecordSet<CloseWizard>,
        tx: &mut Transaction,
        out: &mut Assign<'_, CloseWizard>,
    ) -> Result<()> {
        let env = this.env();
        let manager = env.su() || tx.has_group(env, "point_of_sale.group_manager").await?;
        let counted = this.mapped(tx, CloseWizard::COUNTED).await?;
        for (i, w) in this.as_records().iter().enumerate() {
            let shift = w.related(tx, "session_id").await?;
            let (mut expected, mut difference) = (Decimal::ZERO, Decimal::ZERO);
            if manager && !shift.is_empty() {
                session_env(&shift, tx, true).await?;
                expected = crate::finance::expected_cash(&shift.sudo(true), tx).await?;
                difference = counted[i] - expected;
            }
            out.set(i, CloseWizard::EXPECTED, expected)?;
            out.set(i, CloseWizard::DIFFERENCE, difference)?;
        }
        Ok(())
    }

    #[method]
    #[rpc(effect=write)]
    async fn action_confirm(this: &RecordSet<CloseWizard>, tx: &mut Transaction) -> Result<Value> {
        let w = writable(tx, this.as_records()).await?;
        let counted = amount(w.cell(tx, "counted").await?)?;
        let note = note(&w, tx, "note").await?;
        w.related(tx, "session_id")
            .await?
            .call::<_, ()>(tx, "close_v1", (counted.to_string(), note))
            .await?;
        w.unlink(tx).await?;
        Ok(done(
            "Register closed",
            "The cash count and closing entry have been recorded.",
        ))
    }
}

fn cash_delta(direction: &str, value: Decimal) -> Result<Decimal> {
    if value <= Decimal::ZERO {
        return Err(invalid("Enter a positive cash amount."));
    }
    match direction {
        "in" => Ok(value),
        "out" => Ok(-value),
        _ => Err(invalid("Choose Cash in or Cash out.")),
    }
}

#[methods(CashWizard, addon = "point_of_sale")]
impl CashWizard {
    #[method]
    #[rpc(effect=write)]
    async fn action_confirm(this: &RecordSet<CashWizard>, tx: &mut Transaction) -> Result<Value> {
        let w = writable(tx, this.as_records()).await?;
        let reason = text(w.cell(tx, "reason").await?)?;
        let direction = text(w.cell(tx, "direction").await?)?;
        let delta = cash_delta(&direction, amount(w.cell(tx, "amount").await?)?)?;
        w.related(tx, "session_id")
            .await?
            .call::<_, i64>(tx, "cash_movement_v1", (reason, delta.to_string()))
            .await?;
        w.unlink(tx).await?;
        Ok(done(
            "Cash movement recorded",
            "The register cash balance has been updated.",
        ))
    }
}

pub(crate) async fn open_shift(order: &Records, tx: &mut Transaction) -> Result<Option<i64>> {
    let origin = order.related(tx, "session_id").await?;
    let config = relation(origin.cell(tx, "config_id").await?)?;
    let found = order
        .env()
        .records("pos.session")?
        .search(
            tx,
            &(Domain::field("config_id")?.eq(config) & Domain::field("state")?.eq("open")),
        )
        .await?;
    match found.ids().as_slice() {
        [] => Ok(None),
        [id] => Ok(Some(*id)),
        _ => Err(Error::invariant(
            "Several sessions are open on this register.",
        )),
    }
}

#[methods(PosOrder, addon = "point_of_sale")]
impl PosOrder {
    #[method]
    #[rpc(effect=read)]
    async fn action_review_wizard(
        this: &RecordSet<PosOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let receipt = this.as_records();
        scope(receipt, tx, true).await?;
        if state(receipt, tx).await? != "review" {
            return Err(invalid("Choose a receipt awaiting late settlement."));
        }
        let origin = receipt.related(tx, "session_id").await?;
        let mut context = json!({
            "default_order_id": receipt.int()?,
            "default_config_id": relation(origin.cell(tx, "config_id").await?)?,
        });
        if let Some(id) = open_shift(receipt, tx).await? {
            context["default_session_id"] = json!(id);
        }
        Ok(dialog(
            "pos.review.wizard",
            "Accept late receipt",
            context,
            None,
        ))
    }

    #[method]
    #[rpc(effect=read)]
    async fn action_invoice_wizard(
        this: &RecordSet<PosOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let receipt = this.as_records();
        scope(receipt, tx, false).await?;
        if state(receipt, tx).await? != "paid" || !receipt.cell(tx, "invoice_id").await?.is_null() {
            return Err(invalid("Choose a paid receipt without an invoice."));
        }
        let mut context = json!({
            "default_order_id": receipt.int()?,
            "default_company_id": relation(receipt.cell(tx, "company_id").await?)?,
        });
        if let Cell::Id(id) = receipt.cell(tx, "partner_id").await? {
            context["default_partner_id"] = json!(id);
        }
        Ok(dialog(
            "pos.invoice.wizard",
            "Create customer invoice",
            context,
            None,
        ))
    }

    #[method]
    #[rpc(effect=write)]
    async fn action_return_wizard(
        this: &RecordSet<PosOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let source = this.as_records();
        let env = crate::operations::return_env(source, tx).await?;
        let order = source.with_env(env.clone());
        if state(&order, tx).await? != "paid" {
            return Err(invalid("Choose a paid receipt to return."));
        }
        let mut available = Vec::new();
        for line in order.related(tx, "line_ids").await?.iter() {
            let remaining = amount(line.cell(tx, "qty").await?)?
                - amount(line.cell(tx, "returned_qty").await?)?;
            if remaining > Decimal::ZERO {
                available.push((line.int()?, remaining));
            }
        }
        if available.is_empty() {
            return Err(invalid(
                "All quantities on this receipt have already been returned.",
            ));
        }
        let mut vals = RawVals::new().set_cell("order_id", Cell::Id(order.int()?));
        let default_session =
            if env.su() || tx.has_group(&env, "point_of_sale.group_manager").await? {
                open_shift(&order, tx).await?
            } else {
                let company = relation(order.cell(tx, "company_id").await?)?;
                let mine = env
                    .records("pos.session")?
                    .search(
                        tx,
                        &(Domain::field("company_id")?.eq(company)
                            & Domain::field("cashier_id")?.eq(env.uid())
                            & Domain::field("state")?.eq("open")),
                    )
                    .await?;
                match mine.ids().as_slice() {
                    [one] => Some(*one),
                    _ => None,
                }
            };
        if let Some(id) = default_session {
            vals.insert("session_id".into(), Cell::Id(id));
        }
        let wizard = env
            .records("pos.return.wizard")?
            .create(tx, vec![vals])
            .await?;
        let wizard_id = wizard.int()?;
        let lines = available
            .into_iter()
            .map(|(id, remain)| {
                RawVals::new()
                    .set_cell("wizard_id", Cell::Id(wizard_id))
                    .set_cell("line_id", Cell::Id(id))
                    .set_cell("available_qty", Cell::Decimal(remain))
            })
            .collect();
        env.records("pos.return.wizard.line")?
            .create(tx, lines)
            .await?;
        Ok(dialog(
            "pos.return.wizard",
            "Return receipt items",
            json!({}),
            Some(wizard_id),
        ))
    }
}

#[methods(InvoiceWizard, addon = "point_of_sale")]
impl InvoiceWizard {
    #[method]
    #[rpc(effect=write)]
    async fn action_confirm(
        this: &RecordSet<InvoiceWizard>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let w = writable(tx, this.as_records()).await?;
        let partner = relation(w.cell(tx, "partner_id").await?)?;
        let issued: Value = w
            .related(tx, "order_id")
            .await?
            .call(tx, "create_invoice_v1", (partner,))
            .await?;
        let Value::Json(issued) = issued else {
            return Err(Error::invariant("Missing issued invoice."));
        };
        w.unlink(tx).await?;
        Ok(done(
            "Invoice created",
            &format!(
                "{} is linked to the receipt. Closing the shift settles it.",
                issued["invoice"].as_str().unwrap_or("The invoice")
            ),
        ))
    }
}

#[methods(ReviewWizard, addon = "point_of_sale")]
impl ReviewWizard {
    #[method]
    #[rpc(effect=write)]
    async fn action_confirm(this: &RecordSet<ReviewWizard>, tx: &mut Transaction) -> Result<Value> {
        let w = writable(tx, this.as_records()).await?;
        let session = relation(w.cell(tx, "session_id").await?)?;
        w.related(tx, "order_id")
            .await?
            .call::<_, Value>(tx, "accept_late_v1", (session,))
            .await?;
        w.unlink(tx).await?;
        Ok(done(
            "Receipt settled",
            "The accepted receipt is recorded against the selected register session.",
        ))
    }
}

fn requested_qty(qty: Decimal, available: Decimal) -> Result<bool> {
    if qty < Decimal::ZERO || qty > available {
        return Err(invalid(
            "Return quantities must be within the available quantity on each item.",
        ));
    }
    Ok(qty > Decimal::ZERO)
}

#[methods(ReturnWizard, addon = "point_of_sale")]
impl ReturnWizard {
    #[method]
    #[rpc(effect=write)]
    async fn action_confirm(this: &RecordSet<ReturnWizard>, tx: &mut Transaction) -> Result<Value> {
        let w = writable(tx, this.as_records()).await?;
        let source = w.related(tx, "order_id").await?;
        let mut lines = Vec::new();
        for row in w.related(tx, "line_ids").await?.iter() {
            let qty = amount(row.cell(tx, "qty").await?)?;
            if requested_qty(qty, amount(row.cell(tx, "available_qty").await?)?)? {
                lines.push(json!({"line_id": relation(row.cell(tx,"line_id").await?)?, "qty": qty.to_string()}));
            }
        }
        if lines.is_empty() {
            return Err(invalid(
                "Enter a return quantity for at least one original item.",
            ));
        }
        let mut payload = json!({
            "key": format!("return-wizard-{}", w.int()?),
            "session_id": relation(w.cell(tx, "session_id").await?)?,
            "reason": text(w.cell(tx, "reason").await?)?,
            "lines": lines, "payments": [],
        });
        match text(w.cell(tx, "payout").await?)?.as_str() {
            "voucher" => payload["issue_voucher"] = json!(true),
            "tender" => {
                payload["refund_method_id"] = json!(relation(w.cell(tx, "method_id").await?)?)
            }
            _ => return Err(invalid("Select a refund destination.")),
        }
        let _: Value = source.call(tx, "refund_v1", (payload.to_string(),)).await?;
        w.unlink(tx).await?;
        Ok(done(
            "Return recorded",
            "The refund receipt is linked to the original sale.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cash_direction_owns_the_sign() {
        assert_eq!(cash_delta("in", Decimal::ONE).unwrap(), Decimal::ONE);
        assert_eq!(cash_delta("out", Decimal::ONE).unwrap(), -Decimal::ONE);
        assert!(cash_delta("out", -Decimal::ONE).is_err());
        assert!(cash_delta("other", Decimal::ONE).is_err());
        assert!(cash_delta("in", Decimal::ZERO).is_err());
    }
    #[test]
    fn partial_returns_start_unselected_and_never_exceed_available_quantity() {
        assert!(!requested_qty(Decimal::ZERO, Decimal::ONE).unwrap());
        assert!(requested_qty(Decimal::new(1, 1), Decimal::ONE).unwrap());
        assert!(requested_qty(Decimal::TWO, Decimal::ONE).is_err());
        assert!(requested_qty(-Decimal::ONE, Decimal::ONE).is_err());
    }
}
