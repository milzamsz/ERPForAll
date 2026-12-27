// SPDX-License-Identifier: MIT OR Apache-2.0
//! Addon `product_expiry` for ERPForAll: product expiration dates, lot lifecycle dates,
//! expiry alerts and delivery slip settings.

use std::collections::BTreeMap;

use erp_addon_product::ProductTemplate;
use erp_addon_stock::{StockLot, StockMoveLine, StockPicking, automatic_transfer};
use erp_sdk::prelude::*;
use erp_sdk::settings::{ScopeKind, SettingDecl};

erp_sdk::addon!(name = "product_expiry", depends = ["base", "stock"]);

const MICROS_PER_DAY: i64 = 86_400_000_000;
const ADMIN: &str = "base.group_system";
const READ: &[&str] = &["stock.group_stock_manager", ADMIN];

/// Company setting controlling whether lot expiration dates appear on delivery slips.
pub const DISPLAY_EXPIRATION_ON_DELIVERY_SLIP: &str =
    "product_expiry.display_expiration_on_delivery_slip";

fn settings() -> Result<Vec<SettingDecl>> {
    Ok(vec![
        SettingDecl::boolean(
            DISPLAY_EXPIRATION_ON_DELIVERY_SLIP,
            "Display expiration dates on delivery slips",
            ScopeKind::Company,
            false,
        )?
        .app("stock")?
        .block("Traceability")?
        .sequence(60)
        .help("Print expiration dates alongside lot numbers. Enable Tracking details on delivery documents to include the lot lines.")?
        .access(READ, &[ADMIN])?,
    ])
}
erp_sdk::setting_declarations!(settings);

/// Add `days` to a `DateTime`, saturating only within valid microsecond bounds.
pub fn add_days(base: DateTime, days: i32) -> Result<DateTime> {
    let delta = i64::from(days)
        .checked_mul(MICROS_PER_DAY)
        .ok_or_else(|| Error::validation("Expiry day offset exceeds supported date range."))?;
    let micros = base
        .micros()
        .checked_add(delta)
        .ok_or_else(|| Error::validation("Computed expiry date exceeds supported date range."))?;
    Ok(DateTime::from_micros(micros))
}

/// Computed lifecycle dates for a lot or serial number.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExpiryDates {
    /// Date after which the lot is expired.
    pub expiration_date: Option<DateTime>,
    /// Date after which the lot begins to lose quality.
    pub use_date: Option<DateTime>,
    /// Date after which the lot should be removed from stock.
    pub removal_date: Option<DateTime>,
    /// Date on which an expiry alert activates.
    pub alert_date: Option<DateTime>,
}

/// Derive secondary lifecycle dates (`use_date`, `removal_date`, `alert_date`) from an
/// explicit `expiration_date` and product template offsets.
pub fn compute_expiry_dates_from_expiration(
    exp: DateTime,
    use_time: i32,
    removal_time: i32,
    alert_time: i32,
) -> Result<ExpiryDates> {
    let use_date = if use_time > 0 {
        Some(add_days(exp, -use_time)?)
    } else {
        None
    };
    let removal_date = if removal_time > 0 {
        Some(add_days(exp, -removal_time)?)
    } else {
        None
    };
    let alert_date = if alert_time > 0 {
        Some(add_days(exp, -alert_time)?)
    } else {
        None
    };
    Ok(ExpiryDates {
        expiration_date: Some(exp),
        use_date,
        removal_date,
        alert_date,
    })
}

/// Derive lot lifecycle dates from a receipt/creation timestamp and product template durations.
///
/// - `expiration_date` = `base + expiration_time` (days)
/// - `use_date` = `expiration_date - use_time` (days) when `use_time > 0`
/// - `removal_date` = `expiration_date - removal_time` (days) when `removal_time > 0`
/// - `alert_date` = `expiration_date - alert_time` (days) when `alert_time > 0`
pub fn compute_expiry_dates(
    base: DateTime,
    expiration_time: i32,
    use_time: i32,
    removal_time: i32,
    alert_time: i32,
) -> Result<ExpiryDates> {
    if expiration_time <= 0 {
        return Ok(ExpiryDates::default());
    }
    let exp = add_days(base, expiration_time)?;
    compute_expiry_dates_from_expiration(exp, use_time, removal_time, alert_time)
}

