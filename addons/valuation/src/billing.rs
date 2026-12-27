// SPDX-License-Identifier: MIT OR Apache-2.0
//! Freeze the PO source and GRNI account on vendor-bill posting, including partial bills.
//! The expense/GRNI substitution and its audit evidence roll back with the original posting.
use crate::profile;
mod cutover;
mod variance;
use erp_sdk::prelude::*;
use std::collections::BTreeMap;
pub(crate) use variance::{check_variance_source, touch_source, variance_account};

erp_sdk::model_ref!(Bill = "account.move");

erp_sdk::model_ref!(Evidence = "stock.cost.ledger.row");

#[model(inherit=[Evidence],name = "stock.cost.bill.clearing", description = "Inventory bill clearing", rec_name = "bill_id", log_access = false,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [("_line","UNIQUE(bill_line_id)","An invoice line has one inventory clearing entry.")],
    indexes = [("_source","(company_id, purchase_line_id, recognition_date)")])]
struct BillClearing {
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required = true
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move",
        ondelete = "restrict",
        required = true
    )]
    bill_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move.line",
        ondelete = "restrict",
        required = true
    )]
    bill_line_id: Option<RecId>,
    // The valuation addon can be installed before Purchase.
    #[field(bigint, required = true)]
    purchase_line_id: erp_sdk::BigInt,
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "restrict",
        required = true
    )]
    product_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required = true
    )]
    account_id: Option<RecId>,
    #[field(date, required = true)]
    recognition_date: Option<Date>,
    #[field(float, digits = 0, required = true, string = "Billed in stock unit")]
    quantity: Decimal,
    #[field(
        float,
        digits = 0,
        required = true,
        string = "Clearing debit in company currency"
    )]
    value: Decimal,
    #[field(float, digits = 0, string = "Opening quantity in stock units")]
    opening_quantity: Decimal,
    #[field(float, digits = 0, string = "Opening clearing in company currency")]
    opening_value: Decimal,
    #[field(
        many2one,
        comodel = "account.move",
        ondelete = "restrict",
        index = true,
        string = "Opening clearing entry"
    )]
    opening_move_id: Option<RecId>,
}

fn db(e: impl std::fmt::Display) -> Error {
    Error::db(format!("Reading inventory bill clearing: {e}"))
}

fn historical_account(receipt_accounts: &[i64], bill_accounts: &[i64]) -> Result<Option<i64>> {
    let mut accounts = receipt_accounts.iter().chain(bill_accounts).copied();
    let first = accounts.next();
    if accounts.any(|other| Some(other) != first) {
        return Err(Error::validation(
            "The purchase line spans different clearing accounts. Split the bill against its original receipts.",
        ));
    }
    Ok(first)
}

#[extend(Bill, addon = "valuation")]
struct InventoryBill {}

