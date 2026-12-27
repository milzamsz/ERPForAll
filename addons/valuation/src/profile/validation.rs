// SPDX-License-Identifier: MIT OR Apache-2.0
//! Publication is serialized with both competing configuration edits and postings in the book.
use super::history;
use super::models::{PostingClass, PostingVersion};
use super::on_hand;
use super::resolve::db;
use erp_sdk::{Operation, ValueMap, prelude::*};
use std::collections::{BTreeMap, BTreeSet};

fn is_book(records: &Records) -> Result<bool> {
    match records.model_name() {
        "stock.posting.book" => Ok(true),
        "stock.posting.rule" => Ok(false),
        _ => Err(Error::invariant("Unknown inventory posting configuration.")),
    }
}
fn table(book: bool) -> &'static str {
    if book {
        "stock_posting_book"
    } else {
        "stock_posting_rule"
    }
}

#[methods(PostingVersion, addon = "valuation")]
impl PostingVersion {
    #[method]
    #[rpc(effect=write)]
    async fn action_publish(this: &RecordSet<PostingVersion>, tx: &mut Transaction) -> Result<()> {
        let rec = this.ensure_one()?;
        rec.as_records()
            .write(tx, RawVals::new().set_cell("published", Cell::Bool(true)))
            .await
    }

