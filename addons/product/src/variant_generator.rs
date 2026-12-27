// SPDX-License-Identifier: MIT OR Apache-2.0
//! Variant generator and attribute combination matrix engine.
//!
//! Handles:
//! - Materialization of PTAV records from PTAL value_ids.
//! - Cartesian product variant generation for attributes with mode 'always'.
//! - On-demand variant instantiation for attributes with mode 'dynamic'.
//! - Pruning of incompatible attribute combinations via PTAV exclusion rules.
//! - Dynamic variant generation limit enforcement.
//!
//! A value taken off a product is archived, never deleted, while a variant has it: an archived
//! variant keeps its name and combination, and returns when the value does.

use crate::template_attribute::ProductTemplateAttributeValue;
use erp_sdk::prelude::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub const VARIANT_LIMIT: usize = 1000;

/// Most combinations examined while looking for valid ones. Exclusion rules can discard almost
/// every combination of a huge product space; the search is cut loudly instead of running on.
pub const MAX_EXAMINED_COMBINATIONS: usize = 1_000_000;

/// Lazy Cartesian product of lists of ids: one combination at a time, the first list varying
/// fastest. It never builds the whole product, so the size of the space costs nothing until a
/// caller asks for the next item.
#[derive(Debug, Clone)]
pub struct Combinations<'a> {
    lists: &'a [Vec<i64>],
    positions: Vec<usize>,
    finished: bool,
}

impl<'a> Combinations<'a> {
    /// Combinations of one id out of each list. An empty `lists` or an empty member list gives
    /// no combination at all.
    pub fn new(lists: &'a [Vec<i64>]) -> Self {
        let finished = lists.is_empty() || lists.iter().any(Vec::is_empty);
        Self {
            lists,
            positions: vec![0; lists.len()],
            finished,
        }
    }
}

impl Iterator for Combinations<'_> {
    type Item = Vec<i64>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        let current = self
            .lists
            .iter()
            .zip(&self.positions)
            .map(|(list, &at)| list[at])
            .collect();
        // advance like an odometer whose first digit turns fastest
        let mut digit = 0;
        loop {
            if digit == self.positions.len() {
                self.finished = true;
                break;
            }
            self.positions[digit] += 1;
            if self.positions[digit] < self.lists[digit].len() {
                break;
            }
            self.positions[digit] = 0;
            digit += 1;
        }
        Some(current)
    }
}

/// Valid combinations (no exclusion hit), at most `limit + 1` of them. A result longer than
/// `limit` means "too many"; the product is never materialized beyond that point.
///
/// # Errors
///
/// `Validation` when more than [`MAX_EXAMINED_COMBINATIONS`] combinations were examined without
/// finding `limit + 1` valid ones.
pub fn valid_combinations(
    lists: &[Vec<i64>],
    exclusions: &HashMap<i64, Vec<i64>>,
    limit: usize,
) -> Result<Vec<Vec<i64>>> {
    let mut valid = Vec::new();
    for (examined, combo) in Combinations::new(lists).enumerate() {
        if examined >= MAX_EXAMINED_COMBINATIONS {
            return Err(Error::validation(format!(
                "The attribute lines of this product have too many combinations to examine                  (more than {MAX_EXAMINED_COMBINATIONS}). Remove values or use dynamic variants."
            )));
        }
        let excluded = combo.iter().any(|pid| {
            exclusions
                .get(pid)
                .is_some_and(|ex| ex.iter().any(|e| combo.contains(e)))
        });
        if excluded {
            continue;
        }
        valid.push(combo);
        if valid.len() > limit {
            break;
        }
    }
    Ok(valid)
}

/// What an edit of the attribute lines, or of the product itself, changed on one product.
#[derive(Debug, Default)]
pub struct Changes {
    /// Template values offered again after they had been taken off the product.
    pub revived: BTreeSet<i64>,
    /// Template values whose whole attribute line was taken off the product.
    pub dropped: BTreeSet<i64>,
    /// The product came back from the archive.
    pub restored: bool,
}

/// One stored variant and the template values that make its combination.
struct Variant {
    id: i64,
    active: bool,
    values: BTreeSet<i64>,
}

