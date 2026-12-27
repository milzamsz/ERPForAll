// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::wire::*;
use erp_sdk::prelude::*;
use erp_sdk::{
    Operation,
    money::{Increment, RoundingMode},
    serde_json::{Value as J, json},
};
use std::collections::{BTreeMap, BTreeSet};

fn ids(c: Cell) -> Result<Vec<i64>> {
    match c {
        Cell::Ids(v) => Ok(v.iter().map(|id| id.get()).collect()),
        _ => Err(invalid("Invalid register catalog membership.")),
    }
}
pub(crate) async fn method(env: &Env, tx: &mut Transaction, cfg: i64, id: i64) -> Result<Records> {
    let m = env.records("pos.payment.method")?.browse([id])?;
    m.check_access(tx, Operation::Read).await?;
    if m.cell(tx, "config_id").await? != Cell::Id(cfg)
        || m.cell(tx, "active").await? != Cell::Bool(true)
    {
        return Err(invalid("Payment method unavailable on this register."));
    }
    Ok(m)
}
async fn store_code(cfg: &Records, tx: &mut Transaction) -> Result<String> {
    match cfg.cell(tx, "store_code").await? {
        Cell::Str(code) if !code.is_empty() => Ok(code.to_string()),
        Cell::Null | Cell::Str(_) => text(cfg.cell(tx, "code").await?),
        _ => Err(invalid("Invalid register store code.")),
    }
}
async fn item(config: &Records, tx: &mut Transaction, pid: i64) -> Result<J> {
    let env = config.env();
    let p = env.records("product.product")?.browse([pid])?;
    p.check_access(tx, Operation::Read).await?;
    if p.cell(tx, "active").await? != Cell::Bool(true) {
        return Err(invalid("This product is unavailable for sale."));
    }
    let taxes = ids(p.sudo(true).cell(tx, "taxes_id").await?)?;
    let company = relation(config.cell(tx, "company_id").await?)?;
    let tax_records = env.sudo(true).records("account.tax")?.browse(taxes)?;
    let mut admitted = Vec::new();
    for t in tax_records.iter() {
        if t.cell(tx, "company_id").await? == Cell::Id(company) {
            admitted.push(t.int()?)
        }
    }
    let snap: String = env
        .sudo(true)
        .records("account.tax")?
        .browse(admitted.clone())?
        .call(tx, "_snapshot_sale_taxes_v1", ())
        .await?;
    let template = relation(p.cell(tx, "product_tmpl_id").await?)?;
    let sup = env
        .sudo(true)
        .records("product.supplierinfo")?
        .search_with(
            tx,
            &(Domain::condition("product_tmpl_id", Operator::Eq, template)?
                & (Domain::condition("company_id", Operator::Eq, company)?
                    | Domain::condition("company_id", Operator::Eq, false)?)
                & (Domain::condition("product_id", Operator::Eq, pid)?
                    | Domain::condition("product_id", Operator::Eq, false)?)),
            &erp_sdk::SearchOptions::new().limit(1),
        )
        .await?;
    let supplier = if sup.is_empty() {
        None
    } else {
        Some(relation(sup.cell(tx, "partner_id").await?)?)
    };
    let tracking = text(
        p.related(tx, "product_tmpl_id")
            .await?
            .cell(tx, "tracking")
            .await?,
    )?;
    Ok(
        json!({"tracking":tracking,"income_account_id":relation(config.cell(tx,"income_account_id").await?)?,"product_id":pid,"name":text(p.cell(tx,"display_name").await?)?,"uom_id":relation(p.cell(tx,"uom_id").await?)?,"storable":p.cell(tx,"is_storable").await?==Cell::Bool(true),"supplier_id":supplier,"tax_ids":admitted,"taxes":snap,"barcode":match p.cell(tx,"barcode").await?{Cell::Str(v)=>Some(v.to_string()),_=>None}}),
    )
}
async fn price(
    list: &Records,
    tx: &mut Transaction,
    pid: i64,
    qty: Decimal,
    at: DateTime,
) -> Result<Decimal> {
    let n: Decimal = list
        .sudo(true)
        .call(tx, "_unit_price_at", (pid, qty, at))
        .await?;
    if n < Decimal::ZERO || n > Decimal::from(1_000_000_000_000i64) {
        return Err(invalid("The retail price is out of range."));
    }
    Ok(n)
}
fn optional_min_quantity(cell: Cell) -> Result<Decimal> {
    match cell {
        Cell::Null => Ok(Decimal::ZERO),
        other => amount(other),
    }
}

