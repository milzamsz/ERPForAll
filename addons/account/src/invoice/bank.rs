// SPDX-License-Identifier: MIT OR Apache-2.0
//! The recipient bank account of an invoice (`partner_bank_id`): the account the amount is paid
//! to. A customer invoice and a vendor credit note are paid to the company (inbound), so they take
//! one of the company's own bank accounts; a vendor bill and a customer credit note are paid to the
//! partner (outbound), so they take one of the partner's. A plain journal entry has none.
//!
//! A bank account belongs to a holder when its owner's commercial entity is the holder, and fits
//! a company when it has no company or the company or one of its parents. A new invoice takes the
//! first fitting bank account the caller can read (the bank account order, active ones only); a
//! new holder or company on a draft brings the new default unless the current account still
//! belongs and fits. The ownership rule is checked as a constraint, and an archived account cannot
//! be confirmed ([`super::post::check_postable`]). A payment that sends money follows the rule of the
//! outbound side ([`validate_payment_recipient`]).

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_base::{ResCompany, ResPartner, ResPartnerBank};
use erp_sdk::prelude::*;

use super::onchange::id_of;
use super::{is_invoice, text_of};
use crate::moves::{AccountMove, id_cell};

/// The default bank account of each (company, holder) already looked up in one create batch.
pub(crate) type DefaultBanks = BTreeMap<(i64, i64), Option<i64>>;

/// Who receives the amount of an invoice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    /// The company is paid: customer invoice, vendor credit note.
    Inbound,
    /// The partner is paid: vendor bill, customer credit note.
    Outbound,
}

/// The side of a move type; `None` for entries that are not invoices.
pub(crate) fn side(move_type: &str) -> Option<Side> {
    match move_type {
        "out_invoice" | "in_refund" | "out_receipt" => Some(Side::Inbound),
        "in_invoice" | "out_refund" | "in_receipt" => Some(Side::Outbound),
        _ => None,
    }
}

/// The partner whose bank accounts an invoice of `move_type` may hold: the company's partner
/// when the company is paid, the partner's commercial entity when the partner is paid.
pub(crate) async fn bank_partner(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    move_type: &str,
    partner: Option<i64>,
) -> Result<Option<i64>> {
    match side(move_type) {
        Some(Side::Inbound) => {
            let cell = env
                .records("res.company")?
                .browse([company])?
                .cell(tx, "partner_id")
                .await?;
            id_cell(Some(&cell), "partner_id")
        }
        Some(Side::Outbound) => {
            let Some(partner) = partner else {
                return Ok(None);
            };
            let cell = env
                .records("res.partner")?
                .browse([partner])?
                .cell(tx, "commercial_partner_id")
                .await?;
            Ok(id_cell(Some(&cell), "commercial_partner_id")?.or(Some(partner)))
        }
        None => Ok(None),
    }
}

/// The bank accounts that belong to `holder` (their owner's commercial entity) and fit `company`
/// (no company, or the company or one of its parents).
pub(super) fn fitting(holder: i64, company: i64) -> Result<Domain> {
    Ok(Domain::and([
        Domain::condition("partner_id.commercial_partner_id", Operator::Eq, holder)?,
        Domain::or([
            Domain::condition("company_id", Operator::Eq, false)?,
            Domain::condition("company_id", Operator::ParentOf, company)?,
        ]),
    ]))
}

/// The first active bank account of `holder` the caller can read that fits `company`, in the bank
/// account order.
pub(crate) async fn default_partner_bank(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    holder: i64,
) -> Result<Option<i64>> {
    let domain = Domain::and([
        fitting(holder, company)?,
        Domain::condition("active", Operator::Eq, true)?,
    ]);
    let found = env
        .records("res.partner.bank")?
        .search_with(tx, &domain, &SearchOptions::new().limit(1))
        .await?;
    Ok(found.ids().first().copied())
}