/// Delete each record, or archive it when something still refers to it. Returns the archived
/// ones. Any other failure propagates.
async fn unlink_or_archive(
    tx: &mut Transaction,
    model: &Records,
    ids: impl IntoIterator<Item = i64>,
) -> Result<BTreeSet<i64>> {
    let mut archived = BTreeSet::new();
    for id in ids {
        let rec = model.browse(vec![id])?;
        match tx.savepoint(async |tx| rec.unlink(tx).await).await {
            Ok(()) => {}
            Err(err) if is_still_referenced(&err) => {
                rec.write(tx, RawVals::new().set_cell("active", Cell::Bool(false)))
                    .await?;
                archived.insert(id);
            }
            Err(err) => return Err(err),
        }
    }
    Ok(archived)
}

/// Whether `err` says the record cannot be deleted because something refers to it. PostgreSQL
/// reports a plain foreign key as 23503 and an `ON DELETE RESTRICT` one as 23001.
fn is_still_referenced(err: &Error) -> bool {
    matches!(err.kind(), erp_sdk::ErrorKind::UserError)
        || matches!(err.sqlstate(), Some("23001" | "23503"))
}

fn cell_to_id(c: Cell, field: &str) -> Result<i64> {
    match c {
        Cell::Id(id) => Ok(id),
        other => Err(Error::programming(format!(
            "field {field} returned {other:?}, expected an id"
        ))),
    }
}

fn cell_to_ids(c: Cell, field: &str) -> Result<Vec<i64>> {
    match c {
        Cell::Ids(ids) => Ok(ids.iter().map(|id| id.get()).collect()),
        Cell::Null => Ok(Vec::new()),
        other => Err(Error::programming(format!(
            "field {field} returned {other:?}, expected ids"
        ))),
    }
}

/// Synchronize the PTAV records of a template attribute line: a value taken off the line is
/// archived, and an archived one is used again when its value returns, also on a new line for
/// the same attribute. What happened is added to `changes`.
pub async fn update_line_ptavs(
    tx: &mut Transaction,
    env: &Env,
    ptal_id: i64,
    changes: &mut Changes,
) -> Result<()> {
    let ptal_model = env.records("product.template.attribute.line")?;
    let ptav_model = env
        .records("product.template.attribute.value")?
        .with_context([("active_test", Value::Bool(false))]);
    let pav_model = env.records("product.attribute.value")?;

    let line = ptal_model.browse(vec![ptal_id])?;
    let tmpl_id = cell_to_id(line.cell(tx, "product_tmpl_id").await?, "product_tmpl_id")?;
    let attr_id = cell_to_id(line.cell(tx, "attribute_id").await?, "attribute_id")?;
    let line_active = line.cell(tx, "active").await? == Cell::Bool(true);
    let wanted = if line_active {
        cell_to_ids(line.cell(tx, "value_ids").await?, "value_ids")?
    } else {
        Vec::new()
    };

    // The values of this line, and those an archived line of the same attribute left behind.
    let left_behind = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id)?
        & Domain::condition("attribute_id", Operator::Eq, attr_id)?
        & Domain::condition("active", Operator::Eq, false)?
        & Domain::condition("attribute_line_id.active", Operator::Eq, false)?;
    let known = ptav_model
        .search(
            tx,
            &(Domain::condition("attribute_line_id", Operator::Eq, ptal_id)? | left_behind),
        )
        .await?;
    let lines = known.cells(tx, "attribute_line_id").await?;
    let values = known.cells(tx, "product_attribute_value_id").await?;
    let actives = known.cells(tx, "active").await?;
    // value -> (archived, on another line, id): the smallest is the one to use
    let mut by_value: BTreeMap<i64, (bool, bool, i64)> = BTreeMap::new();
    let mut stale = Vec::new();
    for (((id, line), value), active) in known.ids().into_iter().zip(lines).zip(values).zip(actives)
    {
        let value = cell_to_id(value, "product_attribute_value_id")?;
        let archived = active != Cell::Bool(true);
        if !archived && !wanted.contains(&value) {
            stale.push(id);
        }
        let candidate = (archived, line != Cell::Id(ptal_id), id);
        let best = by_value.entry(value).or_insert(candidate);
        *best = (*best).min(candidate);
    }

    for pav_id in &wanted {
        match by_value.get(pav_id) {
            Some((false, ..)) => {}
            Some((true, _, id)) => {
                ptav_model
                    .browse(vec![*id])?
                    .write(
                        tx,
                        RawVals::new()
                            .set_cell("active", Cell::Bool(true))
                            .set_cell("attribute_line_id", Cell::Id(ptal_id)),
                    )
                    .await?;
                changes.revived.insert(*id);
            }
            None => {
                let pav = pav_model.browse(vec![*pav_id])?;
                let extra = match pav.cell(tx, "default_extra_price").await? {
                    Cell::Decimal(d) => d,
                    _ => Decimal::ZERO,
                };
                let ptav_vals = RawVals::new()
                    .set_cell("product_tmpl_id", Cell::Id(tmpl_id))
                    .set_cell("attribute_line_id", Cell::Id(ptal_id))
                    .set_cell("attribute_id", Cell::Id(attr_id))
                    .set_cell("product_attribute_value_id", Cell::Id(*pav_id))
                    .set_cell("price_extra", Cell::Decimal(extra));
                ptav_model.create(tx, vec![ptav_vals]).await?;
            }
        }
    }

    if !stale.is_empty() {
        ptav_model
            .browse(stale.iter().copied())?
            .write(tx, RawVals::new().set_cell("active", Cell::Bool(false)))
            .await?;
        if !line_active && &*creation_mode(tx, env, attr_id).await? != "no_variant" {
            changes.dropped.extend(stale);
        }
    }
    Ok(())
}

