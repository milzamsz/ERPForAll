// SPDX-License-Identifier: MIT OR Apache-2.0
//! Product Template model (`product.template`).

use crate::defaults::{company_currency_id, default_unit_id, env_company_id};
use crate::product::ProductProductMethods;
use erp_addon_base::ImageMixin;
use erp_sdk::prelude::*;
use erp_sdk::{Operation, ValueMap};

/// Barcode, internal reference and cost a new single-variant template hands to its variant.
type Mirrored = (Option<Arc<str>>, Option<Arc<str>>, Option<Decimal>);

/// `product.template`: Abstract catalog entity defining common product properties.
///
/// The product picture is the image family of `image.mixin`: `image_1920` and its stored sizes
/// `image_1024`, `image_512`, `image_256` and `image_128`.
#[model(
    name = "product.template",
    description = "Product",
    inherit = [ImageMixin],
    order = "name, id",
    rec_name = "name",
    rec_names_search = ["name", "default_code", "barcode"],
    company_access = direct(field = "company_id", branch = "ancestor", empty = "allow"),
)]
pub struct ProductTemplate {
    /// Catalog product name.
    #[field(char, required = true, translate = true, index = "trigram")]
    pub name: Option<Arc<str>>,

    /// Contextual catalog label including the internal reference when requested.
    #[field(char, compute = "_compute_display_name")]
    pub display_name: Option<Arc<str>>,

    /// Display sequence order.
    #[field(integer, default = 1)]
    pub sequence: i32,

    /// Internal / technical description.
    #[field(html, translate = true)]
    pub description: Option<Arc<str>>,

    /// Description for purchase orders and RFQs.
    #[field(text, translate = true, string = "Purchase Description")]
    pub description_purchase: Option<Arc<str>>,

    /// Description for sales orders and customer invoices.
    #[field(text, translate = true, string = "Sales Description")]
    pub description_sale: Option<Arc<str>>,

