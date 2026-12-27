// SPDX-License-Identifier: MIT OR Apache-2.0
//! HR corrects, ends or removes an allocation while the leave already approved keeps its cover.
use crate::{
    entitlement::{refuse_shortage, shortages},
    models::Allocation,
    schedule::{db, fence, today},
};
use erp_sdk::{Operation, prelude::*};

async fn change(
    tx: &mut Transaction,
    allocations: &Records,
    operation: Operation,
    work: impl AsyncFnOnce(&mut Transaction) -> Result<()>,
) -> Result<()> {
    allocations.check_access(tx, operation).await?;
    tx.flush().await?;
    let ids = allocations.ids();
    let receipts = tx
        .query(
            "SELECT id FROM hr_leave_history_grant WHERE allocation_id=ANY($1::bigint[]) LIMIT 1",
            &[&ids],
        )
        .await?;
    if !receipts.is_empty() {
        return Err(Error::validation(
            "This allocation belongs to a restored leave history and keeps its signed evidence. Add another allocation for a difference.",
        ));
    }
    let rows = tx
        .query(
            "SELECT DISTINCT employee_id::bigint,company_id::bigint,type_id::bigint
               FROM hr_leave_allocation WHERE id=ANY($1::bigint[]) ORDER BY 1,2,3",
            &[&ids],
        )
        .await?;
    tx.savepoint(async |tx| {
        let mut known = Vec::with_capacity(rows.len());
        for row in &rows {
            let employee: i64 = row.try_get(0).map_err(db)?;
            let company: i64 = row.try_get(1).map_err(db)?;
            let kind: i64 = row.try_get(2).map_err(db)?;
            fence(tx, employee).await?;
            let day = today(tx, allocations.env(), company).await?;
            let short = shortages(tx, employee, company, kind, day).await?;
            known.push((employee, company, kind, day, short));
        }
        work(tx).await?;
        for (employee, company, kind, day, before) in known {
            let after = shortages(tx, employee, company, kind, day).await?;
            refuse_shortage(&before, &after)?;
        }
        Ok(())
    })
    .await
}

#[methods(Allocation, addon = "hr_leave")]
impl Allocation {
    #[method(override)]
    async fn write(
        this: &RecordSet<Allocation>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if ["employee_id", "company_id", "type_id"]
            .iter()
            .any(|field| vals.contains(field))
        {
            return Err(Error::validation(
                "An allocation keeps its employee, company and leave type. Delete it and add the right one.",
            ));
        }
        let records = this.as_records();
        change(tx, records, Operation::Write, async |tx| {
            sup.call(tx, records, (vals,)).await
        })
        .await
    }

    #[method(override)]
    async fn unlink(this: &RecordSet<Allocation>, tx: &mut Transaction, sup: Super) -> Result<()> {
        let records = this.as_records();
        change(tx, records, Operation::Unlink, async |tx| {
            sup.call(tx, records, ()).await
        })
        .await
    }
}
