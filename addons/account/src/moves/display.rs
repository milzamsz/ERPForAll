// SPDX-License-Identifier: MIT OR Apache-2.0
//! The display name of an entry (breadcrumb, many2one labels, the form heading): a draft says what
//! kind of document it is, an entry with a number shows the number, and the reference follows in
//! brackets.
//! The labels are English only: the server has no translation of code strings yet.

use std::collections::{BTreeMap, BTreeSet};

use erp_sdk::Operation;
use erp_sdk::prelude::*;

use super::{AccountMove, AccountMoveLine};

/// The longest reference shown in a display name, in characters, before it is cut at a word.
const REF_WIDTH: usize = 50;
/// What marks a shortened reference.
const CUT_MARK: &str = " [...]";

#[methods(AccountMove, addon = "account")]
impl AccountMove {
    /// The display name of each entry, from its state, kind, number and reference.
    #[compute(depends = ["name", "ref", "state", "move_type"])]
    async fn _compute_display_name(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountMove>,
    ) -> Result<()> {
        let names = this.mapped(tx, AccountMove::NAME).await?;
        let refs = this.mapped(tx, AccountMove::REF).await?;
        let states = this.mapped(tx, AccountMove::STATE).await?;
        let kinds = this.mapped(tx, AccountMove::MOVE_TYPE).await?;
        for (index, (((name, reference), state), kind)) in names
            .into_iter()
            .zip(refs)
            .zip(states)
            .zip(kinds)
            .enumerate()
        {
            let label = display_name(
                name.as_deref(),
                reference.as_deref(),
                state.as_deref(),
                kind.as_deref(),
            )?;
            out.set(
                index,
                AccountMove::DISPLAY_NAME,
                label.map(Arc::<str>::from),
            )?;
        }
        Ok(())
    }
}

#[methods(AccountMoveLine, addon = "account")]
impl AccountMoveLine {
    /// A journal item by its entry, day and amount: that is what tells the open items of one partner
    /// apart in a list to choose from. A label is computed for everybody who reads a link to the
    /// item, so a reader who may not read the item itself sees its own label only.
    /// It does not follow a new code of the currency within one transaction: that needs an index on
    /// the currency of every item of the ledger.
    #[compute(
        depends = ["name", "move_name", "date", "amount_currency", "currency_id"],
        depends_context = ["label_reader"]
    )]
    async fn _compute_display_name(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountMoveLine>,
    ) -> Result<()> {
        let hidden = hidden_from_reader(tx, this.as_records()).await?;
        let labels = this.mapped(tx, AccountMoveLine::NAME).await?;
        let names = this.mapped(tx, AccountMoveLine::MOVE_NAME).await?;
        let dates = this.mapped(tx, AccountMoveLine::DATE).await?;
        let amounts = this.mapped(tx, AccountMoveLine::AMOUNT_CURRENCY).await?;
        let currencies = this.mapped(tx, AccountMoveLine::CURRENCY_ID).await?;
        let used: BTreeSet<i64> = currencies.iter().flatten().map(|id| id.get()).collect();
        let used = this.env().records("res.currency")?.browse(used)?;
        let codes: BTreeMap<i64, Cell> = used
            .ids()
            .into_iter()
            .zip(used.cells(tx, "name").await?)
            .collect();
        let ids = this.as_records().rec_ids().to_vec();
        for (index, id) in ids.into_iter().enumerate() {
            // a copy that a form edits hides what its original hides
            let id = id.as_real().or(id.origin());
            if id.is_some_and(|id| hidden.contains(&id.get())) {
                out.set(index, AccountMoveLine::DISPLAY_NAME, labels[index].clone())?;
                continue;
            }
            let mut label = names[index]
                .as_deref()
                .filter(|name| !name.is_empty() && *name != "/")
                .unwrap_or("Draft")
                .to_owned();
            if let Some(date) = dates[index] {
                label.push_str(&format!(" {date}"));
            }
            if !amounts[index].is_zero() {
                label.push_str(&format!(" {}", amounts[index].abs().normalize()));
                if let Some(Cell::Str(code)) = currencies[index].and_then(|id| codes.get(&id.get()))
                {
                    label.push(' ');
                    label.push_str(code);
                }
            }
            out.set(
                index,
                AccountMoveLine::DISPLAY_NAME,
                Some(Arc::<str>::from(label)),
            )?;
        }
        Ok(())
    }
}