#[methods(Bill, addon = "valuation")]
impl InventoryBill {
    #[method(override)]
    async fn _check_subledger_change(
        this: &RecordSet<Bill>,
        tx: &mut Transaction,
        reverse: bool,
        sup: Super,
    ) -> Result<()> {
        let moves = this.as_records();
        let (): () = sup.call(tx, moves, (reverse,)).await?;
        crate::adjustment::fence_gl_sources(tx, &moves.ids()).await?;
        let protected=tx.query("SELECT 1 WHERE EXISTS (SELECT 1 FROM stock_cost_distribution WHERE account_move_id=ANY($1)) OR
            EXISTS (SELECT 1 FROM stock_cost_sale_clearing WHERE account_move_id=ANY($1) OR reversal_id=ANY($1)) OR
            EXISTS (SELECT 1 FROM stock_cost_adjustment WHERE account_move_id=ANY($1) AND state='posted') OR EXISTS (SELECT 1 FROM stock_cost_allowance WHERE account_move_id=ANY($1)) OR
            EXISTS (SELECT 1 FROM stock_cost_adjustment a JOIN account_move_line l ON l.id=a.opening_line_id WHERE a.state='posted' AND l.move_id=ANY($1)) OR
            EXISTS (SELECT 1 FROM stock_cost_bill_clearing WHERE opening_move_id=ANY($1)) OR
            (NOT $2 AND EXISTS (SELECT 1 FROM stock_cost_bill_clearing WHERE bill_id=ANY($1)))", &[&moves.ids(),&reverse]).await?;
        if !protected.is_empty() {
            return Err(Error::validation(
                "This journal entry belongs to the inventory ledger. Use the linked stock return, cost adjustment or vendor credit note.",
            ));
        }
        Ok(())
    }

    #[method(override)]
    async fn _prepare_customer_posting(
        this: &RecordSet<Bill>,
        tx: &mut Transaction,
        date: Date,
        sup: Super,
    ) -> Result<()> {
        let invoices = this.as_records();
        let (): () = sup.call(tx, invoices, (date,)).await?;
        crate::ledger::sales::invoice(invoices, tx, date).await
    }

    #[method(override)]
    async fn _reset_customer_posting(
        this: &RecordSet<Bill>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let invoices = this.as_records();
        let (): () = sup.call(tx, invoices, ()).await?;
        crate::ledger::sales::reset(invoices, tx).await
    }

    #[method(override)]
    async fn _prepare_vendor_posting(
        this: &RecordSet<Bill>,
        tx: &mut Transaction,
        date: Date,
        sup: Super,
    ) -> Result<()> {
        let bills = this.as_records();
        let (): () = sup.call(tx, bills, (date,)).await?;
        let companies = tx
            .query(
                "SELECT DISTINCT m.company_id FROM account_move m
            JOIN account_move_line l ON l.move_id=m.id JOIN product_product p ON p.id=l.product_id
            JOIN product_template t ON t.id=p.product_tmpl_id
            WHERE m.id=ANY($1) AND m.move_type IN ('in_invoice','in_refund','in_receipt') AND m.state='draft'
            AND t.is_storable AND l.display_type='product' ORDER BY m.company_id",
                &[&bills.ids()],
            )
            .await?;
        for company in companies {
            profile::lock_posting_policy(bills.env(), tx, company.try_get(0).map_err(db)?).await?;
        }
        let has_purchase = bills
            .env()
            .registry()
            .model("purchase.direct.bill.line")
            .is_some();
        let unlinked = if has_purchase {
            "AND NOT EXISTS (SELECT 1 FROM purchase_direct_bill_line s WHERE s.bill_line_id=l.id AND s.company_id=m.company_id)"
        } else {
            ""
        };
        // A stock item expensed on an unlinked bill would leave a second acquisition cost.
        let unresolved=tx.query(&format!("SELECT m.move_type='in_refund' FROM account_move_line l JOIN account_move m ON m.id=l.move_id
            JOIN product_product v ON v.id=l.product_id JOIN product_template t ON t.id=v.product_tmpl_id
            WHERE m.id=ANY($1) AND m.state='draft' AND m.move_type IN ('in_invoice','in_refund','in_receipt') AND t.is_storable
            AND l.display_type='product' AND l.analytic_reversal_line_id IS NULL {unlinked} AND EXISTS
            (SELECT 1 FROM stock_posting_book b WHERE b.company_id=m.company_id AND b.purpose='primary' AND b.published
             AND $2::date <@ daterange(b.effective_from,b.effective_to,'[]')) LIMIT 1"),&[&bills.ids(),&date]).await?;
        if let Some(row) = unresolved.first() {
            return Err(Error::validation(if row.try_get(0).map_err(db)? {
                "Create this inventory credit from its vendor bill, so the returned stock and the payable can be reconciled: open the posted bill and choose Credit Note. Use an expense or service item for a direct credit."
            } else {
                "Create this inventory bill from its purchase order so the stock receipt and payable can be reconciled. Use an expense or service item for a direct expense."
            }));
        }
        if !has_purchase {
            return Ok(());
        }
        let scope = tx.query("SELECT DISTINCT m.company_id,l.product_id FROM account_move_line l JOIN account_move m ON m.id=l.move_id
            JOIN purchase_direct_bill_line s ON s.bill_line_id=l.id AND s.company_id=m.company_id
            WHERE m.id=ANY($1) AND l.product_id IS NOT NULL ORDER BY m.company_id,l.product_id", &[&bills.ids()]).await?;
        for r in scope {
            crate::ledger::lock_product(tx, r.try_get(0).map_err(db)?, r.try_get(1).map_err(db)?)
                .await?;
        }
        // The source hooks in Purchase keep the product, parent and unit links immutable.
        // Amounts on the generated tax items already respect the invoice rounding,
        // exchange rates and credit signs. Only move the tax of this cleared line.
        let rows = tx.query("SELECT l.id,m.company_id,l.product_id,s.purchase_line_id,l.move_id,
                  (CASE m.move_type WHEN 'in_refund' THEN -1 ELSE 1 END * l.quantity * p.product_uom_qty / nullif(p.product_qty,0))::numeric,
                  l.balance+cost_tax.amount,original.account_id,l.analytic_reversal_line_id,
                  ARRAY(SELECT DISTINCT d.grni_account_id FROM stock_cost_distribution d JOIN stock_posting_book b ON b.id=d.book_id AND b.purpose='primary'
                     WHERE d.company_id=m.company_id AND d.purchase_line_id=s.purchase_line_id AND d.event IN ('receipt','vendor_return')),
                  ARRAY(SELECT DISTINCT h.account_id FROM stock_cost_bill_clearing h
                     WHERE h.company_id=m.company_id AND h.purchase_line_id=s.purchase_line_id),
                  ARRAY(SELECT DISTINCT d.site_id FROM stock_cost_distribution d JOIN stock_posting_book b ON b.id=d.book_id AND b.purpose='primary' WHERE d.site_id IS NOT NULL AND
                      d.company_id=m.company_id AND d.purchase_line_id=s.purchase_line_id),
                  l.asset_id IS NOT NULL OR l.bill_dimension_allocation IS NOT NULL,l.account_id,
                  COALESCE(cost_tax.ids,'{}'::bigint[])
             FROM account_move_line l JOIN account_move m ON m.id=l.move_id
             JOIN purchase_direct_bill_line s ON s.bill_line_id=l.id AND s.company_id=m.company_id
             JOIN purchase_order_line p ON p.id=s.purchase_line_id AND p.product_id=l.product_id AND p.company_id=m.company_id
             JOIN product_product v ON v.id=l.product_id JOIN product_template t ON t.id=v.product_tmpl_id
             LEFT JOIN stock_cost_bill_clearing original ON original.bill_line_id=l.analytic_reversal_line_id AND original.company_id=m.company_id
             LEFT JOIN LATERAL (
                 SELECT COALESCE(SUM(i.balance),0) AS amount, array_agg(i.id::int8) AS ids
                 FROM account_move_line i
                 WHERE i.stock_tax_base_line_id=l.id AND i.move_id=l.move_id AND i.display_type='tax'
             ) cost_tax ON TRUE
             WHERE m.id=ANY($1) AND m.state='draft' AND m.move_type IN ('in_invoice','in_refund','in_receipt')
             AND l.display_type='product' AND t.is_storable ORDER BY m.company_id,p.id,l.id", &[&bills.ids()]).await?;
        let mut changes = BTreeMap::<i64, Vec<i64>>::new();
        for row in rows {
            let line: i64 = row.try_get(0).map_err(db)?;
            let company: i64 = row.try_get(1).map_err(db)?;
            let product: i64 = row.try_get(2).map_err(db)?;
            let po: i64 = row.try_get(3).map_err(db)?;
            let bill: i64 = row.try_get(4).map_err(db)?;
            let original: Option<i64> = row.try_get(7).map_err(db)?;
            let reversal: Option<i64> = row.try_get(8).map_err(db)?;
            let receipts: Vec<i64> = row.try_get(9).map_err(db)?;
            let previous: Vec<i64> = row.try_get(10).map_err(db)?;
            let sites: Vec<i64> = row.try_get(11).map_err(db)?;
            let account = if reversal.is_some() {
                // A credit note for a pre-cutover expense reverses the original expense.
                let Some(id) = original else { continue };
                id
            } else if let Some(id) = historical_account(&receipts, &previous)? {
                id
            } else {
                let site = match sites.as_slice() {
                    [one] => Some(*one),
                    _ => None,
                };
                let Some(profile) =
                    profile::resolve(bills.env(), tx, company, product, site, date, "receipt")
                        .await?
                else {
                    continue;
                };
                profile.grni_id
            };
            let chart=tx.query("SELECT 1 FROM account_account a JOIN account_account_res_company_rel l ON l.account_account_id=a.id
                   JOIN res_company c ON c.id=$2 WHERE a.id=$1 AND a.active AND a.account_type IN ('liability_current','asset_current')
                   AND l.res_company_id=ANY(string_to_array(rtrim(c.parent_path,'/'),'/')::bigint[]) LIMIT 1", &[&account,&company]).await?;
            if chart.is_empty() {
                return Err(Error::validation(
                    "The historical inventory clearing account is inactive or unavailable to this company. Review the purchase source before posting.",
                ));
            }
            if row.try_get::<_, bool>(12).map_err(db)? {
                return Err(Error::validation(
                    "A purchase item cannot be capitalized both through inventory clearing and through asset or expense allocations.",
                ));
            }
            let quantity: Option<Decimal> = row.try_get(5).map_err(db)?;
            let quantity = quantity.ok_or_else(|| {
                Error::validation(
                    "The PO must have a positive ordered quantity to clear inventory receipts.",
                )
            })?;
            let balance: Decimal = row.try_get(6).map_err(db)?;
            if row.try_get::<_, Option<i64>>(13).map_err(db)? != Some(account) {
                changes.entry(account).or_default().push(line);
            }
            let tax_items: Vec<i64> = row.try_get(14).map_err(db)?;
            if !tax_items.is_empty() {
                changes.entry(account).or_default().extend(tax_items);
            }
            let opening = cutover::split(
                bills.env(),
                tx,
                company,
                po,
                product,
                bill,
                date,
                account,
                quantity,
                balance,
                reversal,
            )
            .await?;
            let quantity = quantity.checked_sub(opening.quantity).ok_or_else(|| {
                Error::validation("The inventory clearing quantity exceeds decimal precision.")
            })?;
            let balance = balance.checked_sub(opening.value).ok_or_else(|| {
                Error::validation("The inventory clearing value exceeds decimal precision.")
            })?;
            tx.execute("INSERT INTO stock_cost_bill_clearing(company_id,product_id,purchase_line_id,bill_id,bill_line_id,
              account_id,recognition_date,quantity,value,opening_quantity,opening_value,opening_move_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
              &[&company,&product,&po,&bill,&line,&account,&date,&quantity,&balance,&opening.quantity,&opening.value,&opening.entry]).await?;
            touch_source(tx, company, po).await?;
        }
        for (account, ids) in changes {
            bills
                .env()
                .records("account.move.line")?
                .browse(ids)?
                .write(tx, RawVals::new().set_cell("account_id", Cell::Id(account)))
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_bills_and_returns_keep_the_original_clearing_account() {
        assert_eq!(historical_account(&[4], &[4, 4]).unwrap(), Some(4));
        assert_eq!(historical_account(&[], &[9]).unwrap(), Some(9));
        assert_eq!(historical_account(&[], &[]).unwrap(), None);
        assert!(historical_account(&[4, 5], &[]).is_err());
    }
}
