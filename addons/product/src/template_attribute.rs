//! Template Attribute Lines (PTAL) and Values (PTAV).

use std::collections::BTreeMap;

use erp_sdk::Operation;
use erp_sdk::prelude::*;

use crate::variant_generator::{Changes, sync_template_variants, update_line_ptavs};

/// `product.template.attribute.line`: Configuration line on template binding an attribute to values.
#[model(
    name = "product.template.attribute.line",
    description = "Product Template Attribute Line",
    order = "id",
    company_access = parent(edge = "product_tmpl_id"),
)]
pub struct ProductTemplateAttributeLine {
    /// Parent product template.
    #[field(
        many2one,
        comodel = "product.template",
        required = true,
        ondelete = "cascade",
        index = true
    )]
    pub product_tmpl_id: Option<RecId>,

    /// Associated attribute.
    #[field(
        many2one,
        comodel = "product.attribute",
        required = true,
        index = true,
        string = "Attribute"
    )]
    pub attribute_id: Option<RecId>,

    /// Allowed attribute values on this line.
    #[field(
        many2many,
        comodel = "product.attribute.value",
        relation = "product_template_attribute_line_value_rel",
        string = "Values"
    )]
    pub value_ids: Vec<RecId>,

    /// Stored materialized PTAV records.
    #[field(
        one2many,
        comodel = "product.template.attribute.value",
        inverse_name = "attribute_line_id"
    )]
    pub product_template_value_ids: Vec<RecId>,

    /// Active flag.
    #[field(boolean, default = true)]
    pub active: bool,
}

#[methods(ProductTemplateAttributeLine, addon = "product")]
impl ProductTemplateAttributeLine {
    /// Ensure active line has at least one value.
    #[constrains("active", "value_ids")]
    async fn _check_valid_values(
        this: &RecordSet<ProductTemplateAttributeLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let actives = this
            .mapped(tx, ProductTemplateAttributeLine::ACTIVE)
            .await?;
        let all_values = this
            .mapped(tx, ProductTemplateAttributeLine::VALUE_IDS)
            .await?;
        for (index, active) in actives.into_iter().enumerate() {
            if active {
                let values = &all_values[index];
                if values.is_empty() {
                    return Err(Error::validation(
                        "The attribute line must contain at least one value.",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Nothing can create the variants of an attribute that makes them on demand, so a product
    /// with one would have no variant to buy or sell. Products that have one already keep it.
    #[constrains("attribute_id")]
    async fn _check_creation_mode(
        this: &RecordSet<ProductTemplateAttributeLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let attributes = this.as_records().related(tx, "attribute_id").await?;
        for attribute in attributes.iter() {
            if attribute.cell(tx, "create_variant").await? == Cell::Str("dynamic".into()) {
                let name = match attribute.cell(tx, "name").await? {
                    Cell::Str(name) => name.to_string(),
                    _ => String::new(),
                };
                return Err(Error::user(format!(
                    "The attribute {name} creates its variants Dynamically, which orders do not support yet: the product would have no variant to sell. Set the variant creation of the attribute to Instantly, or to Never when it needs no stock of its own."
                )));
            }
        }
        Ok(())
    }

    /// Ensure every value belongs to the declared attribute.
    #[constrains("attribute_id", "value_ids")]
    async fn _check_value_attribute_match(
        this: &RecordSet<ProductTemplateAttributeLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let val_model = this.env().records("product.attribute.value")?;
        let attr_ids = this
            .mapped(tx, ProductTemplateAttributeLine::ATTRIBUTE_ID)
            .await?;
        let all_values = this
            .mapped(tx, ProductTemplateAttributeLine::VALUE_IDS)
            .await?;

        for (index, attr_opt) in attr_ids.into_iter().enumerate() {
            if let Some(attr_id) = attr_opt {
                let values = &all_values[index];
                for val_id in values {
                    let val_rec = val_model.browse(vec![val_id.get()])?;
                    let actual_attr = val_rec.cell(tx, "attribute_id").await?;
                    if let Cell::Id(actual_id) = actual_attr
                        && actual_id != attr_id.get()
                    {
                        return Err(Error::validation(
                            "The attribute of the value must match the line attribute.",
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<ProductTemplateAttributeLine>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let records = sup.call(tx, this.as_records(), (vals_list,)).await?;
        Self::sync_lines(
            this,
            tx,
            records.rec_ids().iter().map(|r| r.get()).collect(),
        )
        .await?;
        Ok(records)
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<ProductTemplateAttributeLine>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        sup.call(tx, this.as_records(), (vals,)).await?;
        Self::sync_lines(
            this,
            tx,
            this.as_records()
                .rec_ids()
                .iter()
                .map(|r| r.get())
                .collect(),
        )
        .await
    }

    /// Taking a line off a product retires its values first, so its variants are replaced and
    /// the archived ones keep their combination. A line whose values are still in use stays
    /// archived.
    #[method(override)]
    async fn unlink(
        this: &RecordSet<ProductTemplateAttributeLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        this.as_records()
            .check_access(tx, Operation::Unlink)
            .await?;
        tx.savepoint(async |tx| {
            let actives = this.as_records().cells(tx, "active").await?;
            let open: Vec<i64> = this
                .ids()
                .into_iter()
                .zip(actives)
                .filter(|(_, active)| *active == Cell::Bool(true))
                .map(|(id, _)| id)
                .collect();
            this.as_records()
                .browse(open)?
                .write(tx, RawVals::new().set_cell("active", Cell::Bool(false)))
                .await?;
            let left = this
                .env()
                .records("product.template.attribute.value")?
                .with_context([("active_test", Value::Bool(false))])
                .search(
                    tx,
                    &Domain::condition("attribute_line_id", Operator::In, this.ids())?,
                )
                .await?
                .related(tx, "attribute_line_id")
                .await?
                .ids();
            let spent = this.ids().into_iter().filter(|id| !left.contains(id));
            sup.call(tx, &this.as_records().browse(spent)?, ()).await
        })
        .await
    }
}

impl ProductTemplateAttributeLine {
    /// Materialize the PTAVs of every line first, then regenerate the variants once per template,
    /// so a batch of lines never creates the intermediate variant matrices.
    async fn sync_lines(
        this: &RecordSet<ProductTemplateAttributeLine>,
        tx: &mut Transaction,
        line_ids: Vec<i64>,
    ) -> Result<()> {
        let mut templates: BTreeMap<i64, Changes> = BTreeMap::new();
        for line_id in line_ids {
            let line = this.browse(vec![line_id])?;
            if let Cell::Id(tmpl_id) = line.cell(tx, "product_tmpl_id").await? {
                let changes = templates.entry(tmpl_id).or_default();
                update_line_ptavs(tx, this.env(), line_id, changes).await?;
            }
        }
        for (tmpl_id, changes) in templates {
            sync_template_variants(tx, this.env(), tmpl_id, &changes).await?;
        }
        Ok(())
    }
}

/// `product.template.attribute.value`: Materialized join record with extra price and exclusions.
#[model(
    name = "product.template.attribute.value",
    description = "Product Template Attribute Value",
    order = "id",
    rec_name = "display_name",
    company_access = parent(edge = "product_tmpl_id"),
)]
pub struct ProductTemplateAttributeValue {
    /// Parent template.
    #[field(
        many2one,
        comodel = "product.template",
        required = true,
        ondelete = "cascade",
        index = true
    )]
    pub product_tmpl_id: Option<RecId>,

    /// Parent attribute line.
    #[field(
        many2one,
        comodel = "product.template.attribute.line",
        required = true,
        ondelete = "cascade",
        index = true
    )]
    pub attribute_line_id: Option<RecId>,

    /// Raw attribute value.
    #[field(
        many2one,
        comodel = "product.attribute.value",
        required = true,
        index = true
    )]
    pub product_attribute_value_id: Option<RecId>,

    /// Associated attribute.
    #[field(
        many2one,
        comodel = "product.attribute",
        index = true,
        string = "Attribute"
    )]
    pub attribute_id: Option<RecId>,

    /// Off for a value that was taken off the product and that an archived variant still has.
    #[field(boolean, default = true)]
    pub active: bool,

    /// Extra price added to variants having this value.
    #[field(float, digits = "Product Price")]
    pub price_extra: Decimal,

    /// Incompatible PTAVs on the same template (exclusion rules).
    #[field(
        many2many,
        comodel = "product.template.attribute.value",
        relation = "product_template_attribute_value_exclusion_rel",
        column1 = "product_template_attribute_value_id",
        column2 = "excluded_product_template_attribute_value_id"
    )]
    pub excluded_value_ids: Vec<RecId>,

