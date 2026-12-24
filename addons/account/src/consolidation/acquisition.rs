// SPDX-License-Identifier: MIT OR Apache-2.0
//! A subsidiary the group bought from others: its equity on the day before belongs to the price
//! and not to the group. The equity of each account up to that day is translated at the one rate
//! of the acquisition date and eliminated against the investment. The rest of the price is
//! goodwill, kept in the currency of the subsidiary.

use std::collections::BTreeMap;

use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RateBook};
use erp_sdk::money::Increment;
use erp_sdk::prelude::*;

use super::db;
use super::historical::{Dated, Fixed, Holder, Scope, several_partners};

/// `account.consolidation.acquisition`: how a run eliminated the equity of a bought company. The
/// first locked run of a group fixes the goodwill for the later ones.
#[model(
    name = "account.consolidation.acquisition",
    inherit = [crate::feature_gates::AccountingFeatureMixin],
    description = "Consolidation Acquisition",
    order = "run_id desc, company_id, id",
    company_access = unrestricted(reason = "The access rows limit acquisitions to the readers of their run.")
)]
pub struct AccountConsolidationAcquisition {
    /// The run.
    #[field(
        many2one,
        comodel = "account.consolidation.run",
        required = true,
        ondelete = "cascade",
        index = true,
        string = "Consolidation Run"
    )]
    pub run_id: Option<RecId>,
    /// Group currency.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "run_id.currency_id",
        store = true,
        string = "Group Currency"
    )]
    pub currency_id: Option<RecId>,
    /// The bought company.
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict",
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Its currency.
    #[field(
        many2one,
        comodel = "res.currency",
        required = true,
        ondelete = "restrict",
        string = "Local Currency"
    )]
    pub local_currency_id: Option<RecId>,
    /// Its first day in the group.
    #[field(date, required = true, string = "Acquisition Date")]
    pub acquisition_date: Option<Date>,
    /// The share of the group.
    #[field(float, digits = (16, 4), string = "Ownership %")]
    pub ownership_pct: Decimal,
    /// The investment of the parent at the end of the period.
    #[field(monetary, currency_field = "currency_id", string = "Investment")]
    pub investment: Decimal,
    /// The whole equity on the day before the acquisition.
    #[field(
        monetary,
        currency_field = "currency_id",
        string = "Equity at Acquisition"
    )]
    pub acquired_equity: Decimal,
    /// The whole share capital paid in since then.
    #[field(
        monetary,
        currency_field = "currency_id",
        string = "Later Share Capital"
    )]
    pub later_capital: Decimal,
    /// Goodwill in the currency of the company; negative when the price was below the net assets.
    #[field(
        monetary,
        currency_field = "local_currency_id",
        string = "Goodwill in Local Currency"
    )]
    pub goodwill_basis: Decimal,
    /// The same at the rate of the acquisition date.
    #[field(
        monetary,
        currency_field = "currency_id",
        string = "Goodwill at Acquisition"
    )]
    pub goodwill_acquired: Decimal,
    /// The same at the closing rate of the period.
    #[field(
        monetary,
        currency_field = "currency_id",
        string = "Goodwill at Period End"
    )]
    pub goodwill: Decimal,
    /// What the investment changed by since a locked run fixed the goodwill, beyond share capital.
    #[field(monetary, currency_field = "currency_id", string = "Later Difference")]
    pub later_difference: Decimal,
}

fn generated() -> Error {
    Error::access("The acquisitions of a consolidation run are set by executing it.")
}

#[methods(AccountConsolidationAcquisition, addon = "account")]
impl AccountConsolidationAcquisition {
    #[method(override)]
    async fn create(
        this: &RecordSet<AccountConsolidationAcquisition>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if !this.env().su() {
            return Err(generated());
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountConsolidationAcquisition>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            return Err(generated());
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountConsolidationAcquisition>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            return Err(generated());
        }
        sup.call(tx, this.as_records(), ()).await
    }
}

