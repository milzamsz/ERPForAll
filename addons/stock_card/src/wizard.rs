// SPDX-License-Identifier: MIT OR Apache-2.0
//! `stock.card.wizard`: the options dialog of the Stock Card. The report screen has no generic UI
//! for a provider's options, so this small transient model collects them and its button returns the
//! `reporting.report` client action with the options filled in. The product forms open the same
//! dialog with their products prefilled.

use std::sync::Arc;

use erp_addon_product::{ProductProduct, ProductTemplate};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use erp_sdk::{Load, Operation, ValueMap};

use crate::scope::{CardOptions, day};

/// The options dialog of the Stock Card.
#[model(
    name = "stock.card.wizard",
    description = "Stock Card",
    kind = "transient",
    transient_max_age_seconds = 3600,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct StockCardWizard {
    /// First day of the period.
    #[field(date, required = true, string = "From")]
    pub date_from: Option<Date>,
    /// Last day of the period.
    #[field(date, required = true, string = "To")]
    pub date_to: Option<Date>,
    /// The company of the card.
    #[field(many2one, comodel = "res.company", required = true, string = "Company")]
    pub company_id: Option<RecId>,
    /// All internal and transit locations of this warehouse (when no location is chosen).
    #[field(
        many2one,
        comodel = "stock.warehouse",
        check_company = true,
        string = "Warehouse"
    )]
    pub warehouse_id: Option<RecId>,
    /// One internal or transit location.
    #[field(
        many2one,
        comodel = "stock.location",
        domain = [("usage", "in", ["internal", "transit"])],
        check_company = true,
        string = "Location"
    )]
    pub location_id: Option<RecId>,
    /// Count the sub-locations of the location.
    #[field(boolean, default = true, string = "Include Sub-locations")]
    pub include_children: bool,
    /// Only these products.
    #[field(
        many2many,
        comodel = "product.product",
        relation = "stock_card_wizard_product_rel",
        column1 = "wizard_id",
        column2 = "product_id",
        string = "Products"
    )]
    pub product_ids: Vec<RecId>,
    /// Only products of these categories.
    #[field(
        many2many,
        comodel = "product.category",
        relation = "stock_card_wizard_categ_rel",
        column1 = "wizard_id",
        column2 = "categ_id",
        string = "Product Categories"
    )]
    pub categ_ids: Vec<RecId>,
    /// Only these lots or serial numbers.
    #[field(
        many2many,
        comodel = "stock.lot",
        relation = "stock_card_wizard_lot_rel",
        column1 = "wizard_id",
        column2 = "lot_id",
        string = "Lots/Serial Numbers"
    )]
    pub lot_ids: Vec<RecId>,
    /// Also list products with no opening balance and no move.
    #[field(boolean, default = false, string = "Show Products Without Moves")]
    pub show_no_moves: bool,
}

fn to_value(json: &Json) -> Value {
    match json {
        Json::Null => Value::False,
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => n.as_i64().map_or(Value::False, Value::Int),
        Json::String(s) => Value::str(s),
        Json::Array(items) => Value::list(items.iter().map(to_value)),
        Json::Object(map) => Value::Map(Arc::new(
            map.iter()
                .map(|(k, v)| (k.clone(), to_value(v)))
                .collect::<ValueMap>(),
        )),
    }
}

