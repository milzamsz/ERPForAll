// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Stock Card report provider (`stock_card.stock_card`): a product row per product with its
//! opening balance, the quantities in and out of the period and the closing balance; unfolded, the
//! opening row, every done move line of the scope with a running balance, and the closing row.
//!
//! Everything is read as the caller through the ORM. The opening balance is the scope's quants now
//! minus what moved since the period start (so only recent lines are read, whatever the history). A
//! page of lines starts from the opening balance plus one aggregate over the lines before its first
//! line; earlier pages are never loaded.
//!
//! **Corrected lines (D5, decided).** A done line corrected through `correct_done_line` is changed
//! in place, so the card shows it as it now stands (quantity, locations, lot), dated at its
//! original `done_at`, and the opening balances stay equal to the quants. A period closed earlier
//! therefore changes when a line of it is corrected; the history of the change is in
//! `stock.move.line.correction`, which the card does not read.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use erp_addon_reporting::{
    definition::ReportDef,
    line::{
        Cell as ReportCell, CellKind, DrillTarget, ExpandPage, Expansion, Line, LineId, LineKind,
        Segment, SegmentKind,
    },
    options::Options,
    provider::{ProviderSpec, ReportCx, ReportProvider},
};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use erp_sdk::{BoxFuture, Load, SearchOptions};

use crate::scope::{
    CardOptions, Direction, Window, classify, direction_items, either_direction, location_domain,
};
use crate::values::{
    self, Flow, MoveRef, PageRequest, ProductValue, Revaluation, VALUE_LABELS, ValueScope,
    ValueSession,
};

pub(crate) struct StockCard;
const SPEC: ProviderSpec = ProviderSpec::new("stock_card.stock_card", 1);

const MOVE_LINE: &str = "stock.move.line";
const SERIAL: &str = "stock.move.line.serial";
const REVALUATION: &str = "stock_card.revaluation";
const BOUND_SETTING: &str = "reporting.max_filter_source_rows";
const SCREEN_SETTING: &str = "reporting.max_screen_lines";

fn invalid(msg: impl Into<String>) -> Error {
    Error::validation(msg.into())
}

fn domain(items: Vec<Json>) -> Result<Domain> {
    Ok(Domain::from_json(&Json::Array(items))?)
}

fn get(row: &Value, field: &str) -> Result<Value> {
    row.dict()
        .ok_or_else(|| Error::internal("Stock Card row is not a batch handle."))?
        .get(field)
}

fn int_field(row: &Value, field: &str) -> Result<i64> {
    match get(row, field)? {
        Value::Int(n) => Ok(n),
        other => Err(Error::internal(format!(
            "Stock Card {field} is not an integer: {other:?}"
        ))),
    }
}

fn opt_int_field(row: &Value, field: &str) -> Result<Option<i64>> {
    match get(row, field)? {
        Value::Int(n) if n > 0 => Ok(Some(n)),
        Value::False | Value::Int(_) => Ok(None),
        other => Err(Error::internal(format!(
            "Stock Card {field} is not an optional id: {other:?}"
        ))),
    }
}

fn dec_field(row: &Value, field: &str) -> Result<Decimal> {
    match get(row, field)? {
        Value::Decimal(n) => Ok(n),
        Value::Int(n) => Ok(Decimal::from(n)),
        Value::False => Ok(Decimal::ZERO),
        other => Err(Error::internal(format!(
            "Stock Card {field} is not decimal: {other:?}"
        ))),
    }
}

fn text_field(row: &Value, field: &str) -> Result<String> {
    match get(row, field)? {
        Value::Str(s) => Ok(s.to_string()),
        Value::False => Ok(String::new()),
        other => Err(Error::internal(format!(
            "Stock Card {field} is not text: {other:?}"
        ))),
    }
}

fn bool_field(row: &Value, field: &str) -> Result<bool> {
    match get(row, field)? {
        Value::Bool(b) => Ok(b),
        Value::False => Ok(false),
        other => Err(Error::internal(format!(
            "Stock Card {field} is not a flag: {other:?}"
        ))),
    }
}

fn datetime_field(row: &Value, field: &str) -> Result<DateTime> {
    match get(row, field)? {
        Value::DateTime(at) => Ok(at),
        other => Err(Error::internal(format!(
            "Stock Card {field} is not a datetime: {other:?}"
        ))),
    }
}

fn num(value: Option<&GroupValue>) -> Result<Decimal> {
    match value {
        None | Some(GroupValue::Null | GroupValue::False) => Ok(Decimal::ZERO),
        Some(GroupValue::Decimal(n)) => Ok(*n),
        Some(GroupValue::Int(n)) => Ok(Decimal::from(*n)),
        Some(other) => Err(Error::internal(format!(
            "Stock Card amount is not exact decimal: {other:?}"
        ))),
    }
}

fn key(value: Option<&GroupValue>) -> Result<i64> {
    value
        .and_then(GroupValue::record_id)
        .map(|id| id.get())
        .ok_or_else(|| Error::internal("Stock Card group row has no record key."))
}

/// A line's quantity split over its serial rows: the product-unit quantity of the line over the
/// number of serial rows (the line's `quantity`). Refused when it does not split exactly.
pub(crate) fn per_serial(total: Decimal, count: Decimal) -> Result<Decimal> {
    let per = total
        .checked_div(count)
        .ok_or_else(|| invalid("A serial move line has no serial rows to split its quantity."))?;
    if per.checked_mul(count) != Some(total) {
        return Err(invalid(
            "The quantity of a serial move line does not split exactly over its serial rows.",
        ));
    }
    Ok(per)
}

/// What a product's balances are, in the product unit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Sums {
    pub opening: Decimal,
    pub qty_in: Decimal,
    pub qty_out: Decimal,
}

impl Sums {
    pub(crate) fn closing(&self) -> Decimal {
        self.opening + self.qty_in - self.qty_out
    }
}

/// Everything one call resolved once.
struct Card {
    company: i64,
    from: Date,
    to: Date,
    tz: String,
    opts: CardOptions,
    locations: Vec<i64>,
    location_set: HashSet<i64>,
    /// The product filter after categories; `None` means every storable product.
    products: Option<Vec<i64>>,
    /// With a lot filter: the matching serial rows of each serial line.
    serial_lines: BTreeMap<i64, Vec<i64>>,
    digits: u32,
    currency: i64,
    currency_scale: u32,
}

