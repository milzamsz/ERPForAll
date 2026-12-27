// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use allocation::Owner;

pub(crate) async fn serialize(tx: &mut Transaction, env: &Env, company: i64) -> Result<()> {
    env.records("res.company")?
        .browse([company])?
        .check_access(tx, Operation::Read)
        .await?;
    tx.query(
        "SELECT id FROM res_company WHERE id=$1 FOR UPDATE",
        &[&company],
    )
    .await?;
    Ok(())
}

/// Callers have already checked access to the issuer. No fallback to the latest
/// register of a different company or to an unconfirmed revision.
pub(crate) async fn effective(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    date: Date,
) -> Result<Option<i64>> {
    let rows=tx.query("SELECT id::bigint FROM account_share_register WHERE company_id=$1 AND state='active' AND effective_date<=$2 ORDER BY effective_date DESC LIMIT 1",&[&company,&date]).await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let id = row.try_get(0).map_err(db)?;
    env.records("account.share.register")?
        .browse([id])?
        .check_access(tx, Operation::Read)
        .await?;
    Ok(Some(id))
}

pub(crate) async fn owners(tx: &mut Transaction, env: &Env, id: i64) -> Result<Vec<Owner>> {
    let items=tx.query("SELECT id::bigint, partner_id::bigint, holder_company_id::bigint, percentage, withholding_pct FROM account_share_holding WHERE register_id=$1 ORDER BY partner_id",&[&id]).await?;
    let mut owners = Vec::with_capacity(items.len());
    let mut ids = Vec::<i64>::with_capacity(items.len());
    for row in items {
        ids.push(row.try_get(0).map_err(db)?);
        owners.push(Owner {
            partner: row.try_get(1).map_err(db)?,
            company: row.try_get(2).map_err(db)?,
            share: row.try_get(3).map_err(db)?,
            withholding: row.try_get(4).map_err(db)?,
        });
    }
    env.records("account.share.holding")?
        .browse(ids)?
        .check_access(tx, Operation::Read)
        .await?;
    env.records("res.partner")?
        .browse(owners.iter().map(|o| o.partner))?
        .check_access(tx, Operation::Read)
        .await?;
    allocation::validate(&owners)?;
    Ok(owners)
}

/// Use the same trading-partner precedence as general ledger posting, which does not tag a
/// company's entries with itself: an owner may be a contact person of the issuer. Compare
/// links without returning the identities of companies outside the user's scope.
/// The caller has already checked the register, its rows and all legal partners.
pub(crate) async fn validate_links(tx: &mut Transaction, id: i64) -> Result<()> {
    let conflicts = tx
        .query(
            &format!(
                "SELECT 1 FROM account_share_holding h
         JOIN account_share_register r ON r.id=h.register_id
         JOIN res_company issuer ON issuer.id=r.company_id
         JOIN res_partner p ON p.id=h.partner_id
         WHERE h.register_id=$1 AND (
            r.company_id=h.holder_company_id OR issuer.partner_id=p.id OR
            r.company_id=p.trading_partner_company_id OR
            h.holder_company_id IS DISTINCT FROM NULLIF({}, r.company_id)
         ) LIMIT 1",
                erp_addon_account::consolidation::partner_company_sql("p.id")
            ),
            &[&id],
        )
        .await?;
    if !conflicts.is_empty() {
        return Err(Error::validation(
            "Check the shareholder and group company links. Use the company's own contact or trading partner. A person who holds the shares privately needs a contact that does not belong to another group company. The issuer cannot own itself.",
        ));
    }
    Ok(())
}