    /// Product type: 'consu' (Goods), 'service' (Service), 'combo' (Combo).
    #[field(
        selection,
        selection = [("consu", "Goods"), ("service", "Service"), ("combo", "Combo")],
        default = "consu",
        required = true,
        string = "Product Type"
    )]
    pub r#type: Option<Arc<str>>,

    /// Offer the product when selecting items on sales order lines.
    #[field(boolean, default = true, string = "Can be Sold")]
    pub sale_ok: bool,

    /// Offer the product when selecting items on purchase order lines.
    #[field(boolean, default = true, string = "Can be Purchased")]
    pub purchase_ok: bool,

    /// This tracked goods SKU is assembled from a fixed recipe before sale.
    #[field(boolean, default = false, string = "Prepacked Bundle")]
    pub is_prepacked_bundle: bool,

    /// Commercial price source when a bundle is configured.
    #[field(selection, selection = [("parent", "Bundle pricelist"), ("components", "Sum of components")], default = "parent", string = "Bundle Pricing")]
    pub bundle_pricing: Option<Arc<str>>,

    /// Permitted refund unit, saved with each transaction.
    #[field(selection, selection = [("whole", "Complete bundle"), ("component", "Individual components allowed")], default = "whole", string = "Bundle Returns")]
    pub bundle_returns: Option<Arc<str>>,

    /// Ordered positions in the recipe; each has a mandatory default variant.
    #[field(
        one2many,
        comodel = "product.bundle.slot",
        inverse_name = "product_tmpl_id",
        string = "Bundle Contents"
    )]
    pub bundle_slot_ids: Vec<RecId>,

    /// Inventory tracking flag; reset to false when the type is not `consu`.
    #[field(
        boolean,
        default = false,
        compute = "_compute_is_storable",
        store = true,
        readonly = false,
        string = "Track Inventory"
    )]
    pub is_storable: bool,

    /// Classification category.
    #[field(
        many2one,
        comodel = "product.category",
        index = true,
        string = "Product Category"
    )]
    pub categ_id: Option<RecId>,

    /// Default unit of measure for operations.
    #[field(many2one, comodel = "uom.uom", required = true, string = "Unit")]
    pub uom_id: Option<RecId>,

    /// The root includes siblings when the inventory unit is itself a derived unit.
    #[field(many2one, comodel = "uom.uom", compute = "_compute_uom_root_id")]
    pub uom_root_id: Option<RecId>,

    /// Packaging units for purchases and sales in addition to the inventory unit.
    #[field(
        many2many,
        comodel = "uom.uom",
        relation = "product_template_uom_rel",
        column1 = "template_id",
        column2 = "uom_id",
        string = "Packagings"
    )]
    pub uom_ids: Vec<RecId>,

    /// Label of the main unit.
    #[field(char, related = "uom_id.name", string = "Unit Name")]
    pub uom_name: Option<Arc<str>>,

    /// Catalog base sales price.
    #[field(float, digits = "Product Price", string = "Sales Price")]
    pub list_price: Decimal,

    /// Company-dependent unit cost, computed from variants with inverse.
    #[field(
        float,
        digits = "Product Price",
        compute = "_compute_standard_price",
        inverse = "_set_standard_price",
        readonly = false,
        string = "Cost"
    )]
    pub standard_price: Decimal,

    /// Currency of template (from company currency or default).
    #[field(many2one, comodel = "res.currency", compute = "_compute_currency_id")]
    pub currency_id: Option<RecId>,

    /// Cost currency of template.
    #[field(
        many2one,
        comodel = "res.currency",
        compute = "_compute_cost_currency_id"
    )]
    pub cost_currency_id: Option<RecId>,

    /// Restricting company (None means shared catalog across all companies).
    #[field(many2one, comodel = "res.company", index = true)]
    pub company_id: Option<RecId>,

    /// Active lifecycle flag. Archiving cascades to all linked variants.
    #[field(boolean, default = true)]
    pub active: bool,

    /// Mirrored or primary barcode.
    #[field(
        char,
        compute = "_compute_barcode",
        inverse = "_set_barcode",
        store = true,
        index = true,
        string = "Barcode"
    )]
    pub barcode: Option<Arc<str>>,

    /// Mirrored or primary SKU internal reference.
    #[field(
        char,
        compute = "_compute_default_code",
        inverse = "_set_default_code",
        store = true,
        index = true,
        string = "Internal Reference"
    )]
    pub default_code: Option<Arc<str>>,

    /// All linked product variants.
    #[field(
        one2many,
        comodel = "product.product",
        inverse_name = "product_tmpl_id",
        string = "Products"
    )]
    pub product_variant_ids: Vec<RecId>,

    /// Prefetched pointer to the first variant.
    #[field(
        many2one,
        comodel = "product.product",
        compute = "_compute_product_variant_id",
        string = "Product"
    )]
    pub product_variant_id: Option<RecId>,

    /// Count of variants belonging to this template.
    #[field(
        integer,
        compute = "_compute_product_variant_count",
        string = "# Product Variants"
    )]
    pub product_variant_count: i32,

    /// Attribute lines configuring variants.
    #[field(
        one2many,
        comodel = "product.template.attribute.line",
        inverse_name = "product_tmpl_id",
        string = "Product Attributes"
    )]
    pub attribute_line_ids: Vec<RecId>,

    /// Values of the attribute lines, each with its extra price. Values of an attribute that never
    /// creates variants are left out: no variant has them, so nothing charges their extra price.
    #[field(
        one2many,
        comodel = "product.template.attribute.value",
        inverse_name = "product_tmpl_id",
        domain = [("attribute_id.create_variant", "!=", "no_variant")],
        string = "Extra Prices"
    )]
    pub attribute_value_ids: Vec<RecId>,

    /// Vendor pricing and lead times.
    #[field(
        one2many,
        comodel = "product.supplierinfo",
        inverse_name = "product_tmpl_id",
        string = "Vendors"
    )]
    pub seller_ids: Vec<RecId>,
}

/// The stored row a template stands for, as a domain operand: its own id, its origin for the
/// in-memory record of a form's onchange, none for a template not saved yet.
fn row_of(id: &RecId) -> Vec<i64> {
    id.as_real()
        .or(id.origin())
        .map(|id| id.get())
        .into_iter()
        .collect()
}