#[extend(ProductTemplate, addon = "product_expiry")]
pub struct ProductTemplateExpiry {
    /// Enable expiration date tracking on lots and serial numbers of this product.
    #[field(
        boolean,
        default = false,
        groups = "stock.group_production_lot",
        string = "Expiration Date"
    )]
    pub use_expiration_date: bool,
    /// Days after receipt until the product expires.
    #[field(
        integer,
        default = 0,
        groups = "stock.group_production_lot",
        string = "Expiration Time (Days)"
    )]
    pub expiration_time: i32,
    /// Days before the expiration date after which goods start deteriorating.
    #[field(
        integer,
        default = 0,
        groups = "stock.group_production_lot",
        string = "Best Before Time (Days)"
    )]
    pub use_time: i32,
    /// Days before the expiration date when goods should be removed from stock.
    #[field(
        integer,
        default = 0,
        groups = "stock.group_production_lot",
        string = "Removal Time (Days)"
    )]
    pub removal_time: i32,
    /// Days before the expiration date when an alert should be raised on the lot.
    #[field(
        integer,
        default = 0,
        groups = "stock.group_production_lot",
        string = "Alert Time (Days)"
    )]
    pub alert_time: i32,
}

/// The durations in days of the products that use expiration dates: expiration, best before,
/// removal and alert time.
type Durations = (i32, i32, i32, i32);

async fn durations(tx: &mut Transaction, products: &[i64]) -> Result<BTreeMap<i64, Durations>> {
    let decode = |e| Error::internal(format!("product expiry lookup: {e}"));
    let mut rules = BTreeMap::new();
    for row in tx
        .query(
            "SELECT pp.id::int8, pt.expiration_time, pt.use_time, pt.removal_time, pt.alert_time \
             FROM product_product pp \
             JOIN product_template pt ON pt.id = pp.product_tmpl_id \
             WHERE pp.id = ANY($1) AND pt.use_expiration_date IS TRUE",
            &[&products],
        )
        .await?
    {
        rules.insert(
            row.try_get(0).map_err(decode)?,
            (
                row.try_get(1).map_err(decode)?,
                row.try_get(2).map_err(decode)?,
                row.try_get(3).map_err(decode)?,
                row.try_get(4).map_err(decode)?,
            ),
        );
    }
    Ok(rules)
}

/// The dates that follow from the expiration date of a lot. A date without a duration is only set
/// by hand and is left out.
fn derived_dates(expiration: Option<DateTime>, durations: Durations) -> Result<RawVals> {
    let (_, use_time, removal_time, alert_time) = durations;
    let dates = match expiration {
        Some(date) => {
            compute_expiry_dates_from_expiration(date, use_time, removal_time, alert_time)?
        }
        None => ExpiryDates::default(),
    };
    let mut vals = RawVals::new();
    for (field, days, date) in [
        ("use_date", use_time, dates.use_date),
        ("removal_date", removal_time, dates.removal_date),
        ("alert_date", alert_time, dates.alert_date),
    ] {
        if days > 0 {
            vals.insert(field.into(), date.map_or(Cell::Null, Cell::DateTime));
        }
    }
    Ok(vals)
}

/// The same day on the calendar of the user, who mostly enters a day and not a time.
fn same_day(env: &Env, left: DateTime, right: DateTime) -> Result<bool> {
    Ok(Date::context_today_at(env.tz(), left)? == Date::context_today_at(env.tz(), right)?)
}

async fn require_lot_tracking(env: &Env, tx: &mut Transaction) -> Result<()> {
    if !(env.principal().kind() == erp_sdk::PrincipalKind::System && env.su())
        && !erp_addon_base::feature_gate::group_enabled(tx, "stock.group_production_lot").await?
    {
        return Err(Error::access(
            "Enable Company-wide lot tracking in Inventory settings to use expiration dates.",
        ));
    }
    Ok(())
}