/// The variant creation mode of an attribute.
async fn creation_mode(tx: &mut Transaction, env: &Env, attribute: i64) -> Result<Arc<str>> {
    match env
        .records("product.attribute")?
        .browse(vec![attribute])?
        .cell(tx, "create_variant")
        .await?
    {
        Cell::Str(mode) => Ok(mode),
        other => Err(Error::programming(format!(
            "product.attribute.create_variant returned {other:?}, expected text"
        ))),
    }
}

/// Generate or update product variants matrix for a product template.
///
/// The barcode of a product stays when the generator replaces its variants: no variant holds it
/// then, and it is written back to the template and to its single variant. An archived replaced
/// variant still holds it and the template stays cleared.
pub async fn sync_template_variants(
    tx: &mut Transaction,
    env: &Env,
    tmpl_id: i64,
    changes: &Changes,
) -> Result<()> {
    let tmpl = env.records("product.template")?.browse(vec![tmpl_id])?;
    let before = tmpl.cell(tx, "barcode").await?;
    sync_variants(tx, env, tmpl_id, changes).await?;
    let Cell::Str(barcode) = before else {
        return Ok(());
    };
    if barcode.is_empty() || tmpl.cell(tx, "barcode").await? == Cell::Str(barcode.clone()) {
        return Ok(());
    }
    let held = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id)?
        & Domain::condition("barcode", Operator::Eq, &*barcode)?;
    let variants = env
        .records("product.product")?
        .with_context([("active_test", Value::Bool(false))]);
    if variants.search_count(tx, &held, None).await? == 0 {
        tmpl.write(tx, RawVals::new().set_cell("barcode", Cell::Str(barcode)))
            .await?;
    }
    Ok(())
}

/// Every variant of the product, archived ones too, in id order.
async fn variants_of(tx: &mut Transaction, all: &Records, tmpl_id: i64) -> Result<Vec<Variant>> {
    let found = all
        .search(
            tx,
            &Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id)?,
        )
        .await?;
    let actives = found.cells(tx, "active").await?;
    let values = found
        .cells(tx, "product_template_attribute_value_ids")
        .await?;
    let mut variants = Vec::with_capacity(found.len());
    for ((id, active), values) in found.ids().into_iter().zip(actives).zip(values) {
        variants.push(Variant {
            id,
            active: active == Cell::Bool(true),
            values: cell_to_ids(values, "product_template_attribute_value_ids")?
                .into_iter()
                .collect(),
        });
    }
    variants.sort_by_key(|variant| variant.id);
    Ok(variants)
}

