// SPDX-License-Identifier: MIT OR Apache-2.0
//! Recover one completely evidenced, previously issued settlement through the matching service.
use super::*;
use crate::reconcile::AccountFullReconcile;
use erp_sdk::ValueMap;

#[model(name="account.reconcile.full.origin", description="Original Full Settlement", rec_name="name",
    company_access=direct(field="company_id",branch="exact",empty="deny"),
    constraints=[("_alias","UNIQUE (name)","This original settlement was already claimed."),
                 ("_full","UNIQUE (original_full_id)","This settlement already has an original reference.")])]
pub(in crate::reconcile) struct OriginalFull {
    #[field(char, required = true, readonly = true)]
    name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        readonly = true,
        ondelete = "restrict"
    )]
    company_id: Option<RecId>,
    // Preserve the evidence if the native group is subsequently unmatched.
    #[field(bigint, required = true, readonly = true)]
    original_full_id: erp_sdk::BigInt,
    #[field(char, required = true, readonly = true)]
    source_digest: Option<Arc<str>>,
    #[field(date, required = true, readonly = true)]
    settled_on: Option<Date>,
}

struct Allocation<'a> {
    reference: &'a str,
    digest: &'a str,
    debit: &'a str,
    credit: &'a str,
    amount: Decimal,
    debit_amount: Decimal,
    credit_amount: Decimal,
    date: Date,
}

fn date(map: &ValueMap, key: &str) -> Result<Date> {
    Date::parse_odoo(original::string(map, key)?)
        .ok_or_else(|| Error::validation("Supply the original settlement and allocation dates."))
}

impl<'a> Allocation<'a> {
    fn read(value: &'a Value, full_reference: &str) -> Result<Self> {
        let Value::Map(m) = value else {
            return Err(Error::validation(
                "Supply the original allocation as an object.",
            ));
        };
        if original::alias(m, "full_reference")? != full_reference {
            return Err(Error::validation(
                "Every original allocation must name this full settlement.",
            ));
        }
        let row = Self {
            reference: original::alias(m, "reference")?,
            digest: original::digest(m)?,
            debit: original::alias(m, "debit_ref")?,
            credit: original::alias(m, "credit_ref")?,
            amount: original::amount(m, "amount")?,
            debit_amount: original::amount(m, "debit_amount_currency")?,
            credit_amount: original::amount(m, "credit_amount_currency")?,
            date: date(m, "max_date")?,
        };
        if [row.amount, row.debit_amount, row.credit_amount]
            .iter()
            .any(|a| a.is_sign_negative())
            || [row.amount, row.debit_amount, row.credit_amount]
                .iter()
                .all(|a| a.is_zero())
        {
            return Err(Error::validation(
                "Supply nonnegative original amounts with a nonzero allocation.",
            ));
        }
        Ok(row)
    }
}

#[methods(AccountFullReconcile, addon = "account")]
impl AccountFullReconcile {
    /// Restore one complete issued settlement, preserving its currency legs and original identities.
    /// The source may have issued several allocations between the same debit and credit item.
    #[method]
    #[rpc(effect=write,model)]
    async fn action_restore_issued_full(
        this: &RecordSet<AccountFullReconcile>,
        tx: &mut Transaction,
        evidence: ValueMap,
        member_refs: Vec<String>,
        allocations: Vec<Value>,
    ) -> Result<i64> {
        let env = this.env();
        if !env.su() && !tx.has_group(env, "account.group_account_manager").await? {
            return Err(Error::access(
                "Only accounting managers may restore an original settlement.",
            ));
        }
        let reference = original::alias(&evidence, "reference")?;
        let signature = original::digest(&evidence)?;
        let closed = date(&evidence, "settled_on")?;
        if !(2..=MAX_ITEMS).contains(&member_refs.len())
            || !(1..=MAX_MATCHES).contains(&allocations.len())
        {
            return Err(Error::validation(
                "Supply a bounded complete list of original members and allocations.",
            ));
        }
        let rows = allocations
            .iter()
            .map(|value| Allocation::read(value, reference))
            .collect::<Result<Vec<_>>>()?;
        let unique: BTreeSet<_> = member_refs.iter().map(String::as_str).collect();
        let seen: BTreeSet<_> = rows.iter().flat_map(|r| [r.debit, r.credit]).collect();
        if unique.len() != member_refs.len()
            || unique != seen
            || rows
                .iter()
                .map(|r| r.reference)
                .collect::<BTreeSet<_>>()
                .len()
                != rows.len()
        {
            return Err(Error::validation(
                "Each original member and allocation must be listed once, with all endpoints accounted for.",
            ));
        }
        let proof = Group {
            reference,
            signature,
            closed,
            rows,
        };
        tx.savepoint(async |tx| restore(tx, env, &member_refs, &proof).await)
            .await
    }
}