#[methods(ProductTemplate, addon = "product")]
impl ProductTemplate {
    /// Template labels preserve the caller's code-display preferences.
    #[compute(depends = ["name", "default_code"], depends_context = ["display_default_code", "formatted_display_name", "lang"])]
    async fn _compute_display_name(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
        out: &mut Assign<'_, ProductTemplate>,
    ) -> Result<()> {
        let names = this.mapped(tx, ProductTemplate::NAME).await?;
        let codes = this.mapped(tx, ProductTemplate::DEFAULT_CODE).await?;
        for (index, (name, code)) in names.into_iter().zip(codes).enumerate() {
            let label = name
                .filter(|v| !v.is_empty())
                .map(|name| crate::names::format_label(this.env(), &name, code.as_deref()))
                .transpose()?;
            out.set(
                index,
                ProductTemplate::DISPLAY_NAME,
                label.map(Arc::<str>::from),
            )?;
        }
        Ok(())
    }

    /// The web client's action
    /// normalizer (`erp_normalize_action_result`) admits `default_<field>` keys and, for a
    /// current-window action, boolean `create` and `active_test`; any other key is refused.
    #[method]
    #[rpc(effect = read)]
    async fn action_open_variants(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let records = this.as_records();
        records.check_access(tx, Operation::Read).await?;
        let id = records.ensure_one()?.int()?;
        if records.exists(tx).await?.is_empty() {
            return Err(Error::missing(
                "The variants action needs an existing product.",
            ));
        }
        let context = ValueMap::from([
            ("create".to_owned(), Value::Bool(false)),
            ("default_product_tmpl_id".to_owned(), Value::Int(id)),
        ]);
        Ok(Value::Map(Arc::new(ValueMap::from([
            ("type".to_owned(), Value::str("ir.actions.act_window")),
            ("name".to_owned(), Value::str("Product Variants")),
            ("res_model".to_owned(), Value::str("product.product")),
            ("target".to_owned(), Value::str("current")),
            (
                "views".to_owned(),
                Value::list([
                    Value::list([Value::False, Value::str("list")]),
                    Value::list([Value::False, Value::str("form")]),
                ]),
            ),
            (
                "domain".to_owned(),
                Value::list([Value::list([
                    Value::str("product_tmpl_id"),
                    Value::str("="),
                    Value::Int(id),
                ])]),
            ),
            ("context".to_owned(), Value::Map(Arc::new(context))),
        ]))))
    }

    #[method(override)]
    async fn default_get(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let mut res = sup.call(tx, this.as_records(), (names.clone(),)).await?;
        if names.iter().any(|n| n == "uom_id") && !res.contains_key("uom_id") {
            res.insert("uom_id".into(), Value::Int(default_unit_id(tx).await?));
        }
        if names.iter().any(|n| n == "list_price") && !res.contains_key("list_price") {
            res.insert("list_price".into(), Value::Decimal(Decimal::ONE));
        }
        Ok(res)
    }