    #[method(override)]
    async fn default_get(
        this: &RecordSet<PostingVersion>,
        tx: &mut Transaction,
        fields: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let records = this.as_records();
        let mut values: ValueMap = sup.call(tx, records, (fields.clone(),)).await?;
        let Some(company) = this.env().company_id()? else {
            return Ok(values);
        };
        let wants = |key: &str| fields.iter().any(|f| f == key);
        if wants("company_id") {
            values
                .entry("company_id".into())
                .or_insert(Value::Int(company));
        }
        if wants("effective_from") {
            values
                .entry("effective_from".into())
                .or_insert(Value::Date(this.env().context_today()?));
        }
        if is_book(records)? {
            let owner = this.env().records("res.company")?.browse([company])?;
            for (target, source) in [
                ("method", "cost_method"),
                ("asset_id", "account_stock_valuation_id"),
            ] {
                if wants(target) && !values.contains_key(target) {
                    let v = owner.value(tx, source).await?;
                    if !matches!(v, Value::False) {
                        values.insert(target.into(), v);
                    }
                }
            }
        }
        Ok(values)
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<PostingVersion>,
        tx: &mut Transaction,
        vals: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let records = this.as_records();
        records.check_access(tx, Operation::Create).await?;
        if vals
            .iter()
            .any(|v| v.contains("retired_vendor_bill") || v.contains("revision_ids"))
        {
            return Err(Error::validation(
                "The upgrade marker and change history are managed by the system.",
            ));
        }
        // Server-side validation also covers defaults, imports and nested one-to-many creates.
        tx.savepoint(async move |tx| {
            let created: Records = sup.call(tx, records, (vals,)).await?;
            verify(&created, tx, &BTreeMap::new()).await?;
            if !is_book(&created)? {
                on_hand::check_rules(tx, created.ids(), &BTreeSet::new()).await?;
            }
            history::record(
                tx,
                &created,
                table(is_book(&created)?),
                BTreeMap::new(),
                None,
                false,
            )
            .await?;
            Ok(created)
        })
        .await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<PostingVersion>,
        tx: &mut Transaction,
        mut vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        records.check_access(tx, Operation::Write).await?;
        tx.savepoint(async move |tx| {
            let book = is_book(records)?;
            let name = table(book);
            let old_ends = published_ends(tx, records, book).await?;
            if vals.contains("retired_vendor_bill") || vals.contains("revision_ids")
                || vals.iter_commands().any(|(field,_)| !book || field!="rule_ids") {
                return Err(Error::validation("Change history and retired rules are read-only."));
            }
            if !book && !tx.query("SELECT FROM stock_posting_rule WHERE id=ANY($1) AND retired_vendor_bill LIMIT 1",&[&records.ids()]).await?.is_empty() {
                return Err(Error::validation("This legacy Vendor bill rule is retired. Review the supplier receipt accounts instead."));
            }
            let only_rules = book && vals.iter().next().is_none() && vals.iter_commands().next().is_some();
            if only_rules {
                // Each nested rule runs the same draft, publish and retirement checks as the menu.
                return sup.call(tx, records, (vals,)).await;
            }
            let before = history::snapshots(tx,name,&records.ids()).await?;
            let change = if !old_ends.is_empty() {
                if old_ends.len()!=records.ids().len() || vals.iter_commands().next().is_some() {
                    return Err(Error::validation("Save published accounts separately from drafts and rule commands."));
                }
                if vals.contains("effective_to") {
                    let Some(Cell::Date(new_end)) = vals.get("effective_to") else {
                        return Err(Error::validation("Provide an inclusive end date."));
                    };
                    validate_end_dates(old_ends.values().copied(), *new_end)?;
                }
                let change=history::prepare(tx,records,book,&vals).await?;
                vals.insert("change_from".into(),Cell::Null);
                vals.insert("change_reason".into(),Cell::Null);
                Some(change)
            } else {
                None
            };
            let switched = !book && (vals.contains("published") || vals.contains("effective_to"));
            let displaced = if switched {
                on_hand::displaced(tx, None, Some(records.ids())).await?
            } else {
                BTreeSet::new()
            };
            sup.call(tx, records, (vals,)).await?;
            verify(records, tx, &old_ends).await?;
            if switched {
                on_hand::check_rules(tx, records.ids(), &displaced).await?;
            }
            history::record(tx,records,name,before,change,false).await
        })
        .await
    }
    #[method(override)]
    async fn unlink(
        this: &RecordSet<PostingVersion>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        records.check_access(tx, Operation::Unlink).await?;
        if !published_ends(tx, records, is_book(records)?)
            .await?
            .is_empty()
        {
            return Err(Error::validation(
                "Published inventory configuration must be retained for historical accounting.",
            ));
        }
        tx.savepoint(async move |tx| {
            let name = table(is_book(records)?);
            let before = history::snapshots(tx, name, &records.ids()).await?;
            history::record(tx, records, name, before, None, true).await?;
            sup.call(tx, records, ()).await
        })
        .await
    }
    #[method(override)]
    async fn upsert(
        this: &RecordSet<PostingVersion>,
        tx: &mut Transaction,
        _call: erp_sdk::UpsertCall,
        _sup: Super,
    ) -> Result<erp_sdk::UpsertResult> {
        this.as_records().check_access(tx, Operation::Write).await?;
        Err(Error::validation(
            "Edit dated inventory posting configuration explicitly. It cannot be upserted.",
        ))
    }
}

pub(super) fn validate_end_dates(
    ends: impl IntoIterator<Item = Option<Date>>,
    new_end: Date,
) -> Result<()> {
    if ends
        .into_iter()
        .flatten()
        .any(|previous| new_end > previous)
    {
        return Err(Error::validation(
            "A retired policy cannot be extended. Publish a new effective version instead.",
        ));
    }
    Ok(())
}

async fn published_ends(
    tx: &mut Transaction,
    records: &Records,
    book: bool,
) -> Result<BTreeMap<i64, Option<Date>>> {
    let rows = tx
        .query(
            &format!(
                "SELECT published,effective_to,id::bigint FROM {} WHERE id=ANY($1) ORDER BY id FOR UPDATE",
                table(book)
            ),
            &[&records.ids()],
        )
        .await?;
    let mut ends = BTreeMap::new();
    for row in rows {
        if row.try_get::<_, bool>(0).map_err(db)? {
            ends.insert(row.try_get(2).map_err(db)?, row.try_get(1).map_err(db)?);
        }
    }
    Ok(ends)
}