struct Group<'a> {
    reference: &'a str,
    signature: &'a str,
    closed: Date,
    rows: Vec<Allocation<'a>>,
}

async fn restore(
    tx: &mut Transaction,
    env: &Env,
    member_refs: &[String],
    proof: &Group<'_>,
) -> Result<i64> {
    let company = env
        .company_id()?
        .ok_or_else(|| Error::access("Select the original legal company."))?;
    let aliases = original::resolve_items(tx, member_refs).await?;
    let members = sorted(aliases.values().copied().collect());
    let lines = env
        .records("account.move.line")?
        .browse(members.iter().copied())?;
    authorize(tx, &lines, Operation::Write).await?;
    tx.flush().await?;
    let graph = closure(tx, &members).await?;
    if graph.lines.len() != members.len() {
        return Err(Error::validation(
            "An original item already belongs to a larger settlement.",
        ));
    }
    hold(tx, &graph).await?;
    let items = read_items(tx, &members).await?;
    if items.len() != members.len()
        || items
            .values()
            .any(|i| i.company != company || i.parent_state != "posted" || i.account.is_none())
        || items
            .values()
            .map(|i| i.account)
            .collect::<BTreeSet<_>>()
            .len()
            != 1
    {
        return Err(Error::validation(
            "All original items must be posted in the same legal company and ledger account.",
        ));
    }

    validate_allocations(tx, env, &items, &aliases, proof).await?;
    let Group {
        reference,
        signature,
        closed,
        rows: _,
    } = proof;
    let receipt = tx
        .query(
            "SELECT original_full_id, company_id, source_digest, settled_on
         FROM account_reconcile_full_origin WHERE name = $1",
            &[reference],
        )
        .await?;
    let creates = receipt.is_empty();
    let full = if let Some(r) = receipt.first() {
        let id: i64 = r.get(0);
        if r.get::<_, i64>(1) != company
            || r.get::<_, String>(2) != *signature
            || r.get::<_, Date>(3) != *closed
            || items.values().any(|i| i.full != Some(id))
        {
            return Err(Error::validation(
                "The issued full settlement changed or was subsequently removed.",
            ));
        }
        id
    } else {
        if !graph.edges.is_empty() || items.values().any(|i| i.full.is_some() || i.open.is_some()) {
            return Err(Error::validation(
                "An original item already has a conflicting match or settlement.",
            ));
        }
        create_settlement(tx, &members, &aliases, company, proof).await?
    };
    verify_bound(tx, full, &members, &aliases, proof).await?;
    if creates {
        refresh_moves(tx, &sorted(items.values().map(|i| i.move_id).collect())).await?;
        invalidate(tx).await?;
    }
    Ok(full)
}