/// The equity of one company on the day before the acquisition.
pub(super) struct Equity {
    /// The historical balances up to that day.
    pub accounts: BTreeMap<Holder, Fixed>,
    /// The results up to that day that are not on an equity account.
    pub results: Option<Fixed>,
    /// The accounts whose amount the user entered, `None` for the results.
    pub entered: Vec<Option<i64>>,
}

/// Values the entries of `read` up to `last` on the accounts of `is_equity` with `rates`, the
/// rates of the acquisition date, or with the amounts the user entered. An entered amount of an
/// account without entries up to that day stands for a part of its first later entry, such as an
/// opening balance.
///
/// # Errors
///
/// `UserError` when an entered amount belongs to several trading partners, or is on an account
/// whose entries up to that day are earlier results.
pub(super) fn equity(
    scope: &Scope<'_>,
    read: &mut Dated,
    last: Date,
    rates: Option<&RateBook>,
    entered: &BTreeMap<(i64, Option<i64>), Fixed>,
    is_equity: impl Fn(&Holder) -> bool,
) -> Result<Equity> {
    let value = |local: Decimal| -> Result<Fixed> {
        let amount = match rates {
            Some(rates) => rates
                .snapshot(scope.local, scope.group)?
                .convert_exact(local)?
                .quantize(scope.group_increment, CURRENCY_ROUNDING_MODE)?,
            None => round(local, scope.group_increment)?,
        };
        Ok(Fixed {
            last,
            amount,
            label: "acquired",
        })
    };
    let covered = |entries: &[(Date, Decimal)]| -> Option<Decimal> {
        let mut amounts = entries
            .iter()
            .filter(|(date, _)| *date <= last)
            .map(|(_, amount)| *amount)
            .peekable();
        amounts.peek()?;
        Some(amounts.sum())
    };
    let mut out = Equity {
        accounts: BTreeMap::new(),
        results: None,
        entered: Vec::new(),
    };
    for (holder, entries) in &read.accounts {
        if is_equity(holder)
            && let Some(local) = covered(entries)
        {
            out.accounts.insert(*holder, value(local)?);
        }
    }
    for ((company, account), amount) in entered {
        let Some(account) = account.filter(|_| *company == scope.company) else {
            continue;
        };
        let of_account = |holder: &Holder| holder.0 == account;
        if read
            .earlier
            .iter()
            .any(|(holder, entries)| of_account(holder) && covered(entries).is_some())
        {
            return Err(Error::user(format!(
                "{}: a fixed group amount up to {last} is on an account of current-year earnings, \
                 whose entries count as results. Leave its account empty.",
                scope.company_name
            )));
        }
        let mut holders: Vec<Holder> = read
            .accounts
            .iter()
            .filter(|(holder, entries)| of_account(holder) && covered(entries).is_some())
            .map(|(holder, _)| *holder)
            .collect();
        let earlier = !holders.is_empty();
        if !earlier {
            holders = read.accounts.keys().copied().filter(of_account).collect();
        }
        let holder = match holders[..] {
            [] => continue,
            [holder] => holder,
            _ => return Err(several_partners(scope.company_name, last)),
        };
        if !is_equity(&holder) {
            return Err(Error::user(format!(
                "{} was bought by the group, so its fixed group amounts up to {last} are its \
                 equity. One of them is on an account that is not equity.",
                scope.company_name
            )));
        }
        if !earlier
            && let Some(rates) = rates
            && let Some(entries) = read.accounts.get_mut(&holder)
            && let Some(first) = entries.first().map(|(date, _)| *date)
        {
            let local = rates
                .snapshot(scope.group, scope.local)?
                .convert_exact(amount.amount)?
                .quantize(scope.local_increment, CURRENCY_ROUNDING_MODE)?;
            entries.splice(0..0, [(last, local), (first, -local)]);
        }
        out.accounts.insert(holder, *amount);
        out.entered.push(Some(account));
    }
    let mut results = None;
    for entries in read.earlier.values() {
        if let Some(local) = covered(entries) {
            *results.get_or_insert(Decimal::ZERO) += local;
        }
    }
    if let Some(local) = results {
        out.results = Some(match entered.get(&(scope.company, None)) {
            Some(amount) => {
                out.entered.push(None);
                *amount
            }
            None => value(local)?,
        });
    }
    Ok(out)
}