async fn resolve(cx: &mut ReportCx<'_>, options: &Options) -> Result<Card> {
    let [company] = options.companies.as_slice() else {
        return Err(invalid("Select one company for the Stock Card."));
    };
    let company = *company;
    if options.column_groups.len() != 1 {
        return Err(invalid("Use a single period for the Stock Card."));
    }
    let from = options
        .period
        .from
        .ok_or_else(|| invalid("The Stock Card requires a date range."))?;
    let opts = CardOptions::parse(&options.provider)?;
    let env = cx.env().clone();
    let bound = cx.bounds().max_filter_source_rows;
    let refuse = |what: &str| {
        invalid(format!(
            "The {what} exceed {BOUND_SETTING}. Narrow the Stock Card scope or ask your administrator to review the limit."
        ))
    };

    let view = match opts.warehouse {
        Some(warehouse) => {
            let rows = env
                .records("stock.warehouse")?
                .browse([warehouse])?
                .read_rows(cx.tx(), &["view_location_id", "company_id"], Load::Raw)
                .await?;
            let row = rows
                .iter()
                .next()
                .map(Value::Row)
                .ok_or_else(|| invalid("The warehouse is not visible."))?;
            if int_field(&row, "company_id")? != company {
                return Err(invalid("The warehouse belongs to another company."));
            }
            Some(int_field(&row, "view_location_id")?)
        }
        None => None,
    };
    if let Some(location) = opts.location {
        let one = domain(vec![
            json!(["id", "=", location]),
            json!(["company_id", "in", [company, false]]),
            json!(["usage", "in", ["internal", "transit"]]),
            json!(["active", "in", [true, false]]),
        ])?;
        if env
            .records("stock.location")?
            .search_count(cx.tx(), &one, None)
            .await?
            == 0
        {
            return Err(invalid(
                "The location must be an internal or transit location of the company.",
            ));
        }
    }
    let locations = env
        .records("stock.location")?
        .search_with(
            cx.tx(),
            &Domain::from_json(&location_domain(company, &opts, view)?)?,
            &SearchOptions::new().limit(bound as u64 + 1),
        )
        .await?
        .ids();
    if locations.len() > bound {
        return Err(refuse("locations of the scope"));
    }
    if locations.is_empty() {
        return Err(invalid("No internal location matches the selected scope."));
    }

    let products = if opts.products.is_empty() && opts.categories.is_empty() {
        None
    } else {
        let mut items = vec![json!(["product_tmpl_id.is_storable", "=", true])];
        if !opts.products.is_empty() {
            items.push(json!(["id", "in", opts.products]));
        }
        if !opts.categories.is_empty() {
            let categories = env
                .records("product.category")?
                .search_with(
                    cx.tx(),
                    &domain(vec![json!(["id", "child_of", opts.categories])])?,
                    &SearchOptions::new().limit(bound as u64 + 1),
                )
                .await?
                .ids();
            if categories.len() > bound {
                return Err(refuse("categories of the filter"));
            }
            items.push(json!(["product_tmpl_id.categ_id", "in", categories]));
        }
        items.push(json!(["active", "in", [true, false]]));
        let ids = env
            .records("product.product")?
            .search_with(
                cx.tx(),
                &domain(items)?,
                &SearchOptions::new().limit(bound as u64 + 1),
            )
            .await?
            .ids();
        if ids.len() > bound {
            return Err(refuse("products of the filter"));
        }
        Some(ids)
    };

    let mut serial_lines: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    if !opts.lots.is_empty() {
        let found = env
            .records(SERIAL)?
            .search_with(
                cx.tx(),
                &domain(vec![
                    json!(["active", "=", true]),
                    json!(["lot_id", "in", opts.lots]),
                ])?,
                &SearchOptions::new().order("id").limit(bound as u64 + 1),
            )
            .await?;
        if found.ids().len() > bound {
            return Err(refuse("serial rows of the lot filter"));
        }
        let rows = found
            .read_rows(cx.tx(), &["id", "line_id"], Load::Raw)
            .await?;
        for row in rows.iter().map(Value::Row) {
            serial_lines
                .entry(int_field(&row, "line_id")?)
                .or_default()
                .push(int_field(&row, "id")?);
        }
    }

    let company_rows = env
        .records("res.company")?
        .browse([company])?
        .read_rows(cx.tx(), &["currency_id"], Load::Raw)
        .await?;
    let company_row = company_rows
        .iter()
        .next()
        .map(Value::Row)
        .ok_or_else(|| invalid("The Stock Card company is not visible."))?;
    let currency = int_field(&company_row, "currency_id")?;
    let currency_rows = env
        .records("res.currency")?
        .browse([currency])?
        .read_rows(cx.tx(), &["decimal_places"], Load::Raw)
        .await?;
    let currency_row = currency_rows
        .iter()
        .next()
        .map(Value::Row)
        .ok_or_else(|| invalid("The Stock Card currency is not visible."))?;
    let currency_scale = u32::try_from(int_field(&currency_row, "decimal_places")?)
        .map_err(|_| invalid("The Stock Card currency precision is invalid."))?;
    let digits =
        erp_addon_base::decimal_precision::precision_get(&env, cx.tx(), "Product Unit").await?;

    Ok(Card {
        company,
        from,
        to: options.period.to,
        tz: env.tz().to_owned(),
        location_set: locations.iter().copied().collect(),
        locations,
        opts,
        products,
        serial_lines,
        digits,
        currency,
        currency_scale,
    })
}

impl Card {
    fn product_items(&self, product: Option<i64>) -> Vec<Json> {
        match (product, &self.products) {
            (Some(product), _) => vec![json!(["product_id", "=", product])],
            (None, Some(ids)) => vec![json!(["product_id", "in", ids])],
            (None, None) => vec![json!(["product_id.is_storable", "=", true])],
        }
    }

    /// The done, active lines of the company for the product filter in `window`.
    fn line_items(&self, product: Option<i64>, window: &Window) -> Vec<Json> {
        let mut items = vec![
            json!(["membership", "=", "done"]),
            json!(["active", "=", true]),
            json!(["company_id", "=", self.company]),
        ];
        items.extend(self.product_items(product));
        items.extend(window.items());
        items
    }

    /// The lines the lot filter lets through: plain lines of the lots, serial lines with a matching
    /// serial row.
    fn lot_items(&self) -> Vec<Json> {
        if self.opts.lots.is_empty() {
            return Vec::new();
        }
        let lines: Vec<i64> = self.serial_lines.keys().copied().collect();
        vec![
            json!("|"),
            json!("&"),
            json!(["child_mode", "=", false]),
            json!(["lot_id", "in", self.opts.lots]),
            json!(["id", "in", lines]),
        ]
    }

    /// The lines of the card for `product` in `window`, either way, past the lot filter.
    fn card_lines(&self, product: Option<i64>, window: &Window) -> Vec<Json> {
        let mut items = self.line_items(product, window);
        items.extend(either_direction(&self.locations));
        items.extend(self.lot_items());
        items
    }

    fn local_date(&self, at: DateTime) -> Result<Date> {
        at.to_timezone(&self.tz)
            .map(DateTime::date)
            .ok_or_else(|| invalid(format!("Unknown time zone '{}'.", self.tz)))
    }
}

