// SPDX-License-Identifier: MIT OR Apache-2.0
//! Internal purchasing demand. Only an approved request reserves a budget. Its estimates are
//! in company currency; vendor quotations and their prices remain independent documents.

use erp_addon_account::budget::avc::Resolve;
use erp_sdk::prelude::*;
use erp_sdk::sequence::draw_by_code;
use erp_sdk::serde_json::json;
use erp_sdk::{CompanyId, Operation, ValueMap};

use crate::request_exposure::{self, db};

#[model(name = "purchase.request", description = "Purchase Request", order = "id desc",
    check_company_auto = true, company_access = direct(field = "company_id", branch = "exact", empty = "deny"))]
pub struct PurchaseRequest {
    #[field(
        char,
        required = true,
        default = "New",
        readonly = true,
        copy = false,
        string = "Request"
    )]
    pub name: Option<Arc<str>>,
    #[field(many2one, comodel = "res.company", required = true, string = "Company")]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.partner",
        check_company = true,
        string = "Suggested Vendor"
    )]
    pub vendor_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        related = "create_uid",
        readonly = true,
        string = "Requested By"
    )]
    pub requested_by: Option<RecId>,
    #[field(selection, selection = [("asset", "Asset"), ("inventory", "Goods for Resale / Raw Materials"), ("service", "Service")], string = "Procurement Type")]
    pub procurement_type: Option<Arc<str>>,
    #[field(
        integer,
        compute = "_compute_order_count",
        compute_sudo = false,
        string = "RFQs / Purchase Orders"
    )]
    pub order_count: i32,
    #[field(date, required = true, string = "Budget Date")]
    pub date: Option<Date>,
    #[field(text, string = "Purpose")]
    pub purpose: Option<Arc<str>>,
    #[field(selection, selection = [("draft", "Draft"), ("submitted", "Awaiting Approval"), ("approved", "Approved"), ("closed", "Closed"), ("cancel", "Cancelled")], required = true, readonly = true, default = "draft", copy = false, string = "Status")]
    pub state: Option<Arc<str>>,
    #[field(
        one2many,
        comodel = "purchase.request.line",
        inverse_name = "request_id",
        string = "Requested Items"
    )]
    pub line_ids: Vec<RecId>,
}

#[methods(PurchaseRequest, addon = "purchase")]
impl PurchaseRequest {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let mut defaults: ValueMap = sup.call(tx, this.as_records(), (names.clone(),)).await?;
        if names.iter().any(|n| n == "company_id")
            && let Some(id) = this.env().company_id()?
        {
            defaults
                .entry("company_id".to_owned())
                .or_insert(Value::Int(id));
        }
        if names.iter().any(|n| n == "requested_by") {
            defaults.insert("requested_by".into(), Value::Int(this.env().uid()));
        }
        if names.iter().any(|n| n == "date") {
            defaults
                .entry("date".to_owned())
                .or_insert(Value::Date(this.env().context_today()?));
        }
        Ok(defaults)
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let env = this.env();
        this.as_records()
            .check_access(tx, Operation::Create)
            .await?;
        crate::order::refuse_context_defaults(
            env,
            &["state", "name", "currency_id", "requested_by"],
            "purchase request",
        )?;
        for vals in &mut vals_list {
            if vals.contains("state")
                || vals.contains("requested_by")
                || vals.contains("currency_id")
                || vals.contains("name")
                    && !matches!(vals.get("name"), Some(Cell::Str(s)) if s.as_ref() == "New")
            {
                return Err(Error::validation(
                    "The requester, number, status and company currency are assigned by Purchase.",
                ));
            }
            let company = match vals.get("company_id") {
                Some(Cell::Id(id)) => *id,
                None => env
                    .company_id()?
                    .ok_or_else(|| Error::validation("A purchase request needs a company."))?,
                _ => return Err(Error::validation("A purchase request needs a company.")),
            };
            env.records("res.company")?
                .browse([company])?
                .check_access(tx, Operation::Read)
                .await?;
            vals.insert("company_id".into(), Cell::Id(company));
            if !vals.contains("date") {
                vals.insert("date".into(), Cell::Date(env.context_today()?));
            }
            let number = draw_by_code(
                tx,
                &env.sudo(true),
                "purchase.request",
                CompanyId::new(company)?,
                Some(env.context_today()?),
            )
            .await?;
            vals.insert("name".into(), Cell::Str(number.into()));
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if ["state", "name", "company_id", "currency_id", "requested_by"]
            .iter()
            .any(|f| vals.contains(f))
        {
            return Err(Error::validation(
                "A request keeps its original requester, number and company. Use the request actions to change its status.",
            ));
        }
        let allowed: &[&str] = if vals.iter().all(|(f, _)| f == "vendor_id")
            && vals.iter_commands().next().is_none()
        {
            &["draft", "approved"]
        } else {
            &["draft"]
        };
        lock_in_states(tx, this.as_records(), allowed).await?;
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        lock_in_states(tx, this.as_records(), &["draft"]).await?;
        sup.call(tx, this.as_records(), ()).await
    }