async fn verify(
    records: &Records,
    tx: &mut Transaction,
    previous: &BTreeMap<i64, Option<Date>>,
) -> Result<()> {
    let book = is_book(records)?;
    tx.flush().await?;
    let ids = records.ids();
    let table = table(book);
    if book {
        if !tx.query("SELECT FROM stock_posting_book WHERE id=ANY($1) AND delivered_interim_from IS NOT NULL
                 AND (purpose<>'primary' OR delivered_interim_id IS NULL OR delivered_interim_from<effective_from OR delivered_interim_id=asset_id OR delivered_interim_id=grni_id) LIMIT 1",&[&ids]).await?.is_empty() {
            return Err(Error::validation("Invoice-date recognition needs a distinct current asset for Stock Interim (Delivered), an in-range start date and a primary book."));
        }
        if records.env().registry().model("sale.stock.delivery.move.link").is_none() && !tx.query("SELECT FROM stock_posting_book WHERE id=ANY($1) AND delivered_interim_from IS NOT NULL AND published",&[&ids]).await?.is_empty() {
            return Err(Error::validation("Install Sales and Inventory integration before enabling invoice-date costs."));
        }
    } else if !tx.query("SELECT FROM stock_posting_rule r LEFT JOIN stock_location l ON l.id=r.loss_location_id
               WHERE r.id=ANY($1) AND (r.event='vendor_bill' OR (r.loss_location_id IS NOT NULL AND
                 (NOT l.active OR l.usage<>'inventory' OR l.company_id<>r.company_id OR r.event NOT IN ('inventory_loss','inventory_gain')
                  OR r.method IS NOT NULL OR r.assign_class_id IS NOT NULL))) LIMIT 1",&[&ids]).await?.is_empty() {
        return Err(Error::validation("Use an active Inventory Loss location in the book company for gains and losses. Set costing policies across all locations. Vendor bills use the receipt configuration."));
    }
    let invalid_scope = !book
        && !tx
            .query(
                "SELECT 1 FROM stock_posting_rule r JOIN stock_posting_book b ON b.id=r.book_id
          WHERE r.id=ANY($1) AND (b.company_id<>r.company_id OR r.effective_from<b.effective_from
             OR (b.effective_to IS NOT NULL AND r.effective_from>b.effective_to)) LIMIT 1",
                &[&ids],
            )
            .await?
            .is_empty();
    if invalid_scope {
        return Err(Error::validation(
            "A rule must belong to its book's company and start within its book's validity interval.",
        ));
    }
    let published = tx
        .query(
            &format!(
                "SELECT id::bigint, company_id::bigint,analytic_account_id IS NOT NULL,variance_id IS NULL
                   FROM {table} WHERE id=ANY($1) AND published ORDER BY company_id,id"
            ),
            &[&ids],
        )
        .await?;
    for row in published {
        let id: i64 = row.try_get(0).map_err(db)?;
        let company: i64 = row.try_get(1).map_err(db)?;
        super::resolve::policy_lock(tx, company, true).await?;
        let new_version = !previous.contains_key(&id);
        if book {
            // Under every costing method a vendor return can leave stock at another cost than the
            // price it settles. The table constraint cannot ask for this account: books published
            // before this check may lack it and must keep posting.
            if new_version && row.try_get::<_, bool>(3).map_err(db)? {
                return Err(Error::validation(
                    "Choose a Cost variance account before publishing the book. A vendor return at another price than its stock cost needs it.",
                ));
            }
            verify_cutover(tx, id, company, new_version).await?;
        }
        let issue = if book {
            tx.query("SELECT 1 FROM stock_posting_book a JOIN stock_posting_book b
                         ON b.company_id=a.company_id AND b.id<>a.id AND b.purpose='primary' AND b.published
                        AND daterange(b.effective_from,b.effective_to,'[]') && daterange(a.effective_from,a.effective_to,'[]')
                      WHERE a.id=$1 AND a.purpose='primary' LIMIT 1", &[&id]).await?
        } else {
            tx.query("SELECT b.id FROM stock_posting_rule r JOIN stock_posting_book b ON b.id=r.book_id WHERE r.id=$1 FOR UPDATE OF b",&[&id]).await?;
            tx.query(include_str!("rule_overlap.sql"), &[&id]).await?
        };
        if !issue.is_empty() {
            return Err(Error::validation(
                "Another published inventory configuration has the same scope during this interval. Set non-overlapping dates.",
            ));
        }
        let old_end = previous.get(&id).copied().flatten();
        let source = if book {
            "stock_posting_book cfg JOIN stock_cost_distribution d ON d.book_id=cfg.id"
        } else {
            // A category includes its descendants. Class assignment is dated and may have
            // changed, so never infer an old class from a product's current configuration.
            "stock_posting_rule cfg
             JOIN stock_cost_distribution d ON d.book_id=cfg.book_id
                  AND (cfg.variant_id IS NULL OR cfg.variant_id=d.product_id)
                  AND (cfg.site_id IS NULL OR cfg.site_id=d.site_id)
             JOIN product_product p ON p.id=d.product_id
                  AND (cfg.template_id IS NULL OR cfg.template_id=p.product_tmpl_id)
             JOIN product_template t ON t.id=p.product_tmpl_id
             LEFT JOIN product_category item_cat ON item_cat.id=t.categ_id
             LEFT JOIN product_category rule_cat ON rule_cat.id=cfg.category_id"
        };
        let category = if book {
            "TRUE"
        } else {
            "(cfg.category_id IS NULL OR starts_with(item_cat.parent_path,rule_cat.parent_path))"
        };
        let history = tx.query(&format!(
            "SELECT 1 FROM {source} WHERE cfg.id=$1 AND {category} AND
                (CASE WHEN $2 THEN d.recognition_date <@ daterange(cfg.effective_from,cfg.effective_to,'[]')
                      ELSE d.recognition_date>cfg.effective_to AND
                           ($3::date IS NULL OR d.recognition_date <= $3) END) LIMIT 1"),
            &[&id,&new_version,&old_end]).await?;
        if !history.is_empty() {
            return Err(Error::validation(
                "The policy dates would rewrite an item with financial distributions. Choose a future effective boundary.",
            ));
        }
        let invalid = tx
            .query(
                &format!(
                    include_str!("validate_accounts.sql"),
                    source = format_args!("SELECT * FROM {table} WHERE id=$1")
                ),
                &[&id],
            )
            .await?;
        if row.try_get::<_, bool>(2).map_err(db)? {
            super::resolve::check_analytic_feature(tx, company).await?;
        }
        if !invalid.is_empty() {
            return Err(Error::validation(
                "Check the journal and posting accounts. They must be active, use the book's company currency, and match their accounting roles.",
            ));
        }
    }
    Ok(())
}

/// A live switch must have one clean physical opening boundary. Prior receipts cannot be
/// silently reinterpreted by publishing a policy after they were already processed.
async fn verify_cutover(
    tx: &mut Transaction,
    id: i64,
    company: i64,
    new_version: bool,
) -> Result<()> {
    let rows = tx.query(include_str!("cutover.sql"), &[&id]).await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::invariant("The inventory posting book disappeared."))?;
    let purpose: String = row.try_get(0).map_err(db)?;
    if purpose == "simulation" {
        return Ok(());
    }
    if new_version {
        opening_allowed(
            row.try_get(4).map_err(db)?,
            row.try_get(5).map_err(db)?,
            row.try_get(2).map_err(db)?,
            row.try_get(3).map_err(db)?,
        )?;
    }
    if let Some(date) = row.try_get::<_, Option<Date>>(1).map_err(db)? {
        if purpose == "primary" {
            let balance = tx.query(
                "SELECT (CURRENT_TIMESTAMP AT TIME ZONE COALESCE(NULLIF(c.tz,''),'UTC'))::date,
                   EXISTS(SELECT 1 FROM stock_cost_pool p WHERE p.company_id=c.id AND p.book_id=$2 AND (p.value<>0 OR p.quantity<>0)) OR
                   EXISTS(SELECT 1 FROM stock_cost_allowance a WHERE a.company_id=c.id AND a.book_id=$2
                       GROUP BY a.product_id,a.cost_site_id,a.allowance_account_id HAVING sum(a.amount)<>0)
                 FROM res_company c WHERE c.id=$1", &[&company,&id]).await?;
            let r = balance
                .first()
                .ok_or_else(|| Error::invariant("Missing inventory company."))?;
            require_retirable(
                new_version,
                date,
                r.try_get(0).map_err(db)?,
                r.try_get(1).map_err(db)?,
            )?;
            let amounts = tx
                .query(include_str!("delivered_balance.sql"), &[&id])
                .await?;
            let total = amounts
                .last()
                .ok_or_else(|| Error::invariant("Missing interim balance."))?;
            if !total.try_get::<_, Decimal>(3).map_err(db)?.is_zero()
                || !total.try_get::<_, Decimal>(4).map_err(db)?.is_zero()
                || !tx
                    .query(
                        "SELECT 1 FROM stock_cost_sale_clearing WHERE book_id=$1 AND NOT retired
                     AND recognition_date>$2 LIMIT 1",
                        &[&id, &date],
                    )
                    .await?
                    .is_empty()
            {
                return Err(Error::validation(
                    "Settle both delivered and invoiced interim balances before retiring this book.",
                ));
            }
        }
        crate::publication::require_settled(tx, company, id, date).await?;
    }
    Ok(())
}

pub(super) fn opening_allowed(
    has_stock: bool,
    later_movements: bool,
    reviewed: bool,
    opening_account: bool,
) -> Result<()> {
    if later_movements {
        return Err(Error::validation(
            "Inventory has completed movements on or after this start date. Reconcile a closing balance and choose the next opening date.",
        ));
    }
    if has_stock && !(reviewed && opening_account) {
        return Err(Error::validation(
            "Existing inventory needs a reconciled opening balance and an opening offset account before publication. Create approved opening documents for the items on hand.",
        ));
    }
    Ok(())
}

// Valuation classes can be safely renamed, but moving an existing class would make
// its previous rules unreachable to the original accounting team.
#[methods(PostingClass, addon = "valuation")]
impl PostingClass {
    #[method(override)]
    async fn write(
        this: &RecordSet<PostingClass>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let rows = this.as_records();
        rows.check_access(tx, Operation::Write).await?;
        if let Some(company) = vals.get("company_id") {
            let existing = rows.cells(tx, "company_id").await?;
            if existing.iter().any(|other| other != company) {
                return Err(Error::validation(
                    "A valuation class stays with its original company. Create a new class for the other company.",
                ));
            }
        }
        sup.call(tx, rows, (vals,)).await
    }
    #[method(override)]
    async fn upsert(
        this: &RecordSet<PostingClass>,
        tx: &mut Transaction,
        _call: erp_sdk::UpsertCall,
        _sup: Super,
    ) -> Result<erp_sdk::UpsertResult> {
        this.as_records().check_access(tx, Operation::Write).await?;
        Err(Error::validation(
            "Create or edit valuation classes explicitly to preserve their company.",
        ))
    }
}

pub(super) fn require_retirable(
    new_version: bool,
    end: Date,
    today: Date,
    has_balance: bool,
) -> Result<()> {
    if new_version {
        return Err(Error::validation(
            "Publish the primary inventory book with an open end date. Retire it after its final day is closed.",
        ));
    }
    if end >= today {
        return Err(Error::validation(
            "Retire a primary book after its final accounting day. Future movements cannot be reconciled yet.",
        ));
    }
    if has_balance {
        return Err(Error::validation(
            "Reconcile inventory quantities, carrying amounts and valuation allowances to zero before retiring this book.",
        ));
    }
    Ok(())
}
