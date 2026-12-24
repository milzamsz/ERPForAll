// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::prelude::*;

/// The accounts and policy actually selected for this specific company, item and date.
#[derive(Debug)]
pub(crate) struct PostingProfile {
    pub book_id: i64,
    pub management: bool,
    pub post_async: bool,
    pub per_site: bool,
    pub journal_id: i64,
    pub asset_id: i64,
    pub grni_id: i64,
    pub cogs_id: i64,
    pub delivered_interim_id: Option<i64>,
    pub adjustment_id: i64,
    pub variance_id: Option<i64>,
    pub nrv_expense_id: Option<i64>,
    pub nrv_allowance_id: Option<i64>,
    pub opening_id: Option<i64>,
    pub wip_id: Option<i64>,
    pub landed_cost_id: Option<i64>,
    pub analytic_account_id: Option<i64>,
    pub method: String,
    /// (field, posting rule). None denotes the posting book default.
    pub sources: Vec<(&'static str, Option<i64>)>,
}

#[derive(Default)]
pub(super) struct AccountSet {
    pub journal: Option<i64>,
    pub asset: Option<i64>,
    pub grni: Option<i64>,
    pub cogs: Option<i64>,
    pub delivered: Option<i64>,
    pub adjustment: Option<i64>,
    pub variance: Option<i64>,
    pub analytic: Option<i64>,
    pub extra: [Option<i64>; 5],
}

pub(super) struct Overrides {
    pub accounts: AccountSet,
    pub method: Option<String>,
}

#[derive(Default)]
pub(super) struct Effective {
    accounts: AccountSet,
    method: Option<String>,
    sources: Vec<(&'static str, Option<i64>)>,
}

pub(super) const EXTRA: [&str; 5] = [
    "nrv_expense",
    "nrv_allowance",
    "opening",
    "wip",
    "landed_cost",
];
impl Effective {
    pub(super) fn apply(&mut self, values: Overrides, source: Option<i64>) {
        let from = values.accounts;
        let to = &mut self.accounts;
        for (dest, value, name) in [
            (&mut to.journal, from.journal, "journal"),
            (&mut to.asset, from.asset, "asset"),
            (&mut to.grni, from.grni, "grni"),
            (&mut to.delivered, from.delivered, "delivered_interim"),
            (&mut to.cogs, from.cogs, "cogs"),
            (&mut to.adjustment, from.adjustment, "adjustment"),
            (&mut to.variance, from.variance, "variance"),
            (&mut to.analytic, from.analytic, "analytic"),
        ]
        .into_iter()
        .chain(
            to.extra
                .iter_mut()
                .zip(from.extra)
                .zip(EXTRA)
                .map(|((d, v), name)| (d, v, name)),
        ) {
            if dest.is_none() && value.is_some() {
                *dest = value;
                self.sources.push((name, source));
            }
        }
        if self.method.is_none() && values.method.is_some() {
            self.method = values.method;
            self.sources.push(("method", source));
        }
    }