async fn validate_allocations(
    tx: &mut Transaction,
    env: &Env,
    items: &BTreeMap<i64, Item>,
    aliases: &BTreeMap<String, i64>,
    group: &Group<'_>,
) -> Result<()> {
    let rows = &group.rows;
    let closed = group.closed;
    let mut expected = Graph::default();
    let mut sums: BTreeMap<i64, (Decimal, Decimal)> = BTreeMap::new();
    let mut precisions = BTreeSet::new();
    for i in items.values() {
        for id in [i.currency, i.company_currency] {
            precisions
                .insert(RecId::from_real(id).ok_or_else(|| Error::invariant("Invalid currency."))?);
        }
    }
    let rounding = erp_addon_base::money::RoundingTable::load(
        env,
        tx,
        &precisions.into_iter().collect::<Vec<_>>(),
    )
    .await?;
    for (index, r) in rows.iter().enumerate() {
        let d = &items[&aliases[r.debit]];
        let c = &items[&aliases[r.credit]];
        if d.id == c.id
            || r.date != d.date.max(c.date)
            || r.date > closed
            || d.balance < Decimal::ZERO
            || d.amount_currency < Decimal::ZERO
            || c.balance > Decimal::ZERO
            || c.amount_currency > Decimal::ZERO
        {
            return Err(Error::validation(
                "The original signs, dates or debit and credit pairs are inconsistent.",
            ));
        }
        for (amount, id) in [
            (r.amount, d.company_currency),
            (r.debit_amount, d.currency),
            (r.credit_amount, c.currency),
        ] {
            let cur = RecId::from_real(id).ok_or_else(|| Error::invariant("Invalid currency."))?;
            if rounding.get(cur)?.round(amount)? != amount {
                return Err(Error::validation(
                    "An issued amount is not representable in its currency.",
                ));
            }
        }
        if (d.currency == d.company_currency && r.amount != r.debit_amount)
            || (c.currency == c.company_currency && r.amount != r.credit_amount)
        {
            return Err(Error::validation(
                "A domestic leg must match its company-currency amount.",
            ));
        }
        expected.edges.insert(
            i64::try_from(index).map_err(|_| Error::invariant("Too many allocations."))?,
            (d.id, c.id),
        );
        for (item, base, fx) in [
            (d, r.amount, r.debit_amount),
            (c, -r.amount, -r.credit_amount),
        ] {
            let (total, total_fx) = sums.entry(item.id).or_default();
            *total = total.checked_add(base).ok_or_else(|| {
                Error::validation("The issued amount exceeds the journal item's balance.")
            })?;
            *total_fx = total_fx.checked_add(fx).ok_or_else(|| {
                Error::validation("The issued amount exceeds the journal item's currency amount.")
            })?;
        }
    }
    if expected.components().len() != 1
        || items.values().any(|i| {
            sums.get(&i.id) != Some(&(i.balance, i.amount_currency))
                || (i.balance.is_zero() && i.amount_currency.is_zero())
        })
    {
        return Err(Error::validation(
            "Every original member must belong to one connected group and be fully settled in both currencies.",
        ));
    }
    Ok(())
}