/// The product-unit quantity that moved `direction` in `window`, per product.
async fn totals(
    cx: &mut ReportCx<'_>,
    card: &Card,
    window: &Window,
    direction: Direction,
    product: Option<i64>,
) -> Result<BTreeMap<i64, Decimal>> {
    let env = cx.env().clone();
    let mut items = card.line_items(product, window);
    items.extend(direction_items(direction, &card.locations));
    if !card.opts.lots.is_empty() {
        items.push(json!(["child_mode", "=", false]));
        items.push(json!(["lot_id", "in", card.opts.lots]));
    }
    let groups = env
        .records(MOVE_LINE)?
        ._read_group(
            cx.tx(),
            ReadGroup::new(domain(items)?)
                .groupby(["product_id"])
                .aggregates(["quantity_product_uom:sum"]),
        )
        .await?;
    let mut out = BTreeMap::new();
    for row in groups.rows() {
        out.insert(key(row.first())?, num(row.get(1))?);
    }
    if card.serial_lines.is_empty() {
        return Ok(out);
    }
    // the serial lines of the lot filter count their matching serial rows only
    let mut items = card.line_items(product, window);
    items.extend(direction_items(direction, &card.locations));
    items.push(json!(["child_mode", "=", true]));
    let lines: Vec<i64> = card.serial_lines.keys().copied().collect();
    items.push(json!(["id", "in", lines]));
    let rows = env
        .records(MOVE_LINE)?
        .search(cx.tx(), &domain(items)?)
        .await?
        .read_rows(
            cx.tx(),
            &["id", "product_id", "quantity_product_uom", "quantity"],
            Load::Raw,
        )
        .await?;
    for row in rows.iter().map(Value::Row) {
        let matched = card
            .serial_lines
            .get(&int_field(&row, "id")?)
            .map_or(0, Vec::len);
        let per = per_serial(
            dec_field(&row, "quantity_product_uom")?,
            dec_field(&row, "quantity")?,
        )?;
        let product = int_field(&row, "product_id")?;
        *out.entry(product).or_insert(Decimal::ZERO) += per * Decimal::from(matched as u64);
    }
    Ok(out)
}

/// The quantity the scope's quants hold now, per product (past the lot filter).
async fn quants_now(
    cx: &mut ReportCx<'_>,
    card: &Card,
    product: Option<i64>,
) -> Result<BTreeMap<i64, Decimal>> {
    let mut items = vec![
        json!(["company_id", "=", card.company]),
        json!(["location_id", "in", card.locations]),
    ];
    items.extend(card.product_items(product));
    if !card.opts.lots.is_empty() {
        items.push(json!(["lot_id", "in", card.opts.lots]));
    }
    let groups = cx
        .env()
        .records("stock.quant")?
        ._read_group(
            cx.tx(),
            ReadGroup::new(domain(items)?)
                .groupby(["product_id"])
                .aggregates(["quantity:sum"]),
        )
        .await?;
    let mut out = BTreeMap::new();
    for row in groups.rows() {
        out.insert(key(row.first())?, num(row.get(1))?);
    }
    Ok(out)
}

/// Opening balance and the quantities of the period, per product (or for `product`).
async fn card_sums(
    cx: &mut ReportCx<'_>,
    card: &Card,
    product: Option<i64>,
) -> Result<BTreeMap<i64, Sums>> {
    let since = Window {
        from: Some(card.from),
        ..Window::default()
    };
    let period = Window {
        from: Some(card.from),
        to: Some(card.to),
        before: None,
    };
    let quants = quants_now(cx, card, product).await?;
    let since_in = totals(cx, card, &since, Direction::In, product).await?;
    let since_out = totals(cx, card, &since, Direction::Out, product).await?;
    let in_ = totals(cx, card, &period, Direction::In, product).await?;
    let out = totals(cx, card, &period, Direction::Out, product).await?;
    let ids: BTreeSet<i64> = [&quants, &since_in, &since_out, &in_, &out]
        .into_iter()
        .flat_map(|m| m.keys().copied())
        .collect();
    let at = |m: &BTreeMap<i64, Decimal>, id: i64| m.get(&id).copied().unwrap_or(Decimal::ZERO);
    Ok(ids
        .into_iter()
        .map(|id| {
            let sums = Sums {
                opening: at(&quants, id) - at(&since_in, id) + at(&since_out, id),
                qty_in: at(&in_, id),
                qty_out: at(&out, id),
            };
            (id, sums)
        })
        .collect())
}

/// A serial row with a location of its own is not supported: the card classifies a serial line by
/// the line's locations.
async fn refuse_serial_locations(cx: &mut ReportCx<'_>, card: &Card) -> Result<()> {
    let items = vec![
        json!(["active", "=", true]),
        json!("|"),
        json!(["location_id", "!=", false]),
        json!(["location_dest_id", "!=", false]),
        json!(["line_id.company_id", "=", card.company]),
        json!(["line_id.done_at", ">=", crate::scope::day(card.from)]),
    ];
    if cx
        .env()
        .records(SERIAL)?
        .search_count(cx.tx(), &domain(items)?, None)
        .await?
        > 0
    {
        return Err(invalid(
            "A serial row with a location of its own is not supported by the Stock Card yet.",
        ));
    }
    Ok(())
}

struct ProductInfo {
    name: String,
    categ: String,
    uom: String,
}

async fn product_info(cx: &mut ReportCx<'_>, ids: &[i64]) -> Result<BTreeMap<i64, ProductInfo>> {
    let env = cx.env().clone();
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = env
        .records("product.product")?
        .browse(ids.iter().copied())?
        .read_rows(
            cx.tx(),
            &["id", "display_name", "categ_id", "uom_id"],
            Load::Raw,
        )
        .await?;
    let mut raw = Vec::new();
    let mut categories = BTreeSet::new();
    let mut uoms = BTreeSet::new();
    for row in rows.iter().map(Value::Row) {
        let categ = opt_int_field(&row, "categ_id")?;
        let uom = opt_int_field(&row, "uom_id")?;
        categories.extend(categ);
        uoms.extend(uom);
        raw.push((
            int_field(&row, "id")?,
            text_field(&row, "display_name")?,
            categ,
            uom,
        ));
    }
    let categ_names = named_in(cx, "product.category", "complete_name", &categories).await?;
    let uom_names = named_in(cx, "uom.uom", "name", &uoms).await?;
    Ok(raw
        .into_iter()
        .map(|(id, name, categ, uom)| {
            (
                id,
                ProductInfo {
                    name: if name.is_empty() {
                        format!("Product #{id}")
                    } else {
                        name
                    },
                    categ: categ
                        .and_then(|c| categ_names.get(&c).cloned())
                        .unwrap_or_default(),
                    uom: uom
                        .and_then(|u| uom_names.get(&u).cloned())
                        .unwrap_or_default(),
                },
            )
        })
        .collect())
}

/// `field` of the `model` records `ids`, by id.
async fn named_in(
    cx: &mut ReportCx<'_>,
    model: &str,
    field: &str,
    ids: &BTreeSet<i64>,
) -> Result<BTreeMap<i64, String>> {
    let mut out = BTreeMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let env = cx.env().clone();
    let rows = env
        .records(model)?
        .browse(ids.iter().copied())?
        .read_rows(cx.tx(), &["id", field], Load::Raw)
        .await?;
    for row in rows.iter().map(Value::Row) {
        out.insert(int_field(&row, "id")?, text_field(&row, field)?);
    }
    Ok(out)
}

/// What the cells of one row show.
#[derive(Default)]
struct RowCells<'a> {
    date: Option<Date>,
    reference: &'a str,
    origin: &'a str,
    partner: &'a str,
    lot: &'a str,
    from: &'a str,
    to: &'a str,
    opening: Option<Decimal>,
    qty_in: Option<Decimal>,
    qty_out: Option<Decimal>,
    balance: Option<Decimal>,
    uom: &'a str,
    values: Option<ValueCells>,
}