async fn tiers(list: &Records, tx: &mut Transaction) -> Result<BTreeSet<Decimal>> {
    let mut breaks = BTreeSet::from([Decimal::ZERO]);
    let mut visited = BTreeSet::new();
    let mut next = vec![list.int()?];
    while let Some(id) = next.pop() {
        if !visited.insert(id) {
            continue;
        }
        if visited.len() > 64 {
            return Err(invalid("The offline pricelist chain exceeds 64 lists."));
        }
        let rules = list
            .env()
            .sudo(true)
            .records("product.pricelist.item")?
            .search(tx, &Domain::condition("pricelist_id", Operator::Eq, id)?)
            .await?;
        for r in rules.iter() {
            let q = optional_min_quantity(r.cell(tx, "min_quantity").await?)?;
            if q > Decimal::ZERO {
                breaks.insert(q);
            }
            if let Cell::Id(n) = r.cell(tx, "base_pricelist_id").await? {
                next.push(n)
            }
        }
    }
    if breaks.len() > 128 {
        return Err(invalid(
            "Reduce the number of quantity tiers to issue an offline register catalog.",
        ));
    }
    Ok(breaks)
}
async fn catalog_prices(
    list: &Records,
    tx: &mut Transaction,
    pid: i64,
    breaks: &BTreeSet<Decimal>,
    at: DateTime,
) -> Result<J> {
    let mut prices = Vec::with_capacity(breaks.len());
    for &min in breaks {
        let n = price(list, tx, pid, min.max(Decimal::new(1, 12)), at).await?;
        prices.push(json!({"min":min.to_string(),"unit":n.to_string()}));
    }
    Ok(J::Array(prices))
}

async fn is_bundle(p: &Records, tx: &mut Transaction) -> Result<bool> {
    let template = p.related(tx, "product_tmpl_id").await?;
    Ok(
        template.cell(tx, "type").await? == Cell::Str("combo".into())
            || template.cell(tx, "is_prepacked_bundle").await? == Cell::Bool(true),
    )
}
async fn definition(cfg: &Records, tx: &mut Transaction, pid: i64) -> Result<Option<J>> {
    let p = cfg.env().records("product.product")?.browse([pid])?;
    if !is_bundle(&p, tx).await? {
        return Ok(None);
    }
    let raw: String = p.call(tx, "_bundle_definition_v1", ()).await?;
    let def = erp_sdk::serde_json::from_str::<J>(&raw)
        .map_err(|_| invalid("Invalid product bundle definition."))?;
    if def.is_null() {
        return Err(invalid(
            "Configure the bundle contents before publishing this SKU to POS.",
        ));
    }
    Ok(Some(def))
}

async fn freeze_bundle(
    s: &Records,
    tx: &mut Transaction,
    pid: i64,
    mut def: J,
    breaks: &BTreeSet<Decimal>,
    at: DateTime,
) -> Result<J> {
    let cfg = s.related(tx, "config_id").await?;
    let list = cfg.related(tx, "pricelist_id").await?;
    let day = crate::operations::business_date(s, tx).await?;
    let parent = cfg.env().records("product.product")?.browse([pid])?;
    let from = parent
        .related(tx, "product_tmpl_id")
        .await?
        .related(tx, "currency_id")
        .await?;
    let target = s.related(tx, "currency_id").await?;
    let company = s.related(tx, "company_id").await?;
    // The caller has already been admitted to this register. Only publish availability for
    // the store's source location and company, restricted to the configured merchandise.
    let location = cfg
        .sudo(true)
        .related(tx, "picking_type_id")
        .await?
        .related(tx, "default_location_src_id")
        .await?
        .int()?;
    let quant = s.env().sudo(true).records("stock.quant")?;
    let stock = def["mode"] == "stock";
    if stock {
        let free: Decimal = quant
            .call(tx, "_bundle_free_qty_v1", (company.int()?, pid, location))
            .await?;
        def["bundle_free_qty"] = json!(free.to_string());
        def["tracking_required"] = json!(
            parent
                .related(tx, "product_tmpl_id")
                .await?
                .cell(tx, "tracking")
                .await?
                != Cell::Str("none".into())
        );
    }
    let slots = def["slots"]
        .as_array_mut()
        .filter(|slots| !slots.is_empty() && slots.len() <= 64)
        .ok_or_else(|| invalid("A POS bundle needs 1–64 component slots."))?;
    let mut cache = BTreeMap::new();
    for slot in slots {
        let options = slot["options"]
            .as_array_mut()
            .filter(|opts| !opts.is_empty() && opts.len() <= 256)
            .ok_or_else(|| invalid("A POS bundle slot needs 1–256 options."))?;
        for opt in options {
            let id = id(&opt["product_id"])?;
            let size = cache.len();
            if let std::collections::btree_map::Entry::Vacant(entry) = cache.entry(id) {
                if (size + 1) * breaks.len() > 20_000 {
                    return Err(invalid("Too many component price tiers in one bundle."));
                }
                let mut product = item(&cfg, tx, id).await?;
                let tmpl = cfg
                    .env()
                    .records("product.product")?
                    .browse([id])?
                    .related(tx, "product_tmpl_id")
                    .await?;
                product["tracking_required"] = json!(
                    product["storable"] == true
                        && tmpl.cell(tx, "tracking").await? != Cell::Str("none".into())
                );
                product["prices"] = catalog_prices(&list, tx, id, breaks, at).await?;
                if !stock && product["storable"] == true {
                    let free: Decimal = quant
                        .call(tx, "_bundle_free_qty_v1", (company.int()?, id, location))
                        .await?;
                    product["bundle_free_qty"] = json!(free.to_string());
                }
                entry.insert(product);
            }
            opt["item"] = cache[&id].clone();
            if from.int()? != target.int()? {
                for k in ["extra", "weight"] {
                    let n = decimal(&opt[k])?;
                    if !n.is_zero() {
                        let (converted, _): (Decimal, String) = from
                            .call(
                                tx,
                                "_convert_with_factor",
                                (target.rec_ids()[0], company.rec_ids()[0], day, n),
                            )
                            .await?;
                        opt[k] = json!(converted.to_string());
                    }
                }
            }
        }
    }
    Ok(def)
}