/// The bank account a new invoice of `move_type` in `company` proposes before a partner is
/// chosen: the company's default when the company is paid, none otherwise.
pub(crate) async fn company_default_bank(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    move_type: &str,
) -> Result<Option<i64>> {
    if side(move_type) != Some(Side::Inbound) {
        return Ok(None);
    }
    match bank_partner(tx, env, company, move_type, None).await? {
        Some(holder) => default_partner_bank(tx, env, company, holder).await,
        None => Ok(None),
    }
}

/// True when every bank account of `banks` belongs to `holder` and fits `company`; an archived
/// one may stay (posting refuses it).
async fn all_fit(
    tx: &mut Transaction,
    env: &Env,
    banks: &[i64],
    holder: i64,
    company: i64,
) -> Result<bool> {
    let wanted: Vec<i64> = banks
        .iter()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let count = wanted.len();
    let domain = Domain::and([
        Domain::condition("id", Operator::In, wanted)?,
        fitting(holder, company)?,
    ]);
    let found = env
        .with_context([("active_test", Value::Bool(false))])
        .records("res.partner.bank")?
        .search(tx, &domain)
        .await?;
    Ok(found.ids().len() == count)
}

/// Decides the recipient bank account of a new entry, after the entry defaults have decided its
/// company: an explicit value (an empty one too) and a `default_partner_bank_id` context key are
/// kept; otherwise an invoice takes the default of its holder (possibly none) and any other entry
/// none. The value is always given, so the generic defaults never propose one at create.
/// `defaults` keeps the defaults found earlier in the same batch.
pub(crate) async fn fill_create_bank(
    tx: &mut Transaction,
    env: &Env,
    vals: &mut RawVals,
    defaults: &mut DefaultBanks,
) -> Result<()> {
    if vals.contains("partner_bank_id") || env.context().contains("default_partner_bank_id") {
        return Ok(());
    }
    let mut bank = None;
    if let Some(kind) = text_of(vals.get("move_type")).filter(|k| is_invoice(k))
        && let Some(company) = id_cell(vals.get("company_id"), "company_id")?
        && let Some(holder) = bank_partner(
            tx,
            env,
            company,
            &kind,
            id_cell(vals.get("partner_id"), "partner_id")?,
        )
        .await?
    {
        bank = match defaults.get(&(company, holder)) {
            Some(known) => *known,
            None => {
                let found = default_partner_bank(tx, env, company, holder).await?;
                defaults.insert((company, holder), found);
                found
            }
        };
    }
    vals.insert("partner_bank_id".into(), bank.map_or(Cell::Null, Cell::Id));
    Ok(())
}

/// Rows whose current bank choice must change when the document's holder or company changes.
#[derive(Default)]
pub(crate) struct BankChanges {
    pub clear: Vec<i64>,
    pub assign: BTreeMap<i64, Vec<i64>>,
}