/// The values offered per active attribute line that creates variants, and whether one of these
/// attributes creates them on demand only.
async fn offered_values(
    tx: &mut Transaction,
    env: &Env,
    tmpl_id: i64,
) -> Result<(Vec<Vec<i64>>, bool)> {
    let lines = env
        .records("product.template.attribute.line")?
        .search(
            tx,
            &(Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id)?
                & Domain::condition("active", Operator::Eq, true)?),
        )
        .await?;
    let ptav_model = env.records("product.template.attribute.value")?;
    let mut lists = Vec::new();
    let mut dynamic = false;
    for (line, attribute) in lines
        .ids()
        .into_iter()
        .zip(lines.cells(tx, "attribute_id").await?)
    {
        let mode = creation_mode(tx, env, cell_to_id(attribute, "attribute_id")?).await?;
        if &*mode == "no_variant" {
            continue;
        }
        dynamic |= &*mode == "dynamic";
        let offered = Domain::condition("attribute_line_id", Operator::Eq, line)?
            & Domain::condition("active", Operator::Eq, true)?;
        let ids = ptav_model.search(tx, &offered).await?.ids();
        if !ids.is_empty() {
            lists.push(ids);
        }
    }
    Ok((lists, dynamic))
}

/// The combinations the product offers now: one without values when no attribute creates
/// variants.
async fn offered_combinations(
    tx: &mut Transaction,
    env: &Env,
    lists: &[Vec<i64>],
) -> Result<Vec<BTreeSet<i64>>> {
    if lists.is_empty() {
        return Ok(vec![BTreeSet::new()]);
    }
    // Build exclusion map across all relevant PTAVs
    let all_ptav_ids: Vec<i64> = lists.iter().flatten().copied().collect();
    let ptav_set = RecordSet::<ProductTemplateAttributeValue>::try_from(
        env.records("product.template.attribute.value")?
            .browse(all_ptav_ids.iter().copied())?,
    )?;
    let excluded_all = ptav_set
        .mapped(tx, ProductTemplateAttributeValue::EXCLUDED_VALUE_IDS)
        .await?;
    let exclusion_map: HashMap<i64, Vec<i64>> = all_ptav_ids
        .into_iter()
        .zip(excluded_all)
        .filter(|(_, excluded)| !excluded.is_empty())
        .map(|(id, excluded)| (id, excluded.iter().map(|id| id.get()).collect()))
        .collect();

    // Generate the valid combinations lazily and stop at the limit + 1: the
    // whole Cartesian product is never built.
    let found = valid_combinations(lists, &exclusion_map, VARIANT_LIMIT)?;
    if found.len() > VARIANT_LIMIT {
        return Err(Error::validation(format!(
            "This change would create more than {VARIANT_LIMIT} variants, the most one product can have."
        )));
    }
    Ok(found
        .into_iter()
        .map(|combo| combo.into_iter().collect())
        .collect())
}

