// SPDX-License-Identifier: MIT OR Apache-2.0
//! Accountants enter the official tax rates of their companies (`security/ir.access.csv`). Every other
//! exchange rate, also a tax rate that all companies share, stays with administrators.
use erp_addon_base::ResCurrencyRate;
use erp_sdk::Operation;
use erp_sdk::prelude::*;

#[extend(ResCurrencyRate, addon = "account")]
struct TaxExchangeRate {}

#[methods(ResCurrencyRate, addon = "account")]
impl TaxExchangeRate {
    /// The write right is checked on the rate as it was. It is checked again on what the rate became,
    /// so that nobody turns a tax rate into a rate they may not enter.
    #[method(override)]
    async fn write(
        this: &RecordSet<ResCurrencyRate>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        if !vals.contains("rate_type_id") && !vals.contains("company_id") {
            return sup.call(tx, records, (vals,)).await;
        }
        tx.savepoint(async move |tx| {
            let () = sup.call(tx, records, (vals,)).await?;
            records.check_access(tx, Operation::Write).await
        })
        .await
    }
}