pub(crate) async fn write_bank_changes(
    tx: &mut Transaction,
    records: &Records,
    vals: &RawVals,
) -> Result<BankChanges> {
    let mut changes = BankChanges::default();
    if records.is_empty()
        || vals.contains("partner_bank_id")
        || !["partner_id", "company_id", "move_type"]
            .iter()
            .any(|f| vals.contains(f))
    {
        return Ok(changes);
    }
    let env = records.env();
    let states = records.cells(tx, "state").await?;
    if states
        .iter()
        .any(|state| !matches!(state, Cell::Str(s) if s.as_ref() == "draft"))
    {
        return Ok(BankChanges::default());
    }
    let mut current = Vec::new();
    for cell in records.cells(tx, "partner_bank_id").await? {
        current.push(id_cell(Some(&cell), "partner_bank_id")?);
    }
    let kinds: Vec<Option<Arc<str>>> = match vals.get("move_type") {
        Some(given) => vec![text_of(Some(given)); current.len()],
        None => records
            .cells(tx, "move_type")
            .await?
            .iter()
            .map(|c| text_of(Some(c)))
            .collect(),
    };
    let companies: Vec<Option<i64>> = match vals.get("company_id") {
        Some(given) => vec![id_cell(Some(given), "company_id")?; current.len()],
        None => {
            let mut companies = Vec::new();
            for cell in records.cells(tx, "company_id").await? {
                companies.push(id_cell(Some(&cell), "company_id")?);
            }
            companies
        }
    };
    let partners: Vec<Option<i64>> = match vals.get("partner_id") {
        Some(given) => vec![id_cell(Some(given), "partner_id")?; current.len()],
        None => {
            let mut partners = Vec::new();
            for cell in records.cells(tx, "partner_id").await? {
                partners.push(id_cell(Some(&cell), "partner_id")?);
            }
            partners
        }
    };
    if kinds.len() != current.len()
        || companies.len() != current.len()
        || partners.len() != current.len()
    {
        return Err(Error::invariant(
            "the entry columns read for a bank account differ in length",
        ));
    }
    let mut groups =
        BTreeMap::<(Option<Arc<str>>, i64, Option<i64>), Vec<(i64, Option<i64>)>>::new();
    for (index, id) in records.ids().into_iter().enumerate() {
        let kind = kinds[index].clone();
        if kind.as_deref().and_then(side) == Some(Side::Inbound)
            && !vals.contains("company_id")
            && !vals.contains("move_type")
        {
            continue;
        }
        if let Some(company) = companies[index] {
            let partner = if kind.as_deref().and_then(side) == Some(Side::Outbound) {
                partners[index]
            } else {
                None
            };
            groups
                .entry((kind, company, partner))
                .or_default()
                .push((id, current[index]));
        }
    }
    for ((kind, company, partner), group) in groups {
        let holder = bank_partner(
            tx,
            env,
            company,
            kind.as_deref().unwrap_or("entry"),
            partner,
        )
        .await?;
        let candidates = group
            .iter()
            .filter_map(|(_, bank)| *bank)
            .collect::<BTreeSet<_>>();
        let eligible = match holder {
            Some(holder) if !candidates.is_empty() => env
                .with_context([("active_test", Value::Bool(false))])
                .records("res.partner.bank")?
                .search(
                    tx,
                    &Domain::and([
                        fitting(holder, company)?,
                        Domain::condition(
                            "id",
                            Operator::In,
                            candidates.into_iter().collect::<Vec<_>>(),
                        )?,
                    ]),
                )
                .await?
                .ids()
                .into_iter()
                .collect(),
            _ => BTreeSet::new(),
        };
        let mut replacement = None;
        for (id, bank) in group {
            if bank.is_some_and(|bank| eligible.contains(&bank)) {
                continue;
            }
            let new = match replacement {
                Some(value) => value,
                None => {
                    let value = match holder {
                        Some(holder) => default_partner_bank(tx, env, company, holder).await?,
                        None => None,
                    };
                    replacement = Some(value);
                    value
                }
            };
            if bank != new {
                if bank.is_some() {
                    changes.clear.push(id);
                }
                if let Some(new) = new {
                    changes.assign.entry(new).or_default().push(id);
                }
            }
        }
    }
    Ok(changes)
}

/// The problem of an entry's recipient bank account, `NULL` when there is none: `entry` (not an
/// invoice), `inbound` (not the company's), `no_partner` or `outbound` (not the partner's).
/// Owners are compared by commercial entity. Reads `account_move m`, `res_partner_bank b`, its
/// owner `bp`, the entry's partner `mp` and the company's partner `cp` of [`RECIPIENT_JOINS`].
const RECIPIENT_PROBLEM: &str = "CASE \
     WHEN m.move_type NOT IN ('out_invoice', 'out_refund', 'in_invoice', 'in_refund', 'out_receipt', 'in_receipt') \
         THEN 'entry' \
     WHEN m.move_type IN ('out_invoice', 'in_refund', 'out_receipt') THEN \
         CASE WHEN COALESCE(cp.commercial_partner_id, cp.id) \
                   IS DISTINCT FROM COALESCE(bp.commercial_partner_id, bp.id) \
              THEN 'inbound' END \
     WHEN m.partner_id IS NULL THEN 'no_partner' \
     WHEN COALESCE(mp.commercial_partner_id, mp.id) \
          IS DISTINCT FROM COALESCE(bp.commercial_partner_id, bp.id) THEN 'outbound' \
     END";