#[methods(ProductTemplate, addon = "product_expiry")]
impl ProductTemplateExpiry {
    #[constrains(
        "use_expiration_date",
        "expiration_time",
        "use_time",
        "removal_time",
        "alert_time"
    )]
    async fn _check_nonnegative_expiry_durations(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let exp_times = this
            .mapped(tx, ProductTemplateExpiry::EXPIRATION_TIME)
            .await?;
        let use_times = this.mapped(tx, ProductTemplateExpiry::USE_TIME).await?;
        let rem_times = this.mapped(tx, ProductTemplateExpiry::REMOVAL_TIME).await?;
        let alert_times = this.mapped(tx, ProductTemplateExpiry::ALERT_TIME).await?;
        if this
            .mapped(tx, ProductTemplateExpiry::USE_EXPIRATION_DATE)
            .await?
            .contains(&true)
            || exp_times
                .iter()
                .chain(&use_times)
                .chain(&rem_times)
                .chain(&alert_times)
                .any(|days| *days > 0)
        {
            require_lot_tracking(this.env(), tx).await?;
        }
        for (((exp_t, use_t), rem_t), alert_t) in exp_times
            .into_iter()
            .zip(use_times)
            .zip(rem_times)
            .zip(alert_times)
        {
            if exp_t < 0 || use_t < 0 || rem_t < 0 || alert_t < 0 {
                return Err(Error::validation(
                    "Product expiration, best-before, removal, and alert durations cannot be negative.",
                ));
            }
        }
        Ok(())
    }
}

#[extend(StockLot, addon = "product_expiry")]
pub struct StockLotExpiry {
    /// Date after which the lot or serial number is expired and should not be shipped.
    #[field(datetime, string = "Expiration Date")]
    pub expiration_date: Option<DateTime>,
    /// Date after which the goods start losing quality.
    #[field(datetime, string = "Best Before Date")]
    pub use_date: Option<DateTime>,
    /// Date after which the goods should be removed from stock.
    #[field(datetime, string = "Removal Date")]
    pub removal_date: Option<DateTime>,
    /// Date on which an expiry alert becomes active for this lot.
    #[field(datetime, string = "Alert Date")]
    pub alert_date: Option<DateTime>,
    /// True once the lot's alert date or expiration date has been reached.
    #[field(
        boolean,
        compute = "_compute_product_expiry_alert",
        string = "Expiration Alert"
    )]
    pub product_expiry_alert: bool,
    /// True once the lot's expiration date is in the past.
    #[field(boolean, compute = "_compute_product_expiry_alert", string = "Expired")]
    pub product_expiry_reminded: bool,
}

#[methods(StockLot, addon = "product_expiry")]
impl StockLotExpiry {
    #[compute(depends = ["alert_date", "expiration_date"])]
    async fn _compute_product_expiry_alert(
        this: &RecordSet<StockLot>,
        tx: &mut Transaction,
        out: &mut Assign<'_, StockLot>,
    ) -> Result<()> {
        let now = DateTime::now();
        let alerts = this.mapped(tx, StockLotExpiry::ALERT_DATE).await?;
        let expiries = this.mapped(tx, StockLotExpiry::EXPIRATION_DATE).await?;
        for (index, (alert_dt, exp_dt)) in alerts.into_iter().zip(expiries).enumerate() {
            let expired = exp_dt.is_some_and(|dt| dt <= now);
            let alerted = expired || alert_dt.is_some_and(|dt| dt <= now);
            out.set(index, StockLotExpiry::PRODUCT_EXPIRY_ALERT, alerted)?;
            out.set(index, StockLotExpiry::PRODUCT_EXPIRY_REMINDED, expired)?;
        }
        Ok(())
    }