    #[method]
    #[rpc(effect = write)]
    async fn action_submit(this: &RecordSet<PurchaseRequest>, tx: &mut Transaction) -> Result<()> {
        transition(tx, this.as_records(), &["draft"], "submitted").await
    }
    #[method]
    #[rpc(effect = write)]
    async fn action_approve(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let start = tx.notices().len();
        apply_review(tx, this.as_records(), true).await?;
        Ok(approval_notice(tx, start))
    }
    #[method]
    #[rpc(effect = write)]
    async fn action_return_to_draft(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
    ) -> Result<()> {
        transition(tx, this.as_records(), &["submitted"], "draft").await
    }
    #[method]
    #[rpc(effect = write)]
    async fn action_cancel(this: &RecordSet<PurchaseRequest>, tx: &mut Transaction) -> Result<()> {
        transition(tx, this.as_records(), &["draft", "submitted"], "cancel").await
    }
    #[method]
    #[rpc(effect = write)]
    async fn action_close(this: &RecordSet<PurchaseRequest>, tx: &mut Transaction) -> Result<()> {
        require_manager(tx, this.env()).await?;
        transition(tx, this.as_records(), &["approved"], "closed").await
    }
    #[method]
    #[rpc(effect = write)]
    async fn action_create_rfq(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        crate::request_rfq::open(tx, this.as_records()).await
    }
}

pub(super) fn form_action(model: &str, id: i64, title: &str) -> Value {
    Value::Json(Arc::new(
        json!({"type":"ir.actions.act_window", "name":title, "target":"current", "res_model":model,"res_id":id, "views":[[false,"form"]]}),
    ))
}

/// Apply the native manager decision, including all budget and commitment checks.
///
/// # Errors
///
/// Rejects non-managers, stale submissions, or a failed reservation.
pub async fn apply_review(tx: &mut Transaction, records: &Records, approved: bool) -> Result<()> {
    require_manager(tx, records.env()).await?;
    transition(
        tx,
        records,
        &["submitted"],
        if approved { "approved" } else { "draft" },
    )
    .await
}

/// Report any budget warnings raised while approving submitted requests.
#[must_use]
pub fn approval_notice(tx: &Transaction, start: usize) -> Value {
    let mut alerts = tx
        .notices()
        .iter()
        .skip(start)
        .filter(|n| n.target() == "account.budget" && n.kind() == erp_sdk::NoticeKind::Other);
    let Some(first) = alerts.next() else {
        return Value::False;
    };
    let mut message: String = first.message().chars().take(700).collect();
    let more = alerts.count();
    if more != 0 {
        message.push_str(&format!(" (+{more} more; see the budget ledger.)"));
    }
    Value::Json(Arc::new(
        json!({"type":"ir.actions.client", "tag":"display_notification", "params":{"title":"Purchase request approved", "message":message, "type":"warning"}}),
    ))
}