#[derive(Default, Clone, Copy)]
struct ValueCells {
    unit_cost: Option<Decimal>,
    value_in: Option<Decimal>,
    value_out: Option<Decimal>,
    balance_value: Option<Decimal>,
}

struct CellCx {
    digits: u32,
    currency: i64,
    currency_scale: u32,
}

fn text_cell(text: &str) -> ReportCell {
    if text.is_empty() {
        ReportCell::empty()
    } else {
        ReportCell::text(text)
    }
}

fn build_cells(report: &ReportDef, ctx: &CellCx, row: &RowCells<'_>) -> Result<Vec<ReportCell>> {
    let qty = |value| ReportCell::number(CellKind::Decimal, value, ctx.digits);
    let money = |value| ReportCell::monetary(value, ctx.currency_scale, Some(ctx.currency));
    let values = row.values.unwrap_or_default();
    report
        .columns
        .iter()
        .map(|col| {
            let cell = match col.label.as_str() {
                "date" => row.date.map_or_else(ReportCell::empty, ReportCell::date),
                "reference" => text_cell(row.reference),
                "origin" => text_cell(row.origin),
                "partner" => text_cell(row.partner),
                "lot" => text_cell(row.lot),
                "from" => text_cell(row.from),
                "to" => text_cell(row.to),
                "opening" => qty(row.opening),
                "qty_in" => qty(row.qty_in),
                "qty_out" => qty(row.qty_out),
                "balance" => qty(row.balance),
                "uom" => text_cell(row.uom),
                "unit_cost" => ReportCell::number(
                    CellKind::Decimal,
                    values.unit_cost,
                    ctx.currency_scale.max(4),
                ),
                "value_in" => money(values.value_in),
                "value_out" => money(values.value_out),
                "balance_value" => money(values.balance_value),
                other => {
                    return Err(invalid(format!("The Stock Card has no column {other}.")));
                }
            };
            Ok(if col.blank_if_zero {
                cell.blank_if_zero()
            } else {
                cell
            })
        })
        .collect()
}

/// The value cells of a row that moved `quantity` (signed) and changed the worth by `delta`.
fn move_value_cells(quantity: Decimal, delta: Decimal, balance: Decimal, scale: u32) -> ValueCells {
    let unit_cost = delta
        .abs()
        .checked_div(quantity.abs())
        .map(|cost| cost.round_dp(scale.max(4)));
    ValueCells {
        unit_cost,
        value_in: (quantity > Decimal::ZERO).then_some(delta),
        value_out: (quantity < Decimal::ZERO).then_some(-delta),
        balance_value: Some(balance),
    }
}

#[derive(Clone, Copy)]
enum Located {
    Product(i64),
    Opening,
    Closing,
    Line(i64, i64),
    Serial(i64, i64),
    Revaluation,
}

fn locate(report: &ReportDef, id: &LineId) -> Result<Located> {
    if id.report() != report.id {
        return Err(invalid("This line is not part of this Stock Card."));
    }
    let segs = id.segments();
    let bad = || invalid("This is not a Stock Card line.");
    let positive = |text: &str| -> Result<i64> {
        match text.parse::<i64>() {
            Ok(n) if n > 0 => Ok(n),
            _ => Err(bad()),
        }
    };
    let Some(product_seg) = segs.get(1) else {
        return Err(bad());
    };
    if !matches!(product_seg.kind(), SegmentKind::Group(f) if f == "product_id")
        || product_seg.model() != "product.product"
    {
        return Err(bad());
    }
    let product = positive(product_seg.value())?;
    if segs.len() == 2 {
        return Ok(Located::Product(product));
    }
    if segs.len() != 3 {
        return Err(bad());
    }
    let child = &segs[2];
    match child.kind() {
        SegmentKind::Line(code) if code == "OPENING" => Ok(Located::Opening),
        SegmentKind::Line(code) if code == "CLOSING" => Ok(Located::Closing),
        SegmentKind::Group(f) if f == "id" && child.model() == MOVE_LINE => {
            Ok(Located::Line(product, positive(child.value())?))
        }
        SegmentKind::Group(f) if f == "id" && child.model() == SERIAL => {
            Ok(Located::Serial(product, positive(child.value())?))
        }
        SegmentKind::Group(f) if f == "reval" && child.model() == REVALUATION => {
            Ok(Located::Revaluation)
        }
        _ => Err(bad()),
    }
}

/// The value hook's session for this call, when the report shows value columns to the caller.
async fn open_values(
    cx: &mut ReportCx<'_>,
    report: &ReportDef,
    card: &Card,
) -> Result<Option<Box<dyn ValueSession>>> {
    if !report
        .columns
        .iter()
        .any(|c| VALUE_LABELS.contains(&c.label.as_str()))
    {
        return Ok(None);
    }
    let Some(hook) = values::find(cx.env())? else {
        return Err(Error::internal(
            "The Stock Card has value columns but no installed addon provides values.",
        ));
    };
    let scope = ValueScope {
        company: card.company,
        currency: card.currency,
        currency_scale: card.currency_scale,
        whole_company: card.opts.whole_company(),
        locations: card.locations.clone(),
        from: card.from,
        to: card.to,
        lots: card.opts.lots.clone(),
    };
    hook.session(cx, &scope).await
}

fn cell_cx(card: &Card) -> CellCx {
    CellCx {
        digits: card.digits,
        currency: card.currency,
        currency_scale: card.currency_scale,
    }
}