    /// Populate missing expiration/best-before/removal/alert dates from the product template
    /// when `use_expiration_date` is enabled.
    #[method(override)]
    async fn create(
        this: &RecordSet<StockLot>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let product_ids: Vec<i64> = vals_list
            .iter()
            .filter_map(|vals| match vals.get("product_id") {
                Some(Cell::Id(id)) => Some(*id),
                Some(Cell::Int(id)) => Some(i64::from(*id)),
                _ => None,
            })
            .collect();
        if !product_ids.is_empty() {
            let rules = durations(tx, &product_ids).await?;
            let now = DateTime::now();
            for vals in &mut vals_list {
                let pid = match vals.get("product_id") {
                    Some(Cell::Id(id)) => Some(*id),
                    Some(Cell::Int(id)) => Some(i64::from(*id)),
                    _ => None,
                };
                if let Some((exp_t, use_t, rem_t, alert_t)) = pid.and_then(|id| rules.get(&id)) {
                    let dates = match vals.get("expiration_date") {
                        Some(Cell::DateTime(explicit_exp)) => compute_expiry_dates_from_expiration(
                            *explicit_exp,
                            *use_t,
                            *rem_t,
                            *alert_t,
                        )?,
                        _ => compute_expiry_dates(now, *exp_t, *use_t, *rem_t, *alert_t)?,
                    };
                    let set_if_missing =
                        |vals: &mut RawVals, key: &'static str, dt: Option<DateTime>| {
                            if let Some(dt) = dt
                                && matches!(vals.get(key), None | Some(Cell::Null))
                            {
                                vals.insert(key.into(), Cell::DateTime(dt));
                            }
                        };
                    set_if_missing(vals, "expiration_date", dates.expiration_date);
                    set_if_missing(vals, "use_date", dates.use_date);
                    set_if_missing(vals, "removal_date", dates.removal_date);
                    set_if_missing(vals, "alert_date", dates.alert_date);
                }
            }
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    /// The best-before, removal and alert dates follow a corrected expiration date, except those
    /// that are given together with it.
    #[method(override)]
    async fn write(
        this: &RecordSet<StockLot>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let expiration = match vals.get("expiration_date") {
            Some(Cell::DateTime(date)) => Some(*date),
            Some(Cell::Null) => None,
            _ => return sup.call(tx, this.as_records(), (vals,)).await,
        };
        let products = this.mapped(tx, StockLot::PRODUCT_ID).await?;
        let dates = this.mapped(tx, StockLotExpiry::EXPIRATION_DATE).await?;
        let mut corrected = BTreeMap::<i64, Vec<i64>>::new();
        for ((lot, product), date) in this.ids().into_iter().zip(products).zip(dates) {
            if date != expiration
                && let Some(product) = product.and_then(|id| id.as_real())
            {
                corrected.entry(product.get()).or_default().push(lot);
            }
        }
        let given: Vec<&str> = ["use_date", "removal_date", "alert_date"]
            .into_iter()
            .filter(|field| vals.contains(field))
            .collect();
        let () = sup.call(tx, this.as_records(), (vals,)).await?;
        if corrected.is_empty() {
            return Ok(());
        }
        let products: Vec<i64> = corrected.keys().copied().collect();
        for (product, rule) in durations(tx, &products).await? {
            let mut derived = derived_dates(expiration, rule)?;
            for field in &given {
                derived.remove(field);
            }
            if let Some(lots) = corrected.remove(&product)
                && !derived.is_empty()
            {
                this.env()
                    .records("stock.lot")?
                    .browse(lots)?
                    .write(tx, derived)
                    .await?;
            }
        }
        Ok(())
    }

    /// The form shows the other dates before the corrected expiration date is saved.
    #[onchange("expiration_date")]
    async fn _onchange_expiration_date(
        this: &RecordSet<StockLot>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        for lot in this.as_records().iter() {
            let product = lot.related(tx, "product_id").await?;
            if product.is_empty() {
                continue;
            }
            let expiration = match lot.cell(tx, "expiration_date").await? {
                Cell::DateTime(date) => Some(date),
                _ => None,
            };
            for rule in durations(tx, &product.ids()).await?.into_values() {
                lot.write_base(tx, derived_dates(expiration, rule)?).await?;
            }
        }
        Ok(OnchangeResult::none())
    }
}

#[extend(StockPicking, addon = "product_expiry")]
struct PickingExpiry {
    /// Documents use the preference of their own company when printed together.
    #[field(
        boolean,
        compute = "_compute_print_expiry",
        string = "Print Lot Expiration"
    )]
    pub print_expiry: bool,
}

#[methods(StockPicking, addon = "product_expiry")]
impl PickingExpiry {
    #[compute(depends = ["company_id"])]
    async fn _compute_print_expiry(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
        out: &mut Assign<'_, StockPicking>,
    ) -> Result<()> {
        use erp_sdk::views::wire::{SettingValue, SettingsScope, WireId};
        let mut flags = BTreeMap::new();
        for (index, company) in this
            .mapped(tx, StockPicking::COMPANY_ID)
            .await?
            .into_iter()
            .enumerate()
        {
            let Some(id) = company.and_then(|id| id.as_real()).map(|id| id.get()) else {
                out.set(index, PickingExpiry::PRINT_EXPIRY, false)?;
                continue;
            };
            let enabled = if let Some(flag) = flags.get(&id) {
                *flag
            } else {
                let wire = u64::try_from(id)
                    .ok()
                    .and_then(|id| WireId::try_from(id).ok())
                    .ok_or_else(|| Error::invariant("Invalid company identity on transfer."))?;
                let result = erp_addon_base::ir_config_setting::read_values(
                    &this.env().sudo(true).with_company(id)?,
                    tx,
                    SettingsScope::Company { company_id: wire },
                    vec![DISPLAY_EXPIRATION_ON_DELIVERY_SLIP.to_owned()],
                )
                .await?;
                let Some(SettingValue::Boolean(flag)) =
                    result.values.first().map(|entry| &entry.value)
                else {
                    return Err(Error::invariant(
                        "The delivery slip expiration setting must be boolean.",
                    ));
                };
                flags.insert(id, *flag);
                *flag
            };
            out.set(index, PickingExpiry::PRINT_EXPIRY, enabled)?;
        }
        Ok(())
    }
}

