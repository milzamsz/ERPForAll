// SPDX-License-Identifier: MIT OR Apache-2.0
//! Explicit substitutions belong to the position, never to another position using the same tax.
use erp_sdk::prelude::*;

#[model(name = "account.fiscal.position.tax", description = "Fiscal tax mapping",
    company_access = direct(field = "company_id", branch = "ancestor", empty = "deny"),
    company_match = "parent_of",
    unique_indexes = [("_pair_uniq", "(position_id, tax_src_id, COALESCE(tax_dest_id, 0))", "This tax mapping already exists.")])]
pub struct FiscalTax {
    #[field(
        many2one,
        comodel = "account.fiscal.position",
        required = true,
        ondelete = "cascade"
    )]
    position_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "position_id.company_id",
        store = true
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.tax",
        required = true,
        check_company = true,
        ondelete = "restrict",
        string = "Tax Source"
    )]
    tax_src_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.tax",
        check_company = true,
        ondelete = "restrict",
        string = "Tax Destination",
        help = "Leave empty to remove the source tax."
    )]
    tax_dest_id: Option<RecId>,
}

#[methods(FiscalTax, addon = "account")]
impl FiscalTax {
    #[constrains("position_id", "tax_src_id", "tax_dest_id")]
    async fn _check_mapping(this: &RecordSet<FiscalTax>, tx: &mut Transaction) -> Result<()> {
        let positions = this.as_records().related(tx, "position_id").await?;
        // Direct child edits have to serialize with edits through the owner form too.
        super::validation::fence(&positions, tx, &[]).await?;
        validate(tx, &positions.ids(), &[]).await?;
        adopt(tx, this.env(), &positions.ids()).await
    }
}

// Integrity only. Include hidden rows when changing a tax or moving a position to a different company.
pub(crate) async fn validate(tx: &mut Transaction, positions: &[i64], taxes: &[i64]) -> Result<()> {
    tx.flush().await?;
    let invalid = tx
        .query(
            "SELECT 1 FROM account_fiscal_position_tax m
         JOIN account_fiscal_position p ON p.id=m.position_id
         JOIN account_tax s ON s.id=m.tax_src_id
         LEFT JOIN account_tax d ON d.id=m.tax_dest_id
         WHERE (p.id=ANY($1::int8[]) OR s.id=ANY($2::int8[]) OR d.id=ANY($2::int8[]))
           AND (s.company_id<>p.company_id OR s.type_tax_use NOT IN ('sale','purchase')
                OR d.company_id<>p.company_id OR d.type_tax_use<>s.type_tax_use
                OR EXISTS (SELECT 1 FROM account_fiscal_position_tax other
                           WHERE other.position_id=m.position_id AND other.tax_src_id=m.tax_src_id
                           AND (other.tax_dest_id IS NULL)<>(m.tax_dest_id IS NULL)))
         LIMIT 1",
            &[&positions, &taxes],
        )
        .await?;
    if !invalid.is_empty() {
        return Err(Error::validation(
            "Use sales or purchase taxes of the same type and fiscal position company. A source tax may be removed or replaced, never both.",
        ));
    }
    Ok(())
}

/// Preserve the order of the old destination relation. Retain its availability links and
/// original_tax_ids for other consumers, without resurrecting a deleted mapping on upgrade.
#[erp_sdk::migration(addon = "account", version = "1.45", stage = post)]
pub async fn backfill_fiscal_tax_lines(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    tx.flush().await?;
    let ids = tx.query(
        "SELECT DISTINCT r.account_fiscal_position_id FROM account_fiscal_position_account_tax_rel r
         JOIN account_tax_alternatives a ON a.dest_tax_id=r.account_tax_id", &[]).await?
        .iter().map(|row| row.get::<_, i64>(0)).collect::<Vec<_>>();
    adopt(tx, &tx.env(), &ids).await
}

// The first explicit edit also converts positions created by old API clients after upgrade.
// Mark them before creating the remaining pairs so nested dispatch cannot re-import them.
async fn adopt(tx: &mut Transaction, env: &Env, positions: &[i64]) -> Result<()> {
    if positions.is_empty() {
        return Ok(());
    }
    let changed = tx
        .query(
            "UPDATE account_fiscal_position SET tax_mapping_migrated=true
         WHERE id=ANY($1::int8[]) AND tax_mapping_migrated IS NOT TRUE RETURNING id",
            &[&positions],
        )
        .await?;
    if changed.is_empty() {
        return Ok(());
    }
    let changed = changed
        .iter()
        .map(|row| row.get::<_, i64>(0))
        .collect::<Vec<_>>();
    tx.invalidate_model("account.fiscal.position", Some(&["tax_mapping_migrated"]))
        .await?;
    let rows = tx
        .query(
            "SELECT r.account_fiscal_position_id, a.src_tax_id, a.dest_tax_id
         FROM account_fiscal_position_account_tax_rel r
         JOIN account_tax_alternatives a ON a.dest_tax_id=r.account_tax_id
         JOIN account_tax d ON d.id=a.dest_tax_id
         WHERE r.account_fiscal_position_id=ANY($1::int8[])
           AND NOT EXISTS (SELECT FROM account_fiscal_position_tax m
              WHERE m.position_id=r.account_fiscal_position_id AND m.tax_src_id=a.src_tax_id)
         ORDER BY r.account_fiscal_position_id, d.sequence, d.id, a.src_tax_id",
            &[&changed],
        )
        .await?;
    if !rows.is_empty() {
        let vals = rows
            .iter()
            .map(|row| {
                RawVals::new()
                    .set_cell("position_id", Cell::Id(row.get(0)))
                    .set_cell("tax_src_id", Cell::Id(row.get(1)))
                    .set_cell("tax_dest_id", Cell::Id(row.get(2)))
            })
            .collect();
        env.records("account.fiscal.position.tax")?
            .create(tx, vals)
            .await?;
    }
    Ok(())
}