async fn require_manager(tx: &mut Transaction, env: &Env) -> Result<()> {
    if !env.su() && !tx.has_group(env, crate::MANAGER_GROUP).await? {
        return Err(Error::access(
            "Only a Purchase Manager can approve or close an approved purchase request.",
        ));
    }
    Ok(())
}

/// The header is also the serialization point for line mutations and linked PO conversions.
pub(super) async fn lock_in_states(
    tx: &mut Transaction,
    records: &Records,
    states: &[&str],
) -> Result<()> {
    records.check_access(tx, Operation::Write).await?;
    tx.flush().await?;
    let mut ids = records.ids();
    ids.sort_unstable();
    ids.dedup();
    let rows = tx
        .query(
            "SELECT state::text FROM purchase_request
        WHERE id=ANY($1::int8[]) ORDER BY id FOR UPDATE",
            &[&ids],
        )
        .await?;
    if rows.len() != ids.len() {
        return Err(Error::missing("The purchase request no longer exists."));
    }
    for row in rows {
        let state: String = row.try_get(0).map_err(db)?;
        if !states.contains(&state.as_str()) {
            return Err(Error::validation(format!(
                "The request must have status {} for this operation.",
                states.join(" or ")
            )));
        }
    }
    Ok(())
}

async fn transition(
    tx: &mut Transaction,
    records: &Records,
    states: &[&str],
    target: &str,
) -> Result<()> {
    tx.savepoint(async |tx| {
        lock_in_states(tx, records, states).await?;
        let lines = request_exposure::lines_for_requests(tx, &records.ids()).await?;
        if matches!(target, "submitted" | "approved") {
            let empty = tx.query("SELECT r.id FROM purchase_request r WHERE r.id=ANY($1::int8[])
                    AND NOT EXISTS (SELECT 1 FROM purchase_request_line l WHERE l.request_id=r.id)
                    LIMIT 1", &[&records.ids()]).await?;
            if !empty.is_empty() {
                return Err(Error::user("Add at least one requested item before submitting or approving each purchase request."));
            }
        }
        records.write_base(tx, RawVals::new().set_cell("state", Cell::Str(target.into()))).await?;
        if matches!(target, "approved" | "closed") {
            let amounts: Vec<_> = request_exposure::load_demand(tx, records.env(), &lines, &[], &[], if target == "approved" { Resolve::Fresh } else { Resolve::Recorded })
                .await?.into_iter().map(|s| s.reservation).collect();
            if target == "approved" {
                for req in &amounts {
                    if let Some(raw) = &req.analytic_distribution {
                        let shares = erp_addon_analytic::dimensions::parse_distribution(Some(raw), req.analytic_account_id)?;
                        erp_addon_analytic::dimensions::validate_distribution(tx, records.env(), req.company_id, req.date, &shares, erp_addon_analytic::dimensions::Usage::Commitment).await?;
                    } else if let Some(cc) = req.analytic_account_id {
                        erp_addon_account::controlling::validate_center_for_commitment(tx, cc, req.date).await?;
                    }
                    if let Some(asset) = req.asset_id {
                        let valid = tx.query("SELECT 1 FROM account_asset WHERE id=$1 AND company_id=$2
                            AND asset_type='cip' AND state IN ('draft','cip')", &[&asset, &req.company_id]).await?;
                        if valid.is_empty() {
                            return Err(Error::validation("An approved request requires an active CIP asset of the same company."));
                        }
                    }
                }
            }
            erp_addon_account::budget::avc::sync_pre_po_reservations(tx, records.env(), &amounts).await?;
            if target == "approved" {
                request_exposure::check_reservations(tx, &lines).await?;
            }
        }
        Ok(())
    }).await
}

#[model(name = "purchase.request.line", description = "Purchase Request Line", order = "id", check_company_auto = true, company_access = direct(field = "company_id", branch = "exact", empty = "deny", parent = "request_id"))]
pub struct PurchaseRequestLine {
    #[field(
        many2one,
        comodel = "purchase.request",
        required = true,
        index = true,
        ondelete = "cascade",
        string = "Purchase Request"
    )]
    pub request_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "request_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "request_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.partner",
        check_company = true,
        string = "Vendor"
    )]
    pub vendor_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.budget.line",
        check_company = true,
        ondelete = "restrict",
        string = "Budget Line"
    )]
    pub budget_line_id: Option<RecId>,
    #[field(
        one2many,
        comodel = "purchase.order.line",
        inverse_name = "request_line_id",
        readonly = true,
        copy = false,
        string = "RFQ / PO Lines"
    )]
    pub purchase_line_ids: Vec<RecId>,
    #[field(
        many2many,
        comodel = "purchase.order",
        compute = "_compute_order_tracking",
        compute_sudo = false,
        string = "RFQs / POs"
    )]
    pub order_ids: Vec<RecId>,
    #[field(
        float,
        digits = "Product Unit",
        compute = "_compute_order_tracking",
        compute_sudo = false,
        string = "RFQ Qty"
    )]
    pub rfq_qty: Decimal,
    #[field(
        float,
        digits = "Product Unit",
        compute = "_compute_order_tracking",
        compute_sudo = false,
        string = "PO Qty"
    )]
    pub ordered_qty: Decimal,
    #[field(
        float,
        digits = "Product Unit",
        compute = "_compute_order_tracking",
        compute_sudo = false,
        string = "Remaining Qty"
    )]
    pub remaining_qty: Decimal,
    #[field(
        many2one,
        comodel = "product.product",
        required = true,
        check_company = true,
        ondelete = "restrict",
        string = "Product"
    )]
    pub product_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "uom.uom",
        required = true,
        ondelete = "restrict",
        string = "Unit"
    )]
    pub uom_id: Option<RecId>,
    /// Inventory, packaging and applicable supplier units.
    #[field(
        many2many,
        comodel = "uom.uom",
        compute = "_compute_allowed_uom_ids",
        string = "Allowed Units"
    )]
    pub allowed_uom_ids: Vec<RecId>,
    #[field(
        float,
        digits = "Product Unit",
        required = true,
        default = 1,
        string = "Requested Qty"
    )]
    pub product_qty: Decimal,
    #[field(
        float,
        digits = "Product Price",
        required = true,
        string = "Estimated Unit Price"
    )]
    pub price_unit: Decimal,
    #[field(
        many2one,
        comodel = "account.analytic.account",
        check_company = true,
        ondelete = "restrict",
        string = "Cost Center"
    )]
    pub analytic_account_id: Option<RecId>,
    /// Percentages keyed by combinations of analytic accounts from distinct plans.
    #[field(json, string = "Analytic distribution")]
    pub analytic_distribution: Option<erp_sdk::serde_json::Value>,
    #[field(
        many2one,
        comodel = "account.asset",
        check_company = true,
        ondelete = "restrict",
        string = "CIP Asset"
    )]
    pub asset_id: Option<RecId>,
}