    pub(super) fn finish(
        self,
        book_id: i64,
        per_site: bool,
        management: bool,
        post_async: bool,
    ) -> Result<PostingProfile> {
        let missing = |field: &str| {
            Error::validation(format!(
                "Inventory posting book {book_id} is missing a valid {field}."
            ))
        };
        let method = self.method.ok_or_else(|| missing("cost method"))?;
        let a = self.accounts;
        if method == "standard" && a.variance.is_none() {
            return Err(missing("standard cost variance account"));
        }
        let [
            nrv_expense_id,
            nrv_allowance_id,
            opening_id,
            wip_id,
            landed_cost_id,
        ] = a.extra;
        Ok(PostingProfile {
            book_id,
            per_site,
            management,
            post_async,
            journal_id: a.journal.ok_or_else(|| missing("journal"))?,
            asset_id: a.asset.ok_or_else(|| missing("stock account"))?,
            grni_id: a.grni.ok_or_else(|| missing("GRNI account"))?,
            delivered_interim_id: a.delivered,
            cogs_id: a
                .cogs
                .ok_or_else(|| missing("cost of goods sold account"))?,
            adjustment_id: a.adjustment.ok_or_else(|| missing("adjustment account"))?,
            variance_id: a.variance,
            analytic_account_id: a.analytic,
            nrv_expense_id,
            nrv_allowance_id,
            opening_id,
            wip_id,
            landed_cost_id,
            method,
            sources: self.sources,
        })
    }
}

pub(super) fn db(e: impl std::fmt::Display) -> Error {
    Error::db(format!(
        "Could not read inventory posting configuration: {e}"
    ))
}

fn verify_company(env: &Env, company: i64) -> Result<()> {
    if env.companies()?.iter().any(|c| c.get() == company) {
        return Ok(());
    }
    Err(Error::access(
        "The inventory posting company must be among the active companies.",
    ))
}

struct SharedPolicyLock;
struct PublishedPolicyLock;
const POLICY_SLOTS: i32 = 1024;

/// PostgreSQL repeatable-read transactions keep their original snapshot after an
/// advisory lock wait. Every posting therefore changes one durable tuple, and a
/// publication changes every tuple in the same company. An overlapping stale
/// transaction gets a serialization failure and retries with the committed policy.
/// Use a slot per backend modulo a fixed bound so independent cashier transactions
/// usually touch different rows. Empty slots are created by the same atomic upsert.
pub(crate) async fn policy_lock(tx: &mut Transaction, company: i64, exclusive: bool) -> Result<()> {
    if tx.scoped_ids::<PublishedPolicyLock>().contains(&company)
        || (!exclusive && tx.scoped_ids::<SharedPolicyLock>().contains(&company))
    {
        return Ok(());
    }
    let slots = if exclusive {
        "SELECT generate_series(0,$2::int-1) AS slot"
    } else {
        "SELECT pg_backend_pid() % $2::int AS slot"
    };
    tx.execute(
        &format!(
            "INSERT INTO stock_posting_epoch(company_id,slot,revision)
         SELECT $1::bigint,slot,1 FROM ({slots}) selected ORDER BY slot
         ON CONFLICT(company_id,slot) DO UPDATE SET revision=stock_posting_epoch.revision+1"
        ),
        &[&company, &POLICY_SLOTS],
    )
    .await?;
    if exclusive {
        tx.mark_scoped_id::<PublishedPolicyLock>(company);
    }
    tx.mark_scoped_id::<SharedPolicyLock>(company);
    Ok(())
}

pub(crate) async fn lock_posting_policy(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
) -> Result<()> {
    verify_company(env, company)?;
    policy_lock(tx, company, false).await
}

pub(super) fn require_admitting(end: Option<Date>) -> Result<()> {
    if end.is_some() {
        return Err(Error::validation(
            "This accounting date belongs to a retired inventory book. Post a dated correction in an open book.",
        ));
    }
    Ok(())
}
pub(super) const PRIMARY_BOOKS: &str = "SELECT id::bigint,cost_scope='site',post_async,effective_to FROM stock_posting_book WHERE company_id=$1 AND purpose='primary' AND published AND effective_from <= $2 AND (effective_to IS NULL OR effective_to >= $2) ORDER BY id LIMIT 2";
pub(crate) async fn is_enabled(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    date: Date,
) -> Result<bool> {
    lock_posting_policy(env, tx, company).await?;
    Ok(primary_book(tx, company, date).await?.is_some())
}

async fn primary_book(tx: &mut Transaction, company: i64, date: Date) -> Result<Option<Book>> {
    let rows = tx.query(PRIMARY_BOOKS, &[&company, &date]).await?;
    match rows.as_slice() {
        [] => Ok(None),
        [row] => {
            require_admitting(row.try_get(3).map_err(db)?)?;
            Ok(Some(Book {
                id: row.try_get(0).map_err(db)?,
                per_site: row.try_get(1).map_err(db)?,
                post_async: row.try_get(2).map_err(db)?,
                management: false,
            }))
        }
        _ => Err(Error::validation(
            "Multiple primary inventory books cover this date.",
        )),
    }
}

pub(crate) async fn resolve(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    product: i64,
    site: Option<i64>,
    date: Date,
    event: &str,
) -> Result<Option<PostingProfile>> {
    resolve_target(env, tx, company, product, site, date, event, None).await
}

#[allow(
    clippy::too_many_arguments,
    reason = "The dated resolution may select an explicit management book"
)]
pub(crate) async fn resolve_target(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    product: i64,
    site: Option<i64>,
    date: Date,
    event: &str,
    target: Option<i64>,
) -> Result<Option<PostingProfile>> {
    lock_posting_policy(env, tx, company).await?;
    select_effective_profile(env, tx, company, product, site, date, event, target).await
}