pub(crate) async fn catalog(
    s: &Records,
    tx: &mut Transaction,
    previous: Option<i64>,
    bundles: bool,
) -> Result<J> {
    let cfg = s.related(tx, "config_id").await?;
    let env = s.env();
    let company = relation(s.cell(tx, "company_id").await?)?;
    let currency = relation(s.cell(tx, "currency_id").await?)?;
    let date = crate::operations::business_date(s, tx).await?;
    let list = cfg.related(tx, "pricelist_id").await?;
    let at = tx.now().unwrap_or_else(DateTime::now);
    let breaks = tiers(&list, tx).await?;
    let mut items = serde_map();
    let prior = match previous {
        Some(id) => Some(stored_catalog(s, tx, id).await?),
        None => None,
    };
    let mut visible = Vec::new();
    let digits = crate::operations::decimals(env, tx, "Product Unit").await?;
    let pids = ids(cfg.cell(tx, "product_ids").await?)?;
    if pids.is_empty() || pids.len().saturating_mul(breaks.len()) > 20000 {
        return Err(invalid(
            "Configure a nonempty register assortment of at most 20,000 product/price tiers per catalog.",
        ));
    }
    for pid in pids {
        let packaged = is_bundle(&env.records("product.product")?.browse([pid])?, tx).await?;
        if packaged && !bundles {
            continue;
        }
        let mut i = item(&cfg, tx, pid).await?;
        i["prices"] = catalog_prices(&list, tx, pid, &breaks, at).await?;
        if bundles {
            // The web terminal checks a quantity offline with it.
            i["qty_decimals"] = json!(digits);
        }
        if packaged {
            let frozen = tx
                .savepoint(async |tx| {
                    let def = definition(&cfg, tx, pid)
                        .await?
                        .ok_or_else(|| invalid("The bundle definition is missing."))?;
                    freeze_bundle(s, tx, pid, def, &breaks, at).await
                })
                .await;
            match frozen {
                Ok(def) => i["bundle"] = def,
                Err(error) if error.kind() == erp_sdk::ErrorKind::Validation => {
                    i["bundle_unavailable"] = json!(error.to_string());
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        erp_sdk::ErrorKind::Access | erp_sdk::ErrorKind::Missing
                    ) =>
                {
                    i["bundle_unavailable"] =
                        json!("A required bundle component is unavailable to this register.");
                }
                Err(error) => return Err(error),
            }
        }
        if prior
            .as_ref()
            .is_none_or(|old| old["items"][pid.to_string()] != i)
        {
            visible.push(public_catalog_item(&i)?);
        }
        items.insert(pid.to_string(), i);
    }
    let store = store_code(&cfg, tx).await?;
    let promo: String = env
        .records("promotion.campaign")?
        .call(
            tx,
            "_snapshot_v1",
            (company, store.clone(), currency, date.to_string()),
        )
        .await?;
    let promotion: J =
        erp_sdk::serde_json::from_str(&promo).map_err(|_| invalid("Invalid promotion catalog."))?;
    // Freeze gifts independently of the merchandise assortment. They may be kitchen or
    // stock items with no selling price; a cashier cannot add one as a purchased item.
    let mut gift_items = serde_map();
    let mut gift_products = Vec::new();
    for gift_id in reward_products(&promotion)? {
        if definition(&cfg, tx, gift_id).await?.is_some() {
            return Err(invalid(
                "Choose an individual product as a promotional gift.",
            ));
        }
        if items.contains_key(&gift_id.to_string()) {
            continue;
        }
        let gift = item(&cfg, tx, gift_id).await?;
        gift_products.push(public_catalog_item(&gift)?);
        gift_items.insert(gift_id.to_string(), gift);
    }
    let rounding = amount(
        s.related(tx, "currency_id")
            .await?
            .cell(tx, "rounding")
            .await?,
    )?;
    let mut methods = Vec::new();
    for m in cfg.related(tx, "payment_method_ids").await?.iter() {
        if m.cell(tx, "active").await? == Cell::Bool(true) {
            methods.push(json!({"id":m.int()?,"code":text(m.cell(tx,"code").await?)?,"name":text(m.cell(tx,"name").await?)?,"kind":text(m.cell(tx,"kind").await?)?}));
        }
    }
    let mut doc = json!({"items":items,"gift_items":gift_items,"payment_methods":methods,"promotion":promo,"date":date.to_string(),"store":store,"rounding":rounding.to_string()});
    if let Some(rule) = crate::rounding::rule(&cfg, tx).await? {
        doc["cash_rule"] = rule;
    }
    let version = if let (Some(id), Some(old)) = (previous, prior.as_ref())
        && old == &doc
    {
        id
    } else {
        env.sudo(true)
            .records("pos.catalog")?
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str(format!("{store} {at}").into()))
                        .set_cell("session_id", Cell::Id(s.int()?))
                        .set_cell("business_date", Cell::Date(date))
                        .set_cell("document", Cell::Str(doc.to_string().into())),
                ],
            )
            .await?
            .int()?
    };
    let removed = match &prior {
        Some(old) => old["items"]
            .as_object()
            .ok_or_else(|| invalid("Invalid previous catalog."))?
            .iter()
            .filter(|(k, _)| !items.contains_key(*k))
            .map(|(_, i)| id(&i["product_id"]))
            .collect::<Result<Vec<_>>>()?,
        None => Vec::new(),
    };
    let mut output = json!({"version":if bundles{2}else{1},"catalog_id":version,"previous_id":previous,"business_date":date.to_string(),"currency_id":currency,"rounding":rounding.to_string(),"products":visible,"gift_products":gift_products,"removed_product_ids":removed,"payment_methods":methods,"promotion":promotion});
    if let Some(rule) = doc.get("cash_rule") {
        output["cash_rule"] = crate::rounding::public_rule(rule);
    }
    Ok(output)
}
async fn stored_catalog(s: &Records, tx: &mut Transaction, id: i64) -> Result<J> {
    let ver = s.env().records("pos.catalog")?.browse([id])?;
    ver.check_access(tx, Operation::Read).await?;
    if ver.cell(tx, "session_id").await? != Cell::Id(s.int()?) {
        return Err(invalid("The catalog belongs to another shift."));
    }
    let raw = text(ver.sudo(true).cell(tx, "document").await?)?;
    erp_sdk::serde_json::from_str(&raw).map_err(|_| invalid("Invalid stored catalog."))
}