    /// Automatically create default variant upon template creation,
    /// unless bypassed via context flag `create_product_product: false`.
    #[method(override)]
    async fn create(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        tx.savepoint(async |tx| {
            let barcode_keys =
                crate::barcode::prepare(tx, this.env(), &[], &[], &vals_list).await?;
            if vals_list.is_empty() {
                return sup.call(tx, this.as_records(), (vals_list,)).await;
            }

            let ctx = this.env().context();
            let default_uom_id = if vals_list.iter().any(|v| !v.contains("uom_id")) {
                Some(default_unit_id(tx).await?)
            } else {
                None
            };

            // Capture the submitted values before the computed fields start reading variants.
            let mut mirrored: Vec<Mirrored> = Vec::new();
            for vals in &mut vals_list {
                if !vals.contains("uom_id")
                    && let Some(uom_id) = default_uom_id
                {
                    vals.insert("uom_id".into(), Cell::Id(uom_id));
                }
                if !vals.contains("list_price") {
                    vals.insert("list_price".into(), Cell::Decimal(Decimal::ONE));
                }
                let text = |name: &str| match vals.get(name) {
                    Some(Cell::Str(s)) if !s.is_empty() => Some(s.clone()),
                    _ => None,
                };
                let price = match vals.get("standard_price") {
                    Some(Cell::Decimal(d)) => Some(*d),
                    _ => None,
                };
                mirrored.push((text("barcode"), text("default_code"), price));
            }

            let records: Records = sup.call(tx, this.as_records(), (vals_list,)).await?;
            crate::packaging_lifecycle::register_units(&records, tx, &["uom_id", "uom_ids"])
                .await?;

            let bypass_create_variant = ctx
                .get("create_product_product")
                .map(|v| !v.is_truthy())
                .unwrap_or(false);

            if !bypass_create_variant {
                let prod_model = this.env().records("product.product")?;
                let mut variant_values = Vec::new();
                let active_flags = records.cells(tx, "active").await?;
                for ((tmpl_id, (barcode, default_code, standard_price)), active) in
                    records.rec_ids().iter().zip(mirrored).zip(active_flags)
                {
                    let tmpl = this.browse(vec![tmpl_id.get()])?;
                    let attr_lines = tmpl.mapped(tx, ProductTemplate::ATTRIBUTE_LINE_IDS).await?;
                    if attr_lines.iter().flatten().next().is_none() {
                        let mut prod_vals = RawVals::new()
                            .set_cell("product_tmpl_id", Cell::Id(tmpl_id.get()))
                            .set_cell("active", active);
                        if let Some(bc) = barcode {
                            prod_vals = prod_vals.set_cell("barcode", Cell::Str(bc));
                        }
                        if let Some(dc) = default_code {
                            prod_vals = prod_vals.set_cell("default_code", Cell::Str(dc));
                        }
                        if let Some(standard_price) = standard_price {
                            prod_vals =
                                prod_vals.set_cell("standard_price", Cell::Decimal(standard_price));
                        }
                        variant_values.push(prod_vals);
                    } else if let Some(price) = standard_price {
                        // The attribute lines already created their combinations. The inverse
                        // can run before that happens, when there is no variant to price.
                        let variants = prod_model
                            .with_context([("active_test", Value::Bool(false))])
                            .search(
                                tx,
                                &Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id.get())?,
                            )
                            .await?;
                        if variants.len() == 1 {
                            variants
                                .write(
                                    tx,
                                    RawVals::new().set_cell("standard_price", Cell::Decimal(price)),
                                )
                                .await?;
                        }
                    }
                }
                if !variant_values.is_empty() {
                    prod_model.create(tx, variant_values).await?;
                }
            }

            let families: Vec<i64> = records.rec_ids().iter().map(|id| id.get()).collect();
            crate::barcode::reconcile(tx, this.env(), &families, &[], barcode_keys).await?;
            Ok(records)
        })
        .await
    }

    /// Release template claims and the claims of its cascaded variants.
    #[method(override)]
    async fn unlink(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        crate::barcode::refuse_bypass(this.env())?;
        let ids: Vec<i64> = this
            .as_records()
            .rec_ids()
            .iter()
            .map(|id| id.get())
            .collect();
        let families = ids.clone();
        let keys = crate::barcode::prepare(tx, this.env(), &families, &[], &[]).await?;
        sup.call(tx, this.as_records(), ()).await?;
        crate::barcode::reconcile(tx, this.env(), &families, &[], keys).await
    }

    /// Archive cascade: archiving a template archives its variants, and restoring it restores
    /// those its attribute lines still offer.
    #[method(override)]
    async fn write(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        tx.savepoint(async |tx| {
            crate::packaging_lifecycle::before_template_unit_write(this.as_records(), tx, &vals)
                .await?;
            let is_active_change = vals.get("active").cloned();
            let barcode_change = vals.get("barcode").cloned();

            crate::barcode::refuse_bypass(this.env())?;
            let families: Vec<i64> = this
                .as_records()
                .rec_ids()
                .iter()
                .map(|id| id.get())
                .collect();
            let relevant = vals.contains("barcode") || vals.contains("company_id");
            let barcode_keys = if relevant {
                crate::barcode::prepare(tx, this.env(), &families, &[], std::slice::from_ref(&vals))
                    .await?
            } else {
                Vec::new()
            };

            if let Some(Cell::Bool(false)) = is_active_change {
                let variant_ids = this
                    .mapped(tx, ProductTemplate::PRODUCT_VARIANT_IDS)
                    .await?;
                let ids: Vec<i64> = variant_ids
                    .into_iter()
                    .flatten()
                    .map(|id| id.get())
                    .collect();
                crate::bundle::check_archive(this.env(), tx, &ids).await?;
            }

            let returning: Vec<i64> = if is_active_change == Some(Cell::Bool(true)) {
                let actives = this.as_records().cells(tx, "active").await?;
                families
                    .iter()
                    .zip(actives)
                    .filter(|(_, active)| *active != Cell::Bool(true))
                    .map(|(id, _)| *id)
                    .collect()
            } else {
                Vec::new()
            };

            let units_changed = vals.contains("uom_id")
                || vals.contains("uom_ids")
                || vals.commands("uom_ids").is_some();
            sup.call(tx, this.as_records(), (vals,)).await?;
            if units_changed {
                crate::packaging_lifecycle::register_units(
                    this.as_records(),
                    tx,
                    &["uom_id", "uom_ids"],
                )
                .await?;
            }

            if let Some(Cell::Str(ref bc)) = barcode_change {
                let prod_model = this
                    .env()
                    .records("product.product")?
                    .with_context([("active_test", Value::Bool(false))]);
                for rec_id in this.as_records().rec_ids() {
                    let d_all = Domain::condition("product_tmpl_id", Operator::Eq, rec_id.get())?;
                    let variants = prod_model.search(tx, &d_all).await?;
                    if variants.len() == 1 {
                        let mut v_vals = RawVals::new();
                        v_vals.insert("barcode".into(), Cell::Str(bc.clone()));
                        variants.write(tx, v_vals).await?;
                    }
                }
            }

            // shortcut: a variant somebody archived before the product was archived returns with
            // it; keep the reason with the variant when that matters.
            let restored = crate::variant_generator::Changes {
                restored: true,
                ..Default::default()
            };
            for tmpl_id in returning {
                crate::variant_generator::sync_template_variants(
                    tx,
                    this.env(),
                    tmpl_id,
                    &restored,
                )
                .await?;
            }
            if is_active_change == Some(Cell::Bool(false)) {
                let variant_ids = this
                    .mapped(tx, ProductTemplate::PRODUCT_VARIANT_IDS)
                    .await?;
                let ids: Vec<i64> = variant_ids
                    .into_iter()
                    .flatten()
                    .map(|id| id.get())
                    .collect();
                if !ids.is_empty() {
                    let prod_model = this.env().records("product.product")?;
                    let mut v_vals = RawVals::new();
                    v_vals.insert("active".into(), Cell::Bool(false));
                    let variants = prod_model.browse(ids)?;
                    variants.write(tx, v_vals).await?;
                }
            }
            if relevant {
                crate::barcode::reconcile(tx, this.env(), &families, &[], barcode_keys).await?;
            }
            Ok(())
        })
        .await
    }

    /// Compute pointer to first variant and total variant count.
    #[compute(depends = ["product_variant_ids"])]
    async fn _compute_product_variant_id(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
        out: &mut Assign<'_, ProductTemplate>,
    ) -> Result<()> {
        let ids = this.as_records().rec_ids();
        let prod_model = this.env().records("product.product")?;

        for (index, tmpl_id) in ids.iter().enumerate() {
            let domain = Domain::condition("product_tmpl_id", Operator::In, row_of(tmpl_id))?;
            let variants = prod_model.search(tx, &domain).await?;
            let first = variants.rec_ids().first().copied();
            out.set(index, ProductTemplate::PRODUCT_VARIANT_ID, first)?;
        }
        Ok(())
    }

    #[compute(depends = ["product_variant_ids"])]
    async fn _compute_product_variant_count(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
        out: &mut Assign<'_, ProductTemplate>,
    ) -> Result<()> {
        let ids = this.as_records().rec_ids();
        let prod_model = this.env().records("product.product")?;

        for (index, tmpl_id) in ids.iter().enumerate() {
            let domain = Domain::condition("product_tmpl_id", Operator::In, row_of(tmpl_id))?;
            let count = prod_model.search_count(tx, &domain, None).await?;
            let count = i32::try_from(count).map_err(|_| {
                Error::programming(format!("variant count {count} does not fit an i32"))
            })?;
            out.set(index, ProductTemplate::PRODUCT_VARIANT_COUNT, count)?;
        }
        Ok(())
    }

    /// A product that is not `consu` cannot be tracked in inventory.
    #[compute(depends = ["type"])]
    async fn _compute_is_storable(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
        out: &mut Assign<'_, ProductTemplate>,
    ) -> Result<()> {
        let types = this.mapped(tx, ProductTemplate::TYPE).await?;
        let flags = this.mapped(tx, ProductTemplate::IS_STORABLE).await?;
        for (index, (kind, flag)) in types.into_iter().zip(flags).enumerate() {
            let storable = flag && kind.as_deref() == Some("consu");
            out.set(index, ProductTemplate::IS_STORABLE, storable)?;
        }
        Ok(())
    }

    /// Synchronize standard_price from variant to template.
    #[compute(depends = ["product_variant_ids", "product_variant_ids.standard_price"], depends_context = ["company"])]
    async fn _compute_standard_price(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
        out: &mut Assign<'_, ProductTemplate>,
    ) -> Result<()> {
        let products = this.env().records("product.product")?;
        let variants = products
            .search(
                tx,
                &Domain::condition("product_tmpl_id", Operator::In, this.ids())?,
            )
            .await?;
        let mut first_by_template = std::collections::BTreeMap::new();
        for (variant, parent) in variants
            .ids()
            .into_iter()
            .zip(variants.cells(tx, "product_tmpl_id").await?)
        {
            let Cell::Id(template) = parent else {
                return Err(Error::invariant("A product variant needs a template."));
            };
            first_by_template.entry(template).or_insert(variant);
        }
        let first = RecordSet::<crate::ProductProduct>::try_from(
            products.browse(first_by_template.values().copied())?,
        )?;
        let costs = first._get_standard_price(tx).await?;
        if costs.len() != first.len() {
            return Err(Error::invariant(
                "The cost provider must return one value per product.",
            ));
        }
        let by_variant: std::collections::BTreeMap<_, _> =
            first.ids().into_iter().zip(costs).collect();
        for (index, template) in this.ids().into_iter().enumerate() {
            let cost = first_by_template
                .get(&template)
                .map(|id| by_variant[id])
                .unwrap_or(Decimal::ZERO);
            out.set(index, ProductTemplate::STANDARD_PRICE, cost)?;
        }
        Ok(())
    }

    /// Inverse standard_price sets variant standard_price.
    #[method]
    async fn _set_standard_price(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let prod_model = this.env().records("product.product")?;
        let prices = this.mapped(tx, ProductTemplate::STANDARD_PRICE).await?;

        for (tmpl_id, price) in this.as_records().rec_ids().iter().zip(prices) {
            let domain = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id.get())?;
            let variants = prod_model.search(tx, &domain).await?;
            if !variants.is_empty() {
                let mut vals = RawVals::new();
                vals.insert("standard_price".into(), Cell::Decimal(price));
                variants.write(tx, vals).await?;
            }
        }
        Ok(())
    }

    /// Compute currency_id from company currency.
    #[compute(depends = ["company_id"], depends_context = ["company"])]
    async fn _compute_currency_id(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
        out: &mut Assign<'_, ProductTemplate>,
    ) -> Result<()> {
        for (index, currency) in company_currencies(this, tx).await?.into_iter().enumerate() {
            out.set(index, ProductTemplate::CURRENCY_ID, currency)?;
        }
        Ok(())
    }

    /// Compute cost_currency_id: the same company currency, assigned to its own field.
    #[compute(depends = ["company_id"], depends_context = ["company"])]
    async fn _compute_cost_currency_id(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
        out: &mut Assign<'_, ProductTemplate>,
    ) -> Result<()> {
        for (index, currency) in company_currencies(this, tx).await?.into_iter().enumerate() {
            out.set(index, ProductTemplate::COST_CURRENCY_ID, currency)?;
        }
        Ok(())
    }

    /// Synchronize barcode for single-variant products.
    #[compute(depends = ["product_variant_ids", "product_variant_ids.barcode"])]
    async fn _compute_barcode(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
        out: &mut Assign<'_, ProductTemplate>,
    ) -> Result<()> {
        let prod_model = this
            .env()
            .records("product.product")?
            .with_context([("active_test", Value::Bool(false))]);
        for (index, tmpl_id) in this.as_records().rec_ids().iter().enumerate() {
            let domain = Domain::condition("product_tmpl_id", Operator::In, row_of(tmpl_id))?;
            let variants = prod_model.search(tx, &domain).await?;
            if variants.len() == 1 {
                let bc = match variants.cell(tx, "barcode").await? {
                    Cell::Str(s) => Some(s),
                    _ => None,
                };
                out.set(index, ProductTemplate::BARCODE, bc)?;
            }
        }
        Ok(())
    }

    /// Inverse barcode sets variant barcode on single-variant products.
    #[method]
    async fn _set_barcode(this: &RecordSet<ProductTemplate>, tx: &mut Transaction) -> Result<()> {
        let prod_model = this
            .env()
            .records("product.product")?
            .with_context([("active_test", Value::Bool(false))]);
        let barcodes = this.mapped(tx, ProductTemplate::BARCODE).await?;

        for (tmpl_id, barcode_opt) in this.as_records().rec_ids().iter().zip(barcodes) {
            let domain = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id.get())?;
            let variants = prod_model.search(tx, &domain).await?;
            if variants.len() == 1 {
                let mut vals = RawVals::new();
                if let Some(bc) = barcode_opt {
                    vals.insert("barcode".into(), Cell::Str(bc));
                } else {
                    vals.insert("barcode".into(), Cell::Null);
                }
                variants.write(tx, vals).await?;
            }
        }
        Ok(())
    }

    /// Synchronize default_code for single-variant products.
    #[compute(depends = ["product_variant_ids", "product_variant_ids.default_code"])]
    async fn _compute_default_code(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
        out: &mut Assign<'_, ProductTemplate>,
    ) -> Result<()> {
        let prod_model = this.env().records("product.product")?;
        for (index, tmpl_id) in this.as_records().rec_ids().iter().enumerate() {
            let domain = Domain::condition("product_tmpl_id", Operator::In, row_of(tmpl_id))?;
            let variants = prod_model.search(tx, &domain).await?;
            if variants.len() == 1 {
                let dc = match variants.cell(tx, "default_code").await? {
                    Cell::Str(s) => Some(s),
                    _ => None,
                };
                out.set(index, ProductTemplate::DEFAULT_CODE, dc)?;
            }
        }
        Ok(())
    }

    /// Inverse default_code sets variant default_code on single-variant products.
    #[method]
    async fn _set_default_code(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let prod_model = this.env().records("product.product")?;
        let codes = this.mapped(tx, ProductTemplate::DEFAULT_CODE).await?;

        for (tmpl_id, code_opt) in this.as_records().rec_ids().iter().zip(codes) {
            let domain = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id.get())?;
            let variants = prod_model.search(tx, &domain).await?;
            if variants.len() == 1 {
                let mut vals = RawVals::new();
                if let Some(dc) = code_opt {
                    vals.insert("default_code".into(), Cell::Str(dc));
                } else {
                    vals.insert("default_code".into(), Cell::Null);
                }
                variants.write(tx, vals).await?;
            }
        }
        Ok(())
    }
}