/// Read the same effective policy as posting. A retrospective preview only reads its
/// snapshot. Actual postings first acquire the company's transactional policy fence.
#[allow(
    clippy::too_many_arguments,
    reason = "The dated resolution may select an explicit management book"
)]
pub(crate) async fn select_effective_profile(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    product: i64,
    site: Option<i64>,
    date: Date,
    event: &str,
    target: Option<i64>,
) -> Result<Option<PostingProfile>> {
    select_at(env, tx, company, product, site, date, event, target, None).await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn select_at(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    product: i64,
    site: Option<i64>,
    date: Date,
    event: &str,
    target: Option<i64>,
    location: Option<i64>,
) -> Result<Option<PostingProfile>> {
    verify_company(env, company)?;
    let primary = primary_book(tx, company, date).await?;
    let book = match (primary, target) {
        (None, None) => return Ok(None),
        (None, Some(_)) => {
            return Err(Error::validation(
                "The selected book requires an effective primary book.",
            ));
        }
        (Some(primary), Some(id)) if id == primary.id => primary,
        (Some(_), Some(id)) => {
            let rows=tx.query("SELECT cost_scope='site' FROM stock_posting_book WHERE id=$1 AND company_id=$2
                AND published AND purpose='shadow' AND effective_from<=$3 AND (effective_to IS NULL OR effective_to>=$3)",&[&id,&company,&date]).await?;
            let [row] = rows.as_slice() else {
                return Err(Error::validation(
                    "Choose a published primary or management book effective in the transaction company on this date.",
                ));
            };
            Book {
                id,
                per_site: row.try_get(0).map_err(db)?,
                management: true,
                post_async: false,
            }
        }
        (Some(primary), None) => primary,
    };
    evaluate(tx, book, product, site, date, event, location)
        .await
        .map(Some)
}

pub(crate) async fn shadow_profiles(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    product: i64,
    site: Option<i64>,
    date: Date,
    event: &str,
) -> Result<Vec<PostingProfile>> {
    shadows_at(env, tx, company, product, site, date, event, None).await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn shadows_at(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    product: i64,
    site: Option<i64>,
    date: Date,
    event: &str,
    location: Option<i64>,
) -> Result<Vec<PostingProfile>> {
    verify_company(env, company)?;
    policy_lock(tx, company, false).await?;
    let rows=tx.query("SELECT id::bigint,cost_scope='site' FROM stock_posting_book WHERE company_id=$1 AND purpose='shadow' AND published AND effective_from <= $2 AND (effective_to IS NULL OR effective_to >= $2) ORDER BY id FOR SHARE",&[&company,&date]).await?;
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let book = Book {
            id: row.try_get(0).map_err(db)?,
            per_site: row.try_get(1).map_err(db)?,
            post_async: false,
            management: true,
        };
        result.push(evaluate(tx, book, product, site, date, event, location).await?);
    }
    Ok(result)
}

pub(super) struct Book {
    pub id: i64,
    pub per_site: bool,
    pub post_async: bool,
    pub management: bool,
}

pub(super) async fn evaluate(
    tx: &mut Transaction,
    settings: Book,
    product: i64,
    site: Option<i64>,
    date: Date,
    event: &str,
    location: Option<i64>,
) -> Result<PostingProfile> {
    let book = settings.id;
    let exists=tx.query("SELECT b.company_id::bigint,coalesce(b.delivered_interim_from<=$4,false) FROM product_product p JOIN product_template t ON t.id=p.product_tmpl_id JOIN stock_posting_book b ON b.id=$1 WHERE p.id=$2 AND (t.company_id IS NULL OR t.company_id=b.company_id OR EXISTS (SELECT 1 FROM res_company owner JOIN res_company current_company ON current_company.id=b.company_id AND starts_with(current_company.parent_path,owner.parent_path) WHERE owner.id=t.company_id)) AND ($3::bigint IS NULL OR EXISTS (SELECT 1 FROM stock_warehouse w WHERE w.id=$3 AND w.company_id=b.company_id)) AND ($5::bigint IS NULL OR EXISTS(SELECT 1 FROM stock_location l WHERE l.id=$5 AND l.active AND l.usage='inventory' AND (l.company_id IS NULL OR l.company_id=b.company_id)))",&[&book,&product,&site,&date,&location]).await?;
    if exists.is_empty() {
        return Err(Error::validation(
            "Choose a product and warehouse available in the posting book's company.",
        ));
    }
    if location.is_some() && !matches!(event, "inventory_loss" | "inventory_gain") {
        return Err(Error::validation(
            "Choose a loss location only for an inventory gain or loss.",
        ));
    }
    let mut result = Effective::default();
    for row in tx
        .query(
            include_str!("effective.sql"),
            &[&book, &product, &site, &date, &event, &location],
        )
        .await?
    {
        let get = |col: usize| row.try_get::<_, Option<i64>>(col).map_err(db);
        result.apply(
            Overrides {
                accounts: AccountSet {
                    journal: get(1)?,
                    asset: get(2)?,
                    grni: get(3)?,
                    cogs: get(4)?,
                    delivered: get(14)?,
                    adjustment: get(5)?,
                    variance: get(6)?,
                    analytic: get(13)?,
                    extra: [get(7)?, get(8)?, get(9)?, get(10)?, get(11)?],
                },
                method: row.try_get(12).map_err(db)?,
            },
            get(0)?,
        );
    }
    if settings.management || !exists[0].try_get::<_, bool>(1).map_err(db)? {
        result.accounts.delivered = None;
    } else if result.accounts.delivered.is_none() {
        return Err(Error::validation(
            "Configure Stock Interim (Delivered) before invoice-date cost recognition.",
        ));
    }
    let resolved = result.finish(
        book,
        settings.per_site,
        settings.management,
        settings.post_async,
    )?;
    if resolved
        .delivered_interim_id
        .is_some_and(|a| a == resolved.asset_id || a == resolved.grni_id)
    {
        return Err(Error::validation(
            "Stock Interim (Delivered) must be distinct from inventory and GRNI.",
        ));
    }
    // Recheck at use time: referenced journals and ledger accounts can be archived after publication.
    if resolved.analytic_account_id.is_some() {
        let company: i64 = exists[0].try_get(0).map_err(db)?;
        check_analytic_feature(tx, company).await?;
    }
    validate_targets(tx, book, &resolved, date).await?;
    Ok(resolved)
}

pub(super) async fn check_analytic_feature(tx: &mut Transaction, company: i64) -> Result<()> {
    verify_company(&tx.env(), company)?;
    erp_addon_account::require_feature(tx, erp_addon_account::COST_CENTER_GROUP).await
}

async fn validate_targets(
    tx: &mut Transaction,
    book: i64,
    p: &PostingProfile,
    date: Date,
) -> Result<()> {
    let required = [
        Some(p.asset_id),
        Some(p.grni_id),
        Some(p.cogs_id),
        Some(p.adjustment_id),
        p.variance_id,
        p.nrv_expense_id,
        p.nrv_allowance_id,
        p.opening_id,
        p.wip_id,
        p.landed_cost_id,
        p.delivered_interim_id,
    ];
    let source = "
        SELECT b.company_id, $2::bigint AS journal_id,
            ($3::bigint[])[1] AS asset_id, ($3)[2] AS grni_id, ($3)[3] AS cogs_id,
            ($3)[4] AS adjustment_id, ($3)[5] AS variance_id, ($3)[6] AS nrv_expense_id,
            ($3)[7] AS nrv_allowance_id, ($3)[8] AS opening_id, ($3)[9] AS wip_id,
            ($3)[10] AS landed_cost_id, ($3)[11] AS delivered_interim_id, $4::bigint AS analytic_account_id, $5::date AS effective_from
          FROM stock_posting_book b WHERE b.id=$1";
    let invalid = tx
        .query(
            &format!(include_str!("validate_accounts.sql"), source = source),
            &[
                &book,
                &p.journal_id,
                &required.as_slice(),
                &p.analytic_account_id,
                &date,
            ],
        )
        .await?;
    if !invalid.is_empty() {
        return Err(Error::validation(
            "The inventory journal or a resolved account must be active, belong to the posting company, and match its account role and currency.",
        ));
    }
    Ok(())
}