/// Unrestricted pricing rules may reference the same gift across several campaigns.
fn reward_products(promotion: &J) -> Result<BTreeSet<i64>> {
    let mut gifts = BTreeSet::new();
    let rules = promotion["rules"]
        .as_array()
        .ok_or_else(|| invalid("Missing promotion rules."))?;
    for rule in rules {
        let definition = &rule["definition"];
        match definition["kind"].as_str() {
            Some("buy" | "spend") => {
                gifts.insert(id(&definition["gift_id"])?);
            }
            Some("fixed" | "percent" | "payment" | "member") => {}
            _ => return Err(invalid("Invalid catalog promotion type.")),
        }
    }
    if gifts.len() > 20_000 {
        return Err(invalid(
            "A register catalog supports at most 20,000 distinct gift products.",
        ));
    }
    Ok(gifts)
}

fn public_catalog_item(item: &J) -> Result<J> {
    let mut visible = public_line(item)?;
    if let Some(bundle) = visible.get_mut("bundle") {
        for slot in bundle["slots"]
            .as_array_mut()
            .ok_or_else(|| invalid("Missing bundle slots."))?
        {
            for option in slot["options"]
                .as_array_mut()
                .ok_or_else(|| invalid("Missing bundle options."))?
            {
                option["item"] = public_catalog_item(&option["item"])?;
            }
        }
    }
    let taxes: J = erp_sdk::serde_json::from_str(
        item["taxes"]
            .as_str()
            .ok_or_else(|| invalid("Missing catalog taxes."))?,
    )
    .map_err(|_| invalid("Invalid catalog taxes."))?;
    let mut public = Vec::new();
    for tax in taxes
        .as_array()
        .ok_or_else(|| invalid("Invalid catalog tax definitions."))?
    {
        let mut data = serde_map();
        for field in [
            "id", "seq", "kind", "rate", "included", "affects", "affected",
        ] {
            let value = tax
                .get(field)
                .ok_or_else(|| invalid("Missing tax calculation field."))?;
            data.insert(field.to_owned(), value.clone());
        }
        let parts = tax["parts"]
            .as_array()
            .filter(|rows| !rows.is_empty())
            .ok_or_else(|| invalid("Missing catalog tax distribution."))?;
        let mut factors = Vec::with_capacity(parts.len());
        for part in parts {
            let factor = part
                .get(1)
                .ok_or_else(|| invalid("Missing catalog tax factor."))?;
            decimal(factor)?;
            factors.push(factor.clone());
        }
        data.insert("factors".to_owned(), J::Array(factors));
        public.push(J::Object(data));
    }
    visible["taxes"] = J::Array(public);
    Ok(visible)
}

enum CatalogLine {
    Purchased,
    Awarded,
}

fn frozen_item(catalog: &J, pid: i64, purpose: CatalogLine) -> Result<&J> {
    let key = pid.to_string();
    if let Some(item) = catalog["items"].get(&key) {
        return Ok(item);
    }
    match purpose {
        CatalogLine::Purchased => Err(invalid("Product missing from the issued catalog.")),
        CatalogLine::Awarded => catalog["gift_items"]
            .get(&key)
            .ok_or_else(|| invalid("Gift is missing from the issued catalog.")),
    }
}