/// The entries with a recipient bank account, with the account's owner, the entry's partner and
/// the company's partner.
const RECIPIENT_JOINS: &str = "account_move m \
     JOIN res_partner_bank b ON b.id = m.partner_bank_id \
     JOIN res_partner bp ON bp.id = b.partner_id \
     LEFT JOIN res_partner mp ON mp.id = m.partner_id \
     JOIN res_company c ON c.id = m.company_id \
     LEFT JOIN res_partner cp ON cp.id = c.partner_id";

fn decode(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("The recipient bank accounts of the entries could not be read.").with_source(error)
}

#[methods(AccountMove, addon = "account")]
impl AccountMove {
    #[compute(depends = ["state", "move_type", "partner_bank_id"])]
    fn _compute_draft_recipient_bank(batch: &mut Batch<'_, AccountMove>) -> Result<()> {
        for i in batch.indices() {
            let bank = if batch.get(i, AccountMove::STATE)?.as_deref() == Some("draft")
                && matches!(
                    batch.get(i, AccountMove::MOVE_TYPE)?.as_deref(),
                    Some("out_invoice" | "out_receipt")
                ) {
                batch.get(i, AccountMove::PARTNER_BANK_ID)?
            } else {
                None
            };
            batch.set(i, AccountMove::DRAFT_RECIPIENT_BANK_ID, bank)?;
        }
        Ok(())
    }

    /// The partner whose bank accounts the entry may take (see [`bank_partner`]).
    #[compute(depends = [
        "move_type",
        "company_id",
        "company_id.partner_id",
        "partner_id",
        "partner_id.commercial_partner_id"
    ])]
    fn _compute_bank_partner_id(batch: &mut Batch<'_, AccountMove>) -> Result<()> {
        for i in batch.indices() {
            let kind = batch.get(i, AccountMove::MOVE_TYPE)?;
            let holder = match kind.as_deref().and_then(side) {
                Some(Side::Inbound) => match batch.get(i, AccountMove::COMPANY_ID)? {
                    Some(company) => batch.value_of(ResCompany::PARTNER_ID, company)?,
                    None => None,
                },
                Some(Side::Outbound) => match batch.get(i, AccountMove::PARTNER_ID)? {
                    Some(partner) => batch
                        .value_of(ResPartner::COMMERCIAL_PARTNER_ID, partner)?
                        .or(Some(partner)),
                    None => None,
                },
                None => None,
            };
            batch.set(i, AccountMove::BANK_PARTNER_ID, holder)?;
        }
        Ok(())
    }

    /// Live `onchange` when the partner of a draft invoice changes (see [`recipient_bank_onchange`]).
    #[onchange("partner_id")]
    async fn _onchange_recipient_bank_partner(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        recipient_bank_onchange(this, tx, false).await
    }

    /// Live `onchange` when the company of a draft invoice changes (see [`recipient_bank_onchange`]).
    #[onchange("company_id")]
    async fn _onchange_recipient_bank_company(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        recipient_bank_onchange(this, tx, true).await
    }

    /// The recipient bank account belongs to the company on a customer invoice or vendor credit
    /// note and to the partner on a vendor bill or customer credit note; a journal entry has none.
    /// Checked on the stored rows, whatever the caller may read.
    #[constrains("partner_bank_id", "partner_id", "company_id", "move_type")]
    async fn _check_partner_bank(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<()> {
        validate_recipient(tx, this.as_records()).await
    }
}