async fn top_lines(
    cx: &mut ReportCx<'_>,
    report: &ReportDef,
    options: &Options,
) -> Result<Expansion> {
    let card = resolve(cx, options).await?;
    refuse_serial_locations(cx, &card).await?;
    let mut sums = card_sums(cx, &card, None).await?;
    sums.retain(|_, s| !s.opening.is_zero() || !s.qty_in.is_zero() || !s.qty_out.is_zero());
    if card.opts.show_no_moves {
        let extra = match &card.products {
            Some(ids) => ids.clone(),
            None => {
                let limit = cx.bounds().max_screen_lines as u64 + 1;
                cx.env()
                    .records("product.product")?
                    .search_with(
                        cx.tx(),
                        &domain(vec![json!(["product_tmpl_id.is_storable", "=", true])])?,
                        &SearchOptions::new().limit(limit),
                    )
                    .await?
                    .ids()
            }
        };
        for id in extra {
            sums.entry(id).or_default();
        }
    }
    if sums.len() > cx.bounds().max_screen_lines {
        return Err(invalid(format!(
            "The Stock Card lists more than {} products; narrow the options (setting {SCREEN_SETTING}).",
            cx.bounds().max_screen_lines
        )));
    }
    let ids: Vec<i64> = sums.keys().copied().collect();
    let info = product_info(cx, &ids).await?;
    let session = open_values(cx, report, &card).await?;
    let flows = match &session {
        Some(_) if !card.opts.whole_company() => {
            let mut flows = BTreeMap::new();
            for (pid, s) in &sums {
                flows.insert(*pid, scope_flow(cx, &card, *pid, s).await?);
            }
            flows
        }
        _ => BTreeMap::new(),
    };
    let product_values = match &session {
        Some(session) => session.products(cx, &ids, &flows).await?,
        None => BTreeMap::new(),
    };

    let mut ordered: Vec<i64> = ids;
    ordered.sort_by(|a, b| {
        let (x, y) = (info.get(a), info.get(b));
        let key = |p: Option<&ProductInfo>| {
            p.map(|p| (p.categ.to_lowercase(), p.name.to_lowercase()))
                .unwrap_or_default()
        };
        key(x).cmp(&key(y)).then_with(|| a.cmp(b))
    });

    let ctx = cell_cx(&card);
    let root = LineId::root(report.id);
    let mut lines = Vec::with_capacity(ordered.len());
    for pid in ordered {
        let s = sums.get(&pid).copied().unwrap_or_default();
        let pv = product_values.get(&pid).copied().unwrap_or_default();
        let closing = s.closing();
        let values = session.as_ref().map(|_| ValueCells {
            unit_cost: pv
                .closing
                .checked_div(closing)
                .map(|c| c.round_dp(card.currency_scale.max(4))),
            value_in: Some(pv.value_in),
            value_out: Some(pv.value_out),
            balance_value: Some(pv.closing),
        });
        let name = info
            .get(&pid)
            .map_or_else(|| format!("Product #{pid}"), |p| p.name.clone());
        let uom = info.get(&pid).map_or("", |p| p.uom.as_str());
        let mut line = Line::new(
            root.child(Segment::group(
                "product_id",
                "product.product",
                &pid.to_string(),
            )),
            name,
            LineKind::Group,
            build_cells(
                report,
                &ctx,
                &RowCells {
                    opening: Some(s.opening),
                    qty_in: Some(s.qty_in),
                    qty_out: Some(s.qty_out),
                    balance: Some(closing),
                    uom,
                    values,
                    ..RowCells::default()
                },
            )?,
        );
        line.unfoldable = true;
        line.unfolded = options.unfold_all || options.unfolded.contains(&line.id);
        lines.push(line);
    }
    Ok(Expansion::new(lines))
}

/// One displayed move row.
struct Row {
    segment: Segment,
    at: DateTime,
    date: Date,
    reference: String,
    origin: String,
    partner: String,
    lot: String,
    from: String,
    to: String,
    quantity: Decimal,
    line_id: i64,
    move_id: i64,
    picking: bool,
}

/// A row of the page in card order: moves and revaluations of one product, by time.
#[derive(Debug, PartialEq, Eq)]
enum Item {
    Move(usize),
    Revaluation(usize),
}

/// Merge the moves (by `(time, line id)`) and the revaluations (by `(time, key)`); at one instant
/// the moves come first.
fn merge(moves: &[(DateTime, i64)], revaluations: &[(DateTime, i64)]) -> Vec<Item> {
    let mut out = Vec::with_capacity(moves.len() + revaluations.len());
    let (mut m, mut r) = (0, 0);
    while m < moves.len() || r < revaluations.len() {
        let take_move = match (moves.get(m), revaluations.get(r)) {
            (Some(mv), Some(rv)) => mv.0 <= rv.0,
            (Some(_), None) => true,
            _ => false,
        };
        if take_move {
            out.push(Item::Move(m));
            m += 1;
        } else {
            out.push(Item::Revaluation(r));
            r += 1;
        }
    }
    out
}

/// The quantities of one product in a scope that is not the whole company: opening, closing and every
/// done line of the period that crosses the scope. For a hook that values the scope by quantity.
async fn scope_flow(cx: &mut ReportCx<'_>, card: &Card, product: i64, sums: &Sums) -> Result<Flow> {
    if !card.opts.lots.is_empty() {
        return Err(invalid(
            "The Stock Card values a warehouse or location without a lot filter only.",
        ));
    }
    let period = Window {
        from: Some(card.from),
        to: Some(card.to),
        before: None,
    };
    let bound = cx.bounds().max_filter_source_rows;
    let env = cx.env().clone();
    let found = env
        .records(MOVE_LINE)?
        .search_with(
            cx.tx(),
            &domain(card.card_lines(Some(product), &period))?,
            &SearchOptions::new()
                .order("done_at, id")
                .limit(bound as u64 + 1),
        )
        .await?;
    if found.ids().len() > bound {
        return Err(invalid(format!(
            "Too many move lines to value the scope ({BOUND_SETTING})."
        )));
    }
    let rows = found
        .read_rows(
            cx.tx(),
            &[
                "id",
                "move_id",
                "quantity_product_uom",
                "location_id",
                "location_dest_id",
                "done_at",
            ],
            Load::Raw,
        )
        .await?;
    let mut moves = Vec::new();
    for row in rows.iter().map(Value::Row) {
        let direction = classify(
            card.location_set.contains(&int_field(&row, "location_id")?),
            card.location_set
                .contains(&int_field(&row, "location_dest_id")?),
        )
        .ok_or_else(|| Error::internal("A Stock Card line does not cross the scope."))?;
        let q = dec_field(&row, "quantity_product_uom")?;
        moves.push(MoveRef {
            line_id: int_field(&row, "id")?,
            move_id: int_field(&row, "move_id")?,
            lot_id: None,
            at: datetime_field(&row, "done_at")?,
            quantity: if direction == Direction::In { q } else { -q },
        });
    }
    Ok(Flow {
        opening: sums.opening,
        closing: sums.closing(),
        moves,
    })
}

