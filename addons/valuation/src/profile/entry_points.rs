// SPDX-License-Identifier: MIT OR Apache-2.0
//! Shared Settings, company feature flag and the product-to-simulator entry point.
use erp_sdk::prelude::*;
use erp_sdk::settings::{Feature, PanelItemDecl, PanelItemValue, ScopeKind, SettingsScope};

// Retain setup and historical financial reports. Operational adjustments require
// an effective primary book, including when opened from a saved menu bookmark.
erp_sdk::feature_gates!(&[(
    Feature::CompanyField("inventory_perpetual_enabled"),
    &[
        "valuation.menu_cost_adjustments",
        "valuation.action_cost_adjustments"
    ],
)]);

fn items() -> Result<Vec<PanelItemDecl>> {
    Ok(vec![
        PanelItemDecl::module_toggle(
            "valuation.module_approvals",
            "Install My approvals",
            "approvals",
        )?
        .app("account")?
        .block("Inventory accounting")?
        .sequence(16)
        .access(&["base.group_system"])?,
        PanelItemDecl::menu_link(
            "valuation.posting_books",
            "Configure inventory accounting",
            "valuation.menu_posting_books",
        )?
        .app("account")?
        .block("Inventory accounting")?
        .sequence(15)
        .scope(ScopeKind::Company)
        .access(&["account.group_account_manager"])?,
    ])
}
fn panel_value<'a>(
    _: &'a Env,
    _: &'a mut Transaction,
    _: &'a SettingsScope,
    key: &'a str,
) -> erp_sdk::BoxFuture<'a, Result<PanelItemValue>> {
    Box::pin(async move {
        Err(Error::programming(format!(
            "Inventory accounting has no dynamic Settings value for {key}."
        )))
    })
}
erp_sdk::settings_panel_items!(items, panel_value);

erp_sdk::model_ref!(Company = "res.company");
#[extend(Company, addon = "valuation")]
struct CompanyPolicy {
    #[field(
        boolean,
        compute = "_compute_inventory_perpetual_enabled",
        string = "Perpetual inventory posting"
    )]
    inventory_perpetual_enabled: bool,
}
#[methods(Company, addon = "valuation")]
impl CompanyPolicy {
    #[compute(depends_context=["allowed_company_ids"])]
    async fn _compute_inventory_perpetual_enabled(
        this: &RecordSet<Company>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Company>,
    ) -> Result<()> {
        let ids = this.as_records().ids();
        let rows=tx.query("SELECT DISTINCT b.company_id::bigint FROM stock_posting_book b JOIN res_company c ON c.id=b.company_id WHERE b.company_id=ANY($1) AND b.purpose='primary' AND b.published AND (CURRENT_TIMESTAMP AT TIME ZONE COALESCE(NULLIF(c.tz,''),'UTC'))::date <@ daterange(b.effective_from,b.effective_to,'[]')",&[&ids]).await?;
        let enabled = rows
            .into_iter()
            .map(|r| r.try_get::<_, i64>(0).map_err(super::resolve::db))
            .collect::<Result<std::collections::BTreeSet<_>>>()?;
        for (i, id) in ids.iter().enumerate() {
            out.set(
                i,
                CompanyPolicy::INVENTORY_PERPETUAL_ENABLED,
                enabled.contains(id),
            )?;
        }
        Ok(())
    }
}

erp_sdk::model_ref!(Variant = "product.product");
#[extend(Variant, addon = "valuation")]
struct ProductPreview {}
#[methods(Variant, addon = "valuation")]
impl ProductPreview {
    #[method]
    #[rpc(effect=read)]
    async fn action_preview_inventory_posting(
        this: &RecordSet<Variant>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let variant = this.ensure_one()?;
        variant
            .as_records()
            .check_access(tx, erp_sdk::Operation::Read)
            .await?;
        let env = this.env();
        if !tx.has_group(env, "account.group_account_readonly").await? {
            return Err(Error::access(
                "Accounting access is required to preview inventory accounts.",
            ));
        }
        let company = env
            .company_id()?
            .ok_or_else(|| Error::validation("Select a company to preview inventory posting."))?;
        let dates=tx.query("SELECT (CURRENT_TIMESTAMP AT TIME ZONE COALESCE(NULLIF(tz,''),'UTC'))::date FROM res_company WHERE id=$1",&[&company]).await?;
        let date: Date = dates
            .first()
            .ok_or_else(|| Error::validation("The selected company no longer exists."))?
            .try_get(0)
            .map_err(super::resolve::db)?;
        let rows = tx
            .query(super::resolve::PRIMARY_BOOKS, &[&company, &date])
            .await?;
        let mut defaults = erp_sdk::serde_json::json!({"default_product_id":variant.as_records().ids()[0],"default_accounting_date":date.to_string(),"default_event":"receipt"});
        if let Some(row) = rows.first() {
            defaults["default_book_id"] =
                erp_sdk::serde_json::json!(row.try_get::<_, i64>(0).map_err(super::resolve::db)?);
        }
        Ok(Value::Json(Arc::new(
            erp_sdk::serde_json::json!({"type":"ir.actions.act_window","name":"Preview Inventory Posting","res_model":"stock.posting.preview","target":"new","views":[[false,"form"]],"context":defaults}),
        )))
    }
}