impl ProductTemplate {
    /// Generate or synchronize variant matrix for template.
    pub async fn create_variant_matrix(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let changes = crate::variant_generator::Changes::default();
        for tmpl_id in this.as_records().rec_ids() {
            crate::variant_generator::sync_template_variants(
                tx,
                this.env(),
                tmpl_id.get(),
                &changes,
            )
            .await?;
        }
        Ok(())
    }

    /// On-demand variant creator for dynamic combinations.
    pub async fn create_or_get_dynamic_variant(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
        ptav_ids: &[i64],
    ) -> Result<Records> {
        let tmpl_id = this
            .as_records()
            .rec_ids()
            .first()
            .ok_or_else(|| Error::validation("No template"))?
            .get();
        crate::variant_generator::create_or_get_dynamic_variant(tx, this.env(), tmpl_id, ptav_ids)
            .await
    }
}

/// The currency of each template's company; a shared catalog entry takes the currency of the
/// active company, and no company at all is refused instead of guessing one.
async fn company_currencies(
    this: &RecordSet<ProductTemplate>,
    tx: &mut Transaction,
) -> Result<Vec<Option<RecId>>> {
    let comp_ids = this.mapped(tx, ProductTemplate::COMPANY_ID).await?;
    let mut currencies = Vec::with_capacity(comp_ids.len());
    for comp_opt in comp_ids {
        let target_comp_id = match comp_opt {
            Some(comp_id) => comp_id.get(),
            None => env_company_id(this.env(), "the currency of a product without company")?,
        };
        let currency_id = company_currency_id(tx, this.env(), target_comp_id).await?;
        currencies.push(RecId::from_real(currency_id));
    }
    Ok(currencies)
}