#[extend(StockMoveLine, addon = "product_expiry")]
pub struct StockMoveLineExpiry {
    /// Expiration date of the lot on this line. A new lot takes this date; the date of an existing
    /// lot is changed on the lot.
    #[field(datetime, string = "Expiration Date")]
    pub expiration_date: Option<DateTime>,
}

#[methods(StockMoveLine, addon = "product_expiry")]
impl StockMoveLineExpiry {
    #[constrains("expiration_date")]
    async fn _check_lot_tracking(
        this: &RecordSet<StockMoveLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        if this
            .mapped(tx, StockMoveLineExpiry::EXPIRATION_DATE)
            .await?
            .iter()
            .any(Option::is_some)
        {
            require_lot_tracking(this.env(), tx).await?;
        }
        Ok(())
    }

    /// A chosen lot shows its own date, a new lot the date that follows from today.
    #[onchange("lot_id", "lot_name")]
    async fn _onchange_lot(
        this: &RecordSet<StockMoveLine>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        for line in this.as_records().iter() {
            let mut lot = line.related(tx, "lot_id").await?;
            let name = match line.cell(tx, "lot_name").await? {
                Cell::Str(name) if !name.trim().is_empty() => Some(name),
                _ => None,
            };
            let product = line.related(tx, "product_id").await?;
            if lot.is_empty()
                && let Some(name) = &name
                && !product.is_empty()
            {
                lot = this
                    .env()
                    .records("stock.lot")?
                    .search(
                        tx,
                        &(Domain::field("product_id")?.eq(product.int()?)
                            & Domain::field("name")?.eq(name.trim())),
                    )
                    .await?;
            }
            let date = if let Some(lot) = lot.iter().next() {
                lot.cell(tx, "expiration_date").await?
            } else if name.is_none() {
                Cell::Null
            } else if let Some((days @ 1.., ..)) =
                durations(tx, &product.ids()).await?.into_values().next()
                && line.cell(tx, "expiration_date").await?.is_null()
            {
                Cell::DateTime(add_days(tx.now().unwrap_or_else(DateTime::now), days)?)
            } else {
                continue;
            };
            line.write_base(tx, RawVals::new().set_cell("expiration_date", date))
                .await?;
        }
        Ok(OnchangeResult::none())
    }

