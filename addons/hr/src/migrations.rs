// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::migrations::SemverVersion;
use erp_sdk::prelude::*;

/// Before 1.11 the employee form took a wage and an end date next to those of Contract History,
/// and payroll ignored them. The form no longer shows them for an employee with a contract, so
/// name the employees where HR has to check the contract. A sealed wage cannot be compared here.
#[erp_sdk::migration(addon = "hr", version = "1.11", stage = post)]
async fn list_ignored_terms(tx: &mut Transaction, _from: &SemverVersion) -> Result<()> {
    let rows = tx
        .query(
            "SELECT e.id::int8 FROM hr_employee e \
             JOIN LATERAL (SELECT v.wage, v.date_end FROM hr_employee_version v \
                 WHERE v.employee_id = e.id AND v.state IN ('running', 'expired') \
                 ORDER BY (v.date_start <= CURRENT_DATE \
                           AND COALESCE(v.date_end, CURRENT_DATE) >= CURRENT_DATE) DESC, \
                     (v.date_start > CURRENT_DATE) DESC, abs(v.date_start - CURRENT_DATE), v.id DESC \
                 LIMIT 1) v ON true \
             WHERE e.active IS TRUE \
               AND (e.contract_date_end <> COALESCE(v.date_end, 'infinity') \
                 OR CASE WHEN pg_typeof(e.wage) = 'numeric'::regtype \
                          AND pg_typeof(v.wage) = 'numeric'::regtype \
                      THEN e.wage::text::numeric <> 0 \
                       AND e.wage::text::numeric <> COALESCE(v.wage::text::numeric, 0) END) \
             ORDER BY e.id",
            &[],
        )
        .await?;
    if !rows.is_empty() {
        let ids: Vec<i64> = rows.iter().map(|row| row.get(0)).collect();
        tracing::warn!(
            target: "erp::migration",
            employee_ids = ?ids,
            "hr 1.11: the wage or the contract end date on these employees differs from their current contract; payroll uses the contract, check it in Contract History"
        );
    }
    Ok(())
}