#[methods(PurchaseRequestLine, addon = "purchase")]
impl PurchaseRequestLine {
    #[compute(depends = ["product_id", "product_id.uom_id", "product_id.uom_ids", "product_id.extra_uom_ids", "company_id", "product_id.seller_ids.product_id", "product_id.seller_ids.company_id", "product_id.seller_ids.uom_id"], depends_context = ["uid", "allowed_company_ids"])]
    async fn _compute_allowed_uom_ids(
        this: &RecordSet<PurchaseRequestLine>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PurchaseRequestLine>,
    ) -> Result<()> {
        for (index, line) in this.as_records().iter().enumerate() {
            let units = erp_addon_product::packaging::OrderUnits::Purchase
                .allowed(tx, &line)
                .await?;
            out.set(index, PurchaseRequestLine::ALLOWED_UOM_IDS, units)?;
        }
        Ok(())
    }

    #[constrains("product_id", "uom_id")]
    async fn _check_order_unit(
        this: &RecordSet<PurchaseRequestLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        erp_addon_product::packaging::OrderUnits::Purchase
            .check(tx, this.as_records())
            .await
    }

    #[constrains("analytic_account_id")]
    async fn _check_feature_analytic_account_id(
        this: &RecordSet<PurchaseRequestLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        erp_addon_account::feature_gates::check_commercial_dimension(
            tx,
            this.as_records(),
            "analytic_account_id",
        )
        .await
    }