fn round(value: Decimal, increment: &Increment) -> Result<Decimal> {
    Ok(increment.quantize(value, CURRENCY_ROUNDING_MODE)?)
}

/// Goodwill in the currency of the company and in the group currency at the acquisition.
pub(super) type Goodwill = (Decimal, Decimal);

/// The goodwill the locked runs of `group` fixed, by company and acquisition date.
pub(super) async fn locked_goodwill(
    tx: &mut Transaction,
    group: i64,
) -> Result<BTreeMap<(i64, Date), Goodwill>> {
    tx.query(
        "SELECT DISTINCT ON (a.company_id, a.acquisition_date) a.company_id::int8, \
                a.acquisition_date, a.goodwill_basis, a.goodwill_acquired \
         FROM account_consolidation_acquisition a \
         JOIN account_consolidation_run r ON r.id = a.run_id \
         WHERE r.group_id = $1 AND r.state = 'locked' \
         ORDER BY a.company_id, a.acquisition_date, r.date_to, r.id",
        &[&group],
    )
    .await?
    .iter()
    .map(|row| {
        Ok((
            (row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?),
            (row.try_get(2).map_err(db)?, row.try_get(3).map_err(db)?),
        ))
    })
    .collect()
}

/// Refuses to lock `run` when the acquisition dates of its group changed since it was executed,
/// or another locked run fixed another goodwill.
pub(super) async fn check_lock(tx: &mut Transaction, run: i64, group: i64) -> Result<()> {
    let rows = tx
        .query(
            "SELECT c.name::text, u.acquisition_date IS NOT DISTINCT FROM a.acquisition_date, \
                    a.company_id::int8, a.acquisition_date, a.goodwill_basis, a.goodwill_acquired \
             FROM (SELECT * FROM account_consolidation_acquisition WHERE run_id = $1) a \
             FULL JOIN (SELECT n.company_id, n.acquisition_date \
                 FROM account_consolidation_unit n JOIN account_consolidation_run r ON r.id = $1 \
                 WHERE n.group_id = $2 AND n.acquisition_date <= r.date_to) u \
               ON u.company_id = a.company_id \
             JOIN res_company c ON c.id = COALESCE(a.company_id, u.company_id) \
             ORDER BY c.id",
            &[&run, &group],
        )
        .await?;
    if rows.is_empty() {
        return Ok(());
    }
    // a new version of the group, so of two runs locked at the same time the later one fails
    tx.execute(
        "UPDATE account_consolidation_group SET write_date = write_date WHERE id = $1",
        &[&group],
    )
    .await?;
    let locked = locked_goodwill(tx, group).await?;
    for row in &rows {
        let company: String = row.try_get(0).map_err(db)?;
        if !row.try_get::<_, bool>(1).map_err(db)? {
            return Err(Error::user(format!(
                "The acquisition date of {company} changed since this run was executed. Execute \
                 it again before locking it."
            )));
        }
        let key: (i64, Date) = (row.try_get(2).map_err(db)?, row.try_get(3).map_err(db)?);
        let goodwill: Goodwill = (row.try_get(4).map_err(db)?, row.try_get(5).map_err(db)?);
        if locked.get(&key).is_some_and(|known| *known != goodwill) {
            return Err(Error::user(format!(
                "Another locked run fixed the goodwill of {company} since this run was executed. \
                 Execute it again before locking it."
            )));
        }
    }
    Ok(())
}
