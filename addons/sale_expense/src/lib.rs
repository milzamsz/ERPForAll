// SPDX-License-Identifier: MIT OR Apache-2.0
//! Bill approved project expenses through Sales.
erp_sdk::addon!(
    name = "sale_expense",
    depends = ["base", "hr_expense", "sale"]
);
use erp_addon_sale::order_ops::{swap_lock, take_back};
use erp_sdk::{
    Operation, ValueMap,
    money::{Increment, RoundingMode},
    prelude::*,
};
erp_sdk::model_ref!(Expense = "hr.expense");
erp_sdk::model_ref!(OrderLine = "sale.order.line");

#[extend(Expense, addon = "sale_expense")]
pub struct Rebilling {
    #[field(
        one2many,
        comodel = "sale.expense.charge",
        inverse_name = "expense_id",
        readonly,
        copy = false,
        string = "Customer charges"
    )]
    pub charge_ids: Vec<RecId>,
}
#[model(name="sale.expense.charge",description="Billable expense",company_access=direct(field="company_id",branch="exact",empty="deny"),check_company_auto=true,constraints=[("_one_claim","UNIQUE(expense_id)","This expense already has a customer charge.")])]
pub struct Charge {
    #[field(char, required, string = "Invoice description")]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "hr.expense",
        ondelete = "restrict",
        required,
        readonly
    )]
    pub expense_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required,
        readonly
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.partner",
        ondelete = "restrict",
        required,
        readonly,
        check_company,
        string = "Project customer"
    )]
    pub customer_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "project.project",
        ondelete = "restrict",
        required,
        readonly,
        check_company
    )]
    pub project_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        string = "Cost currency"
    )]
    pub currency_id: Option<RecId>,
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly,
        string = "Net cost"
    )]
    pub cost: Decimal,
    #[field(
        many2one,
        comodel = "sale.order",
        ondelete = "restrict",
        check_company,
        string = "Confirmed order"
    )]
    pub order_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "restrict",
        check_company,
        string = "Rebilling service"
    )]
    pub product_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "sale.order.line",
        ondelete = "restrict",
        readonly,
        copy = false,
        string = "Customer charge line"
    )]
    pub sale_line_id: Option<RecId>,
}
#[derive(Default)]
struct Publishing(bool);