    #[constrains("analytic_distribution")]
    async fn _check_feature_analytic_distribution(
        this: &RecordSet<PurchaseRequestLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        erp_addon_account::feature_gates::check_commercial_dimension(
            tx,
            this.as_records(),
            "analytic_distribution",
        )
        .await
    }

    #[constrains("asset_id")]
    async fn _check_feature_asset_id(
        this: &RecordSet<PurchaseRequestLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        erp_addon_account::feature_gates::check_commercial_dimension(
            tx,
            this.as_records(),
            "asset_id",
        )
        .await
    }

    #[constrains("analytic_distribution", "request_id")]
    async fn _check_analytic_distribution(
        this: &RecordSet<PurchaseRequestLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        use erp_addon_analytic::dimensions::{Usage, validate_record};
        for row in this.as_records().iter() {
            if !matches!(row.cell(tx, "analytic_distribution").await?, Cell::Json(_)) {
                continue;
            }
            let parent = row.related(tx, "request_id").await?;
            let company = parent.related(tx, "company_id").await?.int()?;
            let date = match parent.cell(tx, "date").await? {
                Cell::DateTime(at) => at.date(),
                Cell::Date(date) => date,
                _ => row.env().context_today()?,
            };
            validate_record(tx, &row, company, date, Usage::Assignment).await?;
        }
        Ok(())
    }

    #[constrains("budget_line_id")]
    async fn _check_selected_budget(
        this: &RecordSet<PurchaseRequestLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let budgets = this.as_records().related(tx, "budget_line_id").await?;
        if !budgets.is_empty() {
            budgets.check_access(tx, Operation::Read).await?;
            erp_addon_account::feature_gates::require_feature(
                tx,
                erp_addon_account::BUDGET_AVC_GROUP,
            )
            .await?;
        }
        Ok(())
    }

