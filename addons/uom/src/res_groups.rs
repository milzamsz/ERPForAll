// SPDX-License-Identifier: MIT OR Apache-2.0
//! Add the installed UoM feature classification to the ordinary light-group extension chain.
use erp_addon_base::ResGroups;
use erp_sdk::prelude::*;

#[extend(ResGroups, addon = "uom")]
struct UomGroups {}

#[methods(ResGroups, addon = "uom")]
impl UomGroups {
    #[method(override)]
    async fn _get_light_group_xmlids(
        this: &RecordSet<ResGroups>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<Vec<String>> {
        let mut groups: Vec<String> = sup.call(tx, this.as_records(), ()).await?;
        if !groups.iter().any(|id| id == "uom.group_uom") {
            groups.push("uom.group_uom".to_owned());
        }
        Ok(groups)
    }

    /// Settings enables multiple units for all internal users. Preserve installations
    /// that already enable the feature through the designated system user.
    #[method]
    async fn _is_uom_feature_enabled(
        this: &RecordSet<ResGroups>,
        tx: &mut Transaction,
    ) -> Result<bool> {
        let ids =
            erp_addon_base::group_graph::groups_by_xmlid(tx, &["uom.group_uom", "base.group_user"])
                .await?;
        let [Some(group_id), Some(internal)] = ids.as_slice() else {
            return Err(Error::programming(
                "The installed UoM or internal user group identity is missing.",
            ));
        };
        // Read global configuration independently of the current caller's memberships.
        let metadata = this.env().sudo(true);
        let group = metadata.records("res.groups")?.browse([*group_id])?;
        let implied_by = group.related(tx, "all_implied_by_ids").await?.ids();
        if implied_by.contains(internal) {
            return Ok(true);
        }
        let root = metadata
            .records("res.users")?
            .browse([erp_sdk::SUPERUSER_ID.get()])?;
        let direct = root.related(tx, "group_ids").await?.ids();
        Ok(direct.iter().any(|id| implied_by.contains(id)))
    }

    /// Rebalance only after data loading has published the feature group's XML identity.
    /// Data-callable for the install/upgrade file; not exposed as an RPC method.
    #[method]
    #[data_callable(model)]
    async fn _uom_reclassify_light_groups(
        this: &RecordSet<ResGroups>,
        tx: &mut Transaction,
    ) -> Result<()> {
        this.as_records()
            .call::<(), ()>(tx, "_apply_group_regular", ())
            .await
    }
}
