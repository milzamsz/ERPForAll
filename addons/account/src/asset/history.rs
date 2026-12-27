// SPDX-License-Identifier: MIT OR Apache-2.0
//! Adopt a complete issued board without booking its original journal entries again.
#![allow(
    clippy::too_many_arguments,
    reason = "The RPC carries typed columns of an issued schedule."
)]
use super::{AccountAsset, AccountAssetDepreciationLine, db};
use erp_sdk::{
    Operation,
    prelude::*,
    serde_json::{Value as Json, json},
};
use std::collections::BTreeSet;

fn qualified(alias: &str) -> bool {
    alias.len() <= 512
        && alias
            .split_once('.')
            .is_some_and(|(module, name)| !module.is_empty() && !name.is_empty())
}

#[methods(AccountAsset, addon = "account")]
impl AccountAsset {
    /// Restore the original running asset. Each posted item requires an existing journal
    /// reference. A future item can reserve an existing journal draft or have no journal yet.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_adopt_depreciation_board(
        this: &RecordSet<AccountAsset>,
        tx: &mut Transaction,
        asset_ref: String,
        installment_refs: Vec<String>,
        move_refs: Vec<String>,
        dates: Vec<String>,
        amounts: Vec<String>,
        posted_count: i64,
        original_book_value: String,
        #[arg(default = Vec::<String>::new())] acquisition_refs: Vec<String>,
    ) -> Result<()> {
        restore_board(
            this,
            tx,
            asset_ref,
            installment_refs,
            move_refs,
            dates,
            amounts,
            posted_count,
            original_book_value,
            acquisition_refs,
            Vec::new(),
            None,
            Vec::new(),
        )
        .await
    }

    /// Preserve the explicit posting requirement of original scheduled periods.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_adopt_depreciation_board_with_manual_periods(
        this: &RecordSet<AccountAsset>,
        tx: &mut Transaction,
        asset_ref: String,
        installment_refs: Vec<String>,
        move_refs: Vec<String>,
        dates: Vec<String>,
        amounts: Vec<String>,
        posted_count: i64,
        original_book_value: String,
        #[arg(default = Vec::<String>::new())] acquisition_refs: Vec<String>,
        manual_installment_refs: Vec<String>,
    ) -> Result<()> {
        restore_board(
            this,
            tx,
            asset_ref,
            installment_refs,
            move_refs,
            dates,
            amounts,
            posted_count,
            original_book_value,
            acquisition_refs,
            Vec::new(),
            None,
            manual_installment_refs,
        )
        .await
    }

    /// The source records a cumulative amount after each issued installment. It
    /// determines the order of distinct booked entries that share an accounting date.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_adopt_depreciation_board_with_cumulative(
        this: &RecordSet<AccountAsset>,
        tx: &mut Transaction,
        asset_ref: String,
        installment_refs: Vec<String>,
        move_refs: Vec<String>,
        dates: Vec<String>,
        amounts: Vec<String>,
        posted_count: i64,
        original_book_value: String,
        #[arg(default = Vec::<String>::new())] acquisition_refs: Vec<String>,
        cumulative_amounts: Vec<String>,
    ) -> Result<()> {
        restore_board(
            this,
            tx,
            asset_ref,
            installment_refs,
            move_refs,
            dates,
            amounts,
            posted_count,
            original_book_value,
            acquisition_refs,
            cumulative_amounts,
            None,
            Vec::new(),
        )
        .await
    }
    /// Restore the retained issued periods of an asset that already had booked
    /// depreciation at the opening of its source register. The opening is a
    /// subledger amount, not a new accounting entry.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_adopt_depreciation_board_with_opening(
        this: &RecordSet<AccountAsset>,
        tx: &mut Transaction,
        asset_ref: String,
        installment_refs: Vec<String>,
        move_refs: Vec<String>,
        dates: Vec<String>,
        amounts: Vec<String>,
        posted_count: i64,
        original_book_value: String,
        opening_depreciation: String,
        #[arg(default = Vec::<String>::new())] acquisition_refs: Vec<String>,
    ) -> Result<()> {
        restore_board(
            this,
            tx,
            asset_ref,
            installment_refs,
            move_refs,
            dates,
            amounts,
            posted_count,
            original_book_value,
            acquisition_refs,
            Vec::new(),
            Some(opening_depreciation),
            Vec::new(),
        )
        .await
    }
}