    /// A lot that arrives keeps the date that somebody read from the goods. Another line of the
    /// same new lot may hold it.
    #[method(override)]
    async fn _new_lot_values(
        this: &RecordSet<StockMoveLine>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<RawVals> {
        let line = this.as_records().ensure_one()?.int()?;
        let vals: RawVals = sup.call(tx, this.as_records(), (vals,)).await?;
        let date = tx
            .query(
                "SELECT other.expiration_date FROM stock_move_line line \
                 JOIN stock_move_line other ON other.id=line.id OR (other.picking_id=line.picking_id \
                   AND other.product_id=line.product_id AND trim(other.lot_name)=trim(line.lot_name)) \
                 WHERE line.id=$1 AND other.expiration_date IS NOT NULL \
                 ORDER BY other.id=line.id DESC, other.id LIMIT 1",
                &[&line],
            )
            .await?
            .first()
            .map(|row| row.try_get::<_, DateTime>(0))
            .transpose()
            .map_err(decode)?;
        Ok(match date {
            Some(date) => vals.set_cell("expiration_date", Cell::DateTime(date)),
            None => vals,
        })
    }

    #[method(override)]
    async fn _after_stock_completion(
        this: &RecordSet<StockMoveLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        check_completed_lots(this.as_records(), tx).await?;
        sup.call(tx, this.as_records(), ()).await
    }
}

fn decode(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("The expiration dates of a transfer could not be read.").with_source(e)
}

/// The date on an arriving line is the date of its lot, and no expired lot goes to a customer.
async fn check_completed_lots(lines: &Records, tx: &mut Transaction) -> Result<()> {
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT l.lot_id::int8, l.product_id::int8, l.picking_id::int8, lot.expiration_date, \
                    CASE WHEN src.usage NOT IN ('internal', 'transit') THEN l.expiration_date END, \
                    dst.usage = 'customer' \
             FROM stock_move_line l JOIN stock_lot lot ON lot.id = l.lot_id \
             JOIN stock_location src ON src.id = l.location_id \
             JOIN stock_location dst ON dst.id = l.location_dest_id \
             WHERE l.id = ANY($1) AND (lot.expiration_date IS NOT NULL OR l.expiration_date IS NOT NULL) \
             ORDER BY l.id",
            &[&lines.ids()],
        )
        .await?;
    let env = lines.env();
    let now = tx.now().unwrap_or_else(DateTime::now);
    let mut dated = BTreeMap::<i64, DateTime>::new();
    for row in rows {
        let lot_id: i64 = row.try_get(0).map_err(decode)?;
        let product: i64 = row.try_get(1).map_err(decode)?;
        let picking: Option<i64> = row.try_get(2).map_err(decode)?;
        let mut expiration: Option<DateTime> = row.try_get(3).map_err(decode)?;
        let arrived: Option<DateTime> = row.try_get(4).map_err(decode)?;
        let shipped: bool = row.try_get(5).map_err(decode)?;
        let lot = env.records("stock.lot")?.browse([lot_id])?;
        expiration = expiration.or_else(|| dated.get(&lot_id).copied());
        match (arrived, expiration) {
            (Some(date), None) => {
                lot.write(
                    tx,
                    RawVals::new().set_cell("expiration_date", Cell::DateTime(date)),
                )
                .await?;
                dated.insert(lot_id, date);
                expiration = Some(date);
            }
            (Some(date), Some(own)) if !same_day(env, date, own)? => {
                return Err(Error::user(format!(
                    "{} expires on {}, but a line of this transfer says {}. Enter one date for the lot, or correct the date on the lot first.",
                    lot_label(&lot, tx, product).await?,
                    Date::context_today_at(env.tz(), own)?,
                    Date::context_today_at(env.tz(), date)?,
                )));
            }
            _ => {}
        }
        // The goods of an automatic transfer have already been handed over.
        if shipped
            && let Some(own) = expiration.filter(|date| *date <= now)
            && !picking.is_some_and(|id| automatic_transfer::is_automatic(tx, id))
        {
            return Err(Error::user(format!(
                "{} expired on {}. Choose another lot, scrap this one, or correct the expiration date on the lot.",
                lot_label(&lot, tx, product).await?,
                Date::context_today_at(env.tz(), own)?,
            )));
        }
    }
    Ok(())
}

async fn lot_label(lot: &Records, tx: &mut Transaction, product: i64) -> Result<String> {
    let product = lot.env().records("product.product")?.browse([product])?;
    let mut names = Vec::new();
    for (record, field) in [(lot, "name"), (&product, "display_name")] {
        names.push(match record.cell(tx, field).await? {
            Cell::Str(name) => name.to_string(),
            _ => String::new(),
        });
    }
    Ok(format!("Lot {} of {}", names[0], names[1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_lot_expiry_lifecycle_dates_from_product_durations() {
        // 2026-01-01 00:00:00 UTC in microseconds
        let base = DateTime::from_micros(20_454 * MICROS_PER_DAY);
        let dates = compute_expiry_dates(base, 180, 30, 15, 60).expect("valid dates");
        let exp = dates.expiration_date.expect("expiration_date");
        assert_eq!(exp.micros() - base.micros(), 180 * MICROS_PER_DAY);
        assert_eq!(
            exp.micros() - dates.use_date.expect("use_date").micros(),
            30 * MICROS_PER_DAY
        );
        assert_eq!(
            exp.micros() - dates.removal_date.expect("removal_date").micros(),
            15 * MICROS_PER_DAY
        );
        assert_eq!(
            exp.micros() - dates.alert_date.expect("alert_date").micros(),
            60 * MICROS_PER_DAY
        );
    }

    #[test]
    fn zero_expiration_time_leaves_dates_empty() {
        let base = DateTime::from_micros(20_454 * MICROS_PER_DAY);
        let dates = compute_expiry_dates(base, 0, 10, 5, 5).expect("valid");
        assert_eq!(dates, ExpiryDates::default());
    }
}