    #[onchange("product_id")]
    async fn _onchange_product_id(
        this: &RecordSet<PurchaseRequestLine>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let line = this.as_records();
        if let Cell::Id(product) = line.cell(tx, "product_id").await? {
            let unit = this
                .env()
                .records("product.product")?
                .browse([product])?
                .cell(tx, "uom_id")
                .await?;
            let company = match line.cell(tx, "company_id").await? {
                Cell::Id(id) => Some(id),
                _ => this.env().company_id()?,
            };
            let vendor = if let Some(company) = company {
                crate::request_tracking::last_vendor(tx, this.env(), company, product).await?
            } else {
                Cell::Null
            };
            line.write_base(
                tx,
                RawVals::new()
                    .set_cell("uom_id", unit)
                    .set_cell("vendor_id", vendor),
            )
            .await?;
        }
        Ok(OnchangeResult::none())
    }
    #[constrains("product_qty", "price_unit", "product_id", "uom_id")]
    async fn _check_demand(
        this: &RecordSet<PurchaseRequestLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        for line in this.iter() {
            if line.get(tx, PurchaseRequestLine::PRODUCT_QTY).await? <= Decimal::ZERO
                || line.get(tx, PurchaseRequestLine::PRICE_UNIT).await? <= Decimal::ZERO
            {
                return Err(Error::validation(
                    "Requested quantity and estimated unit price must both be positive.",
                ));
            }
            let product = line
                .get(tx, PurchaseRequestLine::PRODUCT_ID)
                .await?
                .ok_or_else(|| Error::validation("Choose a product for each request line."))?;
            let uom = line
                .get(tx, PurchaseRequestLine::UOM_ID)
                .await?
                .ok_or_else(|| Error::validation("Choose a unit for each request line."))?;
            let Cell::Id(base) = this
                .env()
                .records("product.product")?
                .browse([product.get()])?
                .cell(tx, "uom_id")
                .await?
            else {
                return Err(Error::validation(
                    "The requested product must have a unit of measure.",
                ));
            };
            if base != uom.get() {
                let source = erp_addon_uom::models::load_unit(this.env(), tx, base).await?;
                let target = erp_addon_uom::models::load_unit(this.env(), tx, uom.get()).await?;
                erp_addon_uom::conversion::quantity_exact(&source, &target, Decimal::ONE)?;
            }
        }
        Ok(())
    }
    #[method(override)]
    async fn create(
        this: &RecordSet<PurchaseRequestLine>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        crate::order::refuse_context_defaults(
            this.env(),
            &["company_id", "currency_id", "purchase_line_ids"],
            "purchase request line",
        )?;
        let mut ids = std::collections::BTreeSet::new();
        for vals in &mut vals_list {
            if vals.commands("purchase_line_ids").is_some() {
                return Err(Error::validation("Link order lines through Create RFQ."));
            }
            if vals.contains("company_id") || vals.contains("currency_id") {
                return Err(Error::validation(
                    "Company and currency come from the purchase request.",
                ));
            }
            let Some(Cell::Id(id)) = vals.get("request_id") else {
                return Err(Error::validation(
                    "A purchase request line needs its parent request.",
                ));
            };
            ids.insert(*id);
            if !vals.contains("uom_id")
                && let Some(Cell::Id(product)) = vals.get("product_id")
            {
                let unit = this
                    .env()
                    .records("product.product")?
                    .browse([*product])?
                    .cell(tx, "uom_id")
                    .await?;
                vals.insert("uom_id".into(), unit);
            }
        }
        lock_in_states(
            tx,
            &this.env().records("purchase.request")?.browse(ids)?,
            &["draft"],
        )
        .await?;
        let mut vendors = std::collections::BTreeMap::new();
        for vals in &mut vals_list {
            if !vals.contains("vendor_id")
                && let Some(Cell::Id(product)) = vals.get("product_id")
                && let Some(Cell::Id(request)) = vals.get("request_id")
            {
                let company = this
                    .env()
                    .records("purchase.request")?
                    .browse([*request])?
                    .related(tx, "company_id")
                    .await?
                    .int()?;
                let vendor = match vendors.entry((company, *product)) {
                    std::collections::btree_map::Entry::Vacant(e) => e.insert(
                        crate::request_tracking::last_vendor(tx, this.env(), company, *product)
                            .await?,
                    ),
                    std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                };
                vals.insert("vendor_id".into(), vendor.clone());
            }
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<PurchaseRequestLine>,
        tx: &mut Transaction,
        mut vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.commands("purchase_line_ids").is_some() {
            return Err(Error::validation("Link order lines through Create RFQ."));
        }
        if ["request_id", "company_id", "currency_id"]
            .iter()
            .any(|f| vals.contains(f))
        {
            return Err(Error::validation(
                "A request line must keep its original request, company and currency.",
            ));
        }
        check_line_edit(tx, this).await?;
        if !vals.contains("uom_id")
            && let Some(Cell::Id(product)) = vals.get("product_id")
        {
            let unit = this
                .env()
                .records("product.product")?
                .browse([*product])?
                .cell(tx, "uom_id")
                .await?;
            vals.insert("uom_id".into(), unit);
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(
        this: &RecordSet<PurchaseRequestLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        check_line_edit(tx, this).await?;
        sup.call(tx, this.as_records(), ()).await
    }
}

async fn check_line_edit(
    tx: &mut Transaction,
    lines: &RecordSet<PurchaseRequestLine>,
) -> Result<()> {
    lines
        .as_records()
        .check_access(tx, Operation::Write)
        .await?;
    let ids = lines
        .mapped(tx, PurchaseRequestLine::REQUEST_ID)
        .await?
        .into_iter()
        .flatten()
        .map(|i| i.get())
        .collect::<std::collections::BTreeSet<_>>();
    lock_in_states(
        tx,
        &lines.env().records("purchase.request")?.browse(ids)?,
        &["draft"],
    )
    .await
}