/// Reapply the statutory recipient rule to a staged document before adopting its ledger parties.
pub(super) async fn validate_recipient(tx: &mut Transaction, moves: &Records) -> Result<()> {
    let ids = moves.ids();
    if ids.is_empty() {
        return Ok(());
    }
    // only an entry with a bank account can break the rule
    let banks = moves.cells(tx, "partner_bank_id").await?;
    if banks
        .iter()
        .all(|bank| matches!(bank, Cell::Null | Cell::Bool(false)))
    {
        return Ok(());
    }
    tx.flush().await?;
    let rows = tx
        .query(
            &format!(
                "SELECT problem FROM (SELECT m.id, {RECIPIENT_PROBLEM} AS problem \
                 FROM {RECIPIENT_JOINS} WHERE m.id = ANY($1::int8[])) t \
                 WHERE problem IS NOT NULL ORDER BY id LIMIT 1"
            ),
            &[&ids],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(());
    };
    let problem: String = row.try_get(0).map_err(decode)?;
    let message = match problem.as_str() {
        "entry" => {
            "Only invoices, bills and credit notes have a recipient bank account; journal \
             entries do not."
        }
        "inbound" => {
            "The recipient bank account of a customer invoice or vendor credit note must be \
             one of the company's own bank accounts."
        }
        "no_partner" => "Choose the vendor or customer before the recipient bank account.",
        "outbound" => {
            "The recipient bank account of a vendor bill or customer credit note must be a \
             bank account of its vendor or customer."
        }
        other => {
            return Err(Error::invariant(format!(
                "unknown recipient bank problem {other}"
            )));
        }
    };
    Err(Error::validation(message).with_fields(["partner_bank_id"]))
}

/// The onchange of the recipient bank account of a draft invoice: a bank account that does not
/// belong to the holder or does not fit the company is replaced with the default. A new partner
/// (`company_changed` false) changes nothing on a customer invoice or vendor credit note, which
/// are paid to the company.
async fn recipient_bank_onchange(
    this: &RecordSet<AccountMove>,
    tx: &mut Transaction,
    company_changed: bool,
) -> Result<OnchangeResult> {
    let entry = this.as_records();
    let env = this.env();
    if let Cell::Str(state) = entry.cell(tx, "state").await?
        && state.as_ref() != "draft"
    {
        return Ok(OnchangeResult::none());
    }
    let kind = match entry.cell(tx, "move_type").await? {
        Cell::Str(kind) => Some(kind),
        _ => match env.context().get("default_move_type") {
            Some(Value::Str(kind)) => Some(kind.clone()),
            _ => None,
        },
    };
    let Some(kind) = kind.filter(|k| is_invoice(k)) else {
        return Ok(OnchangeResult::none());
    };
    if !company_changed && side(&kind) == Some(Side::Inbound) {
        return Ok(OnchangeResult::none());
    }
    let company = match id_of(&entry.cell(tx, "company_id").await?, "company_id")? {
        Some(company) => Some(company),
        None => env.company_id()?,
    };
    let Some(company) = company else {
        return Ok(OnchangeResult::none());
    };
    let partner = id_of(&entry.cell(tx, "partner_id").await?, "partner_id")?;
    let holder = bank_partner(tx, env, company, &kind, partner).await?;
    propose(tx, entry, company, holder).await?;
    Ok(OnchangeResult::none())
}

/// Replaces the bank account of a draft invoice or payment with the default of `holder`, unless it
/// belongs to `holder` and fits `company`.
pub(crate) async fn propose(
    tx: &mut Transaction,
    draft: &Records,
    company: i64,
    holder: Option<i64>,
) -> Result<()> {
    let env = draft.env();
    let current = id_of(&draft.cell(tx, "partner_bank_id").await?, "partner_bank_id")?;
    if let (Some(bank), Some(holder)) = (current, holder)
        && all_fit(tx, env, &[bank], holder, company).await?
    {
        return Ok(());
    }
    let target = match holder {
        Some(holder) => default_partner_bank(tx, env, company, holder).await?,
        None => None,
    };
    if target != current {
        draft
            .write_base(
                tx,
                RawVals::new().set_cell("partner_bank_id", target.map_or(Cell::Null, Cell::Id)),
            )
            .await?;
    }
    Ok(())
}