fn public_line(line: &J) -> Result<J> {
    let mut visible = line
        .as_object()
        .ok_or_else(|| invalid("Invalid priced receipt line."))?
        .clone();
    for key in [
        "entries",
        "taxes",
        "income_account_id",
        "supplier_id",
        "taxable_unit",
    ] {
        visible.remove(key);
    }
    Ok(J::Object(visible))
}
pub(crate) fn public_quote(mut quote: J) -> Result<J> {
    let rows = array(&quote["lines"], 512)?
        .iter()
        .map(public_line)
        .collect::<Result<Vec<_>>>()?;
    quote["lines"] = J::Array(rows);
    if let Some(rule) = quote.get_mut("cash_rule") {
        *rule = crate::rounding::public_rule(rule);
    }
    Ok(quote)
}
fn serde_map() -> erp_sdk::serde_json::Map<String, J> {
    erp_sdk::serde_json::Map::new()
}
pub(crate) fn frozen_unit(i: &J, q: Decimal) -> Result<Decimal> {
    for tier in i["prices"]
        .as_array()
        .ok_or_else(|| invalid("Missing frozen prices."))?
        .iter()
        .rev()
    {
        if decimal(&tier["min"])? <= q {
            return decimal(&tier["unit"]);
        }
    }
    Err(invalid(
        "There is no catalog price for this product and quantity.",
    ))
}
// Offline and delayed receipts retain the business day recorded when their catalog was issued.
fn catalog_business_date(snapshot: Option<&J>) -> Result<Option<Date>> {
    snapshot
        .map(|catalog| {
            catalog["date"]
                .as_str()
                .and_then(Date::parse_odoo)
                .ok_or_else(|| invalid("Missing or invalid catalog date."))
        })
        .transpose()
}

async fn taxed(
    env: &Env,
    tx: &mut Transaction,
    item: &J,
    unit: Decimal,
    qty: Decimal,
    rounding: Decimal,
) -> Result<J> {
    let snapshot = item["taxes"]
        .as_str()
        .ok_or_else(|| invalid("Missing tax snapshot."))?
        .to_owned();
    let amounts: String = env
        .records("account.tax")?
        .call(
            tx,
            "_amount_from_sale_snapshot_v1",
            (snapshot, unit, qty, rounding),
        )
        .await?;
    json(&amounts)
}

/// The amounts of `qty` units returned from a receipt line, after `prior` returned units.
///
/// Rounding the net and each tax on their own can refund more or less than the customer paid. An
/// invoiced return is calculated like its credit note. Otherwise the return is the receipt up to
/// this unit less the receipt up to the earlier ones, so all returns add up to the sale.
pub(crate) async fn returned(
    env: &Env,
    tx: &mut Transaction,
    line: &J,
    prior: Decimal,
    qty: Decimal,
    inc: &Increment,
    invoiced: bool,
) -> Result<J> {
    let unit = decimal(&line["taxable_unit"])?;
    let rounding = inc.as_decimal();
    let until = add(prior, qty)?;
    if invoiced {
        let gross = |n: Decimal| -> Result<Decimal> {
            let value = n
                .checked_mul(unit)
                .ok_or_else(|| invalid("POS total exceeds the supported range."))?;
            Ok(inc.quantize(value, RoundingMode::HalfAwayFromZero)?)
        };
        let unit = (gross(until)? - gross(prior)?)
            .checked_div(qty)
            .ok_or_else(|| invalid("Invalid receipt quantity."))?;
        let mut part = taxed(env, tx, line, unit, qty, rounding).await?;
        part["taxable_unit"] = json!(unit.to_string());
        return Ok(part);
    }
    let mut part = if until == decimal(&line["qty"])? {
        line.clone()
    } else {
        taxed(env, tx, line, unit, until, rounding).await?
    };
    part["taxable_unit"] = line["taxable_unit"].clone();
    if prior.is_zero() {
        return Ok(part);
    }
    let before = taxed(env, tx, line, unit, prior, rounding).await?;
    let less = |now: &J, earlier: &J| -> Result<J> {
        Ok(json!((decimal(now)? - decimal(earlier)?).to_string()))
    };
    for f in ["net", "tax", "total"] {
        part[f] = less(&part[f], &before[f])?;
    }
    let earlier = array(&before["entries"], 256)?;
    let entries = part["entries"]
        .as_array_mut()
        .filter(|entries| entries.len() == earlier.len())
        .ok_or_else(|| invalid("Missing original tax entries."))?;
    for (entry, earlier) in entries.iter_mut().zip(earlier) {
        entry["amount"] = less(&entry["amount"], &earlier["amount"])?;
    }
    Ok(part)
}