/// The records that whoever reads their label may not read themselves.
async fn hidden_from_reader(tx: &mut Transaction, records: &Records) -> Result<BTreeSet<i64>> {
    let reader = records.env().label_reader();
    let mut ids: BTreeSet<i64> = records.ids().into_iter().collect();
    if reader.su() || ids.is_empty() {
        return Ok(BTreeSet::new());
    }
    let readable = reader
        .records("account.move.line")?
        .browse(ids.iter().copied())?
        .filtered_access(tx, Operation::Read)
        .await?;
    for id in readable.ids() {
        ids.remove(&id);
    }
    Ok(ids)
}

/// What a draft of `kind` is called before it has a number.
pub(crate) fn draft_label(kind: Option<&str>) -> Result<&'static str> {
    Ok(match kind {
        Some("entry") => "Draft Entry",
        Some("out_invoice") => "Draft Invoice",
        Some("out_refund") => "Draft Credit Note",
        Some("in_invoice") => "Draft Bill",
        Some("out_receipt") => "Draft Sales Receipt",
        Some("in_receipt") => "Draft Purchase Receipt",
        Some("in_refund") => "Draft Vendor Credit Note",
        other => {
            return Err(Error::programming(format!(
                "account.move: no display name for the entry type {other:?}"
            )));
        }
    })
}

/// The display name of one entry; `None` when it has neither a draft label nor a number.
fn display_name(
    name: Option<&str>,
    reference: Option<&str>,
    state: Option<&str>,
    kind: Option<&str>,
) -> Result<Option<String>> {
    let mut label = if state == Some("draft") {
        draft_label(kind)?.to_owned()
    } else {
        String::new()
    };
    if let Some(number) = name.filter(|n| !n.is_empty() && *n != "/") {
        if !label.is_empty() {
            label.push(' ');
        }
        label.push_str(number);
    }
    if let Some(reference) = reference.map(shorten).filter(|r| !r.is_empty()) {
        if !label.is_empty() {
            label.push(' ');
        }
        label.push('(');
        label.push_str(&reference);
        label.push(')');
    }
    Ok((!label.is_empty()).then_some(label))
}

/// `text` with its whitespace collapsed, cut at a word so it fits [`REF_WIDTH`] characters with
/// the [`CUT_MARK`].
fn shorten(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let whole = words.join(" ");
    if whole.chars().count() <= REF_WIDTH {
        return whole;
    }
    let room = REF_WIDTH - CUT_MARK.chars().count();
    let mut kept = String::new();
    for word in words {
        let extra = usize::from(!kept.is_empty()) + word.chars().count();
        if kept.chars().count() + extra > room {
            break;
        }
        if !kept.is_empty() {
            kept.push(' ');
        }
        kept.push_str(word);
    }
    kept.push_str(CUT_MARK);
    kept
}

#[cfg(test)]
mod tests {
    use super::{display_name, shorten};

    fn name(n: Option<&str>, r: Option<&str>, s: &str, k: &str) -> Option<String> {
        display_name(n, r, Some(s), Some(k)).unwrap()
    }

    #[test]
    fn a_draft_is_named_by_its_kind_and_a_numbered_entry_by_its_number() {
        assert_eq!(
            name(None, None, "draft", "out_invoice").as_deref(),
            Some("Draft Invoice")
        );
        assert_eq!(
            name(None, None, "draft", "in_invoice").as_deref(),
            Some("Draft Bill")
        );
        assert_eq!(
            name(None, None, "draft", "out_refund").as_deref(),
            Some("Draft Credit Note")
        );
        assert_eq!(
            name(None, None, "draft", "in_refund").as_deref(),
            Some("Draft Vendor Credit Note")
        );
        assert_eq!(
            name(Some("/"), None, "draft", "entry").as_deref(),
            Some("Draft Entry")
        );
        // a draft that was posted once keeps its number next to the kind
        assert_eq!(
            name(Some("INV/2024/0001"), None, "draft", "out_invoice").as_deref(),
            Some("Draft Invoice INV/2024/0001")
        );
        assert_eq!(
            name(Some("INV/2024/0001"), Some("PO 7"), "posted", "out_invoice").as_deref(),
            Some("INV/2024/0001 (PO 7)")
        );
        assert_eq!(name(None, None, "cancel", "entry"), None);
        assert!(display_name(None, None, Some("draft"), Some("receipt")).is_err());
        assert!(display_name(None, None, Some("draft"), None).is_err());
    }

    #[test]
    fn a_long_reference_is_cut_at_a_word() {
        assert_eq!(shorten("  a   b "), "a b");
        let long = "word ".repeat(20);
        let cut = shorten(&long);
        assert!(cut.chars().count() <= 50, "{cut}");
        assert!(cut.ends_with(" [...]"), "{cut}");
        assert!(cut.starts_with("word word"), "{cut}");
    }
}
