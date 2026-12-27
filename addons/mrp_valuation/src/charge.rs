// SPDX-License-Identifier: MIT OR Apache-2.0
//! Allocate posted WIP debits to the actual finished receipts. A posted GL source cannot be
//! consumed twice: the valuation engine reserves the debit atomically at independent approval.
use super::{Output, Production, arithmetic, budgets, db, run_all, share, today};
use erp_sdk::{Operation, prelude::*, serde_json::json};
use std::collections::BTreeMap;

erp_sdk::model_ref!(Adjustment = "stock.cost.adjustment");

#[model(name="mrp.cost.charge",description="Production conversion charge",rec_name="name",order="id desc",
    company_access=direct(field="company_id",branch="exact",empty="deny",parent="production_id"),
    constraints=[("_source","UNIQUE(production_id,book_id,source_line_id)","Allocate each source debit to the order once per book."),
    ("_amount","CHECK(amount>0)","A conversion charge must be positive.")])]
struct Charge {
    #[field(char, required)]
    name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "mrp.production",
        required,
        ondelete = "restrict",
        index = true
    )]
    production_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "production_id.company_id",
        store = true,
        readonly = true
    )]
    company_id: Option<RecId>,
    #[field(many2one, comodel = "mrp.workorder", ondelete = "restrict")]
    workorder_id: Option<RecId>,
    #[field(selection,selection=[("labor","Labor"),("machine","Machine"),("overhead","Overhead"),("vendor","Subcontracted service")],required,default="labor")]
    cost_element: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "stock.posting.book",
        required,
        ondelete = "restrict"
    )]
    book_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move.line",
        required,
        ondelete = "restrict",
        string = "Posted WIP debit"
    )]
    source_line_id: Option<RecId>,
    #[field(date, required)]
    date: Option<Date>,
    #[field(float, digits = 0, required)]
    amount: Decimal,
    #[field(
        one2many,
        comodel = "stock.cost.adjustment",
        inverse_name = "mrp_charge_id",
        readonly = true,
        string = "Receipt allocations"
    )]
    adjustment_ids: Vec<RecId>,
    #[field(
        selection,
        selection=[("open","To allocate"),("draft","Draft"),("submitted","Awaiting approval"),("posted","Posted")],
        compute = "_compute_allocation_state",
        compute_sudo = false,
        string = "Allocation"
    )]
    allocation_state: Option<Arc<str>>,
}
#[extend(Adjustment, addon = "mrp_valuation")]
struct ChargedAdjustment {
    #[field(
        many2one,
        comodel = "mrp.cost.charge",
        copy = false,
        readonly = true,
        ondelete = "restrict",
        index = true
    )]
    mrp_charge_id: Option<RecId>,
}
#[derive(Default)]
struct Allocating(bool);
#[methods(Adjustment, addon = "mrp_valuation")]
impl ChargedAdjustment {
    #[method(override)]
    async fn create(
        this: &RecordSet<Adjustment>,
        tx: &mut Transaction,
        vals: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if !tx.extension::<Allocating>().0
            && (this.env().context().contains("default_mrp_charge_id")
                || vals.iter().any(|v| v.contains("mrp_charge_id")))
        {
            return Err(Error::validation(
                "Receipt allocations originate from the production charge.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Adjustment>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("mrp_charge_id") || is_allocation(this.as_records(), tx).await? {
            return Err(Error::validation(
                "Recalculate the production charge to change its receipt allocations.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Adjustment>, tx: &mut Transaction, sup: Super) -> Result<()> {
        if !tx.extension::<Allocating>().0 && is_allocation(this.as_records(), tx).await? {
            return Err(Error::validation(
                "Reset the charge to remove its draft allocations together.",
            ));
        }
        sup.call(tx, this.as_records(), ()).await
    }
}
async fn is_allocation(r: &Records, tx: &mut Transaction) -> Result<bool> {
    Ok(!tx.query("SELECT 1 FROM stock_cost_adjustment WHERE id=ANY($1) AND mrp_charge_id IS NOT NULL LIMIT 1",&[&r.ids()]).await?.is_empty())
}
/// A posted allocation fixes the order, book and debit of its charge. The reference, date and
/// amount still apply to the part that is not posted.
async fn ensure_editable(r: &Records, tx: &mut Transaction, vals: Option<&RawVals>) -> Result<()> {
    tx.query(
        "SELECT id FROM mrp_cost_charge WHERE id=ANY($1) ORDER BY id FOR UPDATE",
        &[&r.ids()],
    )
    .await?;
    let rows = tx
        .query(
            "SELECT DISTINCT state IN ('draft','submitted') FROM stock_cost_adjustment WHERE mrp_charge_id=ANY($1)",
            &[&r.ids()],
        )
        .await?;
    for row in &rows {
        if row.try_get(0).map_err(db)? {
            return Err(Error::validation(
                "Withdraw the submitted allocations and reset the drafts before you change or delete this charge.",
            ));
        }
    }
    if !rows.is_empty()
        && !vals.is_some_and(|v| {
            v.iter()
                .all(|(k, _)| matches!(k, "name" | "date" | "amount"))
                && v.iter_commands().next().is_none()
        })
    {
        return Err(Error::validation(
            "Part of this charge is posted. You can still change its reference, date and amount.",
        ));
    }
    Ok(())
}
async fn covers_posted(r: &Records, tx: &mut Transaction) -> Result<()> {
    tx.flush().await?;
    if tx.query("SELECT 1 FROM mrp_cost_charge c WHERE c.id=ANY($1) AND c.amount<(SELECT SUM(a.amount) FROM stock_cost_adjustment a WHERE a.mrp_charge_id=c.id AND a.state='posted')",&[&r.ids()]).await?.is_empty() {
        return Ok(());
    }
    Err(Error::validation(
        "The amount of the charge cannot be less than its posted allocations.",
    ))
}
/// The allocations of one charge in this state, oldest first. The order is locked before them,
/// as the shop floor does when it posts.
async fn allocated(r: &Records, tx: &mut Transaction, state: &str) -> Result<Vec<i64>> {
    r.check_access(tx, Operation::Read).await?;
    tx.flush().await?;
    let id = r.int()?;
    tx.query("SELECT o.id FROM mrp_production o JOIN mrp_cost_charge c ON c.production_id=o.id WHERE c.id=$1 FOR UPDATE OF o",&[&id]).await?;
    tx.query(
        "SELECT id FROM stock_cost_adjustment WHERE mrp_charge_id=$1 AND state=$2 ORDER BY id",
        &[&id, &state],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0).map_err(db))
    .collect()
}
/// Writing the row makes a second click that started earlier read again what this one created.
async fn claim_charge(tx: &mut Transaction, id: i64) -> Result<()> {
    tx.execute(
        "UPDATE mrp_cost_charge SET write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",
        &[&id],
    )
    .await?;
    Ok(())
}
async fn open_order(r: &Records, tx: &mut Transaction) -> Result<()> {
    tx.flush().await?;
    let rows=tx.query("SELECT DISTINCT production_id FROM mrp_cost_charge WHERE id=ANY($1) ORDER BY production_id", &[&r.ids()]).await?;
    for row in rows {
        let id: i64 = row.try_get(0).map_err(db)?;
        let state = tx
            .query(
                "SELECT state FROM mrp_production WHERE id=$1 FOR UPDATE",
                &[&id],
            )
            .await?;
        match state[0].try_get::<_, &str>(0).map_err(db)? {
            "draft" => {
                return Err(Error::validation(
                    "Release the production order before you record conversion charges.",
                ));
            }
            "cancel" => {
                return Err(Error::validation(
                    "A cancelled production order cannot take conversion charges.",
                ));
            }
            _ => {}
        }
    }
    Ok(())
}
#[methods(Charge, addon = "mrp_valuation")]
impl Charge {
    #[compute(depends=["amount","adjustment_ids.state","adjustment_ids.amount"])]
    async fn _compute_allocation_state(
        this: &RecordSet<Charge>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Charge>,
    ) -> Result<()> {
        let states = tx.query("SELECT c.id,CASE WHEN BOOL_OR(a.state='submitted') THEN 'submitted' WHEN BOOL_OR(a.state='draft') THEN 'draft'
                WHEN SUM(a.amount)=c.amount THEN 'posted' ELSE 'open' END
            FROM mrp_cost_charge c LEFT JOIN stock_cost_adjustment a ON a.mrp_charge_id=c.id WHERE c.id=ANY($1) GROUP BY c.id",&[&this.ids()]).await?
            .iter().map(|row| Ok((row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?))).collect::<Result<BTreeMap<i64, String>>>()?;
        for (i, id) in this.rec_ids().iter().enumerate() {
            let state = id.as_real().and_then(|id| states.get(&id.get()));
            out.set(
                i,
                Charge::ALLOCATION_STATE,
                Some(state.map_or("open", String::as_str).into()),
            )?;
        }
        Ok(())
    }
    #[method(override)]
    async fn create(
        this: &RecordSet<Charge>,
        tx: &mut Transaction,
        vals: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        tx.savepoint(async |tx| {
            let created: Records = sup.call(tx, this.as_records(), (vals,)).await?;
            open_order(&created, tx).await?;
            Ok(created)
        })
        .await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Charge>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let r = this.as_records();
        r.check_access(tx, Operation::Write).await?;
        tx.savepoint(async |tx| {
            ensure_editable(r, tx, Some(&vals)).await?;
            let (): () = sup.call(tx, r, (vals,)).await?;
            covers_posted(r, tx).await?;
            open_order(r, tx).await
        })
        .await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Charge>, tx: &mut Transaction, sup: Super) -> Result<()> {
        let r = this.as_records();
        r.check_access(tx, Operation::Unlink).await?;
        ensure_editable(r, tx, None).await?;
        sup.call(tx, r, ()).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_allocate(this: &RecordSet<Charge>, tx: &mut Transaction) -> Result<Value> {
        let r = this.ensure_one()?.as_records();
        r.check_access(tx, Operation::Write).await?;
        tx.savepoint(async |tx| {
            let old = std::mem::replace(&mut tx.extension::<Allocating>().0, true);
            let result = allocate(r, tx).await;
            tx.extension::<Allocating>().0 = old;
            result
        })
        .await?;
        Ok(Value::Json(Arc::new(
            json!({"type":"ir.actions.act_window","name":"Production charge allocations","res_model":"stock.cost.adjustment","views":[[false,"list"],[false,"form"]],"domain":[["mrp_charge_id","=",r.int()?]],"target":"current"}),
        )))
    }
    /// Submit every draft allocation of the charge, or none of them.
    #[method]
    #[rpc(effect=write)]
    async fn action_submit_allocations(
        this: &RecordSet<Charge>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        let ids = allocated(r, tx, "draft").await?;
        run_all(r, tx, ids, "action_submit").await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_withdraw_allocations(
        this: &RecordSet<Charge>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        let ids = allocated(r, tx, "submitted").await?;
        run_all(r, tx, ids, "action_withdraw").await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_approve_allocations(
        this: &RecordSet<Charge>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        let ids = allocated(r, tx, "submitted").await?;
        run_all(r, tx, ids, "action_approve").await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_reset(this: &RecordSet<Charge>, tx: &mut Transaction) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        r.check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        claim_charge(tx, r.int()?).await?;
        let rows=tx.query("SELECT id,state FROM stock_cost_adjustment WHERE mrp_charge_id=$1 AND state IN ('draft','submitted') ORDER BY id FOR UPDATE",&[&r.int()?]).await?;
        let mut ids = Vec::<i64>::new();
        for row in rows {
            if row.try_get::<_, &str>(1).map_err(db)? == "submitted" {
                return Err(Error::validation(
                    "Withdraw the submitted allocations before you reset this charge.",
                ));
            }
            ids.push(row.try_get(0).map_err(db)?);
        }
        let drafts = r.env().records("stock.cost.adjustment")?.browse(ids)?;
        let old = std::mem::replace(&mut tx.extension::<Allocating>().0, true);
        let result = drafts.unlink(tx).await;
        tx.extension::<Allocating>().0 = old;
        result
    }
}
/// Spread the part of the charge that is not posted over the receipts that have none of it.
async fn allocate(r: &Records, tx: &mut Transaction) -> Result<()> {
    let order = r.related(tx, "production_id").await?;
    order.check_access(tx, Operation::Read).await?;
    let oid = order.int()?;
    let id = r.int()?;
    tx.flush().await?;
    let state = tx
        .query(
            "SELECT state FROM mrp_production WHERE id=$1 FOR UPDATE",
            &[&oid],
        )
        .await?;
    claim_charge(tx, id).await?;
    let mut paid = BTreeMap::<i64, Decimal>::new();
    for row in tx
        .query(
            "SELECT receipt_id,amount,state IN ('draft','submitted') FROM stock_cost_adjustment WHERE mrp_charge_id=$1",
            &[&id],
        )
        .await?
    {
        if row.try_get(2).map_err(db)? {
            return Ok(());
        }
        let total = paid.entry(row.try_get(0).map_err(db)?).or_default();
        *total = total
            .checked_add(row.try_get(1).map_err(db)?)
            .ok_or_else(arithmetic)?;
    }
    if !matches!(
        state[0].try_get::<_, &str>(0).map_err(db)?,
        "produced" | "closed"
    ) {
        return Err(Error::user(
            "Finish production before allocating charges to actual receipts.",
        ));
    }
    let source = r.related(tx, "source_line_id").await?;
    source.check_access(tx, Operation::Read).await?;
    let cfg=tx.query("SELECT c.book_id,c.company_id,c.amount,c.date,c.cost_element,c.workorder_id,cur.rounding,l.account_id
        FROM mrp_cost_charge c JOIN account_move_line l ON l.id=c.source_line_id
        JOIN account_move m ON m.id=l.move_id AND m.company_id=c.company_id AND m.state='posted' AND m.date<=c.date
        JOIN stock_posting_book b ON b.id=c.book_id AND b.company_id=c.company_id
        JOIN res_company co ON co.id=c.company_id JOIN res_currency cur ON cur.id=co.currency_id
        WHERE c.id=$1 AND l.balance>=c.amount AND c.amount>0 AND (c.workorder_id IS NULL OR EXISTS(SELECT 1 FROM mrp_workorder w WHERE w.id=c.workorder_id AND w.production_id=c.production_id))",&[&id]).await?;
    let head=cfg.first().ok_or_else(||Error::validation("Choose an operation on this order, its valuation book, and a posted company debit covering the charge."))?;
    let book: i64 = head.try_get(0).map_err(db)?;
    let company: i64 = head.try_get(1).map_err(db)?;
    let amount: Decimal = head.try_get(2).map_err(db)?;
    let date: Date = head.try_get(3).map_err(db)?;
    if head.try_get::<_, &str>(4).map_err(db)? == "vendor" {
        let work = head
            .try_get::<_, Option<i64>>(5)
            .map_err(db)?
            .ok_or_else(|| Error::validation("Select the subcontracted operation."))?;
        let valid: bool = r
            .env()
            .records("mrp.workorder")?
            .browse([work])?
            .call(tx, "_mrp_vendor_charge_source", (source.int()?,))
            .await?;
        if !valid {
            return Err(Error::validation(
                "Choose the posted vendor bill line for this operation's accepted service PO.",
            ));
        }
    }
    let inc: Decimal = head.try_get(6).map_err(db)?;
    let account: i64 = head.try_get(7).map_err(db)?;
    if share(amount, Decimal::ONE, Decimal::ONE, inc)? != amount {
        return Err(Error::validation(
            "Enter the charge in the book currency's monetary increment.",
        ));
    }
    let outs=tx.query("SELECT m.id,m.role,m.fixed_cost,m.allocation_percent,SUM(d.quantity),bool_and(d.counterpart_account_id=$3)
        FROM mrp_material m JOIN mrp_event e ON e.material_id=m.id AND e.production_id=$1 AND e.kind='produce' AND e.state='posted'
        JOIN stock_cost_distribution d ON d.move_id=e.move_id AND d.book_id=$2 AND d.event='production_receipt'
        GROUP BY m.id ORDER BY m.id",&[&oid,&book,&account]).await?;
    let mut outputs = Vec::new();
    for row in outs {
        if !row.try_get::<_, bool>(5).map_err(db)? {
            return Err(Error::validation(
                "Use the WIP debit matched to this order's output receipts.",
            ));
        }
        let fixed: Decimal = row.try_get(2).map_err(db)?;
        outputs.push(Output {
            key: row.try_get(0).map_err(db)?,
            primary: row.try_get::<_, &str>(1).map_err(db)? == "primary",
            quantity: row.try_get(4).map_err(db)?,
            fixed: Decimal::ZERO,
            percent: if fixed.is_zero() {
                row.try_get(3).map_err(db)?
            } else {
                Decimal::ZERO
            },
        });
    }
    let posted = paid
        .values()
        .try_fold(Decimal::ZERO, |sum, value| sum.checked_add(*value))
        .ok_or_else(arithmetic)?;
    let open = amount.checked_sub(posted).ok_or_else(arithmetic)?;
    if open.is_zero() {
        return Ok(());
    }
    let free:Decimal=tx.query("SELECT l.balance
        -COALESCE((SELECT u.used_value FROM stock_cost_opening_claim u WHERE u.book_id=b.id AND u.line_id=l.id),0)
        -COALESCE((SELECT SUM(a.amount) FROM stock_cost_adjustment a WHERE a.opening_line_id=l.id AND a.state IN ('draft','submitted')
            AND (a.target_book_id=b.id OR (a.target_book_id IS NULL AND b.purpose='primary'))),0)
        FROM account_move_line l JOIN stock_posting_book b ON b.id=$2 WHERE l.id=$1",&[&source.int()?,&book]).await?[0].try_get(0).map_err(db)?;
    if open > free {
        return Err(Error::validation(format!(
            "The posted debit has {} left for this charge, which still needs {open}. Lower the charge or choose another debit.",
            free.max(Decimal::ZERO)
        )));
    }
    let portions = budgets(&outputs, amount, inc, true)?;
    let mut targets = Vec::new();
    for (out, (_, pool)) in outputs.iter().zip(portions) {
        if pool.is_zero() {
            continue;
        }
        let mut units = Decimal::ZERO;
        let mut accrued = Decimal::ZERO;
        for row in tx.query("SELECT d.id,d.product_id,d.site_id,d.quantity FROM mrp_event e JOIN stock_cost_distribution d ON d.move_id=e.move_id WHERE e.material_id=$1 AND e.kind='produce' AND d.book_id=$2 AND d.event='production_receipt' ORDER BY d.id",&[&out.key,&book]).await?{
            units=units.checked_add(row.try_get(3).map_err(db)?).ok_or_else(arithmetic)?;
            let next=share(pool,units,out.quantity,inc)?;
            targets.push(Target {
                receipt: row.try_get(0).map_err(db)?,
                product: row.try_get(1).map_err(db)?,
                site: row.try_get(2).map_err(db)?,
                weight: next.checked_sub(accrued).ok_or_else(arithmetic)?,
            });
            accrued=next;
        }
    }
    // A raised charge can leave every receipt with a posted share. It then goes to all of them.
    if targets
        .iter()
        .any(|t| !t.weight.is_zero() && !paid.contains_key(&t.receipt))
    {
        targets.retain(|t| !paid.contains_key(&t.receipt));
    }
    let weights = targets
        .iter()
        .try_fold(Decimal::ZERO, |sum, t| sum.checked_add(t.weight))
        .ok_or_else(arithmetic)?;
    let docs = r.env().records("stock.cost.adjustment")?;
    let mut weight = Decimal::ZERO;
    let mut given = Decimal::ZERO;
    for target in targets {
        weight = weight.checked_add(target.weight).ok_or_else(arithmetic)?;
        let next = share(open, weight, weights, inc)?;
        let value = next.checked_sub(given).ok_or_else(arithmetic)?;
        given = next;
        if value.is_zero() {
            continue;
        }
        let mut vals = RawVals::new()
            .set_cell("name", r.cell(tx, "name").await?)
            .set_cell(
                "reason",
                Cell::Str(format!("Production charge #{id} on order #{oid}").into()),
            )
            .set_cell("kind", Cell::Str("conversion_cost".into()))
            .set_cell("product_id", Cell::Id(target.product))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("target_book_id", Cell::Id(book))
            .set_cell("receipt_id", Cell::Id(target.receipt))
            .set_cell("amount", Cell::Decimal(value))
            .set_cell("date", Cell::Date(date))
            .set_cell("opening_line_id", Cell::Id(source.int()?))
            .set_cell("mrp_charge_id", Cell::Id(id));
        if let Some(site) = target.site {
            vals.insert("site_id".into(), Cell::Id(site));
        }
        docs.create(tx, vec![vals]).await?;
    }
    Ok(())
}
struct Target {
    receipt: i64,
    product: i64,
    site: Option<i64>,
    weight: Decimal,
}
#[extend(Production, addon = "mrp_valuation")]
struct ChargeOrder {
    #[field(
        one2many,
        comodel = "mrp.cost.charge",
        inverse_name = "production_id",
        readonly = true
    )]
    mrp_charge_ids: Vec<RecId>,
}
#[methods(Production, addon = "mrp_valuation")]
impl ChargeOrder {
    #[method]
    #[rpc(effect=read)]
    async fn action_mrp_charge(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let r = this.ensure_one()?.as_records();
        r.check_access(tx, Operation::Read).await?;
        r.env()
            .records("mrp.cost.charge")?
            .check_access(tx, Operation::Create)
            .await?;
        let company = r.related(tx, "company_id").await?.int()?;
        let date = today(tx, company).await?.to_string();
        Ok(Value::Json(Arc::new(
            json!({"type":"ir.actions.act_window","name":"Production conversion charge","res_model":"mrp.cost.charge","views":[[false,"form"]],"context":{"default_production_id":r.int()?,"default_date":date},"target":"current"}),
        )))
    }
}