fn form(model: &str, id: i64) -> Value {
    Value::Map(
        ValueMap::from([
            ("type".into(), Value::str("ir.actions.act_window")),
            ("res_model".into(), Value::str(model)),
            ("res_id".into(), Value::Int(id)),
            (
                "views".into(),
                Value::list([Value::list([Value::False, Value::str("form")])]),
            ),
        ])
        .into(),
    )
}
async fn existing(tx: &mut Transaction, r: &Records) -> Result<Records> {
    r.env()
        .sudo(true)
        .records("sale.expense.charge")?
        .search_with(
            tx,
            &Domain::field("expense_id")?.eq(r.int()?),
            &SearchOptions::default().limit(1),
        )
        .await
}
#[methods(Expense, addon = "sale_expense")]
impl Rebilling {
    /// The claimant can still add the project; after posting nobody can.
    #[method(override)]
    async fn action_submit(
        this: &RecordSet<Expense>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let r = this.as_records().ensure_one()?;
        r.check_access(tx, Operation::Write).await?;
        r.lock_for_update(tx, true).await?;
        if r.cell(tx, "state").await? == Cell::Str("draft".into())
            && r.cell(tx, "billable").await? == Cell::Bool(true)
            && r.cell(tx, "project_id").await? == Cell::Null
        {
            return Err(Error::user(
                "Choose the customer project, or clear Bill customer, before submitting.",
            ));
        }
        sup.call(tx, r, ()).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_release_to_sales(
        this: &RecordSet<Expense>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let r = this.as_records().ensure_one()?;
        r.check_access(tx, Operation::Write).await?;
        if !this.env().su()
            && !tx
                .has_group(this.env(), "account.group_account_user")
                .await?
        {
            return Err(Error::access("Finance releases posted costs to Sales."));
        }
        r.lock_for_update(tx, true).await?;
        if r.cell(tx, "state").await? != Cell::Str("posted".into())
            || r.cell(tx, "billable").await? != Cell::Bool(true)
        {
            return Err(Error::user(
                "Post a billable project expense before releasing it.",
            ));
        }
        let charge = existing(tx, r).await?;
        if !charge.is_empty() {
            return Ok(form("sale.expense.charge", charge.int()?));
        }
        // The accountant bills a project that only its followers may open.
        let elevated = r.env().without_default_overrides().sudo(true);
        let project = r
            .with_env(elevated.clone())
            .related(tx, "project_id")
            .await?;
        if project.is_empty() {
            return Err(Error::user(
                "This expense has no customer project. Reverse it and enter a new claim with the project to bill the customer.",
            ));
        }
        let customer = project.related(tx, "partner_id").await?;
        if customer.is_empty() {
            return Err(Error::user("Set the project customer before rebilling."));
        }
        let vals = RawVals::new()
            .set_cell("name", r.cell(tx, "name").await?)
            .set_cell("expense_id", Cell::Id(r.int()?))
            .set_cell("company_id", r.cell(tx, "company_id").await?)
            .set_cell("project_id", Cell::Id(project.int()?))
            .set_cell("customer_id", Cell::Id(customer.int()?))
            .set_cell("cost", r.cell(tx, "booked_cost").await?);
        let target = elevated.records("sale.expense.charge")?;
        tx.extension::<Publishing>().0 = true;
        let created = target.create(tx, vec![vals]).await;
        tx.extension::<Publishing>().0 = false;
        Ok(form("sale.expense.charge", created?.int()?))
    }
    #[method(override)]
    async fn action_reverse(
        this: &RecordSet<Expense>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<Value> {
        let r = this.as_records().ensure_one()?;
        r.check_access(tx, Operation::Write).await?;
        r.lock_for_update(tx, true).await?;
        let charge = existing(tx, r).await?;
        if !charge.is_empty() {
            return Err(Error::user(
                "Withdraw the customer charge in Sales before reversing this expense.",
            ));
        }
        sup.call(tx, r, ()).await
    }
}
#[methods(Charge, addon = "sale_expense")]
impl Charge {
    #[method(override)]
    async fn create(
        this: &RecordSet<Charge>,
        tx: &mut Transaction,
        rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if !tx.extension::<Publishing>().0 {
            return Err(Error::access(
                "Release a posted expense from Finance to create a customer charge.",
            ));
        }
        sup.call(tx, this.as_records(), (rows,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Charge>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !tx.extension::<Publishing>().0 {
            if !vals
                .iter()
                .all(|(k, _)| matches!(k, "name" | "order_id" | "product_id"))
                || vals.iter_commands().next().is_some()
            {
                return Err(Error::access(
                    "Finance fixes the source, company and actual cost.",
                ));
            }
            for r in this.as_records().iter() {
                r.check_access(tx, Operation::Write).await?;
                r.lock_for_update(tx, true).await?;
                if !r.related(tx, "sale_line_id").await?.is_empty() {
                    return Err(Error::user(
                        "This expense is already on its order. Withdraw the charge, then Finance can release it again for another order or service.",
                    ));
                }
                if let Some(Cell::Id(id)) = vals.get("order_id") {
                    r.env()
                        .records("sale.order")?
                        .browse([*id])?
                        .check_access(tx, Operation::Write)
                        .await?;
                }
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_add_to_order(this: &RecordSet<Charge>, tx: &mut Transaction) -> Result<Value> {
        tx.savepoint(async |tx| {
            let line = sale_line(tx, this.as_records()).await?;
            Ok(form(
                "sale.order",
                line.related(tx, "order_id").await?.int()?,
            ))
        })
        .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_invoice(this: &RecordSet<Charge>, tx: &mut Transaction) -> Result<Value> {
        tx.savepoint(async |tx| {
            let line = sale_line(tx, this.as_records()).await?;
            tx.flush().await?;
            let rows=tx.query("SELECT m.id::bigint FROM sale_invoice_item i
                JOIN account_move_line l ON l.id=i.invoice_item_id JOIN account_move m ON m.id=l.move_id
                WHERE i.sale_line_id=$1 AND m.state <> 'cancel' AND m.move_type IN ('out_invoice','out_refund')
                ORDER BY m.id LIMIT 1",&[&line.int()?]).await?;
            if let Some(row)=rows.first(){
                let id:i64=row.try_get(0).map_err(|err| Error::db(format!("Could not read expense billing reference: {err}")))?;
                this.env().records("account.move")?.browse([id])?.check_access(tx,Operation::Read).await?;
                return Ok(form("account.move",id));
            }
            line.related(tx, "order_id")
                .await?
                .call(tx, "action_create_draft_invoice", ())
                .await
        })
        .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_withdraw(this: &RecordSet<Charge>, tx: &mut Transaction) -> Result<Value> {
        tx.savepoint(async |tx| withdraw(tx, this.as_records()).await)
            .await
    }
}
async fn withdraw(tx: &mut Transaction, record: &Records) -> Result<Value> {
    let r = record.ensure_one()?;
    r.check_access(tx, Operation::Write).await?;
    r.lock_for_update(tx, true).await?;
    let line = r.related(tx, "sale_line_id").await?;
    if !line.is_empty() {
        line.check_access(tx, Operation::Write).await?;
        let order = line.related(tx, "order_id").await?;
        order.check_access(tx, Operation::Write).await?;
        order.lock_for_update(tx, true).await?;
        line.lock_for_update(tx, true).await?;
        tx.flush().await?;
        // A draft can still be posted. A price correction takes back an amount without its unit.
        let billed = tx
            .query(
                "SELECT 1 FROM (
                   SELECT m.state, i.quantity, i.price_subtotal,
                          CASE m.move_type WHEN 'out_refund' THEN -1 ELSE 1 END AS sign
                     FROM sale_invoice_item k JOIN account_move_line i ON i.id=k.invoice_item_id
                     JOIN account_move m ON m.id=i.move_id
                    WHERE k.sale_line_id=$1 AND m.state<>'cancel') item
                 HAVING bool_or(state='draft') OR sum(sign*quantity)<>0 OR sum(sign*price_subtotal)<>0",
                &[&line.int()?],
            )
            .await?;
        if !billed.is_empty() {
            return Err(Error::user(
                "This charge is still on a customer invoice. Cancel or delete the draft, or post a credit note for the full charge, then withdraw it.",
            ));
        }
        tx.extension::<Publishing>().0 = true;
        let detached = r
            .with_env(r.env().sudo(true))
            .write(tx, RawVals::new().set_cell("sale_line_id", Cell::Null))
            .await;
        tx.extension::<Publishing>().0 = false;
        detached?;
        tx.flush().await?;
        take_back(tx, &line).await?;
    }
    r.with_env(r.env().sudo(true)).unlink(tx).await?;
    Ok(Value::Map(
        ValueMap::from([("type".into(), Value::str("ir.actions.act_window_close"))]).into(),
    ))
}
async fn sale_line(tx: &mut Transaction, charge: &Records) -> Result<Records> {
    charge
        .ensure_one()?
        .check_access(tx, Operation::Write)
        .await?;
    charge.lock_for_update(tx, true).await?;
    let order = charge.related(tx, "order_id").await?;
    if order.is_empty() {
        return Err(Error::user("Choose a confirmed sales order."));
    }
    order.check_access(tx, Operation::Write).await?;
    order.lock_for_update(tx, true).await?;
    let existing = charge.related(tx, "sale_line_id").await?;
    if !existing.is_empty() {
        return Ok(existing);
    }
    if order.cell(tx, "state").await? != Cell::Str("sale".into())
        || order.cell(tx, "invoicing_closed").await? == Cell::Bool(true)
    {
        return Err(Error::validation(
            "Choose a confirmed order open for invoicing.",
        ));
    }
    let customer = charge
        .related(tx, "customer_id")
        .await?
        .related(tx, "commercial_partner_id")
        .await?;
    let recipient = order
        .related(tx, "partner_id")
        .await?
        .related(tx, "commercial_partner_id")
        .await?;
    if customer.is_empty()
        || customer.ids() != recipient.ids()
        || order.cell(tx, "company_id").await? != charge.cell(tx, "company_id").await?
    {
        return Err(Error::validation(
            "The sales order must belong to the project's customer and expense company.",
        ));
    }
    let product = charge.related(tx, "product_id").await?;
    if product.is_empty()
        || product.cell(tx, "type").await? != Cell::Str("service".into())
        || product.cell(tx, "active").await? != Cell::Bool(true)
    {
        return Err(Error::validation(
            "Choose a sellable service for rebilling.",
        ));
    }
    let env = charge.env().with_context_replaced(
        erp_sdk::Context::new().with_company_id(charge.related(tx, "company_id").await?.int()?),
    );
    let currency = order.related(tx, "currency_id").await?;
    let from = charge.related(tx, "currency_id").await?;
    let company = charge.related(tx, "company_id").await?;
    let Cell::Decimal(cost) = charge.cell(tx, "cost").await? else {
        return Err(Error::invariant("Missing expense cost."));
    };
    let claim = charge
        .with_env(charge.env().sudo(true))
        .related(tx, "expense_id")
        .await?;
    if claim.cell(tx, "state").await? != Cell::Str("posted".into()) {
        return Err(Error::user("The source expense is no longer posted."));
    }
    let Cell::Date(date) = claim.cell(tx, "date").await? else {
        return Err(Error::invariant("Missing expense date."));
    };
    let (price, _): (Decimal, String) = from
        .call(
            tx,
            "_convert_with_factor",
            (
                currency.ensure_one()?.rec_ids()[0],
                company.ensure_one()?.rec_ids()[0],
                date,
                cost,
            ),
        )
        .await?;
    let analytics: RawVals = claim.call(tx, "_billing_analytics", ()).await?;
    let vals = analytics
        .set_cell("order_id", Cell::Id(order.int()?))
        .set_cell("product_id", Cell::Id(product.int()?))
        .set_cell("name", charge.cell(tx, "name").await?)
        .set_cell("product_uom_id", product.cell(tx, "uom_id").await?)
        .set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE))
        .set_cell("qty_delivered", Cell::Decimal(Decimal::ONE))
        .set_cell("price_unit", Cell::Decimal(price))
        .set_cell("discount", Cell::Decimal(Decimal::ZERO));
    let locked = swap_lock(tx, &order, false).await?;
    let line = env
        .records("sale.order.line")?
        .create(tx, vec![vals])
        .await?;
    bill_net(tx, &line, price, &currency).await?;
    swap_lock(tx, &order, locked).await?;
    tx.extension::<Publishing>().0 = true;
    let saved = charge
        .with_env(env.sudo(true))
        .write(
            tx,
            RawVals::new().set_cell("sale_line_id", Cell::Id(line.int()?)),
        )
        .await;
    tx.extension::<Publishing>().0 = false;
    saved?;
    Ok(line)
}
/// The cost is net. A service whose sales tax is included in its price needs the price that leaves
/// exactly this cost before tax.
async fn bill_net(
    tx: &mut Transaction,
    line: &Records,
    cost: Decimal,
    currency: &Records,
) -> Result<()> {
    let Cell::Decimal(rounding) = currency.cell(tx, "rounding").await? else {
        return Err(Error::invariant("Missing currency rounding."));
    };
    let step = Increment::new(rounding)?;
    let mut price = cost;
    for _ in 0..8 {
        let Cell::Decimal(net) = line.cell(tx, "price_subtotal").await? else {
            return Err(Error::invariant("Missing order line subtotal."));
        };
        if net == cost {
            return Ok(());
        }
        if net <= Decimal::ZERO {
            break;
        }
        price = step.quantize(price * (cost / net), RoundingMode::HalfAwayFromZero)?;
        line.write(
            tx,
            RawVals::new().set_cell("price_unit", Cell::Decimal(price)),
        )
        .await?;
    }
    Err(Error::validation(
        "The sales tax in the price of this service leaves no price that bills the exact cost. Choose a service whose sales tax is not included in the price.",
    ))
}

#[extend(OrderLine, addon = "sale_expense")]
pub struct ExpenseOrderLine {
    #[field(
        one2many,
        comodel = "sale.expense.charge",
        inverse_name = "sale_line_id",
        readonly,
        copy = false,
        groups = "sales_team.group_sale_salesman",
        string = "Billable expenses"
    )]
    pub expense_charge_ids: Vec<RecId>,
}
#[methods(OrderLine, addon = "sale_expense")]
impl ExpenseOrderLine {
    #[method(override)]
    async fn write(
        this: &RecordSet<OrderLine>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if [
            "order_id",
            "product_id",
            "product_uom_id",
            "product_uom_qty",
            "qty_delivered",
            "price_unit",
            "discount",
            "analytic_distribution",
            "analytic_account_id",
            "expense_charge_ids",
        ]
        .iter()
        .any(|key| vals.contains(key) || vals.commands(key).is_some())
        {
            let lines = this.as_records();
            lines.check_access(tx, Operation::Write).await?;
            lines.lock_for_update(tx, true).await?;
            if !tx.query("SELECT 1 FROM sale_expense_charge WHERE sale_line_id=ANY($1::bigint[]) LIMIT 1",&[&lines.ids()]).await?.is_empty(){
                return Err(Error::user("Withdraw the released expense charge before changing its billing terms."));
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
}