pub(crate) async fn quote(
    s: &Records,
    tx: &mut Transaction,
    j: &J,
    receipt: Option<&str>,
) -> Result<J> {
    let cfg = s.related(tx, "config_id").await?;
    let env = s.env();
    let company = relation(s.cell(tx, "company_id").await?)?;
    let currency = relation(s.cell(tx, "currency_id").await?)?;
    let mut partner = optional_id(&j["partner_id"])?;
    if let Some(id) = partner {
        env.records("res.partner")?
            .browse([id])?
            .check_access(tx, Operation::Read)
            .await?;
    }
    let member = optional_id(&j["member_id"])?;
    if let Some(id) = member {
        let card = env.records("membership.card")?.browse([id])?;
        if card.cell(tx, "program_id").await? != cfg.cell(tx, "membership_program_id").await? {
            return Err(invalid("Use a member card from this register’s program."));
        }
        let owner: i64 = card.call(tx, "_pos_validate_v1", (currency,)).await?;
        if partner.is_some_and(|p| p != owner) {
            return Err(invalid("The member card belongs to another customer."));
        }
        partner = Some(owner);
    }
    if j["invoice"] == true && partner.is_none() {
        return Err(invalid("Choose a customer to request an invoice."));
    }
    let mut pays = Vec::new();
    let mut cash_only = true;
    for p in array(&j["payments"], 16)? {
        let m = method(env, tx, cfg.int()?, id(&p["method_id"])?).await?;
        let kind = m.cell(tx, "kind").await?;
        cash_only &= kind == Cell::Str("cash".into());
        let voucher = kind == Cell::Str("voucher".into());
        if let Some(vid) = optional_id(&p["voucher_id"])? {
            let v = env.records("membership.voucher")?.browse([vid])?;
            if v.cell(tx, "program_id").await? != cfg.cell(tx, "membership_program_id").await? {
                return Err(invalid("Use a voucher from this register’s program."));
            }
        }
        if voucher != p["voucher_id"].is_i64() || voucher && !p["reservation"].is_string() {
            return Err(invalid(
                "Voucher payments require a voucher and an online reservation.",
            ));
        }
        if voucher && !j["catalog_id"].is_null() {
            return Err(invalid("Redeem vouchers online."));
        }
        pays.push(json!({"method":text(m.cell(tx,"code").await?)?,"amount":p["amount"]}));
    }
    let offline = optional_id(&j["catalog_id"])?;
    let snapshot = if let Some(id) = offline {
        let frozen = stored_catalog(s, tx, id).await?;
        for p in array(&j["payments"], 16)? {
            if !frozen["payment_methods"]
                .as_array()
                .ok_or_else(|| invalid("Invalid frozen tender list."))?
                .iter()
                .any(|m| m["id"] == p["method_id"])
            {
                return Err(invalid("Tender missing from the issued catalog."));
            }
        }
        Some(frozen)
    } else {
        None
    };
    let date = match catalog_business_date(snapshot.as_ref())? {
        Some(issued) => issued,
        None => crate::operations::business_date(s, tx).await?,
    }
    .to_string();
    let rounding = if let Some(v) = &snapshot {
        decimal(&v["rounding"])?
    } else {
        amount(
            s.related(tx, "currency_id")
                .await?
                .cell(tx, "rounding")
                .await?,
        )?
    };
    let assortment: BTreeSet<_> = ids(cfg.cell(tx, "product_ids").await?)?
        .into_iter()
        .collect();
    let list = cfg.related(tx, "pricelist_id").await?;
    let mut info = BTreeMap::new();
    let mut inputs = Vec::new();
    let mut configured = BTreeMap::new();
    let mut posting_count = 0;
    let mut frozen_bundle_variants = BTreeSet::new();
    let at = tx.now().unwrap_or_else(DateTime::now);
    for l in array(&j["lines"], 256)? {
        let pid = id(&l["product_id"])?;
        let q = positive(&l["qty"])?;
        let (mut i, mut unit) = if let Some(v) = &snapshot {
            let i = frozen_item(v, pid, CatalogLine::Purchased)?;
            (i.clone(), frozen_unit(i, q)?)
        } else {
            if !assortment.contains(&pid) {
                return Err(invalid("Product not included in the register assortment."));
            }
            (
                item(&cfg, tx, pid).await?,
                price(&list, tx, pid, q, at).await?,
            )
        };
        if snapshot.is_none()
            && let Some(def) = definition(&cfg, tx, pid).await?
        {
            let breaks = tiers(&list, tx).await?;
            i["bundle"] = freeze_bundle(s, tx, pid, def, &breaks, at).await?;
        }
        if let Some(config) = crate::bundles::configure(&i, l, unit)? {
            unit = config.unit;
            if snapshot.is_some() {
                frozen_bundle_variants.insert(pid);
                for choice in array(&l["bundle"]["slots"], 64)? {
                    frozen_bundle_variants.insert(id(&choice["product_id"])?);
                }
            }
            posting_count += config.posting_count();
            configured.insert(key(&l["key"])?.to_owned(), config);
        } else {
            posting_count += 1;
        }
        if posting_count > 512 {
            return Err(invalid("The receipt exceeds 512 allocated items."));
        }
        if let Some(free) = i["bundle"].get("bundle_free_qty").cloned() {
            i["bundle_free_qty"] = free;
        }
        i.as_object_mut()
            .ok_or_else(|| invalid("Invalid merchandise item."))?
            .remove("bundle");
        info.insert(pid, i);
        inputs.push(json!({"key":l["key"],"product_id":pid,"qty":q.to_string(),"unit_price":unit.to_string()}));
    }
    if !frozen_bundle_variants.is_empty() {
        env.records("product.product")?
            .browse(frozen_bundle_variants.into_iter().collect::<Vec<_>>())?
            .check_access(tx, Operation::Read)
            .await?;
    }
    let store = match &snapshot {
        Some(v) => v["store"]
            .as_str()
            .ok_or_else(|| invalid("Missing frozen store."))?
            .to_owned(),
        None => store_code(&cfg, tx).await?,
    };
    let cart = json!({"company_id":company,"store_code":store,"date":date,"currency_id":currency,"rounding":rounding.to_string(),"member":member.is_some(),"offline":offline.is_some(),"code":j["code"],"lines":inputs,"payments":pays});
    let promos = env.records("promotion.campaign")?;
    let raw: String = match (receipt, snapshot.as_ref()) {
        (None, None) => promos.call(tx, "_quote_v1", (cart.to_string(),)).await?,
        (Some(key), None) => {
            promos
                .call(tx, "_consume_v1", (key.to_owned(), cart.to_string()))
                .await?
        }
        (key, Some(v)) => {
            let p = v["promotion"]
                .as_str()
                .ok_or_else(|| invalid("No frozen promotions."))?
                .to_owned();
            match key {
                None => {
                    promos
                        .call(tx, "_quote_snapshot_v1", (p, cart.to_string()))
                        .await?
                }
                Some(k) => {
                    promos
                        .call(
                            tx,
                            "_consume_snapshot_v1",
                            (k.to_owned(), p, cart.to_string()),
                        )
                        .await?
                }
            }
        }
    };
    let promo: J =
        erp_sdk::serde_json::from_str(&raw).map_err(|_| invalid("Invalid promotion quote."))?;
    let digits = crate::operations::decimals(env, tx, "Product Unit").await?;
    // Refuse here what the invoice cannot show, before the customer pays.
    let invoice = if j["invoice"] == true {
        let price = crate::operations::decimals(env, tx, "Product Price").await?;
        Some((Increment::from_places(price)?, Increment::new(rounding)?))
    } else {
        None
    };
    let mut lines = Vec::new();
    let mut total = Decimal::ZERO;
    let mut tax = Decimal::ZERO;
    let mut discount = Decimal::ZERO;
    let quoted = array(&promo["lines"], 256)?;
    if quoted.len() != inputs.len() {
        return Err(invalid(
            "The promotion quote must cover every cart line exactly once.",
        ));
    }
    let gifts = array(&promo["gifts"], 256)?;
    if posting_count + gifts.len() > 512 {
        return Err(invalid("The receipt exceeds 512 allocated items."));
    }
    for ((l, src), cart_line) in quoted.iter().zip(&inputs).zip(array(&j["lines"], 256)?) {
        if l["key"] != src["key"] || l["product_id"] != src["product_id"] {
            return Err(invalid("The quoted line does not match the cart."));
        }
        let pid = id(&l["product_id"])?;
        let q = positive(&src["qty"])?;
        let unit = decimal(&src["unit_price"])?;
        let disc = decimal(&l["discount"])?;
        let i = info
            .get(&pid)
            .ok_or_else(|| invalid("Missing priced product."))?;
        let net = decimal(&l["net"])?;
        let postings = if let Some(config) = configured.get(key(&l["key"])?) {
            config
                .postings(
                    &env.records("product.product")?.browse([pid])?,
                    tx,
                    i,
                    net,
                    disc,
                    rounding,
                )
                .await?
        } else {
            vec![crate::bundles::Posting {
                item: i.clone(),
                key: l["key"].clone(),
                qty: q,
                unit,
                net,
                discount: disc,
                group: None,
            }]
        };
        for part in postings {
            let i = &part.item;
            let q = part.qty;
            if q.normalize().scale() > digits {
                return Err(invalid(format!(
                    "Enter the quantity of {} with at most {digits} decimals.",
                    i["name"].as_str().unwrap_or("this item")
                )));
            }
            let eff = part
                .net
                .checked_div(q)
                .ok_or_else(|| invalid("Invalid receipt quantity."))?;
            let a = taxed(env, tx, i, eff, q, rounding).await?;
            let mut row = i.clone();
            if let Some(lot) = cart_line.get("lot_name") {
                if part.group.is_some() {
                    return Err(invalid(
                        "Tracked bundle contents need an individually identified receipt item.",
                    ));
                }
                row["lot_name"] = lot.clone();
            }
            row["key"] = part.key;
            row["qty"] = json!(q.to_string());
            row["unit_price"] = json!(part.unit.to_string());
            row["taxable_unit"] = json!(eff.to_string());
            row["discount"] = json!(part.discount.to_string());
            if let Some(group) = part.group {
                row["bundle_group"] = group;
            }
            row["is_gift"] = json!(false);
            for f in ["net", "tax", "total", "entries"] {
                row[f] = a[f].clone();
            }
            if let Some((price, currency)) = &invoice {
                crate::finance::invoiced(&row, price, currency)?;
            }
            total = add(total, decimal(&row["total"])?)?;
            tax = add(tax, decimal(&row["tax"])?)?;
            discount = add(discount, part.discount)?;
            lines.push(row);
        }
    }
    for (n, g) in gifts.iter().enumerate() {
        let pid = id(&g["product_id"])?;
        let mut i = if let Some(v) = &snapshot {
            frozen_item(v, pid, CatalogLine::Awarded)?.clone()
        } else {
            item(&cfg, tx, pid).await?
        };
        if i.get("bundle").is_some()
            || snapshot.is_none() && definition(&cfg, tx, pid).await?.is_some()
        {
            return Err(invalid(
                "Choose an individual product as a promotional gift.",
            ));
        }
        i["key"] = json!(format!("gift:{n}"));
        i["qty"] = g["qty"].clone();
        i["is_gift"] = json!(true);
        for f in [
            "unit_price",
            "taxable_unit",
            "net",
            "tax",
            "total",
            "discount",
        ] {
            i[f] = json!("0")
        }
        i["entries"] = json!([]);
        lines.push(i);
    }
    crate::bundles::availability(&lines)?;
    if let Some(expected) = j["expected_total"].as_str() {
        if expected.parse::<Decimal>().ok() != Some(total) {
            return Err(invalid("The receipt total differs from the quoted total."));
        }
    } else if offline.is_some() {
        return Err(invalid("Offline replay requires the original total."));
    }
    let mut q = json!({"version":1,"business_date":date,"rounding":rounding.to_string(),"partner_id":partner,"lines":lines,"total":total.to_string(),"tax":tax.to_string(),"discount":discount.to_string(),"promotion":promo});
    let rule = match snapshot {
        Some(catalog) => catalog.get("cash_rule").cloned(),
        None => crate::rounding::rule(&cfg, tx).await?,
    };
    let mut adjustment = Decimal::ZERO;
    if let Some(mut rule) = rule {
        if cash_only && !pays.is_empty() {
            adjustment = crate::rounding::adjustment(&rule, total, None)?;
            // Keep a single account for the whole sale. Partial returns can round
            // in opposite directions and must cancel against the same account.
            let field = if adjustment > Decimal::ZERO {
                "profit_account_id"
            } else {
                "loss_account_id"
            };
            rule["posting_account_id"] = rule[field].clone();
            q["cash_rounding"] = json!(adjustment.to_string());
        }
        q["cash_rule"] = rule;
    }
    if let Some(expected) = j.get("expected_cash_rounding")
        && decimal(expected)? != adjustment
    {
        return Err(invalid(
            "Cash rounding changed. Review the amount and change before payment.",
        ));
    }
    Ok(q)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_sales_keep_the_issued_catalog_date_and_reject_a_missing_snapshot_date() -> Result<()> {
        assert_eq!(catalog_business_date(None)?, None);
        assert_eq!(
            catalog_business_date(Some(&json!({"date":"2026-11-28"})))?,
            Date::from_ymd(2026, 11, 28)
        );
        for invalid in [json!({}), json!({"date":"2026-02-30"})] {
            assert!(catalog_business_date(Some(&invalid)).is_err());
        }
        Ok(())
    }

    #[test]
    fn only_the_promotion_may_select_a_gift_outside_the_assortment() -> Result<()> {
        let catalog = json!({"items":{"1":{"product_id":1,"name":"Coffee"}},
            "gift_items":{"2":{"product_id":2,"name":"Original mug"}}});
        assert_eq!(
            frozen_item(&catalog, 2, CatalogLine::Awarded)?["name"],
            "Original mug"
        );
        assert!(frozen_item(&catalog, 2, CatalogLine::Purchased).is_err());
        assert!(frozen_item(&catalog, 9, CatalogLine::Awarded).is_err());
        assert_eq!(
            frozen_item(&catalog, 1, CatalogLine::Awarded)?["product_id"],
            1
        );
        let promos = json!({"rules":[{"definition":{"kind":"buy","gift_id":2}},{"definition":{"kind":"spend","gift_id":2}},{"definition":{"kind":"percent","gift_id":3}}]});
        assert_eq!(reward_products(&promos)?, BTreeSet::from([2]));
        assert!(reward_products(&json!({"rules":[{"definition":{"kind":"buy"}}]})).is_err());
        Ok(())
    }

    #[test]
    fn offline_tax_factors_keep_their_order_and_omit_ledger_identifiers() -> Result<()> {
        let taxes = json!([{"id":4,"seq":2,"kind":"percent","rate":"10","included":false,
            "affects":false,"affected":true,"parts":[[7,"66.67",23],[8,"33.33",24]],"private":"hidden"}]);
        let row = json!({"product_id":1,"supplier_id":42,"income_account_id":56,"taxes":taxes.to_string()});
        let public = public_catalog_item(&row)?;
        assert_eq!(
            public["taxes"][0],
            json!({"id":4,"seq":2,"kind":"percent","rate":"10","included":false,
            "affects":false,"affected":true,"factors":["66.67","33.33"]})
        );
        assert!(public.get("supplier_id").is_none() && public.get("income_account_id").is_none());
        let kit = json!({"taxes":"[]","bundle":{"slots":[{"options":[{"item":row}]}]}});
        let visible = public_catalog_item(&kit)?;
        let component = &visible["bundle"]["slots"][0]["options"][0]["item"];
        assert_eq!(component["taxes"], public["taxes"]);
        assert!(
            component.get("supplier_id").is_none() && component.get("income_account_id").is_none()
        );
        let mut malformed = taxes;
        malformed[0]["parts"][0] = json!([7]);
        assert!(public_catalog_item(&json!({"taxes":malformed.to_string()})).is_err());
        Ok(())
    }

    #[test]
    fn unset_pricelist_min_quantity_defaults_to_zero() -> Result<()> {
        assert_eq!(optional_min_quantity(Cell::Null)?, Decimal::ZERO);
        assert_eq!(
            optional_min_quantity(Cell::Decimal(Decimal::from(3)))?,
            Decimal::from(3)
        );
        assert!(optional_min_quantity(Cell::Str("3".into())).is_err());
        Ok(())
    }
}
