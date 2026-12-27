// SPDX-License-Identifier: MIT OR Apache-2.0
//! Bill approved time at the contract hourly rate.
erp_sdk::addon!(
    name = "sale_timesheet",
    depends = ["base", "hr_timesheet", "sale"]
);
mod history_delivery;
mod release;
use erp_sdk::{ErrorKind, Operation, prelude::*, serde_json::json};
use std::collections::{BTreeMap, BTreeSet};

erp_sdk::model_ref!(Entry = "hr.timesheet.entry");
erp_sdk::model_ref!(SaleLine = "sale.order.line");
erp_sdk::model_ref!(Project = "project.project");
const SALES: &str = "sales_team.group_sale_salesman";

#[model(name="sale.timesheet.contract",description="Timesheet Billing Contract",rec_name="project_id",company_access=direct(field="company_id",branch="exact",empty="deny"),
constraints=[("_project","UNIQUE(company_id,project_id)","Choose one hourly contract per project and company.")])]
pub struct Contract {
    #[field(many2one, comodel = "res.company", required, ondelete = "restrict")]
    pub company_id: Option<RecId>,
    #[field(many2one, comodel = "project.project", required, ondelete = "restrict")]
    pub project_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "sale.order.line",
        required,
        ondelete = "restrict",
        string = "Contract hourly rate"
    )]
    pub rate_line_id: Option<RecId>,
    #[field(
        float,
        digits = "Product Unit",
        compute = "_hours",
        compute_sudo = false,
        string = "Sold hours"
    )]
    pub sold_hours: Decimal,
    /// Hours of every entry billed at this rate, less the released corrections.
    #[field(
        float,
        digits = "Product Unit",
        compute = "_hours",
        compute_sudo = false,
        string = "Released hours"
    )]
    pub released_hours: Decimal,
    /// Negative when more hours were released than sold.
    #[field(
        float,
        digits = "Product Unit",
        compute = "_hours",
        compute_sudo = false,
        string = "Remaining hours"
    )]
    pub remaining_hours: Decimal,
}
#[extend(Project, addon = "sale_timesheet")]
pub struct ProjectContracts {
    #[field(
        one2many,
        comodel = "sale.timesheet.contract",
        inverse_name = "project_id",
        readonly,
        copy = false,
        groups = "sales_team.group_sale_salesman"
    )]
    pub hourly_contract_ids: Vec<RecId>,
}
#[model(name="sale.timesheet.release",description="Billable Time Released to Sales",rec_name="entry_id", company_access=parent(edge="sale_line_id"),
constraints=[("_entry","UNIQUE(entry_id)","These hours have already been released."),("_sale","UNIQUE(sale_line_id)","A sales line already covers this time entry.")])]
pub struct Release {
    #[field(
        many2one,
        comodel = "hr.timesheet.entry",
        required,
        ondelete = "restrict"
    )]
    pub entry_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "sale.order.line",
        required,
        ondelete = "restrict",
        string = "Generated sales line"
    )]
    pub sale_line_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "sale.order.line",
        required,
        ondelete = "restrict",
        index = true,
        string = "Original contract rate"
    )]
    pub rate_line_id: Option<RecId>,
}

#[extend(Entry, addon = "sale_timesheet")]
pub struct BillableTime {
    #[field(
        one2many,
        comodel = "sale.timesheet.release",
        inverse_name = "entry_id",
        readonly = true,
        groups = "sales_team.group_sale_salesman"
    )]
    pub release_ids: Vec<RecId>,
    /// The order that bills these hours, for a list where the release itself is only a count.
    #[field(
        many2one,
        comodel = "sale.order",
        compute = "_released_order",
        compute_sudo = false,
        groups = "sales_team.group_sale_salesman",
        string = "Released to"
    )]
    pub released_order_id: Option<RecId>,
}