/// Bring the variants in line with the attribute lines.
///
/// - A variant whose combination is still offered stays. So does a variant from which exactly
///   one missing combination follows, when no other variant claims that combination: it takes the
///   new combination and keeps its stock, codes, cost and prices. Values that left the product
///   are dropped for it, and a line with one value adds that value.
/// - A missing combination that exists as an archived variant is not created again. The variant
///   returns when the product or one of its values returned, or when a whole attribute line was
///   taken off; otherwise somebody archived it on purpose.
/// - Any other active variant is deleted, or archived when something refers to it.
async fn sync_variants(
    tx: &mut Transaction,
    env: &Env,
    tmpl_id: i64,
    changes: &Changes,
) -> Result<()> {
    let prod_model = env.records("product.product")?;
    let all_products = prod_model.with_context([("active_test", Value::Bool(false))]);
    let tmpl = env.records("product.template")?.browse(vec![tmpl_id])?;
    let tmpl_active = tmpl.cell(tx, "active").await? == Cell::Bool(true);

    let (lists, dynamic) = offered_values(tx, env, tmpl_id).await?;
    // A variant that is being created together with its product stands for the only combination.
    let own_variant_follows = env
        .context()
        .get("create_product_product")
        .is_some_and(|v| !v.is_truthy());
    if lists.is_empty() && own_variant_follows {
        return Ok(());
    }
    let offered: BTreeSet<i64> = lists.iter().flatten().copied().collect();
    let mut variants = variants_of(tx, &all_products, tmpl_id).await?;
    let returns = |values: &BTreeSet<i64>| {
        tmpl_active
            && (changes.restored
                || !changes.dropped.is_empty()
                || !values.is_disjoint(&changes.revived))
    };
    let mut reactivate = Vec::new();
    let mut missing: Vec<BTreeSet<i64>> = Vec::new();
    // combination -> the variant that keeps or takes it
    let mut held: HashMap<BTreeSet<i64>, i64> = HashMap::new();
    let mut obsolete: Vec<i64> = Vec::new();
    let mut only = false;

    if dynamic {
        // Variants are made on demand; only those of the offered values are kept.
        let fits = |v: &Variant| !v.values.is_empty() && v.values.is_subset(&offered);
        for variant in variants.iter().filter(|v| v.active) {
            if fits(variant) {
                held.insert(variant.values.clone(), variant.id);
            } else {
                obsolete.push(variant.id);
            }
        }
        for variant in variants.iter().filter(|v| !v.active) {
            if fits(variant) && returns(&variant.values) && !held.contains_key(&variant.values) {
                held.insert(variant.values.clone(), variant.id);
                reactivate.push(variant.id);
            }
        }
    } else {
        let valid = offered_combinations(tx, env, &lists).await?;
        let known: HashSet<&BTreeSet<i64>> = valid.iter().collect();
        only = valid.len() == 1;
        for variant in variants.iter().filter(|v| v.active) {
            if known.contains(&variant.values) {
                held.entry(variant.values.clone()).or_insert(variant.id);
            }
        }
        let shared: Vec<i64> = lists
            .iter()
            .filter(|list| list.len() == 1)
            .map(|list| list[0])
            .collect();
        for active in [true, false] {
            let shelved: HashSet<BTreeSet<i64>> = variants
                .iter()
                .filter(|v| !v.active)
                .map(|v| v.values.clone())
                .collect();
            let mut claims: BTreeMap<BTreeSet<i64>, Vec<usize>> = BTreeMap::new();
            for (index, variant) in variants.iter().enumerate() {
                let left: BTreeSet<i64> = variant.values.difference(&offered).copied().collect();
                if variant.active != active
                    || known.contains(&variant.values)
                    || (!active && !left.is_subset(&changes.dropped))
                {
                    continue;
                }
                let mut target: BTreeSet<i64> =
                    variant.values.intersection(&offered).copied().collect();
                target.extend(&shared);
                if known.contains(&target)
                    && !held.contains_key(&target)
                    && (active || !shelved.contains(&target))
                {
                    claims.entry(target).or_default().push(index);
                }
            }
            for (target, claimants) in claims {
                let [index] = claimants[..] else { continue };
                let id = variants[index].id;
                prod_model
                    .browse(vec![id])?
                    .write(
                        tx,
                        RawVals::new().set_commands(
                            "product_template_attribute_value_ids",
                            [Command::set(real_ids(&target))],
                        ),
                    )
                    .await?;
                variants[index].values = target.clone();
                held.insert(target, id);
                if !active && changes.restored {
                    reactivate.push(id);
                }
            }
        }
        for values in &valid {
            if held.contains_key(values) {
                continue;
            }
            match variants.iter().find(|v| !v.active && v.values == *values) {
                Some(variant) if returns(values) => reactivate.push(variant.id),
                Some(_) => {}
                None => missing.push(values.clone()),
            }
        }
        obsolete.extend(
            variants
                .iter()
                .filter(|v| v.active && !known.contains(&v.values))
                .map(|v| v.id),
        );
    }

    let gone: BTreeSet<i64> = obsolete.iter().copied().collect();
    // The vendor prices of a variant without attribute values are those of the whole product, in
    // every company: they stay for the variants that replace it. They would go with the variant.
    let blank: Vec<i64> = variants
        .iter()
        .filter(|v| v.values.is_empty() && gone.contains(&v.id))
        .map(|v| v.id)
        .collect();
    if !blank.is_empty() {
        tx.flush().await?;
        tx.execute(
            "UPDATE product_supplierinfo SET product_id = NULL WHERE product_id = ANY($1)",
            &[&blank],
        )
        .await?;
        tx.invalidate_model("product.supplierinfo", Some(&["product_id"]))
            .await?;
    }
    if !missing.is_empty() {
        let kept: HashSet<i64> = held.values().copied().collect();
        let former: Vec<&Variant> = variants.iter().filter(|v| !kept.contains(&v.id)).collect();
        create_variants(tx, &tmpl, &prod_model, missing, only, &former, &gone).await?;
    }
    if !reactivate.is_empty() {
        prod_model
            .browse(reactivate)?
            .write(tx, RawVals::new().set_cell("active", Cell::Bool(true)))
            .await?;
    }
    let archived = unlink_or_archive(tx, &prod_model, obsolete).await?;

    // A retired value goes with the last variant that has it, unless something else names it.
    let used: BTreeSet<i64> = variants
        .iter()
        .filter(|v| !gone.contains(&v.id) || archived.contains(&v.id))
        .flat_map(|v| v.values.iter().copied())
        .collect();
    let ptav_model = env
        .records("product.template.attribute.value")?
        .with_context([("active_test", Value::Bool(false))]);
    let retired = ptav_model
        .search(
            tx,
            &(Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id)?
                & Domain::condition("active", Operator::Eq, false)?),
        )
        .await?
        .ids();
    unlink_or_archive(
        tx,
        &ptav_model,
        retired.into_iter().filter(|id| !used.contains(id)),
    )
    .await?;
    Ok(())
}