async fn expand_product(
    cx: &mut ReportCx<'_>,
    report: &ReportDef,
    options: &Options,
    id: &LineId,
    page: ExpandPage,
) -> Result<Expansion> {
    let Located::Product(pid) = locate(report, id)? else {
        return Err(invalid("This Stock Card line has no children."));
    };
    let end = page
        .offset
        .checked_add(page.limit)
        .filter(|end| *end <= cx.bounds().max_screen_lines as u64)
        .ok_or_else(|| {
            invalid(format!(
                "Stock Card paging exceeds {SCREEN_SETTING}; narrow the scope."
            ))
        })?;
    let card = resolve(cx, options).await?;
    refuse_serial_locations(cx, &card).await?;
    let env = cx.env().clone();
    let ctx = cell_cx(&card);
    let sums = card_sums(cx, &card, Some(pid))
        .await?
        .remove(&pid)
        .unwrap_or_default();
    let info = product_info(cx, &[pid]).await?;
    let uom = info.get(&pid).map_or("", |p| p.uom.as_str()).to_owned();
    let session = open_values(cx, report, &card).await?;
    let flows = match &session {
        Some(_) if !card.opts.whole_company() => {
            BTreeMap::from([(pid, scope_flow(cx, &card, pid, &sums).await?)])
        }
        _ => BTreeMap::new(),
    };
    let pv = match &session {
        Some(session) => session
            .products(cx, &[pid], &flows)
            .await?
            .remove(&pid)
            .unwrap_or_default(),
        None => ProductValue::default(),
    };

    let period = Window {
        from: Some(card.from),
        to: Some(card.to),
        before: None,
    };
    let page_domain = domain(card.card_lines(Some(pid), &period))?;
    let lines = env.records(MOVE_LINE)?;
    let count = lines.search_count(cx.tx(), &page_domain, None).await?;
    let found = lines
        .search_with(
            cx.tx(),
            &page_domain,
            &SearchOptions::new()
                .order("done_at, id")
                .offset(page.offset)
                .limit(page.limit + 1),
        )
        .await?;
    let line_rows = found
        .read_rows(
            cx.tx(),
            &[
                "id",
                "move_id",
                "picking_id",
                "quantity_product_uom",
                "quantity",
                "lot_id",
                "location_id",
                "location_dest_id",
                "done_at",
                "child_mode",
            ],
            Load::Raw,
        )
        .await?;
    let mut raw: Vec<Value> = line_rows.iter().map(Value::Row).collect();
    let has_more = raw.len() as u64 > page.limit;
    let boundary = if has_more {
        let extra = raw.pop().ok_or_else(|| Error::internal("empty page"))?;
        Some((datetime_field(&extra, "done_at")?, int_field(&extra, "id")?))
    } else {
        None
    };

    // names of the pickings, moves, lots and locations of the page
    let mut pickings = BTreeSet::new();
    let mut moves = BTreeSet::new();
    let mut lot_ids = BTreeSet::new();
    let mut location_ids = BTreeSet::new();
    let mut serial_lines = Vec::new();
    for row in &raw {
        pickings.extend(opt_int_field(row, "picking_id")?);
        moves.insert(int_field(row, "move_id")?);
        lot_ids.extend(opt_int_field(row, "lot_id")?);
        location_ids.insert(int_field(row, "location_id")?);
        location_ids.insert(int_field(row, "location_dest_id")?);
        if bool_field(row, "child_mode")? {
            serial_lines.push(int_field(row, "id")?);
        }
    }
    let mut children: BTreeMap<i64, Vec<(i64, Option<i64>)>> = BTreeMap::new();
    if !serial_lines.is_empty() {
        let mut items = vec![
            json!(["line_id", "in", serial_lines]),
            json!(["active", "=", true]),
        ];
        if !card.opts.lots.is_empty() {
            items.push(json!(["lot_id", "in", card.opts.lots]));
        }
        let rows = env
            .records(SERIAL)?
            .search_with(
                cx.tx(),
                &domain(items)?,
                &SearchOptions::new().order("line_id, id"),
            )
            .await?
            .read_rows(cx.tx(), &["id", "line_id", "lot_id"], Load::Raw)
            .await?;
        for row in rows.iter().map(Value::Row) {
            let lot = opt_int_field(&row, "lot_id")?;
            lot_ids.extend(lot);
            children
                .entry(int_field(&row, "line_id")?)
                .or_default()
                .push((int_field(&row, "id")?, lot));
        }
    }
    let picking_rows = match pickings.is_empty() {
        true => BTreeMap::new(),
        false => {
            let rows = env
                .records("stock.picking")?
                .browse(pickings.iter().copied())?
                .read_rows(cx.tx(), &["id", "name", "origin", "partner_id"], Load::Raw)
                .await?;
            let mut out = BTreeMap::new();
            for row in rows.iter().map(Value::Row) {
                out.insert(
                    int_field(&row, "id")?,
                    (
                        text_field(&row, "name")?,
                        text_field(&row, "origin")?,
                        opt_int_field(&row, "partner_id")?,
                    ),
                );
            }
            out
        }
    };
    let partner_ids: BTreeSet<i64> = picking_rows.values().filter_map(|p| p.2).collect();
    let partner_names = named_in(cx, "res.partner", "display_name", &partner_ids).await?;
    let lot_names = named_in(cx, "stock.lot", "name", &lot_ids).await?;
    let location_names = named_in(cx, "stock.location", "complete_name", &location_ids).await?;
    let move_rows = match moves.is_empty() {
        true => BTreeMap::new(),
        false => {
            let rows = env
                .records("stock.move")?
                .browse(moves.iter().copied())?
                .read_rows(cx.tx(), &["id", "origin", "reference"], Load::Raw)
                .await?;
            let mut out = BTreeMap::new();
            for row in rows.iter().map(Value::Row) {
                out.insert(
                    int_field(&row, "id")?,
                    (text_field(&row, "origin")?, text_field(&row, "reference")?),
                );
            }
            out
        }
    };

    let mut rows: Vec<Row> = Vec::new();
    for row in &raw {
        let line_id = int_field(row, "id")?;
        let move_id = int_field(row, "move_id")?;
        let source = int_field(row, "location_id")?;
        let dest = int_field(row, "location_dest_id")?;
        let direction = classify(
            card.location_set.contains(&source),
            card.location_set.contains(&dest),
        )
        .ok_or_else(|| Error::internal("A Stock Card line does not cross the scope."))?;
        let sign = match direction {
            Direction::In => Decimal::ONE,
            Direction::Out => -Decimal::ONE,
        };
        let total = dec_field(row, "quantity_product_uom")?;
        let at = datetime_field(row, "done_at")?;
        let picking = opt_int_field(row, "picking_id")?;
        let (p_name, p_origin, partner) = picking
            .and_then(|p| picking_rows.get(&p).cloned())
            .unwrap_or_default();
        let (m_origin, m_reference) = move_rows.get(&move_id).cloned().unwrap_or_default();
        let reference = if p_name.is_empty() {
            m_reference
        } else {
            p_name
        };
        let origin = if p_origin.is_empty() {
            m_origin
        } else {
            p_origin
        };
        let partner_name = partner
            .and_then(|p| partner_names.get(&p).cloned())
            .unwrap_or_default();
        let common = |segment: Segment, lot: Option<i64>, quantity: Decimal| Row {
            segment,
            at,
            date: card.local_date(at).unwrap_or(card.from),
            reference: reference.clone(),
            origin: origin.clone(),
            partner: partner_name.clone(),
            lot: lot
                .and_then(|l| lot_names.get(&l).cloned())
                .unwrap_or_default(),
            from: location_names.get(&source).cloned().unwrap_or_default(),
            to: location_names.get(&dest).cloned().unwrap_or_default(),
            quantity: sign * quantity,
            line_id,
            move_id,
            picking: picking.is_some(),
        };
        if bool_field(row, "child_mode")? {
            let own = children.get(&line_id).map(Vec::as_slice).unwrap_or(&[]);
            let per = per_serial(total, dec_field(row, "quantity")?)?;
            for (child, lot) in own {
                rows.push(common(
                    Segment::group("id", SERIAL, &child.to_string()),
                    *lot,
                    per,
                ));
            }
        } else {
            rows.push(common(
                Segment::group("id", MOVE_LINE, &line_id.to_string()),
                opt_int_field(row, "lot_id")?,
                total,
            ));
        }
    }
    // the date column shows the caller's calendar day
    for row in &mut rows {
        row.date = card.local_date(row.at)?;
    }

    // balances: the page starts from the opening plus the lines before its first line
    let first_key = match raw.first() {
        Some(first) => Some((datetime_field(first, "done_at")?, int_field(first, "id")?)),
        None => None,
    };
    let mut qty_balance = sums.opening;
    if page.offset > 0 {
        let first = first_key.ok_or_else(|| invalid("This page of the Stock Card is empty."))?;
        let before = Window {
            from: Some(card.from),
            before: Some(first),
            to: None,
        };
        let net_in = totals(cx, &card, &before, Direction::In, Some(pid)).await?;
        let net_out = totals(cx, &card, &before, Direction::Out, Some(pid)).await?;
        qty_balance += net_in.get(&pid).copied().unwrap_or(Decimal::ZERO)
            - net_out.get(&pid).copied().unwrap_or(Decimal::ZERO);
    }

    let mut value_page = None;
    if let Some(session) = &session {
        let refs = |rows: &[Row]| -> Vec<MoveRef> {
            rows.iter()
                .map(|r| MoveRef {
                    line_id: r.line_id,
                    move_id: r.move_id,
                    lot_id: None,
                    at: r.at,
                    quantity: r.quantity,
                })
                .collect()
        };
        let tie_bound = cx.bounds().max_filter_source_rows;
        let ties = match first_key {
            Some((at, line)) if page.offset > 0 => {
                let mut items = card.card_lines(Some(pid), &period);
                items.push(json!(["done_at", "=", crate::scope::stamp(at)]));
                items.push(json!(["id", "<", line]));
                let tie_rows = env
                    .records(MOVE_LINE)?
                    .search_with(
                        cx.tx(),
                        &domain(items)?,
                        &SearchOptions::new().order("id").limit(tie_bound as u64 + 1),
                    )
                    .await?;
                if tie_rows.ids().len() > tie_bound {
                    return Err(invalid(format!(
                        "Too many move lines share one instant ({BOUND_SETTING})."
                    )));
                }
                let tie_rows = tie_rows
                    .read_rows(
                        cx.tx(),
                        &[
                            "id",
                            "move_id",
                            "quantity_product_uom",
                            "location_id",
                            "location_dest_id",
                            "lot_id",
                        ],
                        Load::Raw,
                    )
                    .await?;
                let mut out = Vec::new();
                for row in tie_rows.iter().map(Value::Row) {
                    let direction = classify(
                        card.location_set.contains(&int_field(&row, "location_id")?),
                        card.location_set
                            .contains(&int_field(&row, "location_dest_id")?),
                    )
                    .ok_or_else(|| {
                        Error::internal("A Stock Card line does not cross the scope.")
                    })?;
                    let q = dec_field(&row, "quantity_product_uom")?;
                    out.push(MoveRef {
                        line_id: int_field(&row, "id")?,
                        move_id: int_field(&row, "move_id")?,
                        lot_id: opt_int_field(&row, "lot_id")?,
                        at,
                        quantity: if direction == Direction::In { q } else { -q },
                    });
                }
                out
            }
            _ => Vec::new(),
        };
        let request = PageRequest {
            quantity_before: qty_balance,
            moves: refs(&rows),
            ties_before: ties,
            window_start: if page.offset == 0 { None } else { first_key },
            window_end: boundary,
        };
        value_page = Some(session.page(cx, pid, &request).await?);
        if let Some(v) = &value_page
            && v.moves.len() != rows.len()
        {
            return Err(Error::internal(
                "The Stock Card values do not answer every row of the page.",
            ));
        }
    }

    let revaluations: Vec<Revaluation> = value_page
        .as_ref()
        .map(|v| v.revaluations.clone())
        .unwrap_or_default();
    let order = merge(
        &rows.iter().map(|r| (r.at, r.line_id)).collect::<Vec<_>>(),
        &revaluations
            .iter()
            .map(|r| (r.at, r.key))
            .collect::<Vec<_>>(),
    );
    if order.len() as u64 > cx.bounds().max_screen_lines as u64 {
        return Err(invalid(format!(
            "A page of the Stock Card exceeds {SCREEN_SETTING}; narrow the scope."
        )));
    }

    let mut out = Vec::new();
    let mut value_balance = value_page.as_ref().map(|v| v.before);
    if page.offset == 0 {
        let opening_value = session.as_ref().map(|_| pv.opening);
        out.push(Line::new(
            id.child(Segment::line("OPENING")),
            format!("Opening Balance (time zone {})", card.tz),
            LineKind::Section,
            build_cells(
                report,
                &ctx,
                &RowCells {
                    balance: Some(sums.opening),
                    uom: &uom,
                    values: opening_value.map(|v| ValueCells {
                        balance_value: Some(v),
                        ..ValueCells::default()
                    }),
                    ..RowCells::default()
                },
            )?,
        ));
    }
    for item in order {
        match item {
            Item::Move(i) => {
                let r = &rows[i];
                qty_balance += r.quantity;
                let values = match (&value_page, value_balance.as_mut()) {
                    (Some(v), Some(balance)) => {
                        let delta = v.moves[i];
                        *balance += delta;
                        Some(move_value_cells(
                            r.quantity,
                            delta,
                            *balance,
                            card.currency_scale,
                        ))
                    }
                    _ => None,
                };
                let mut line = Line::new(
                    id.child(r.segment.clone()),
                    r.reference.clone(),
                    LineKind::Detail,
                    build_cells(
                        report,
                        &ctx,
                        &RowCells {
                            date: Some(r.date),
                            reference: &r.reference,
                            origin: &r.origin,
                            partner: &r.partner,
                            lot: &r.lot,
                            from: &r.from,
                            to: &r.to,
                            qty_in: (r.quantity > Decimal::ZERO).then_some(r.quantity),
                            qty_out: (r.quantity < Decimal::ZERO).then_some(-r.quantity),
                            balance: Some(qty_balance),
                            uom: &uom,
                            values,
                            ..RowCells::default()
                        },
                    )?,
                );
                line.caret = if r.picking {
                    vec!["open", "picking"]
                } else {
                    vec!["open"]
                };
                out.push(line);
            }
            Item::Revaluation(i) => {
                let r = &revaluations[i];
                let Some(balance) = value_balance.as_mut() else {
                    return Err(Error::internal("A revaluation without values."));
                };
                *balance += r.delta;
                out.push(Line::new(
                    id.child(Segment::group("reval", REVALUATION, &r.key.to_string())),
                    r.label.clone(),
                    LineKind::Detail,
                    build_cells(
                        report,
                        &ctx,
                        &RowCells {
                            date: Some(card.local_date(r.at)?),
                            reference: &r.label,
                            balance: Some(qty_balance),
                            uom: &uom,
                            values: Some(ValueCells {
                                balance_value: Some(*balance),
                                ..ValueCells::default()
                            }),
                            ..RowCells::default()
                        },
                    )?,
                ));
            }
        }
    }
    if has_more {
        let mut more = Line::new(
            id.child(Segment::more()),
            "",
            LineKind::More,
            build_cells(report, &ctx, &RowCells::default())?,
        );
        more.remaining = Some(count - end);
        more.next_offset = Some(end);
        out.push(more);
    } else {
        out.push(Line::new(
            id.child(Segment::line("CLOSING")),
            "Closing Balance",
            LineKind::Section,
            build_cells(
                report,
                &ctx,
                &RowCells {
                    balance: Some(sums.closing()),
                    uom: &uom,
                    values: session.as_ref().map(|_| ValueCells {
                        balance_value: Some(pv.closing),
                        ..ValueCells::default()
                    }),
                    ..RowCells::default()
                },
            )?,
        ));
    }
    Ok(Expansion::new(out))
}