#[methods(Register, addon = "account_dividend")]
impl Register {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        default_company(this.as_records(), tx, names, sup).await
    }
    #[method(override)]
    async fn create(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut vals_list {
            if vals.contains("state") || vals.contains("confirmed_by_id") {
                return Err(Error::validation(
                    "Confirm the register through its action.",
                ));
            }
            vals.insert("state".into(), Cell::Str("draft".into()));
            vals.insert("confirmed_by_id".into(), Cell::Null);
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !internal(tx, this.as_records()) {
            if vals.contains("state") || vals.contains("confirmed_by_id") {
                return Err(Error::validation(
                    "Register status is maintained by confirmation.",
                ));
            }
            drafts(tx, this.as_records(), Operation::Write, true).await?;
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Self>, tx: &mut Transaction, sup: Super) -> Result<()> {
        drafts(tx, this.as_records(), Operation::Unlink, true).await?;
        sup.call(tx, this.as_records(), ()).await
    }
    #[method]
    #[rpc(effect=write)]
    pub async fn action_confirm(this: &RecordSet<Self>, tx: &mut Transaction) -> Result<()> {
        let reg = this.as_records();
        let id = reg.int()?;
        manager(reg.env(), tx).await?;
        drafts(tx, reg, Operation::Write, true).await?;
        let company = reg.related(tx, "company_id").await?.int()?;
        serialize(tx, reg.env(), company).await?;
        let Cell::Date(day) = reg.cell(tx, "effective_date").await? else {
            return Err(Error::validation("An effective date is required."));
        };
        if !tx.query("SELECT 1 FROM account_dividend d JOIN account_share_register r ON r.id=d.register_id WHERE d.company_id=$1 AND d.record_date>=$2 AND r.effective_date<$2 AND d.state IN ('review','approved','posted') LIMIT 1",&[&company,&day]).await?.is_empty(){
            return Err(Error::user("This effective date would change an existing distribution. Review that resolution first."));
        }
        let shares = owners(tx, reg.env(), id).await?;
        let holders = reg
            .env()
            .records("res.company")?
            .browse(shares.iter().filter_map(|o| o.company))?;
        holders.check_access(tx, Operation::Read).await?;
        validate_links(tx, id).await?;
        transition(
            tx,
            reg,
            RawVals::new()
                .set_cell("state", Cell::Str("active".into()))
                .set_cell("confirmed_by_id", Cell::Id(reg.env().uid())),
        )
        .await
    }

    /// Correct a register that was confirmed with a mistake. Only one register can take effect on
    /// a date, so a second one cannot replace it. Reversed dividends keep their own lines.
    #[method]
    #[rpc(effect=write)]
    pub async fn action_return(this: &RecordSet<Self>, tx: &mut Transaction) -> Result<()> {
        let reg = this.as_records();
        let id = reg.int()?;
        manager(reg.env(), tx).await?;
        lock(tx, reg, Operation::Write, true).await?;
        if reg.cell(tx, "state").await? != Cell::Str("active".into()) {
            return Err(Error::user(
                "Only a confirmed register can return to draft.",
            ));
        }
        let company = reg.related(tx, "company_id").await?.int()?;
        serialize(tx, reg.env(), company).await?;
        if !tx.query("SELECT 1 FROM account_dividend WHERE register_id=$1 AND state IN ('review','approved','posted') LIMIT 1",&[&id]).await?.is_empty(){
            return Err(Error::user("A dividend resolution uses this register. Return that resolution to draft first, or reverse its journal if it is posted."));
        }
        transition(
            tx,
            reg,
            RawVals::new()
                .set_cell("state", Cell::Str("draft".into()))
                .set_cell("confirmed_by_id", Cell::Null),
        )
        .await
    }
}

async fn editable_parents(tx: &mut Transaction, lines: &Records) -> Result<()> {
    let parents = lines.related(tx, "register_id").await?;
    drafts(tx, &parents, Operation::Write, true).await
}

#[methods(Holding, addon = "account_dividend")]
impl Holding {
    #[method(override)]
    async fn create(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        tx.savepoint(async |tx| {
            let rows: Records = sup.call(tx, this.as_records(), (vals_list,)).await?;
            editable_parents(tx, &rows).await?;
            Ok(rows)
        })
        .await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("register_id") {
            return Err(Error::validation(
                "A shareholder cannot be moved to another register.",
            ));
        }
        this.as_records().check_access(tx, Operation::Write).await?;
        editable_parents(tx, this.as_records()).await?;
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Self>, tx: &mut Transaction, sup: Super) -> Result<()> {
        this.as_records()
            .check_access(tx, Operation::Unlink)
            .await?;
        editable_parents(tx, this.as_records()).await?;
        sup.call(tx, this.as_records(), ()).await
    }
}