/// The payments whose recipient bank account `b` is not of the payment's customer or vendor.
const STRANGERS: &str = "account_payment p \
     JOIN res_partner_bank b ON b.id = p.partner_bank_id \
     JOIN res_partner bp ON bp.id = b.partner_id \
     LEFT JOIN res_partner pp ON pp.id = p.partner_id \
     WHERE COALESCE(pp.commercial_partner_id, pp.id) \
           IS DISTINCT FROM COALESCE(bp.commercial_partner_id, bp.id)";

/// The money of a payment goes to a bank account of its customer or vendor, and a received payment
/// has no recipient. Checked on the stored rows, whatever the caller may read.
pub(crate) async fn validate_payment_recipient(
    tx: &mut Transaction,
    payments: &Records,
) -> Result<()> {
    let banks = payments.cells(tx, "partner_bank_id").await?;
    if banks.iter().all(Cell::is_null) {
        return Ok(());
    }
    tx.flush().await?;
    let ids = payments.ids();
    let received = tx
        .query(
            "SELECT 1 FROM account_payment WHERE id = ANY($1::int8[]) \
             AND partner_bank_id IS NOT NULL AND payment_type = 'inbound' LIMIT 1",
            &[&ids],
        )
        .await?;
    if !received.is_empty() {
        return Err(Error::validation(
            "Only a payment that sends money has a recipient bank account. Empty the recipient \
             bank account of the received payment.",
        )
        .with_fields(["partner_bank_id"]));
    }
    let strangers = tx
        .query(
            &format!(
                "SELECT b.account_number::text FROM {STRANGERS} AND p.id = ANY($1::int8[]) \
                 ORDER BY p.id LIMIT 1"
            ),
            &[&ids],
        )
        .await?;
    let Some(row) = strangers.first() else {
        return Ok(());
    };
    let number: String = row.try_get(0).map_err(decode)?;
    Err(Error::validation(format!(
        "Bank account {number} does not belong to the customer or vendor of the payment. Choose \
         one of their bank accounts, or leave the recipient bank account empty."
    ))
    .with_fields(["partner_bank_id"]))
}

/// The accounting rules of a bank account.
#[extend(ResPartnerBank, addon = "account")]
pub struct AccountPartnerBank {}

#[methods(ResPartnerBank, addon = "account")]
impl AccountPartnerBank {
    /// A bank account that invoices, bills or payments of its owner are paid to cannot move to a
    /// partner of another commercial entity: they would point to a stranger's account.
    #[constrains("partner_id")]
    async fn _check_recipient_bank_owner(
        this: &RecordSet<ResPartnerBank>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let ids = this.ids();
        if ids.is_empty() {
            return Ok(());
        }
        tx.flush().await?;
        let rows = tx
            .query(
                &format!(
                    "SELECT account_number FROM (SELECT b.id AS bank, b.account_number, \
                     {RECIPIENT_PROBLEM} AS problem FROM {RECIPIENT_JOINS} \
                     WHERE b.id = ANY($1::int8[]) \
                     UNION ALL SELECT b.id, b.account_number, 'outbound' FROM {STRANGERS} \
                     AND b.id = ANY($1::int8[])) t \
                     WHERE problem IN ('inbound', 'outbound') ORDER BY bank LIMIT 1"
                ),
                &[&ids],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Ok(());
        };
        let number: String = row.try_get(0).map_err(decode)?;
        Err(Error::validation(format!(
            "Bank account {number} is the recipient bank account of invoices, bills or payments of \
             its current owner, so it cannot move to another partner. Archive it and create a new \
             bank account for the other partner."
        ))
        .with_fields(["partner_id"]))
    }
}