    /// Display label.
    #[field(char, compute = "_compute_display_name")]
    pub display_name: Option<Arc<str>>,
}

#[methods(ProductTemplateAttributeValue, addon = "product")]
impl ProductTemplateAttributeValue {
    /// The
    /// attribute comes from the line, which always has one.
    #[compute(
        depends = [
            "product_attribute_value_id.name",
            "attribute_line_id.attribute_id.name"
        ],
        depends_context = ["display_attribute_name"]
    )]
    async fn _compute_display_name(
        this: &RecordSet<ProductTemplateAttributeValue>,
        tx: &mut Transaction,
        out: &mut Assign<'_, ProductTemplateAttributeValue>,
    ) -> Result<()> {
        let with_attribute = this
            .env()
            .context()
            .get("display_attribute_name")
            .map(|v| v.is_truthy())
            .unwrap_or(true);
        let val_model = this.env().records("product.attribute.value")?;
        let line_model = this.env().records("product.template.attribute.line")?;
        let attr_model = this.env().records("product.attribute")?;
        let val_ids = this
            .mapped(
                tx,
                ProductTemplateAttributeValue::PRODUCT_ATTRIBUTE_VALUE_ID,
            )
            .await?;
        let line_ids = this
            .mapped(tx, ProductTemplateAttributeValue::ATTRIBUTE_LINE_ID)
            .await?;

        for (index, (val_opt, line_opt)) in val_ids.into_iter().zip(line_ids).enumerate() {
            let label = match val_opt {
                Some(val_id) => {
                    let value = match val_model
                        .browse(vec![val_id.get()])?
                        .cell(tx, "name")
                        .await?
                    {
                        Cell::Str(s) => s.to_string(),
                        _ => String::new(),
                    };
                    match (with_attribute, line_opt) {
                        (true, Some(line_id)) => {
                            let attr = line_model
                                .browse(vec![line_id.get()])?
                                .cell(tx, "attribute_id")
                                .await?;
                            let attribute = match attr {
                                Cell::Id(id) => {
                                    match attr_model.browse(vec![id])?.cell(tx, "name").await? {
                                        Cell::Str(s) => s.to_string(),
                                        _ => String::new(),
                                    }
                                }
                                _ => String::new(),
                            };
                            format!("{attribute}: {value}")
                        }
                        _ => value,
                    }
                }
                None => String::new(),
            };
            out.set(
                index,
                ProductTemplateAttributeValue::DISPLAY_NAME,
                Some(label.into()),
            )?;
        }
        Ok(())
    }
}