fn form_action(name: &str, model: &str, id: i64) -> Json {
    json!({
        "type": "ir.actions.act_window",
        "name": name,
        "res_model": model,
        "res_id": id,
        "target": "current",
        "views": [[false, "form"]],
    })
}

async fn drill_line(
    cx: &mut ReportCx<'_>,
    report: &ReportDef,
    options: &Options,
    id: &LineId,
    target: &DrillTarget,
) -> Result<Json> {
    let located = locate(report, id)?;
    let DrillTarget::Item(item) = target else {
        return Err(invalid("This Stock Card cell has nothing to open."));
    };
    if item != "open" && item != "picking" {
        return Err(invalid("This Stock Card action is not supported."));
    }
    let (pid, line_id, via_serial) = match located {
        Located::Line(pid, line) => (pid, line, None),
        Located::Serial(pid, child) => (pid, 0, Some(child)),
        _ => return Err(invalid("This Stock Card line has nothing to open.")),
    };
    let card = resolve(cx, options).await?;
    let env = cx.env().clone();
    let line_id = match via_serial {
        Some(child) => {
            let rows = env
                .records(SERIAL)?
                .search(
                    cx.tx(),
                    &domain(vec![
                        json!(["id", "=", child]),
                        json!(["active", "=", true]),
                    ])?,
                )
                .await?
                .read_rows(cx.tx(), &["line_id"], Load::Raw)
                .await?;
            let row = rows.iter().next().map(Value::Row).ok_or_else(|| {
                invalid("This serial row is not visible in the Stock Card scope.")
            })?;
            int_field(&row, "line_id")?
        }
        None => line_id,
    };
    let period = Window {
        from: Some(card.from),
        to: Some(card.to),
        before: None,
    };
    let mut items = card.card_lines(Some(pid), &period);
    items.push(json!(["id", "=", line_id]));
    let rows = env
        .records(MOVE_LINE)?
        .search_with(cx.tx(), &domain(items)?, &SearchOptions::new().limit(1))
        .await?
        .read_rows(cx.tx(), &["move_id", "picking_id"], Load::Raw)
        .await?;
    let row = rows
        .iter()
        .next()
        .map(Value::Row)
        .ok_or_else(|| invalid("This move line is not in the Stock Card scope."))?;
    if item == "picking" {
        let picking = opt_int_field(&row, "picking_id")?
            .ok_or_else(|| invalid("This move line has no transfer."))?;
        Ok(form_action("Transfer", "stock.picking", picking))
    } else {
        Ok(form_action(
            "Stock Move",
            "stock.move",
            int_field(&row, "move_id")?,
        ))
    }
}