/// Check that the line sells hours to the project's customer. `project` comes with the rights to
/// read it: a seller who releases hours may have none of their own.
async fn hourly_rate(
    tx: &mut Transaction,
    project: &Records,
    line: &Records,
    c: i64,
) -> Result<Records> {
    line.check_access(tx, Operation::Read).await?;
    let order = line.related(tx, "order_id").await?;
    order.check_access(tx, Operation::Read).await?;
    let project_customer = project.related(tx, "partner_id").await?;
    let sold = order.related(tx, "partner_id").await?;
    if project_customer.is_empty()
        || project_customer
            .related(tx, "commercial_partner_id")
            .await?
            .ids()
            != sold.related(tx, "commercial_partner_id").await?.ids()
    {
        return Err(Error::validation(
            "The sales order and project must belong to the same customer.",
        ));
    }
    let hours=tx.query("SELECT res_id::bigint FROM ir_model_data WHERE module='uom' AND name='product_uom_hour' AND model='uom.uom'",&[]).await?;
    let hour: i64 = hours
        .first()
        .ok_or_else(|| Error::invariant("The Hours unit is missing."))?
        .try_get(0)
        .map_err(|_| Error::invariant("Invalid Hours reference."))?;
    let product = line.related(tx, "product_id").await?;
    let template = product.related(tx, "product_tmpl_id").await?;
    if let Cell::Id(owned) = project.cell(tx, "company_id").await?
        && owned != c
    {
        return Err(Error::validation(
            "Choose a project in the current company.",
        ));
    }
    if order.cell(tx, "company_id").await? != Cell::Id(c)
        || order.cell(tx, "state").await? != Cell::Str("sale".into())
        || line.cell(tx, "product_uom_id").await? != Cell::Id(hour)
        || line.cell(tx, "invoice_policy").await? != Cell::Str("delivery".into())
        || template.is_empty()
        || template.cell(tx, "type").await? != Cell::Str("service".into())
    {
        return Err(Error::validation(
            "Choose a confirmed order line in this company for a service sold in Hours and invoiced on delivered quantities.",
        ));
    }
    Ok(order)
}

#[methods(Contract, addon = "sale_timesheet")]
impl Contract {
    #[constrains("company_id", "project_id", "rate_line_id")]
    async fn _hourly_contract(this: &RecordSet<Contract>, tx: &mut Transaction) -> Result<()> {
        for contract in this.as_records().iter() {
            let p = contract.related(tx, "project_id").await?;
            p.check_access(tx, Operation::Read).await?;
            let l = contract.related(tx, "rate_line_id").await?;
            let c = contract.related(tx, "company_id").await?.int()?;
            hourly_rate(tx, &p, &l, c).await?;
        }
        Ok(())
    }

    #[compute(depends = ["rate_line_id"])]
    async fn _hours(
        this: &RecordSet<Contract>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Contract>,
    ) -> Result<()> {
        tx.flush().await?;
        for (index, contract) in this.as_records().iter().enumerate() {
            let line = contract.related(tx, "rate_line_id").await?;
            let (mut sold, mut released) = (Decimal::ZERO, Decimal::ZERO);
            if let Some(id) = line.ids().first() {
                let Cell::Decimal(ordered) = line.cell(tx, "product_uom_qty").await? else {
                    return Err(Error::invariant("The contract line has no quantity."));
                };
                sold = ordered;
                released = tx
                    .query(
                        "SELECT COALESCE(SUM(l.qty_delivered),0)::numeric
                         FROM sale_timesheet_release r JOIN sale_order_line l ON l.id=r.sale_line_id
                         WHERE r.rate_line_id=$1",
                        &[id],
                    )
                    .await?[0]
                    .try_get(0)
                    .map_err(|_| Error::db("Reading released hours failed."))?;
            }
            out.set(index, Contract::SOLD_HOURS, sold)?;
            out.set(index, Contract::RELEASED_HOURS, released)?;
            out.set(index, Contract::REMAINING_HOURS, sold - released)?;
        }
        Ok(())
    }
}
fn open_orders(orders: &BTreeSet<i64>) -> Value {
    Value::Json(Arc::new(match orders.first() {
        Some(id) if orders.len() == 1 => {
            json!({"type":"ir.actions.act_window","res_model":"sale.order","name":"Sales order","views":[[false,"form"]],"res_id":id,"target":"current"})
        }
        _ => {
            json!({"type":"ir.actions.act_window","res_model":"sale.order","name":"Sales orders","views":[[false,"list"],[false,"form"]],"domain":[["id","in",orders]],"target":"current"})
        }
    }))
}

async fn seller(tx: &mut Transaction, env: &Env) -> Result<()> {
    if tx.has_group(env, SALES).await? {
        return Ok(());
    }
    Err(Error::access(
        "Sales access is required to release billable hours.",
    ))
}