fn real_ids(ids: &BTreeSet<i64>) -> Vec<RecId> {
    ids.iter().filter_map(|&id| RecId::from_real(id)).collect()
}

/// Create the variants of the `missing` combinations. A new variant takes over what the `former`
/// ones it follows from share: the extra packagings, and the cost of those that are `replaced`
/// now. The `only` variant of a product takes the reference and the cost shown on the product.
async fn create_variants(
    tx: &mut Transaction,
    tmpl: &Records,
    prod_model: &Records,
    missing: Vec<BTreeSet<i64>>,
    only: bool,
    former: &[&Variant],
    replaced: &BTreeSet<i64>,
) -> Result<()> {
    let tmpl_id = tmpl.ensure_one()?.int()?;
    let active = tmpl.cell(tx, "active").await?;
    // Snapshot replacement metadata before deleting or archiving predecessors. Keep it local
    // to this template: an empty predecessor combination is a subset of every new combination.
    let mut packagings = Vec::new();
    for variant in former {
        let record = prod_model.browse(vec![variant.id])?;
        let extra = cell_to_ids(record.cell(tx, "extra_uom_ids").await?, "extra_uom_ids")?;
        if !extra.is_empty() {
            packagings.push((variant, extra));
        }
    }
    let follows = |old: &Variant, values: &BTreeSet<i64>| {
        old.values.is_subset(values)
            || (replaced.contains(&old.id) && old.values.is_superset(values))
    };
    let mut vals_list = Vec::with_capacity(missing.len());
    let mut sources: Vec<Vec<i64>> = Vec::with_capacity(missing.len());
    for values in &missing {
        let source: Vec<i64> = former
            .iter()
            .filter(|old| replaced.contains(&old.id) && follows(old, values))
            .map(|old| old.id)
            .collect();
        let extra: BTreeSet<i64> = packagings
            .iter()
            .filter(|(old, _)| follows(old, values))
            .flat_map(|(_, extra)| extra.iter().copied())
            .collect();
        let mut vals = RawVals::new()
            .set_cell("product_tmpl_id", Cell::Id(tmpl_id))
            .set_cell("active", active.clone())
            .set_cell(
                "extra_uom_ids",
                Cell::Ids(crate::packaging::rec_ids(extra)?.into()),
            )
            .set_cell(
                "product_template_attribute_value_ids",
                Cell::Ids(real_ids(values).into()),
            );
        if !values.is_empty() {
            let indices: Vec<String> = values.iter().map(|id| id.to_string()).collect();
            vals = vals.set_cell("combination_indices", Cell::Str(indices.join(",").into()));
        }
        if only {
            vals = vals.set_cell("default_code", tmpl.cell(tx, "default_code").await?);
            // A migration can restore a missing variant without a current company.
            // Its template has no variant cost to copy into any company's books.
            if source.is_empty() && tmpl.env().company_id()?.is_some() {
                vals = vals.set_cell("standard_price", tmpl.cell(tx, "standard_price").await?);
            }
        }
        vals_list.push(vals);
        sources.push(source);
    }
    let created = prod_model.create(tx, vals_list).await?;
    let (fresh, former): (Vec<i64>, Vec<i64>) = created
        .ids()
        .into_iter()
        .zip(sources)
        .flat_map(|(new, old)| old.into_iter().map(move |old| (new, old)))
        .unzip();
    if fresh.is_empty() {
        return Ok(());
    }
    // The stored cost holds one amount per company, so it is copied as it is stored, and only
    // when every replaced variant with a cost has the same one.
    tx.flush().await?;
    let copied = tx
        .query(
            "UPDATE product_product n SET standard_price = o.cost FROM (
                SELECT pair.fresh, min(p.standard_price::text)::jsonb AS cost
                  FROM unnest($1::bigint[], $2::bigint[]) AS pair(fresh, former)
                  JOIN product_product p ON p.id = pair.former
                 WHERE p.standard_price IS NOT NULL
                 GROUP BY pair.fresh HAVING count(DISTINCT p.standard_price) = 1) o
             WHERE n.id = o.fresh RETURNING n.id",
            &[&fresh, &former],
        )
        .await?;
    let copied = copied
        .iter()
        .map(|row| {
            row.try_get::<_, i64>(0)
                .map_err(|e| Error::db("Copying the cost of a variant failed.").with_source(e))
        })
        .collect::<Result<Vec<_>>>()?;
    prod_model
        .browse(copied)?
        .modified_external(tx, &["standard_price"])
        .await
}