async fn restore_board(
    this: &RecordSet<AccountAsset>,
    tx: &mut Transaction,
    asset_ref: String,
    installment_refs: Vec<String>,
    move_refs: Vec<String>,
    dates: Vec<String>,
    amounts: Vec<String>,
    posted_count: i64,
    original_book_value: String,
    acquisition_refs: Vec<String>,
    cumulative_amounts: Vec<String>,
    opening_amount: Option<String>,
    mut manual_installment_refs: Vec<String>,
) -> Result<()> {
    crate::require_feature(tx, crate::ASSET_CIP_GROUP).await?;
    let asset = this.ensure_one()?.as_records();
    let env = asset.env();
    if !env.su() && !tx.has_group(env, "account.group_account_manager").await? {
        return Err(Error::access(
            "Only Accounting Managers can adopt an issued depreciation board.",
        ));
    }
    asset.check_access(tx, Operation::Write).await?;
    if acquisition_refs.len() > 600
        || acquisition_refs.iter().any(|r| !qualified(r))
        || acquisition_refs.iter().collect::<BTreeSet<_>>().len() != acquisition_refs.len()
    {
        return Err(Error::validation(
            "Supply distinct original acquisition item IDs.",
        ));
    }
    let count = installment_refs.len();
    if !qualified(&asset_ref)
        || !(1..=600).contains(&count)
        || move_refs.len() != count
        || dates.len() != count
        || amounts.len() != count
        || posted_count < 0
        || posted_count as usize > count
        || installment_refs.iter().any(|s| !qualified(s))
        || installment_refs.iter().collect::<BTreeSet<_>>().len() != count
    {
        return Err(Error::validation(
            "Supply a complete board of at most 600 uniquely identified installments.",
        ));
    }
    manual_installment_refs.sort();
    let future: BTreeSet<_> = installment_refs[posted_count as usize..].iter().collect();
    if manual_installment_refs
        .iter()
        .any(|reference| !future.contains(reference))
        || manual_installment_refs
            .windows(2)
            .any(|pair| pair[0] == pair[1])
    {
        return Err(Error::validation(
            "Manual posting requires distinct original, unposted installment IDs.",
        ));
    }
    let mut unique = BTreeSet::new();
    for (index, alias) in move_refs.iter().enumerate() {
        if alias.is_empty() && index >= posted_count as usize {
            continue;
        }
        if !qualified(alias) || !unique.insert(alias) {
            return Err(Error::validation(
                "Each existing installment journal requires its own qualified external ID.",
            ));
        }
    }
    let dates = dates
        .iter()
        .map(|d| Date::parse_odoo(d).ok_or_else(|| Error::validation("Invalid installment date.")))
        .collect::<Result<Vec<_>>>()?;
    let parse = |s: &str| {
        Decimal::from_str_exact(s).map_err(|_| Error::validation("Supply exact decimal amounts."))
    };
    let amounts = amounts
        .iter()
        .map(|s| parse(s))
        .collect::<Result<Vec<_>>>()?;
    let book = parse(&original_book_value)?;
    let opening = opening_amount.as_deref().map(parse).transpose()?;
    if opening.is_some_and(|value| value <= Decimal::ZERO) {
        return Err(Error::validation(
            "The issued opening depreciation amount must be positive.",
        ));
    }
    if amounts.iter().any(|v| *v <= Decimal::ZERO) || dates.windows(2).any(|w| w[0] > w[1]) {
        return Err(Error::validation(
            "Installments must be positive and their dates chronological.",
        ));
    }
    let shared_date = dates
        .windows(2)
        .enumerate()
        .filter(|(_, w)| w[0] == w[1])
        .map(|(i, _)| i + 1)
        .next_back();
    if shared_date
        .is_some_and(|last| last >= posted_count as usize || cumulative_amounts.len() != count)
    {
        return Err(Error::validation(
            "Same-day entries must all be posted, with the complete original cumulative schedule.",
        ));
    }
    if !cumulative_amounts.is_empty() {
        if cumulative_amounts.len() != count {
            return Err(Error::validation(
                "Supply one original cumulative value per installment.",
            ));
        }
        let mut running = Decimal::ZERO;
        for (amount, expected) in amounts.iter().zip(&cumulative_amounts) {
            running += *amount;
            if running != parse(expected)? {
                return Err(Error::validation(
                    "The supplied cumulative values disagree with the original installment order.",
                ));
            }
        }
    }
    let mut evidence = Vec::with_capacity(count);
    for i in 0..count {
        evidence.push(json!({"installment":installment_refs[i],"entry":move_refs[i],"date":dates[i].to_string(),"amount":amounts[i].normalize().to_string()}));
    }
    let mut source = json!({"asset":asset_ref,"posted_count":posted_count,"book":book.normalize().to_string(),"installments":evidence,"acquisitions":acquisition_refs});
    if !manual_installment_refs.is_empty() {
        source["manual_installments"] = json!(manual_installment_refs);
    }
    if let Some(opening) = opening {
        source["opening_depreciation"] = json!(opening.normalize().to_string());
    }
    if !cumulative_amounts.is_empty() {
        source["cumulative"] = json!(
            cumulative_amounts
                .iter()
                .map(|s| parse(s).map(|v| v.normalize().to_string()))
                .collect::<Result<Vec<_>>>()?
        );
    }
    tx.flush().await?;
    tx.savepoint(async |tx| {
        adopt(
            tx,
            asset,
            &asset_ref,
            &installment_refs,
            &move_refs,
            &dates,
            &amounts,
            posted_count,
            book,
            &source,
            &acquisition_refs,
            opening.unwrap_or_default(),
            &manual_installment_refs,
        )
        .await
    })
    .await
}
async fn adopt(
    tx: &mut Transaction,
    asset: &Records,
    asset_ref: &str,
    installment_refs: &[String],
    move_refs: &[String],
    dates: &[Date],
    amounts: &[Decimal],
    posted_count: i64,
    book: Decimal,
    source: &Json,
    acquisition_refs: &[String],
    opening: Decimal,
    manual_installment_refs: &[String],
) -> Result<()> {
    let env = asset.env();
    let count = installment_refs.len();
    let aid = asset.int()?;
    let header=tx.query("SELECT a.state,a.asset_type,a.original_value,a.salvage_value,a.history_board,
                a.acquisition_date,a.currency_id::bigint,a.account_depreciation_id IS NOT NULL AND a.account_depreciation_expense_id IS NOT NULL
                AND a.account_depreciation_id<>a.account_depreciation_expense_id AND a.method <> 'none' AND a.first_depreciation_date IS NULL AS has_accounts, COALESCE(a.opening_depreciation,0)
                FROM account_asset a JOIN ir_model_data x ON x.model='account.asset' AND x.res_id=a.id
                WHERE a.id=$1 AND x.module=split_part($2,'.',1) AND x.name=substr($2,strpos($2,'.')+1) FOR UPDATE OF a FOR SHARE OF x",
                &[&aid,&asset_ref]).await?;
    let Some(h) = header.first() else {
        return Err(Error::validation(
            "The original asset ID must identify the selected fixed asset.",
        ));
    };
    if let Some(audit) = h.try_get::<_, Option<Json>>(4).map_err(db)? {
        let same = tx
            .query(
                include_str!("history_replay.sql"),
                &[
                    &aid,
                    &installment_refs,
                    &move_refs,
                    &dates,
                    &amounts,
                    &posted_count,
                    &acquisition_refs,
                    &manual_installment_refs,
                ],
            )
            .await?[0]
            .try_get::<_, bool>(0)
            .map_err(db)?;
        return if audit.get("source") == Some(source)
            && h.try_get::<_, Decimal>(8).map_err(db)? == opening
            && same
        {
            Ok(())
        } else {
            Err(Error::validation(
                "A different original board already belongs to this asset.",
            ))
        };
    }
    let original: Decimal = h.try_get(2).map_err(db)?;
    let salvage: Decimal = h
        .try_get::<_, Option<Decimal>>(3)
        .map_err(db)?
        .unwrap_or_default();
    let start: Date = h.try_get(5).map_err(db)?;
    let currency: i64 = h.try_get(6).map_err(db)?;
    let scale = super::currency_scale(tx, currency).await?;
    let total: Decimal = amounts.iter().copied().sum();
    let prior: Decimal = amounts[..posted_count as usize].iter().copied().sum();
    if h.get::<_, String>(0) != "draft"
        || h.get::<_, String>(1) != "normal"
        || !h.get::<_, bool>(7)
        || dates[0] < start
        || salvage < Decimal::ZERO
        || opening.round_dp(scale) != opening
        || total != original - salvage - opening
        || book != original - opening - prior
        || amounts.iter().any(|v| v.round_dp(scale) != *v)
    {
        return Err(Error::validation(
            "The original board needs a draft fixed asset, valid dates and accounts, retained installments equal to cost less salvage and opening depreciation, and its original carrying amount.",
        ));
    }
    if !tx
        .query(
            "SELECT 1 FROM account_asset_depreciation_line WHERE asset_id=$1 LIMIT 1",
            &[&aid],
        )
        .await?
        .is_empty()
    {
        return Err(Error::validation(
            "The asset already has a depreciation board.",
        ));
    }
    let rows=tx.query("SELECT e.ord::int4,m.id::bigint FROM unnest($1::text[]) WITH ORDINALITY e(alias,ord)
                JOIN ir_model_data x ON x.model='account.move' AND x.module=split_part(e.alias,'.',1) AND x.name=substr(e.alias,strpos(e.alias,'.')+1)
                JOIN account_move m ON m.id=x.res_id ORDER BY m.id FOR UPDATE OF m FOR SHARE OF x",&[&move_refs]).await?;
    let mut mapped = vec![None::<i64>; count];
    let mut mids = Vec::new();
    let mut due = Vec::new();
    let mut values = Vec::new();
    let mut states = Vec::new();
    for r in rows {
        let index = (r.get::<_, i32>(0) - 1) as usize;
        let id = r.get::<_, i64>(1);
        mapped[index] = Some(id);
        mids.push(id);
        due.push(dates[index]);
        values.push(amounts[index]);
        states.push(if index < posted_count as usize {
            "posted".to_string()
        } else {
            "draft".to_string()
        });
    }
    if mids.len() != move_refs.iter().filter(|alias| !alias.is_empty()).count()
        || mids.iter().collect::<BTreeSet<_>>().len() != mids.len()
    {
        return Err(Error::validation(
            "Every original journal must resolve to its own existing entry.",
        ));
    }
    env.records("account.move")?
        .browse(mids.iter().copied())?
        .check_access(tx, Operation::Write)
        .await?;
    if tx
        .query(
            include_str!("history_checks.sql"),
            &[&aid, &mids, &due, &values, &states],
        )
        .await?
        .len()
        != mids.len()
        || !tx
            .query(
                "SELECT 1 FROM account_asset_depreciation_line WHERE move_id=ANY($1) LIMIT 1",
                &[&mids],
            )
            .await?
            .is_empty()
    {
        return Err(Error::validation(
            "A depreciation journal is already claimed or differs in status, company, date, currency or signed expense and accumulated depreciation.",
        ));
    }
    if !acquisition_refs.is_empty() {
        let acquired=tx.query("SELECT l.id::bigint FROM unnest($2::text[]) e(alias)
            JOIN ir_model_data x ON x.model='account.move.line' AND x.module=split_part(e.alias,'.',1)
            AND x.name=substr(e.alias,strpos(e.alias,'.')+1) JOIN account_move_line l ON l.id=x.res_id
            JOIN account_asset a ON a.id=$1 AND a.account_asset_id=l.account_id AND a.company_id=l.company_id AND a.currency_id=l.currency_id
            JOIN account_move m ON m.id=l.move_id AND m.state='posted' WHERE l.balance>0 ORDER BY l.id FOR SHARE OF l,m,x",
            &[&aid,&acquisition_refs]).await?;
        let ids: Vec<i64> = acquired.iter().map(|r| r.get(0)).collect();
        if ids.len() != acquisition_refs.len()
            || ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
        {
            return Err(Error::validation(
                "Original acquisition items must be distinct posted debits to this asset's account in its company and currency.",
            ));
        }
        env.records("account.move.line")?
            .browse(ids.iter().copied())?
            .check_access(tx, Operation::Read)
            .await?;
        tx.execute("INSERT INTO account_asset_acquisition_item(asset_id,line_id) SELECT $1,unnest($2::bigint[])",&[&aid,&ids]).await?;
    }
    // Concurrent draft edits update the journal header. Publish a row version under
    // the same locks, without changing any ledger or audit value.
    tx.execute(
        "UPDATE account_move SET write_date=write_date WHERE id=ANY($1) AND state='draft'",
        &[&mids],
    )
    .await?;
    let uid = env.uid();
    tx.execute("INSERT INTO account_asset_depreciation_line(asset_id,company_id,currency_id,sequence,depreciation_date,amount,depreciated_value,remaining_value,move_id,state,history_ref,manual_posting,create_uid,write_uid,create_date,write_date)
                SELECT a.id,a.company_id,a.currency_id,e.ord,e.day,e.amt,SUM(e.amt) OVER w,$7::numeric-SUM(e.amt) OVER w,e.mid,CASE WHEN e.ord<=$6::bigint THEN 'posted' ELSE 'draft' END,e.alias,e.alias=ANY($9::text[]),$8,$8,now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC'
                FROM account_asset a CROSS JOIN unnest($2::text[],$3::date[],$4::numeric[],$5::bigint[]) WITH ORDINALITY e(alias,day,amt,mid,ord)
                WHERE a.id=$1 WINDOW w AS (ORDER BY e.ord)",&[&aid,&installment_refs,&dates,&amounts,&mapped,&posted_count,&total,&uid,&manual_installment_refs]).await?;
    let audit = json!({"source":source,"user_id":uid,"at":DateTime::now().to_string()});
    tx.execute("UPDATE account_asset SET history_board=$2,state='open',write_uid=$3,opening_depreciation=$4,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",&[&aid,&audit,&uid,&opening]).await?;
    tx.invalidate_records(asset, None).await?;
    tx.invalidate_model("account.asset.depreciation.line", None)
        .await
}

pub(crate) async fn protect_original_moves(tx: &mut Transaction, move_ids: &[i64]) -> Result<()> {
    if !move_ids.is_empty() && !tx.query("SELECT 1 WHERE EXISTS (SELECT 1 FROM account_asset_depreciation_line WHERE move_id=ANY($1) AND history_ref IS NOT NULL) OR EXISTS (SELECT 1 FROM account_recurring_period WHERE move_id=ANY($1)) OR EXISTS (SELECT 1 FROM account_recurring_entry WHERE deferral_move_id=ANY($1))",&[&move_ids]).await?.is_empty() {
        return Err(Error::user("The original journal and its issued references belong to the recognition or depreciation schedule."));
    }
    Ok(())
}

pub(super) async fn require_no_scheduled_original(tx: &mut Transaction, asset: i64) -> Result<()> {
    if !tx.query("SELECT 1 FROM account_asset_depreciation_line WHERE asset_id=$1 AND history_ref IS NOT NULL AND state='draft' LIMIT 1",&[&asset]).await?.is_empty(){
        return Err(Error::user("An issued asset still has scheduled installments. Resolve its original entries before closing or disposing of it."));
    }
    Ok(())
}

pub(super) async fn protect_assets(tx: &mut Transaction, ids: &[i64]) -> Result<()> {
    if !ids.is_empty() && !tx.query("SELECT 1 FROM account_asset WHERE id=ANY($1) AND history_board IS NOT NULL LIMIT 1",&[&ids]).await?.is_empty() {
        return Err(Error::user("An issued depreciation board is permanent. Its amounts, original journal links and terms cannot be changed."));
    }
    Ok(())
}

#[methods(AccountAssetDepreciationLine, addon = "account")]
impl AccountAssetDepreciationLine {
    #[method(override)]
    async fn create(
        this: &RecordSet<AccountAssetDepreciationLine>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        crate::moves::refuse_context_defaults(
            this.env(),
            &["history_ref", "move_id", "state", "manual_posting"],
        )?;
        for v in &mut vals_list {
            if matches!(v.get("move_id"), Some(Cell::Id(_)))
                || matches!(v.get("state"), Some(Cell::Str(state)) if state.as_ref()!="draft")
            {
                return Err(Error::user(
                    "Posting or adopting the installment assigns its journal entry and status.",
                ));
            }
            v.insert("move_id".into(), Cell::Null);
            v.insert("state".into(), Cell::Str("draft".into()));
            if v.contains("history_ref") || v.contains("manual_posting") {
                return Err(Error::user(
                    "Only adoption assigns an original installment ID or manual posting requirement.",
                ));
            }
            v.insert("history_ref".into(), Cell::Null);
            v.insert("manual_posting".into(), Cell::Bool(false));
        }
        tx.savepoint(async |tx| {
            let created: Records = sup.call(tx, this.as_records(), (vals_list,)).await?;
            let owners = created.related(tx, "asset_id").await?;
            protect_assets(tx, &owners.ids()).await?;
            Ok(created)
        })
        .await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<AccountAssetDepreciationLine>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("history_ref")
            || vals.contains("move_id")
            || vals.contains("state")
            || vals.contains("manual_posting")
        {
            return Err(Error::user("Original installment IDs are immutable."));
        }
        if let Some(Cell::Id(id)) = vals.get("asset_id") {
            protect_assets(tx, &[*id]).await?;
        }
        protect_lines(tx, this.as_records()).await?;
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountAssetDepreciationLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        protect_lines(tx, this.as_records()).await?;
        sup.call(tx, this.as_records(), ()).await
    }
}

async fn protect_lines(tx: &mut Transaction, lines: &Records) -> Result<()> {
    if !tx.query("SELECT 1 FROM account_asset_depreciation_line WHERE id=ANY($1) AND (history_ref IS NOT NULL OR state='posted') LIMIT 1",&[&lines.ids()]).await?.is_empty() {
        return Err(Error::user("Posted or issued depreciation installments cannot be edited or deleted."));
    }
    Ok(())
}

/// Posting from the journal screen and posting through the asset update the same board.
pub(crate) async fn record_posted(tx: &mut Transaction, env: &Env, mids: &[i64]) -> Result<()> {
    let entries=tx.query("SELECT l.asset_id::bigint,l.move_id::bigint,l.depreciation_date,l.amount,l.sequence,a.state
            FROM account_asset_depreciation_line l JOIN account_asset a ON a.id=l.asset_id
            WHERE l.move_id=ANY($1) AND l.history_ref IS NOT NULL AND l.state='draft' ORDER BY a.id,l.sequence
            FOR UPDATE OF a,l",&[&mids]).await?;
    if entries.len() != mids.len() {
        return Err(Error::validation(
            "The selected original journals no longer match their scheduled installments.",
        ));
    }
    let mut grouped = std::collections::BTreeMap::<i64, (Vec<i64>, Vec<Date>, Vec<Decimal>)>::new();
    for r in entries {
        if r.get::<_, String>(5) != "open" {
            return Err(Error::user(
                "The original depreciation journal belongs to an asset that is not running.",
            ));
        }
        let group = grouped.entry(r.get(0)).or_default();
        group.0.push(r.get(1));
        group.1.push(r.get(2));
        group.2.push(r.get(3));
    }
    let aids: Vec<i64> = grouped.keys().copied().collect();
    for (aid, (ids, days, values)) in grouped {
        if tx.query(include_str!("history_checks.sql"),&[&aid,&ids,&days,&values,&vec!["posted".to_string();ids.len()]]).await?.len()!=ids.len()
        || !tx.query("SELECT 1 FROM account_asset_depreciation_line l WHERE l.asset_id=$1 AND l.state='draft' AND NOT COALESCE(l.move_id=ANY($2),false)
                AND l.sequence<(SELECT max(e.sequence) FROM account_asset_depreciation_line e WHERE e.move_id=ANY($2)) LIMIT 1",
                &[&aid,&ids]).await?.is_empty() {
            return Err(Error::validation("Post original depreciation in schedule order and on its original date, using its exact ledger items."));
        }
    }
    let uid = env.uid();
    tx.execute("UPDATE account_asset_depreciation_line SET state='posted',write_uid=$2,write_date=now() AT TIME ZONE 'UTC' WHERE move_id=ANY($1) AND history_ref IS NOT NULL",&[&mids,&uid]).await?;
    tx.execute("UPDATE account_asset a SET state='close',write_uid=$2,write_date=now() AT TIME ZONE 'UTC' WHERE a.id=ANY($1) AND NOT EXISTS(SELECT 1 FROM account_asset_depreciation_line l WHERE l.asset_id=a.id AND l.state='draft')",&[&aids,&uid]).await?;
    tx.invalidate_records(&env.records("account.asset")?.browse(aids)?, None)
        .await?;
    tx.invalidate_model("account.asset.depreciation.line", None)
        .await
}
