// SPDX-License-Identifier: MIT OR Apache-2.0
//! An inventory user's company-local warehouse preference.
use erp_sdk::prelude::*;

#[extend(ResUsers, addon = "stock", check_company_auto = true)]
struct StockUser {
    /// Preferred warehouse in the active company. Base's self-service field mask limits
    /// ordinary writes to the user's own record; this preference grants no stock access.
    #[field(
        many2one,
        comodel = "stock.warehouse",
        company_dependent = true,
        check_company = true,
        user_writeable,
        string = "Preferred warehouse"
    )]
    pub property_warehouse_id: Option<RecId>,
}

#[methods(ResUsers, addon = "stock")]
impl StockUser {
    #[constrains("group_ids")]
    async fn _stock_bootstrap_scheduler(
        this: &RecordSet<ResUsers>,
        tx: &mut Transaction,
    ) -> Result<()> {
        if this.env().principal().kind() != erp_sdk::PrincipalKind::System
            || this.env().registry().model("ir.model.data").is_none()
        {
            return Ok(());
        }
        // Only a real administrator can complete a pending bootstrap. The stock user created
        // by provision() is never an administrator, so its own constraint cannot recurse.
        let rows = tx
            .query(
                "SELECT 1 FROM ir_model_data a JOIN res_groups_users_rel r ON r.gid=a.res_id
                 WHERE a.module='base' AND a.name='group_system' AND a.model='res.groups'
                   AND r.uid=ANY($1::bigint[])
                   AND EXISTS (SELECT 1 FROM ir_model_data
                               WHERE module='stock' AND name='reservation_contact')
                   AND NOT EXISTS (SELECT 1 FROM ir_model_data
                                   WHERE module='stock' AND name='user_reservation') LIMIT 1",
                &[&this.ids()],
            )
            .await?;
        if !rows.is_empty() {
            crate::reservation_scheduler::provision(tx, this.env()).await?;
        }
        Ok(())
    }
}