/// On-demand variant creator for dynamic attributes.
pub async fn create_or_get_dynamic_variant(
    tx: &mut Transaction,
    env: &Env,
    tmpl_id: i64,
    ptav_ids: &[i64],
) -> Result<Records> {
    let prod_model = env.records("product.product")?;
    let ptav_model = env.records("product.template.attribute.value")?;

    let mut sorted = ptav_ids.to_vec();
    sorted.sort_unstable();
    let comb_str = sorted
        .iter()
        .map(|id| id.to_string())
        .collect::<Vec<_>>()
        .join(",");

    let d = Domain::condition("product_tmpl_id", Operator::Eq, tmpl_id)?
        & Domain::condition("combination_indices", Operator::Eq, comb_str.as_str())?;
    let found = prod_model.search(tx, &d).await?;
    if !found.is_empty() {
        return Ok(found);
    }

    // Verify exclusions
    if !sorted.is_empty() {
        let ptav_recs = ptav_model.browse(sorted.clone())?;
        let ptav_set = RecordSet::<ProductTemplateAttributeValue>::try_from(ptav_recs)?;
        let excluded_all = ptav_set
            .mapped(tx, ProductTemplateAttributeValue::EXCLUDED_VALUE_IDS)
            .await?;
        for ex_ids in excluded_all {
            for ex in ex_ids {
                if sorted.contains(&ex.get()) {
                    return Err(Error::validation(
                        "Attribute combination is impossible by exclusion rules.",
                    ));
                }
            }
        }
    }

    let ptav_rec_ids: Vec<RecId> = sorted
        .iter()
        .filter_map(|&id| RecId::from_real(id))
        .collect();
    let prod_vals = RawVals::new()
        .set_cell("product_tmpl_id", Cell::Id(tmpl_id))
        .set_cell("combination_indices", Cell::Str(comb_str.into()))
        .set_cell(
            "product_template_attribute_value_ids",
            Cell::Ids(ptav_rec_ids.into()),
        );
    prod_model.create(tx, vec![prod_vals]).await
}