impl ReportProvider for StockCard {
    fn spec(&self) -> &ProviderSpec {
        &SPEC
    }
    fn init_options<'a>(
        &'a self,
        _cx: &'a mut ReportCx<'_>,
        _report: &'a ReportDef,
        options: &'a mut Options,
        _strict: bool,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            options.provider = CardOptions::parse(&options.provider)?.to_map();
            Ok(())
        })
    }
    fn lines<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        options: &'a Options,
    ) -> BoxFuture<'a, Result<Expansion>> {
        Box::pin(top_lines(cx, report, options))
    }
    fn expand<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        options: &'a Options,
        line: &'a LineId,
        page: ExpandPage,
    ) -> BoxFuture<'a, Result<Expansion>> {
        Box::pin(expand_product(cx, report, options, line, page))
    }
    fn drill<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        options: &'a Options,
        line: &'a LineId,
        target: &'a DrillTarget,
    ) -> BoxFuture<'a, Result<Json>> {
        Box::pin(drill_line(cx, report, options, line, target))
    }
}

erp_addon_reporting::provider_declarations!(StockCard);

#[cfg(test)]
mod tests {
    use super::*;

    fn at(day: u32, hour: u32, id: i64) -> (DateTime, i64) {
        let date = Date::from_ymd(2026, 11, day).unwrap();
        (DateTime::from_parts(date, hour, 0, 0, 0).unwrap(), id)
    }

    #[test]
    fn closing_is_opening_plus_in_minus_out() {
        let s = Sums {
            opening: Decimal::from(120),
            qty_in: Decimal::from(50),
            qty_out: Decimal::from(30),
        };
        assert_eq!(s.closing(), Decimal::from(140));
        assert_eq!(Sums::default().closing(), Decimal::ZERO);
    }

    #[test]
    fn a_running_balance_follows_the_rows_in_order() {
        let mut balance = Decimal::from(120);
        let mut seen = Vec::new();
        for delta in [50, -30, -20] {
            balance += Decimal::from(delta);
            seen.push(balance);
        }
        assert_eq!(
            seen,
            [Decimal::from(170), Decimal::from(140), Decimal::from(120)]
        );
    }

    #[test]
    fn a_serial_line_splits_exactly_or_is_refused() {
        assert_eq!(
            per_serial(Decimal::from(3), Decimal::from(3)).unwrap(),
            Decimal::ONE
        );
        assert_eq!(
            per_serial(Decimal::from(36), Decimal::from(3)).unwrap(),
            Decimal::from(12)
        );
        assert!(per_serial(Decimal::from(1), Decimal::from(3)).is_err());
        assert!(per_serial(Decimal::from(1), Decimal::ZERO).is_err());
    }

    #[test]
    fn revaluations_sort_among_the_moves_by_time() {
        let moves = [at(3, 9, 10), at(5, 9, 11), at(5, 9, 12)];
        let revals = [at(2, 9, 1), at(5, 9, 2), at(9, 9, 3)];
        assert_eq!(
            merge(&moves, &revals),
            [
                Item::Revaluation(0),
                Item::Move(0),
                Item::Move(1),
                Item::Move(2),
                Item::Revaluation(1),
                Item::Revaluation(2),
            ]
        );
        assert!(merge(&[], &[]).is_empty());
    }

    #[test]
    fn a_move_row_shows_its_worth_in_the_right_column() {
        let received =
            move_value_cells(Decimal::from(10), Decimal::from(250), Decimal::from(250), 2);
        assert_eq!(received.value_in, Some(Decimal::from(250)));
        assert_eq!(received.value_out, None);
        assert_eq!(received.unit_cost, Some(Decimal::from(25)));
        let shipped = move_value_cells(
            Decimal::from(-4),
            Decimal::from(-100),
            Decimal::from(150),
            2,
        );
        assert_eq!(shipped.value_in, None);
        assert_eq!(shipped.value_out, Some(Decimal::from(100)));
        assert_eq!(shipped.unit_cost, Some(Decimal::from(25)));
        assert_eq!(
            move_value_cells(Decimal::ZERO, Decimal::ONE, Decimal::ONE, 2).unit_cost,
            None
        );
    }
}