async fn create_settlement(
    tx: &mut Transaction,
    members: &[i64],
    aliases: &BTreeMap<String, i64>,
    company: i64,
    group: &Group<'_>,
) -> Result<i64> {
    let Group {
        reference,
        signature,
        closed,
        rows,
    } = group;
    let debits = rows.iter().map(|r| aliases[r.debit]).collect::<Vec<_>>();
    let credits = rows.iter().map(|r| aliases[r.credit]).collect::<Vec<_>>();
    let amounts = rows.iter().map(|r| r.amount).collect::<Vec<_>>();
    let debit_amounts = rows.iter().map(|r| r.debit_amount).collect::<Vec<_>>();
    let credit_amounts = rows.iter().map(|r| r.credit_amount).collect::<Vec<_>>();
    insert_exact_matches(
        tx,
        &debits,
        &credits,
        &amounts,
        &debit_amounts,
        &credit_amounts,
        &[],
    )
    .await?;
    let updated = closure(tx, members).await?;
    settle(tx, &updated, true).await?;
    let id: i64 = tx
        .query(
            "SELECT full_reconcile_id::int8 FROM account_move_line WHERE id=$1",
            &[&members[0]],
        )
        .await?[0]
        .try_get(0)
        .map_err(db)?;
    let keys = rows
        .iter()
        .map(|r| r.reference.to_owned())
        .collect::<Vec<_>>();
    let sigs = rows.iter().map(|r| r.digest.to_owned()).collect::<Vec<_>>();
    let origin: i64 = tx
        .query(
            "INSERT INTO account_reconcile_full_origin
            (name, company_id, original_full_id, source_digest, settled_on)
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
            &[reference, &company, &id, signature, closed],
        )
        .await?[0]
        .try_get(0)
        .map_err(db)?;
    // Allocations of one pair bind by their amounts; identical ones are taken in order (k).
    tx.execute(
        "INSERT INTO account_reconcile_origin(name, company_id, source_digest, original_partial_id, issued_full_id)
         SELECT x.name, $5, x.sig, p.id, $7
         FROM (SELECT u.*, row_number() OVER (PARTITION BY d, c, a, da, ca ORDER BY n) AS k
               FROM unnest($1::text[], $2::text[], $3::int8[], $4::int8[], $8::numeric[], $9::numeric[],
                           $10::numeric[]) WITH ORDINALITY AS u(name, sig, d, c, a, da, ca, n)) x
         JOIN (SELECT id, debit_move_id, credit_move_id, amount, debit_amount_currency, credit_amount_currency,
                      row_number() OVER (PARTITION BY debit_move_id, credit_move_id, amount,
                          debit_amount_currency, credit_amount_currency ORDER BY id) AS k
               FROM account_partial_reconcile WHERE full_reconcile_id = $6) p
            ON p.debit_move_id = x.d AND p.credit_move_id = x.c AND p.amount = x.a
           AND p.debit_amount_currency = x.da AND p.credit_amount_currency = x.ca AND p.k = x.k",
        &[
            &keys,
            &sigs,
            &debits,
            &credits,
            &company,
            &id,
            &origin,
            &amounts,
            &debit_amounts,
            &credit_amounts,
        ],
    )
    .await?;

    Ok(id)
}

async fn verify_bound(
    tx: &mut Transaction,
    full: i64,
    members: &[i64],
    aliases: &BTreeMap<String, i64>,
    group: &Group<'_>,
) -> Result<()> {
    let rows = &group.rows;
    let linked = tx
        .query(
            "SELECT id FROM account_move_line WHERE full_reconcile_id=$1 ORDER BY id",
            &[&full],
        )
        .await?;
    if linked
        .iter()
        .map(|r| r.get::<_, i64>(0))
        .ne(members.iter().copied())
    {
        return Err(Error::validation(
            "The full settlement contains different journal items.",
        ));
    }
    let saved = tx
        .query(
            "SELECT o.name, o.source_digest, p.debit_move_id, p.credit_move_id, p.amount,
                p.debit_amount_currency, p.credit_amount_currency, p.max_date
         FROM account_partial_reconcile p
         LEFT JOIN account_reconcile_origin o ON o.original_partial_id = p.id
         JOIN account_reconcile_full_origin g ON g.id = o.issued_full_id AND g.original_full_id = p.full_reconcile_id
         WHERE p.full_reconcile_id = $1",
            &[&full],
        )
        .await?;
    if saved.len() != rows.len() {
        return Err(Error::validation(
            "The original settlement has a different partial allocation count.",
        ));
    }
    let proof: BTreeMap<_, _> = rows.iter().map(|r| (r.reference, r)).collect();
    for s in saved {
        let name: Option<String> = s.get(0);
        let r = name
            .as_deref()
            .and_then(|key| proof.get(key))
            .ok_or_else(|| {
                Error::validation("A native allocation has no corresponding issued identity.")
            })?;
        if s.get::<_, String>(1) != r.digest
            || s.get::<_, i64>(2) != aliases[r.debit]
            || s.get::<_, i64>(3) != aliases[r.credit]
            || s.get::<_, Decimal>(4) != r.amount
            || s.get::<_, Decimal>(5) != r.debit_amount
            || s.get::<_, Decimal>(6) != r.credit_amount
            || s.get::<_, Date>(7) != r.date
        {
            return Err(Error::validation(
                "The issued allocation no longer matches its recorded endpoints, amounts or date.",
            ));
        }
    }
    Ok(())
}