fn ids_of(value: &Value) -> Vec<i64> {
    match value {
        Value::List(items) => items
            .iter()
            .filter_map(|item| match item {
                Value::Int(n) if *n > 0 => Some(*n),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The id of a record the caller named in a dialog field.
fn id_of(value: &Value) -> Option<i64> {
    match value {
        Value::Int(n) if *n > 0 => Some(*n),
        _ => None,
    }
}

/// The id of the Stock Card report record.
async fn report_id(tx: &mut Transaction) -> Result<i64> {
    let rows = tx
        .query(
            "SELECT res_id::bigint FROM ir_model_data \
             WHERE model = 'reporting.report' AND module = 'stock_card' AND name = 'report_stock_card'",
            &[],
        )
        .await?;
    let [row] = rows.as_slice() else {
        return Err(Error::invariant("The Stock Card report is missing."));
    };
    row.try_get::<_, i64>(0)
        .map_err(|e| Error::db("Cannot read the Stock Card report.").with_source(e))
}

/// The client action that opens the report with these options.
fn report_action(report: i64, company: i64, from: Date, to: Date, provider: &CardOptions) -> Value {
    to_value(&json!({
        "type": "ir.actions.client",
        "tag": "reporting.report",
        "name": "Stock Card",
        "target": "current",
        "params": {
            "report": report,
            "options": {
                "companies": [company],
                "date": {"preset": "custom", "from": day(from), "to": day(to)},
                "provider": provider.to_map(),
            }
        }
    }))
}

#[methods(StockCardWizard, addon = "stock_card")]
impl StockCardWizard {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<StockCardWizard>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let mut values: ValueMap = sup.call(tx, this.as_records(), (names.clone(),)).await?;
        let asked = |name: &str| names.iter().any(|n| n == name);
        let today = this.env().context_today()?;
        if asked("date_to") && !values.contains_key("date_to") {
            values.insert("date_to".to_owned(), Value::Date(today));
        }
        if asked("date_from") && !values.contains_key("date_from") {
            let (y, m, _) = today.ymd();
            let first = Date::from_ymd(y, m, 1)
                .ok_or_else(|| Error::internal("The first day of the month is out of range."))?;
            values.insert("date_from".to_owned(), Value::Date(first));
        }
        if asked("company_id")
            && !values.contains_key("company_id")
            && let Some(company) = this.env().company_id()?
        {
            values.insert("company_id".to_owned(), Value::Int(company));
        }
        Ok(values)
    }

    /// Open the Stock Card report with the dialog's options.
    #[method]
    #[rpc(effect = read)]
    pub async fn action_open_report(
        this: &RecordSet<StockCardWizard>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let wizard = this.as_records().ensure_one()?;
        wizard.check_access(tx, Operation::Read).await?;
        let rows = wizard
            .read_rows(
                tx,
                &[
                    "date_from",
                    "date_to",
                    "company_id",
                    "warehouse_id",
                    "location_id",
                    "include_children",
                    "product_ids",
                    "categ_ids",
                    "lot_ids",
                    "show_no_moves",
                ],
                Load::Raw,
            )
            .await?;
        let row = rows
            .iter()
            .next()
            .map(Value::Row)
            .ok_or_else(|| Error::validation("The Stock Card dialog is not readable."))?;
        let field = |name: &str| -> Result<Value> {
            row.dict()
                .ok_or_else(|| Error::internal("The Stock Card dialog row is not a batch handle."))?
                .get(name)
        };
        let (Value::Date(from), Value::Date(to)) = (field("date_from")?, field("date_to")?) else {
            return Err(Error::validation("Choose the first and the last day."));
        };
        if from > to {
            return Err(Error::validation(
                "The first day must not be after the last day.",
            ));
        }
        let company =
            id_of(&field("company_id")?).ok_or_else(|| Error::validation("Choose a company."))?;
        let warehouse = id_of(&field("warehouse_id")?);
        let location = id_of(&field("location_id")?);
        let include_children = !matches!(
            field("include_children")?,
            Value::False | Value::Bool(false)
        );
        if warehouse.is_some() && location.is_some() {
            return Err(Error::validation(
                "Choose a warehouse or a location, not both.",
            ));
        }
        let provider = CardOptions {
            warehouse,
            location,
            include_children: include_children || location.is_none(),
            products: ids_of(&field("product_ids")?),
            categories: ids_of(&field("categ_ids")?),
            lots: ids_of(&field("lot_ids")?),
            show_no_moves: !matches!(field("show_no_moves")?, Value::False | Value::Bool(false)),
        };
        let report = report_id(tx).await?;
        Ok(report_action(report, company, from, to, &provider))
    }
}

/// The dialog, with `products` prefilled.
fn dialog_action(products: &[i64]) -> Value {
    to_value(&json!({
        "type": "ir.actions.act_window",
        "name": "Stock Card",
        "res_model": "stock.card.wizard",
        "target": "new",
        "views": [[false, "form"]],
        "context": {"default_product_ids": products},
    }))
}

/// `product.template` with the Stock Card button.
#[extend(ProductTemplate, addon = "stock_card")]
pub struct ProductTemplateStockCard {}

#[methods(ProductTemplate, addon = "stock_card")]
impl ProductTemplateStockCard {
    /// Open the Stock Card dialog for the variants of this product.
    #[method]
    #[rpc(effect = read)]
    async fn action_open_stock_card(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let records = this.as_records();
        records.check_access(tx, Operation::Read).await?;
        let id = records.ensure_one()?.int()?;
        let variants = this
            .env()
            .records("product.product")?
            .search(tx, &Domain::field("product_tmpl_id")?.eq(id))
            .await?
            .ids();
        Ok(dialog_action(&variants))
    }
}

/// `product.product` with the Stock Card button.
#[extend(ProductProduct, addon = "stock_card")]
pub struct ProductProductStockCard {}

#[methods(ProductProduct, addon = "stock_card")]
impl ProductProductStockCard {
    /// Open the Stock Card dialog for this variant.
    #[method]
    #[rpc(effect = read)]
    async fn action_open_stock_card(
        this: &RecordSet<ProductProduct>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let records = this.as_records();
        records.check_access(tx, Operation::Read).await?;
        let id = records.ensure_one()?.int()?;
        Ok(dialog_action(&[id]))
    }
}