#[methods(Entry, addon = "sale_timesheet")]
impl BillableTime {
    #[compute(depends = ["release_ids"], depends_context = ["uid", "allowed_company_ids"])]
    async fn _released_order(
        this: &RecordSet<Entry>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Entry>,
    ) -> Result<()> {
        let releases = this
            .env()
            .records("sale.timesheet.release")?
            .search(tx, &Domain::field("entry_id")?.in_(this.ids()))
            .await?;
        let mut orders = BTreeMap::new();
        for release in releases.iter() {
            let line = release.related(tx, "sale_line_id").await?;
            let order = line.related(tx, "order_id").await?;
            orders.insert(
                release.related(tx, "entry_id").await?.int()?,
                order.rec_ids().first().copied(),
            );
        }
        for (index, id) in this.as_records().rec_ids().iter().enumerate() {
            let order = orders.get(&id.get()).copied().flatten();
            out.set(index, BillableTime::RELEASED_ORDER_ID, order)?;
        }
        Ok(())
    }

    /// Release the selected entries, each original before its corrections, all or none.
    #[method]
    #[rpc(effect=write)]
    async fn action_release_hours(this: &RecordSet<Entry>, tx: &mut Transaction) -> Result<Value> {
        tx.savepoint(async |tx| {
            let entries = this.as_records();
            seller(tx, entries.env()).await?;
            let corrected = entries.cells(tx, "correction_id").await?;
            let queue: BTreeSet<(bool, i64)> = corrected
                .iter()
                .map(|original| *original != Cell::Null)
                .zip(entries.ids())
                .collect();
            // shortcut: one request bills the selection, a queued job when months of hours need more.
            if queue.is_empty() || queue.len() > 256 {
                return Err(Error::user("Select 1 to 256 time entries to release."));
            }
            let mut orders = BTreeSet::new();
            for (_, id) in &queue {
                let entry = entries.browse([*id])?;
                match release::release(tx, &entry).await {
                    Ok(order) => orders.insert(order),
                    // Other kinds of errors are for the retry of the whole request.
                    Err(error)
                        if queue.len() > 1
                            && matches!(
                                error.kind(),
                                ErrorKind::UserError | ErrorKind::Validation | ErrorKind::Access
                            ) =>
                    {
                        let name = match entry.cell(tx, "name").await? {
                            Cell::Str(name) => name,
                            _ => "Time entry".into(),
                        };
                        return Err(Error::new(
                            error.kind(),
                            format!("{name} (TS-{id}): {}", error.message()),
                        ));
                    }
                    Err(error) => return Err(error),
                };
            }
            Ok(open_orders(&orders))
        })
        .await
    }

    /// Take released hours back while they are not invoiced.
    #[method]
    #[rpc(effect=write)]
    async fn action_withdraw_hours(this: &RecordSet<Entry>, tx: &mut Transaction) -> Result<()> {
        tx.savepoint(async |tx| {
            let entry = this.ensure_one()?.as_records();
            seller(tx, entry.env()).await?;
            release::withdraw(tx, entry).await
        })
        .await
    }
}

#[extend(SaleLine, addon = "sale_timesheet")]
pub struct ReleasedLine {
    #[field(
        one2many,
        comodel = "sale.timesheet.release",
        inverse_name = "sale_line_id",
        readonly = true,
        groups = "sales_team.group_sale_salesman"
    )]
    pub timesheet_release_ids: Vec<RecId>,
}
#[methods(SaleLine, addon = "sale_timesheet")]
impl ReleasedLine {
    #[method(override)]
    async fn write(
        this: &RecordSet<SaleLine>,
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
            "qty_delivered_method",
            "price_unit",
            "discount",
            "tax_ids",
            "analytic_distribution",
            "analytic_account_id",
            "timesheet_release_ids",
            "historical_delivery_ids",
        ]
        .iter()
        .any(|f| vals.contains(f) || vals.iter_commands().any(|(name, _)| name == *f))
        {
            this.as_records().check_access(tx, Operation::Write).await?;
            this.as_records().lock_for_update(tx, true).await?;
            if !tx.query(
                "SELECT 1 FROM sale_timesheet_history_delivery WHERE sale_line_id=ANY($1::bigint[]) LIMIT 1",
                &[&this.ids()],
            ).await?.is_empty() {
                return Err(Error::validation("The original line of a historical timesheet delivery is immutable."));
            }
            if !tx.query("SELECT 1 FROM sale_timesheet_release WHERE sale_line_id=ANY($1::bigint[]) LIMIT 1",&[&this.ids()]).await?.is_empty(){return Err(Error::user("Use a linked timesheet correction to change released hours."));}
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
}
