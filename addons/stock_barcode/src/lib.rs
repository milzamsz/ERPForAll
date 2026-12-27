// SPDX-License-Identifier: MIT OR Apache-2.0
//! Addon `stock_barcode` for ERPForAll: interactive barcode scanning sessions for transfers
//! (receipts, deliveries, internal transfers) and physical inventory counts, with GS1-128 AI
//! decoding and combined barcode separator splitting (`stock.barcode_separator`).

use std::collections::BTreeMap;
use std::str::FromStr;

use erp_addon_barcodes_gs1_nomenclature::{
    WeightUnit, gtin_forms, parse_gs1_elements, split_combined_barcode,
};
use erp_addon_base::ir_config_setting::read_values;
use erp_addon_stock::{StockMove, StockPicking};
use erp_sdk::money::{ExactRatio, Increment, RoundingMode};
use erp_sdk::sequence::draw_by_code;
use erp_sdk::views::wire::SettingsScope;
use erp_sdk::{CompanyId, Operation, ValueMap, prelude::*};

erp_sdk::addon!(
    name = "stock_barcode",
    exact_only = true,
    depends = ["base", "product", "barcodes_gs1_nomenclature", "stock"]
);

erp_sdk::sequence_documents!(
    "stock_barcode",
    ("stock.barcode.session", "stock.barcode.session", "name"),
);

mod count;
mod scope;
mod transfer;

use count::{CountScope, validate_tracking};

const SEP_KEY: &str = "stock.barcode_separator";

fn default_now(_ctx: &erp_sdk::DefaultContext) -> Value {
    Value::DateTime(DateTime::now())
}

fn db_err(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Barcode session data could not be read.").with_source(e)
}

/// Decoded scan payload extracted from a raw scanner string (GS1-128, combined separator, or plain).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedScan {
    /// Product lookup key (GTIN, barcode, or SKU/default_code).
    pub product_key: String,
    /// SSCC / explicitly prefixed pallet reference.
    pub package_reference: Option<String>,
    /// Optional lot or serial number parsed from GS1 AI 10/21 or combined barcode token.
    pub lot_name: Option<String>,
    /// Quantity in the encoded unit, or product units if no measure was encoded.
    pub quantity: Decimal,
    /// Physical unit explicitly supplied by the label.
    pub unit: Option<WeightUnit>,
    /// Expiration date printed on the label (GS1 AI 17).
    pub expiration: Option<Date>,
}

/// Parse a raw scanned string using GS1-128 decoding first, falling back to combined separator
/// splitting (`product_key<sep>lot_name[<sep>qty]`) or a plain barcode token.
pub fn decode_scan_input(raw: &str, separator: &str) -> Result<DecodedScan> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::user("Scan or enter a barcode first."));
    }
    // Some scanners omit the AIM prefix and all fields on a GTIN + weight label are fixed.
    let raw_weight = matches!(trimmed.get(..2), Some("01" | "02"))
        && trimmed
            .get(2..16)
            .is_some_and(|gtin| gtin.bytes().all(|b| b.is_ascii_digit()))
        && matches!(trimmed.get(16..19), Some("310" | "320"));
    if raw_weight
        || trimmed.contains(['(', '\x1d'])
        || ["]C1", "]d2", "]Q3", "]e0"]
            .iter()
            .any(|prefix| trimmed.starts_with(prefix))
    {
        let elements = parse_gs1_elements(trimmed)?;
        let mut product_key = None;
        let mut multiple_products = false;
        let mut package_reference = None;
        let mut lot_name = None;
        let mut quantity = None;
        let mut unit = None;
        let mut expiration = None;
        for el in elements {
            match el.kind.as_str() {
                "product" => multiple_products |= product_key.replace(el.value).is_some(),
                "package" => package_reference = Some(el.value),
                "lot" | "serial" => lot_name = Some(el.value),
                "expiration_date" => expiration = Date::parse_odoo(&el.value),
                "quantity" => {
                    if quantity.is_some() {
                        return Err(Error::validation(
                            "Scan a label with a single stock quantity.",
                        ));
                    }
                    let parsed = Decimal::from_str(&el.value).map_err(|_| {
                        Error::validation(format!("Invalid GS1 quantity '{}'.", el.value))
                    })?;
                    if parsed <= Decimal::ZERO {
                        return Err(Error::validation("Scanned quantity must be positive."));
                    }
                    quantity = Some(parsed);
                    unit = el.unit;
                }
                _ => {}
            }
        }
        if unit.is_some() && (multiple_products || product_key.as_deref().is_none_or(str::is_empty))
        {
            return Err(Error::validation(
                "A net-weight label must identify a single product.",
            ));
        }
        if product_key.is_some() || package_reference.is_some() {
            return Ok(DecodedScan {
                product_key: product_key.unwrap_or_default(),
                package_reference,
                lot_name,
                quantity: quantity.unwrap_or(Decimal::ONE),
                unit,
                expiration,
            });
        }
    }

    if let Some(reference) = trimmed.strip_prefix("PALLET:") {
        if reference.trim().is_empty() {
            return Err(Error::user("Scan a pallet reference after PALLET:."));
        }
        return Ok(DecodedScan {
            product_key: String::new(),
            package_reference: Some(reference.trim().to_owned()),
            lot_name: None,
            quantity: Decimal::ONE,
            unit: None,
            expiration: None,
        });
    }
    let parts = split_combined_barcode(trimmed, separator)?;
    let product_key = parts
        .first()
        .cloned()
        .ok_or_else(|| Error::user("Scan or enter a barcode first."))?;
    let lot_name = parts.get(1).cloned().filter(|s| !s.is_empty());
    let quantity = if let Some(q_str) = parts.get(2) {
        let parsed = Decimal::from_str(q_str).map_err(|_| {
            Error::validation(format!("Invalid quantity '{q_str}' in combined barcode."))
        })?;
        if parsed <= Decimal::ZERO {
            return Err(Error::validation("Scanned quantity must be positive."));
        }
        parsed
    } else {
        Decimal::ONE
    };
    Ok(DecodedScan {
        package_reference: None,
        product_key,
        lot_name,
        quantity,
        unit: None,
        expiration: None,
    })
}

/// Convert the encoded quantity to the product's unit `target`, at the same precision and rounding
/// used for stock move lines: a mass from its unit on the label, a count of packs from `packaging`.
async fn inventory_quantity(
    env: &Env,
    tx: &mut Transaction,
    scan: &DecodedScan,
    packaging: Option<i64>,
    target: i64,
) -> Result<Decimal> {
    let source = match (scan.unit, packaging) {
        (Some(unit), _) => weight_unit(env, tx, unit).await?,
        (None, Some(unit)) => env.records("uom.uom")?.browse([unit])?,
        (None, None) => return Ok(scan.quantity),
    };
    let exact: ExactRatio = source
        .call(tx, "_compute_quantity", (scan.quantity, target))
        .await?;
    let digits = erp_addon_base::decimal_precision::precision_get(env, tx, "Product Unit").await?;
    let quantity = exact.quantize(
        &Increment::from_places(digits)?,
        RoundingMode::HalfAwayFromZero,
    )?;
    if quantity <= Decimal::ZERO {
        return Err(Error::validation(
            "The scanned quantity rounds to zero at the product unit precision.",
        ));
    }
    Ok(quantity)
}

async fn weight_unit(env: &Env, tx: &mut Transaction, unit: WeightUnit) -> Result<Records> {
    let xmlid = match unit {
        WeightUnit::Kilogram => "uom.product_uom_kgm",
        WeightUnit::Pound => "uom.product_uom_lb",
    };
    let source = erp_sdk::script::env_ref(
        tx,
        env,
        &erp_sdk::script::XmlId::parse(xmlid).map_err(db_err)?,
        true,
    )
    .await?
    .ok_or_else(|| Error::missing(format!("Missing net-weight unit {xmlid}.")))?;
    if source.model_name() != "uom.uom" {
        return Err(Error::validation(format!(
            "{xmlid} must identify a unit of measure."
        )));
    }
    Ok(source)
}

/// The lower-case forms under which a product can be stored for the scanned key.
fn lookup_keys(key: &str) -> Vec<String> {
    gtin_forms(&key.to_lowercase())
}

/// Goods can be used until the end of the day on their label, in the time zone of the user.
fn end_of_day(env: &Env, date: Date) -> Result<DateTime> {
    const DAY: i64 = 86_400_000_000;
    let second = 1_000_000;
    let end = date
        .checked_at_midnight()
        .map(|start| start.micros() + DAY - second)
        .ok_or_else(|| Error::validation("The expiration date on the label is out of range."))?;
    let offset = DateTime::from_micros(end)
        .offset_seconds(env.tz())
        .ok_or_else(|| Error::validation(format!("Unknown time zone '{}'.", env.tz())))?;
    Ok(DateTime::from_micros(end - i64::from(offset) * second))
}

/// Whether the installed addons keep an expiration date on `model`.
fn keeps_expiration(env: &Env, model: &str) -> bool {
    env.registry()
        .model(model)
        .is_some_and(|m| m.field("expiration_date").is_some())
}

async fn global_barcode_separator(tx: &mut Transaction) -> Result<String> {
    let env = tx.env().sudo(true);
    let read = read_values(&env, tx, SettingsScope::Global {}, vec![SEP_KEY.to_owned()]).await?;
    let json = erp_sdk::serde_json::to_value(&read)
        .map_err(|e| Error::internal(format!("barcode separator read: {e}")))?;
    let entry = json["values"]
        .as_array()
        .and_then(|arr| arr.iter().find(|v| v["key"] == SEP_KEY))
        .ok_or_else(|| {
            Error::internal(format!(
                "Global setting '{SEP_KEY}' is missing from response."
            ))
        })?;
    let sep = entry["value"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            Error::validation(format!(
                "Global setting '{SEP_KEY}' must be a non-empty string."
            ))
        })?;
    Ok(sep.to_owned())
}

async fn next_session_name(env: &Env, tx: &mut Transaction, company_id: i64) -> Result<String> {
    let company = CompanyId::new(company_id)?;
    let today = env.context_today()?;
    draw_by_code(
        tx,
        &env.sudo(true),
        "stock.barcode.session",
        company,
        Some(today),
    )
    .await
}

/// `stock.barcode.session`: interactive barcode scanning session for a transfer or physical count.
#[model(
    name = "stock.barcode.session",
    description = "Barcode Scanning Session",
    order = "id desc",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct StockBarcodeSession {
    /// Session reference (e.g. `SCAN/00001`).
    #[field(
        char,
        required = true,
        default = "New",
        copy = false,
        string = "Reference"
    )]
    pub name: Option<Arc<str>>,
    /// Transfer picking or physical inventory counting mode.
    #[field(
        selection,
        selection = [
            ("transfer", "Transfer (Receipt / Delivery / Internal)"),
            ("inventory", "Inventory Count")
        ],
        default = "transfer",
        required = true,
        string = "Mode"
    )]
    pub mode: Option<Arc<str>>,
    /// Target transfer when in `transfer` mode.
    #[field(
        many2one,
        comodel = "stock.picking",
        check_company = true,
        string = "Transfer"
    )]
    pub picking_id: Option<RecId>,
    /// Target internal location when in `inventory` mode.
    #[field(
        many2one,
        comodel = "stock.location",
        check_company = true,
        string = "Location"
    )]
    pub location_id: Option<RecId>,
    /// Current pallet and owner for a physical count.
    #[field(
        many2one,
        comodel = "stock.package",
        ondelete = "restrict",
        string = "Pallet / Package"
    )]
    pub package_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.partner",
        ondelete = "restrict",
        check_company = true,
        string = "Stock Owner"
    )]
    pub owner_id: Option<RecId>,
    #[field(
        boolean,
        default = false,
        string = "Confirm Scope (blank = loose / company-owned)"
    )]
    pub exact_scope: bool,
    #[field(
        many2one,
        comodel = "stock.location",
        check_company = true,
        string = "Scan Source Bin"
    )]
    pub scan_source_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.location",
        check_company = true,
        string = "Scan Destination Bin"
    )]
    pub scan_destination_id: Option<RecId>,
    /// Owning company.
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        index = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Current scanned barcode input.
    #[field(char, string = "Scan Barcode")]
    pub barcode_input: Option<Arc<str>>,
    /// Feedback message from the most recent scan.
    #[field(char, readonly = true, string = "Last Scan Result")]
    pub last_message: Option<Arc<str>>,
    /// Total number of scans recorded in this session.
    #[field(integer, compute = "_compute_scanned_count", string = "Lines Scanned")]
    pub scanned_count: i32,
    /// Lifecycle status.
    #[field(
        selection,
        selection = [
            ("open", "In Progress"),
            ("done", "Completed"),
            ("cancel", "Cancelled")
        ],
        default = "open",
        required = true,
        readonly = true,
        copy = false,
        string = "Status"
    )]
    pub state: Option<Arc<str>>,
    /// Scanned barcode log lines.
    #[field(
        one2many,
        comodel = "stock.barcode.scan.line",
        inverse_name = "session_id",
        string = "Scanned Items"
    )]
    pub line_ids: Vec<RecId>,
}

/// `stock.barcode.scan.line`: one scanned barcode entry inside a [`StockBarcodeSession`].
#[model(
    name = "stock.barcode.scan.line",
    description = "Barcode Scan Line",
    order = "id desc",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct StockBarcodeScanLine {
    /// Parent scan session.
    #[field(
        many2one,
        comodel = "stock.barcode.session",
        required = true,
        ondelete = "cascade",
        index = true,
        string = "Session"
    )]
    pub session_id: Option<RecId>,
    /// Company inherited from session.
    #[field(
        many2one,
        comodel = "res.company",
        related = "session_id.company_id",
        store = true,
        required = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Raw barcode string scanned.
    #[field(char, required = true, string = "Barcode")]
    pub barcode: Option<Arc<str>>,
    /// Matched product variant.
    #[field(
        many2one,
        comodel = "product.product",
        check_company = true,
        string = "Product"
    )]
    pub product_id: Option<RecId>,
    /// Matched or decoded lot/serial name.
    #[field(char, string = "Lot/Serial")]
    pub lot_name: Option<Arc<str>>,
    /// Expiration date on the label of a scanned lot.
    #[field(datetime, string = "Expiration Date")]
    pub expiration_date: Option<DateTime>,
    /// Location associated with this scan.
    #[field(
        many2one,
        comodel = "stock.location",
        check_company = true,
        string = "Location"
    )]
    pub location_id: Option<RecId>,
    /// Physical dimensions captured at scan time; older records have an unconfirmed scope.
    #[field(
        many2one,
        comodel = "stock.package",
        ondelete = "restrict",
        string = "Pallet / Package"
    )]
    pub package_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.partner",
        check_company = true,
        ondelete = "restrict",
        string = "Stock Owner"
    )]
    pub owner_id: Option<RecId>,
    #[field(boolean, default = false, string = "Confirmed Scope")]
    pub exact_scope: bool,
    /// Quantity scanned.
    #[field(float, digits = "Product Unit", default = 1, string = "Quantity")]
    pub quantity: Decimal,
    /// On-hand quantity of the counted balance at the scan. The count applies only while the stock
    /// is still the same; empty for a transfer.
    #[field(
        float,
        digits = "Product Unit",
        readonly = true,
        string = "On Hand at Scan"
    )]
    pub on_hand_quantity: Decimal,
    /// Line of the transfer that holds the scanned quantity.
    #[field(
        many2one,
        comodel = "stock.move.line",
        ondelete = "set null",
        index = "btree_not_null",
        readonly = true,
        string = "Transfer Line"
    )]
    pub move_line_id: Option<RecId>,
    /// What the transfer line held before the first scan replaced it.
    #[field(
        float,
        digits = "Product Unit",
        readonly = true,
        string = "Replaced Quantity"
    )]
    pub replaced_quantity: Decimal,
    /// UTC timestamp of the scan.
    #[field(datetime, required = true, default_fn = default_now, string = "Scanned On")]
    pub scanned_at: Option<DateTime>,
    /// Resolution summary.
    #[field(char, string = "Note")]
    pub note: Option<Arc<str>>,
}

#[derive(Default)]
struct Recording(bool);

async fn record_scan(env: &Env, tx: &mut Transaction, values: RawVals) -> Result<()> {
    let model = env.records("stock.barcode.scan.line")?;
    let prior = std::mem::replace(&mut tx.extension::<Recording>().0, true);
    let result = model.create(tx, vec![values]).await;
    tx.extension::<Recording>().0 = prior;
    result.map(|_| ())
}

#[methods(StockBarcodeScanLine, addon = "stock_barcode")]
impl StockBarcodeScanLine {
    #[method(override)]
    async fn create(
        this: &RecordSet<StockBarcodeScanLine>,
        tx: &mut Transaction,
        values: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if !tx.extension::<Recording>().0 {
            return Err(Error::user(
                "Record a scan through its open barcode session.",
            ));
        }
        sup.call(tx, this.as_records(), (values,)).await
    }
    #[method(override)]
    async fn upsert(
        _this: &RecordSet<StockBarcodeScanLine>,
        _tx: &mut Transaction,
        _call: erp_sdk::UpsertCall,
        _sup: Super,
    ) -> Result<erp_sdk::UpsertResult> {
        Err(Error::user(
            "Record a scan through its open barcode session.",
        ))
    }
}

async fn record_scope(
    records: &Records,
    tx: &mut Transaction,
    field: &'static str,
    id: i64,
    message: &str,
) -> Result<()> {
    let mut vals = RawVals::new()
        .set_cell(field, Cell::Id(id))
        .set_cell("barcode_input", Cell::Null)
        .set_cell("last_message", Cell::Str(message.into()));
    if field == "location_id" {
        vals.insert("package_id".into(), Cell::Null);
        vals.insert("owner_id".into(), Cell::Null);
        vals.insert("exact_scope".into(), Cell::Bool(false));
    }
    records.write(tx, vals).await
}

async fn apply_package(
    records: &Records,
    tx: &mut Transaction,
    mode: &str,
    picking: Option<i64>,
    company: i64,
    package: i64,
) -> Result<()> {
    if mode == "inventory" {
        return record_scope(
            records,
            tx,
            "package_id",
            package,
            "Pallet selected. Scan its contents.",
        )
        .await;
    }
    let picking = picking.ok_or_else(|| {
        Error::user("Select an internal transfer before scanning a whole pallet.")
    })?;
    let target = transfer::lock_target(records.env(), tx, picking, company).await?;
    let session_id = records.int()?;
    let known = tx
        .query("SELECT id FROM stock_move WHERE picking_id=$1", &[&picking])
        .await?;
    let known = transfer::ids(&known)?;
    target
        .call::<(i64,), ()>(tx, "_scan_whole_package", (package,))
        .await?;
    transfer::mark_added(tx, &target, &known, session_id).await?;
    let note = "Pallet and contents staged. Validate the transfer when scanning is complete.";
    if tx.query("SELECT 1 FROM stock_barcode_scan_line WHERE session_id=$1 AND package_id=$2 AND product_id IS NULL LIMIT 1",&[&session_id,&package]).await?.is_empty() {
        let reference=records.env().records("stock.package")?.browse([package])?.cell(tx,"name").await?;
        let vals = RawVals::new()
            .set_cell("session_id", Cell::Id(session_id))
            .set_cell("barcode",reference)
            .set_cell("package_id", Cell::Id(package))
            .set_cell("quantity", Cell::Decimal(Decimal::ZERO))
            .set_cell("note", Cell::Str(note.into()));
        record_scan(records.env(), tx, vals).await?;
    }
    records
        .write(
            tx,
            RawVals::new()
                .set_cell("barcode_input", Cell::Null)
                .set_cell("last_message", Cell::Str(note.into())),
        )
        .await
}

async fn process_scan(records: Records, tx: &mut Transaction, session_id: i64) -> Result<()> {
    let env = records.env().clone();
    tx.flush().await?;
    transfer::lock_for_session(tx, session_id).await?;
    let rows = tx
        .query(
            "SELECT state, mode, picking_id::int8, location_id::int8, company_id::int8, barcode_input, package_id, owner_id, COALESCE(exact_scope,false), scan_source_id, scan_destination_id \
             FROM stock_barcode_session WHERE id = $1 FOR UPDATE",
            &[&session_id],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Err(Error::missing("Barcode session not found."));
    };
    let state: String = row.try_get(0).map_err(db_err)?;
    if state != "open" {
        return Err(Error::user("Only open barcode sessions can accept scans."));
    }
    let mode: String = row.try_get(1).map_err(db_err)?;
    let picking_id: Option<i64> = row.try_get(2).map_err(db_err)?;
    let location_id: Option<i64> = row.try_get(3).map_err(db_err)?;
    let company_id: i64 = row.try_get(4).map_err(db_err)?;
    let raw_input: Option<String> = row.try_get(5).map_err(db_err)?;
    let mut count_scope = CountScope {
        package: row.try_get(6).map_err(db_err)?,
        owner: row.try_get(7).map_err(db_err)?,
        exact: row.try_get(8).map_err(db_err)?,
    };
    let source_bin: Option<i64> = row.try_get(9).map_err(db_err)?;
    let destination_bin: Option<i64> = row.try_get(10).map_err(db_err)?;
    let raw = raw_input.unwrap_or_default();
    let raw = raw.trim();
    if let Some(reference) = raw.strip_prefix("OWNER:") {
        let id = scope::owner_for_ref(&env, tx, company_id, reference.trim()).await?;
        return record_scope(
            &records,
            tx,
            "owner_id",
            id,
            "Stock owner selected. Scan the pallet or product.",
        )
        .await;
    }
    let (raw_key, bin_side) = if let Some(value) = raw.strip_prefix("SRC:") {
        (value, Some("source"))
    } else if let Some(value) = raw.strip_prefix("DST:") {
        (value, Some("destination"))
    } else {
        (raw, None)
    };
    let sep = global_barcode_separator(tx).await?;
    let decoded = decode_scan_input(raw_key, &sep)?;
    if decoded.lot_name.is_none() && decoded.package_reference.is_none() && decoded.unit.is_none() {
        let loc_rows=tx.query("SELECT id FROM stock_location WHERE barcode=$1 AND active AND (company_id IS NULL OR company_id=$2) LIMIT 2",&[&decoded.product_key,&company_id]).await?;
        if loc_rows.len() > 1 {
            return Err(Error::user(
                "This barcode identifies several locations. Select the intended bin in the form.",
            ));
        }
        if let Some(loc) = loc_rows.first() {
            let id: i64 = loc.try_get(0).map_err(db_err)?;
            scope::require_read(&env, tx, "stock.location", id).await?;
            if mode == "inventory" {
                if tx
                    .query(
                        "SELECT 1 FROM stock_location WHERE id=$1 AND usage='internal'",
                        &[&id],
                    )
                    .await?
                    .is_empty()
                {
                    return Err(Error::user(
                        "Scan an internal storage bin for an inventory count.",
                    ));
                }
                return record_scope(
                    &records,
                    tx,
                    "location_id",
                    id,
                    "Bin selected. Scan a pallet or a product.",
                )
                .await;
            }
            let pid = picking_id
                .ok_or_else(|| Error::user("Select a transfer before scanning a bin."))?;
            transfer::lock_target(&env, tx, pid, company_id).await?;
            return match (transfer::bin_sides(tx, pid, id).await?, bin_side) {
                ((true, false), None) | ((true, _), Some("source")) => {
                    record_scope(
                        &records,
                        tx,
                        "scan_source_id",
                        id,
                        "Source bin confirmed. Scan the pallet or product.",
                    )
                    .await
                }
                ((false, true), None) | ((_, true), Some("destination")) => {
                    record_scope(
                        &records,
                        tx,
                        "scan_destination_id",
                        id,
                        "Destination bin confirmed for the following scans.",
                    )
                    .await
                }
                ((true, true), None) => Err(Error::user(
                    "Use SRC: or DST: before this bin barcode to indicate the side of the transfer.",
                )),
                _ => Err(Error::user(
                    "This bin is outside the selected side of the transfer.",
                )),
            };
        }
    }
    if bin_side.is_some() {
        return Err(Error::user("No active bin matches the scanned reference."));
    }
    let package = if let Some(reference) = decoded.package_reference.as_deref() {
        Some(
            scope::package_for_ref(tx, company_id, reference)
                .await?
                .ok_or_else(|| Error::user("This pallet reference does not exist."))?,
        )
    } else {
        None
    };
    if let Some(id) = package {
        scope::check_package(&env, tx, company_id, id).await?;
        if !decoded.product_key.is_empty() {
            count_scope.package = Some(id);
        } else {
            return apply_package(&records, tx, &mode, picking_id, company_id, id).await;
        }
    }
    if let Some(owner) = count_scope.owner {
        scope::check_owner(&env, tx, company_id, owner).await?;
    }
    if let Some(id) = count_scope.package {
        scope::check_package(&env, tx, company_id, id).await?;
    }
    // Look up product by barcode or default_code scoped to the session's company.
    let keys = lookup_keys(&decoded.product_key);
    let mut prod_rows = tx
        .query(
            "SELECT pp.id::int8, pt.uom_id::int8, COALESCE(pt.tracking,'none'), NULL::int8 \
             FROM product_product pp \
             JOIN product_template pt ON pt.id = pp.product_tmpl_id \
             WHERE pp.active IS TRUE \
               AND (pt.company_id IS NULL OR pt.company_id = $2) \
               AND ( \
                 lower(pp.barcode) = ANY($1) OR lower(pp.default_code) = ANY($1) \
                 OR lower(pt.barcode) = ANY($1) OR lower(pt.default_code) = ANY($1) \
               ) ORDER BY pt.company_id NULLS LAST, pp.id LIMIT 2",
            &[&keys, &company_id],
        )
        .await?;
    if prod_rows.is_empty() {
        // The barcode of a carton names the product and the unit that is counted.
        prod_rows = tx
            .query(
                "SELECT pp.id::int8, pt.uom_id::int8, COALESCE(pt.tracking,'none'), pack.uom_id::int8 \
                 FROM product_uom pack \
                 JOIN product_product pp ON pp.id = pack.product_id \
                 JOIN product_template pt ON pt.id = pp.product_tmpl_id \
                 WHERE pp.active IS TRUE AND lower(pack.barcode) = ANY($1) \
                   AND (pack.company_id IS NULL OR pack.company_id = $2) \
                   AND (pt.company_id IS NULL OR pt.company_id = $2) \
                 ORDER BY pack.id LIMIT 2",
                &[&keys, &company_id],
            )
            .await?;
    }
    if prod_rows.len() > 1 {
        return Err(Error::user(
            "This barcode identifies several active products. Scan the unique barcode of the intended variant.",
        ));
    }
    let Some(prow) = prod_rows.first() else {
        if decoded.lot_name.is_none()
            && decoded.unit.is_none()
            && package.is_none()
            && let Some(id) = scope::package_for_ref(tx, company_id, &decoded.product_key).await?
        {
            scope::check_package(&env, tx, company_id, id).await?;
            return apply_package(&records, tx, &mode, picking_id, company_id, id).await;
        }
        return Err(Error::user(format!(
            "No product or location matches barcode '{}'.",
            decoded.product_key
        )));
    };
    let product_id: i64 = prow.try_get(0).map_err(db_err)?;
    let uom_id: i64 = prow.try_get(1).map_err(db_err)?;
    let tracking: String = prow.try_get(2).map_err(db_err)?;
    let packaging: Option<i64> = prow.try_get(3).map_err(db_err)?;
    let prod_rec = env.records("product.product")?.browse(vec![product_id])?;
    prod_rec.check_access(tx, Operation::Read).await?;
    let quantity = inventory_quantity(&env, tx, &decoded, packaging, uom_id).await?;
    validate_tracking(&tracking, decoded.lot_name.as_deref(), quantity)?;
    let product_label = match prod_rec.cell(tx, "display_name").await? {
        Cell::Str(s) if !s.trim().is_empty() => s.to_string(),
        _ => decoded.product_key.clone(),
    };

    let expiration = decoded
        .expiration
        .filter(|_| decoded.lot_name.is_some())
        .map(|date| end_of_day(&env, date))
        .transpose()?;

    let mut scan_vals = RawVals::new();
    let mut line_location_id = location_id;
    let mut on_hand = None;
    let note = match mode.as_str() {
        "transfer" => {
            let Some(pid) = picking_id else {
                return Err(Error::user(
                    "Select a transfer before scanning items in Transfer mode.",
                ));
            };
            let staged = transfer::stage(
                &env,
                tx,
                session_id,
                &transfer::Scan {
                    picking: pid,
                    company: company_id,
                    product: product_id,
                    unit: uom_id,
                    tracking: &tracking,
                    source: source_bin,
                    destination: destination_bin,
                    scope: count_scope,
                    quantity,
                    lot_name: decoded.lot_name.as_deref(),
                    expiration,
                },
            )
            .await?;
            line_location_id = Some(staged.destination);
            scan_vals.insert("move_line_id".into(), Cell::Id(staged.line));
            scan_vals.insert("replaced_quantity".into(), Cell::Decimal(staged.replaced));
            format!("{product_label} · {}", staged.progress)
        }
        "inventory" => {
            let loc = location_id
                .ok_or_else(|| Error::user("Select or scan a bin before counting products."))?;
            scope::require_read(&env, tx, "stock.location", loc).await?;
            count_scope
                .validate(tx, company_id, loc, product_id, decoded.lot_name.as_deref())
                .await?;
            if tracking=="serial" && !tx.query("SELECT 1 FROM stock_barcode_scan_line WHERE session_id=$1 AND product_id=$2 AND lot_name=$3 LIMIT 1",
                &[&session_id,&product_id,&decoded.lot_name]).await?.is_empty() {return Err(Error::user("This serial has already been counted in the current session."));}
            if expiration.is_some() && !tx.query("SELECT 1 FROM stock_barcode_scan_line WHERE session_id=$1 AND product_id=$2 AND lot_name=$3 AND expiration_date<>$4 LIMIT 1",
                &[&session_id,&product_id,&decoded.lot_name,&expiration]).await?.is_empty() {return Err(Error::user("Another label of this lot shows a different expiration date. Check the lot number and the date on the goods."));}
            on_hand = Some(
                count_scope
                    .on_hand(
                        tx,
                        company_id,
                        loc,
                        product_id,
                        decoded.lot_name.as_deref().map(str::trim),
                    )
                    .await?,
            );
            format!("Counted +{quantity} of {product_label}.")
        }
        other => {
            return Err(Error::validation(format!(
                "Unsupported barcode session mode '{other}'."
            )));
        }
    };

    scan_vals.insert("session_id".into(), Cell::Id(session_id));
    scan_vals.insert("barcode".into(), Cell::Str(raw.trim().into()));
    scan_vals.insert("product_id".into(), Cell::Id(product_id));
    if let Some(lot) = &decoded.lot_name {
        scan_vals.insert("lot_name".into(), Cell::Str(lot.as_str().into()));
    }
    if let Some(date) = expiration {
        scan_vals.insert("expiration_date".into(), Cell::DateTime(date));
    }
    if let Some(loc) = line_location_id {
        scan_vals.insert("location_id".into(), Cell::Id(loc));
    }
    count_scope.add_to(&mut scan_vals);
    scan_vals.insert("exact_scope".into(), Cell::Bool(count_scope.exact));
    scan_vals.insert("quantity".into(), Cell::Decimal(quantity));
    if let Some(on_hand) = on_hand {
        scan_vals.insert("on_hand_quantity".into(), Cell::Decimal(on_hand));
    }
    scan_vals.insert("note".into(), Cell::Str(note.as_str().into()));
    record_scan(&env, tx, scan_vals).await?;

    tx.execute(
        "UPDATE stock_barcode_session SET barcode_input = NULL, last_message = $2 WHERE id = $1",
        &[&session_id, &note],
    )
    .await?;
    records
        .modified_external(tx, &["barcode_input", "last_message"])
        .await?;
    Ok(())
}

async fn validate_session(
    records: Records,
    tx: &mut Transaction,
    session_id: i64,
) -> Result<Value> {
    let env = records.env().clone();
    tx.flush().await?;
    transfer::lock_for_session(tx, session_id).await?;
    let rows = tx
        .query(
            "SELECT state, mode, picking_id::int8, company_id::int8 \
             FROM stock_barcode_session WHERE id = $1 FOR UPDATE",
            &[&session_id],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Err(Error::missing("Barcode session not found."));
    };
    let state: String = row.try_get(0).map_err(db_err)?;
    if state == "done" {
        return Ok(Value::False);
    }
    if state != "open" {
        return Err(Error::user("Only open barcode sessions can be validated."));
    }
    let mode: String = row.try_get(1).map_err(db_err)?;
    let picking_id: Option<i64> = row.try_get(2).map_err(db_err)?;
    let company_id: i64 = row.try_get(3).map_err(db_err)?;

    let uid = env.uid();
    let msg = match mode.as_str() {
        "transfer" => {
            let Some(pid) = picking_id else {
                return Err(Error::user("Select a transfer before validating."));
            };
            let picking = transfer::lock_target(&env, tx, pid, company_id).await?;
            if picking.cell(tx, "state").await? != Cell::Str("done".into()) {
                if tx
                    .query(
                        "SELECT 1 FROM stock_barcode_scan_line WHERE session_id=$1 LIMIT 1",
                        &[&session_id],
                    )
                    .await?
                    .is_empty()
                {
                    return Err(Error::user(
                        "Scan a product or pallet before validating the transfer.",
                    ));
                }
                let result: Value = picking.call(tx, "action_validate_transfer", ()).await?;
                if result.is_truthy() {
                    return Ok(result);
                }
                if picking.cell(tx, "state").await? != Cell::Str("done".into()) {
                    return Err(Error::user(
                        "The transfer still needs attention. Open it to finish validation.",
                    ));
                }
            }
            "Transfer validated via barcode session.".to_owned()
        }
        "inventory" => {
            if !env.su() && !tx.has_group(&env, "stock.group_stock_manager").await? {
                return Err(Error::access(
                    "Only an Inventory Administrator can apply barcode inventory counts.",
                ));
            }
            let agg_rows = tx
                .query(
                    "SELECT product_id::int8, location_id::int8, \
                            NULLIF(trim(COALESCE(lot_name, '')), ''), sum(quantity),package_id,owner_id,bool_and(COALESCE(exact_scope,false)), \
                            CASE WHEN count(on_hand_quantity)=count(*) AND min(on_hand_quantity)=max(on_hand_quantity) \
                                 THEN min(on_hand_quantity) END, \
                            min(min(expiration_date)) OVER (PARTITION BY product_id, \
                              NULLIF(trim(COALESCE(lot_name, '')), '')) \
                     FROM stock_barcode_scan_line \
                     WHERE session_id = $1 AND product_id IS NOT NULL \
                     GROUP BY product_id, location_id,package_id,owner_id, \
                              NULLIF(trim(COALESCE(lot_name, '')), '') \
                     ORDER BY product_id, 2, 3 NULLS LAST, package_id NULLS LAST,owner_id NULLS LAST",
                    &[&session_id],
                )
                .await?;
            if agg_rows.is_empty() {
                return Err(Error::user(
                    "Scan at least one product before applying the inventory count.",
                ));
            }
            let lot_model = env.records("stock.lot")?;
            let adj_model = env.records("stock.inventory.adjustment.new")?;
            let mut adjustments = BTreeMap::new();
            let mut serials = std::collections::HashSet::new();
            for arow in agg_rows {
                let product_id: i64 = arow.try_get(0).map_err(db_err)?;
                let loc_id: Option<i64> = arow.try_get(1).map_err(db_err)?;
                let Some(loc_id) = loc_id else {
                    return Err(Error::user(
                        "A location is required to apply scanned counts.",
                    ));
                };
                let lot_name: Option<String> = arow.try_get(2).map_err(db_err)?;
                let counted: Decimal = arow.try_get(3).map_err(db_err)?;
                let count_scope = CountScope {
                    package: arow.try_get(4).map_err(db_err)?,
                    owner: arow.try_get(5).map_err(db_err)?,
                    exact: arow.try_get(6).map_err(db_err)?,
                };
                scope::require_read(&env, tx, "stock.location", loc_id).await?;
                if let Some(id) = count_scope.package {
                    scope::check_package(&env, tx, company_id, id).await?;
                }
                if let Some(id) = count_scope.owner {
                    scope::check_owner(&env, tx, company_id, id).await?;
                }
                let product = env.records("product.product")?.browse([product_id])?;
                product.check_access(tx, Operation::Read).await?;
                let tracking = product
                    .related(tx, "product_tmpl_id")
                    .await?
                    .cell(tx, "tracking")
                    .await?;
                let policy = match &tracking {
                    Cell::Str(code) => code.as_ref(),
                    Cell::Null => "none",
                    _ => return Err(Error::invariant("Invalid product tracking policy.")),
                };
                validate_tracking(policy, lot_name.as_deref(), counted)?;
                count_scope
                    .validate(tx, company_id, loc_id, product_id, lot_name.as_deref())
                    .await?;
                let scanned: Option<Decimal> = arow.try_get(7).map_err(db_err)?;
                let on_hand = count_scope
                    .on_hand(tx, company_id, loc_id, product_id, lot_name.as_deref())
                    .await?;
                if scanned != Some(on_hand) {
                    let Cell::Str(name) = product.cell(tx, "display_name").await? else {
                        return Err(Error::invariant("A counted product has no name."));
                    };
                    return Err(Error::user(format!(
                        "The stock of {name} changed after it was scanned. Cancel this session and count the location again.",
                    )));
                }
                let lot_id =
                    if let Some(ref lname) = lot_name {
                        let existing = tx
                            .query(
                                "SELECT id::int8 FROM stock_lot \
                             WHERE product_id = $1 AND name = $2 \
                               AND (company_id = $3 OR company_id IS NULL) \
                             ORDER BY company_id NULLS LAST, id LIMIT 1",
                                &[&product_id, &lname, &company_id],
                            )
                            .await?;
                        if let Some(found) = existing.first() {
                            Some(found.try_get::<_, i64>(0).map_err(db_err)?)
                        } else {
                            let mut lv = RawVals::new();
                            lv.insert("name".into(), Cell::Str(lname.as_str().into()));
                            lv.insert("product_id".into(), Cell::Id(product_id));
                            lv.insert("company_id".into(), Cell::Id(company_id));
                            if keeps_expiration(&env, "stock.lot")
                                && let Some(date) =
                                    arow.try_get::<_, Option<DateTime>>(8).map_err(db_err)?
                            {
                                lv.insert("expiration_date".into(), Cell::DateTime(date));
                            }
                            let created = lot_model.create(tx, vec![lv]).await?;
                            tx.flush().await?;
                            Some(created.ids().into_iter().next().ok_or_else(|| {
                                Error::invariant("Created stock.lot returned no id.")
                            })?)
                        }
                    } else {
                        None
                    };

                // Apply count through the inventory adjustment wizard so all balances
                // flow through the quant engine (never calling StockQuant::create).
                let mut av = RawVals::new();
                av.insert("company_id".into(), Cell::Id(company_id));
                av.insert("product_id".into(), Cell::Id(product_id));
                av.insert("location_id".into(), Cell::Id(loc_id));
                if let Some(lid) = lot_id {
                    av.insert("lot_id".into(), Cell::Id(lid));
                }
                count_scope.add_to(&mut av);
                av.insert("counted_quantity".into(), Cell::Decimal(counted));
                // the scans were checked above, before any of them changed the stock
                av.insert("exact_scope".into(), Cell::Bool(true));
                av.insert("note".into(), Cell::Str("Barcode Inventory Count".into()));
                if policy == "serial" && !serials.insert((product_id, lot_id)) {
                    return Err(Error::user(
                        "The same serial is present in several count balances. Review the count before applying it.",
                    ));
                }
                let ordered = |id: Option<i64>| (id.is_none(), id);
                adjustments.insert(
                    (
                        product_id,
                        loc_id,
                        ordered(lot_id),
                        ordered(count_scope.package),
                        ordered(count_scope.owner),
                    ),
                    av,
                );
            }
            let applied = adjustments.len();
            for av in adjustments.into_values() {
                let wiz = adj_model.create(tx, vec![av]).await?;
                let _: Value = wiz.call(tx, "action_apply", ()).await?;
            }
            format!("Applied barcode inventory count to {applied} stock line(s).")
        }
        other => {
            return Err(Error::validation(format!(
                "Unsupported barcode session mode '{other}'."
            )));
        }
    };

    tx.execute(
        "UPDATE stock_barcode_session \
         SET state = 'done', last_message = $2, write_uid = $3, \
             write_date = (now() AT TIME ZONE 'UTC') \
         WHERE id = $1",
        &[&session_id, &msg, &uid],
    )
    .await?;
    records
        .modified_external(tx, &["state", "last_message"])
        .await?;
    Ok(Value::False)
}

async fn cancel_session(records: &Records, tx: &mut Transaction, id: i64) -> Result<()> {
    tx.flush().await?;
    transfer::lock_for_session(tx, id).await?;
    let rows = tx
        .query(
            "SELECT s.state, p.id, p.company_id FROM stock_barcode_session s \
             LEFT JOIN stock_picking p ON p.id = s.picking_id AND s.mode = 'transfer' \
               AND p.state NOT IN ('done', 'cancel') \
               AND EXISTS (SELECT 1 FROM stock_barcode_scan_line l WHERE l.session_id = s.id) \
             WHERE s.id = $1 FOR UPDATE OF s",
            &[&id],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::missing("Barcode session not found."))?;
    if row.try_get::<_, String>(0).map_err(db_err)? != "open" {
        return Err(Error::user("Only open barcode sessions can be cancelled."));
    }
    let mut message = "Session cancelled.";
    if let Some(picking) = row.try_get::<_, Option<i64>>(1).map_err(db_err)? {
        let company = row.try_get(2).map_err(db_err)?;
        let target = transfer::lock_target(records.env(), tx, picking, company).await?;
        message = if transfer::undo(records.env(), tx, id, &target).await? == 0 {
            "Session cancelled. Its quantities were taken off the transfer."
        } else {
            "Session cancelled. Some of its quantities could not be taken off. Check Detailed Operations on the transfer."
        };
    }
    let uid = records.env().uid();
    tx.execute(
        "UPDATE stock_barcode_session \
         SET state = 'cancel', last_message = $3, write_uid = $2, \
             write_date = (now() AT TIME ZONE 'UTC') \
         WHERE id = $1",
        &[&id, &uid, &message],
    )
    .await?;
    records
        .modified_external(tx, &["state", "last_message"])
        .await
}

#[methods(StockBarcodeSession, addon = "stock_barcode")]
impl StockBarcodeSession {
    /// Domain addons share the scanner's configured GS1 and combined-code decoder. The product is
    /// given by the lower-case forms of its barcode or reference.
    #[method]
    async fn _decode_stock_scan(
        _this: &RecordSet<StockBarcodeSession>,
        tx: &mut Transaction,
        raw: String,
    ) -> Result<(Vec<String>, Option<String>, Decimal)> {
        let separator = global_barcode_separator(tx).await?;
        let scan = decode_scan_input(&raw, &separator)?;
        if scan.unit.is_some() {
            return Err(Error::validation(
                "This scanner requires a quantity in product units. Use a stock scan session for net-weight labels.",
            ));
        }
        Ok((lookup_keys(&scan.product_key), scan.lot_name, scan.quantity))
    }

    #[method(override)]
    async fn default_get(
        this: &RecordSet<StockBarcodeSession>,
        tx: &mut Transaction,
        fields: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let mut out: ValueMap = sup.call(tx, this.as_records(), (fields.clone(),)).await?;
        let active_company = this.env().company_id()?;
        if fields.iter().any(|f| f == "company_id")
            && !out.contains_key("company_id")
            && let Some(cid) = active_company
        {
            out.insert("company_id".into(), Value::Int(cid));
        }
        if fields.iter().any(|f| f == "location_id")
            && !out.contains_key("location_id")
            && let Some(cid) = active_company
        {
            let rows = tx
                .query(
                    "SELECT lot_stock_id::int8 FROM stock_warehouse \
                     WHERE company_id = $1 AND active IS TRUE ORDER BY id LIMIT 1",
                    &[&cid],
                )
                .await?;
            if let Some(row) = rows.first()
                && let Some(loc_id) = row.try_get::<_, Option<i64>>(0).map_err(db_err)?
            {
                out.insert("location_id".into(), Value::Int(loc_id));
            }
        }
        Ok(out)
    }

    #[compute(depends = ["line_ids"])]
    async fn _compute_scanned_count(
        this: &RecordSet<StockBarcodeSession>,
        tx: &mut Transaction,
        out: &mut Assign<'_, StockBarcodeSession>,
    ) -> Result<()> {
        let rec_ids = this.as_records().rec_ids();
        let real_ids: Vec<i64> = rec_ids
            .iter()
            .filter_map(|id| id.as_real().map(|r| r.get()))
            .collect();
        let mut counts: BTreeMap<i64, i32> = BTreeMap::new();
        if !real_ids.is_empty() {
            let rows = tx
                .query(
                    "SELECT session_id::int8, count(*)::int4 \
                     FROM stock_barcode_scan_line WHERE session_id = ANY($1) GROUP BY session_id",
                    &[&real_ids],
                )
                .await?;
            for row in rows {
                counts.insert(
                    row.try_get(0).map_err(db_err)?,
                    row.try_get(1).map_err(db_err)?,
                );
            }
        }
        for (idx, rec_id) in rec_ids.iter().enumerate() {
            let cnt = rec_id
                .as_real()
                .and_then(|id| counts.get(&id.get()).copied())
                .unwrap_or(0);
            out.set(idx, StockBarcodeSession::SCANNED_COUNT, cnt)?;
        }
        Ok(())
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<StockBarcodeSession>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        this.as_records()
            .check_access(tx, Operation::Create)
            .await?;
        let env = this.env();
        let active_company = env.company_id()?;
        for vals in &mut vals_list {
            if vals.contains("state") {
                return Err(Error::validation(
                    "Barcode session status changes only through its session actions.",
                ));
            }
            if let Some(Cell::Str(m)) = vals.get("mode")
                && !matches!(m.as_ref(), "transfer" | "inventory")
            {
                return Err(Error::validation(format!(
                    "Unsupported barcode session mode '{m}'."
                )));
            }
            let company_id = match vals.get("company_id") {
                Some(Cell::Id(cid)) => *cid,
                Some(Cell::Int(cid)) => i64::from(*cid),
                None | Some(Cell::Null) => {
                    let cid = active_company.ok_or_else(|| {
                        Error::validation("A company is required to create a barcode session.")
                    })?;
                    vals.insert("company_id".into(), Cell::Id(cid));
                    cid
                }
                other => {
                    return Err(Error::validation(format!(
                        "Invalid company_id for barcode session: {other:?}"
                    )));
                }
            };
            let needs_name = match vals.get("name") {
                None | Some(Cell::Null) => true,
                Some(Cell::Str(s)) => s.trim().is_empty() || s.as_ref() == "New",
                _ => false,
            };
            if needs_name {
                let name = next_session_name(env, tx, company_id).await?;
                vals.insert("name".into(), Cell::Str(name.into()));
            }
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<StockBarcodeSession>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        this.as_records().check_access(tx, Operation::Write).await?;
        let target_fields = ["company_id", "mode", "picking_id"];
        if target_fields.iter().any(|field| vals.contains(field)) && !this.is_empty() {
            let ids = this.ids();
            tx.flush().await?;
            tx.query(
                "SELECT id FROM stock_barcode_session WHERE id=ANY($1) ORDER BY id FOR UPDATE",
                &[&ids],
            )
            .await?;
            if !tx
                .query(
                    "SELECT 1 FROM stock_barcode_scan_line WHERE session_id=ANY($1) LIMIT 1",
                    &[&ids],
                )
                .await?
                .is_empty()
            {
                return Err(Error::user(
                    "Create a new session to change the transfer, mode or company after scanning.",
                ));
            }
        }
        if vals.contains("state") {
            return Err(Error::validation(
                "Barcode session status changes only through its session actions.",
            ));
        }
        if let Some(Cell::Str(m)) = vals.get("mode")
            && !matches!(m.as_ref(), "transfer" | "inventory")
        {
            return Err(Error::validation(format!(
                "Unsupported barcode session mode '{m}'."
            )));
        }
        let ids = this.ids();
        if !ids.is_empty() {
            tx.flush().await?;
            let rows = tx
                .query(
                    "SELECT count(*)::int8 FROM stock_barcode_session \
                     WHERE id = ANY($1) AND state <> 'open'",
                    &[&ids],
                )
                .await?;
            let closed: i64 = rows
                .first()
                .ok_or_else(|| Error::internal("Barcode session state check returned no row."))?
                .try_get(0)
                .map_err(db_err)?;
            if closed > 0 {
                return Err(Error::validation(
                    "Completed or cancelled barcode sessions cannot be modified.",
                ));
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<StockBarcodeSession>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        this.as_records()
            .check_access(tx, Operation::Unlink)
            .await?;
        let ids = this.ids();
        if !ids.is_empty() {
            tx.flush().await?;
            let rows = tx
                .query(
                    "SELECT count(*)::int8 FROM stock_barcode_session \
                     WHERE id = ANY($1) AND (state = 'done' OR (mode='transfer' AND EXISTS (
                        SELECT 1 FROM stock_barcode_scan_line line WHERE line.session_id=stock_barcode_session.id)))",
                    &[&ids],
                )
                .await?;
            let done: i64 = rows
                .first()
                .ok_or_else(|| Error::internal("Barcode session unlink check returned no row."))?
                .try_get(0)
                .map_err(db_err)?;
            if done > 0 {
                return Err(Error::user(
                    "Completed sessions and transfers with scan history cannot be deleted.",
                ));
            }
        }
        sup.call(tx, this.as_records(), ()).await
    }

    /// Process the current `barcode_input` string (GS1-128, combined separator, product SKU/barcode,
    /// or location barcode) and update the active transfer or count session.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_process_barcode(
        this: &RecordSet<StockBarcodeSession>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let records = this.as_records().clone();
        records.check_access(tx, Operation::Write).await?;
        let session_id = records.ensure_one()?.int()?;
        tx.savepoint(async move |tx| process_scan(records, tx, session_id).await)
            .await
    }

    /// Complete the scanning session: validates the linked transfer or applies scanned inventory counts.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_validate_session(
        this: &RecordSet<StockBarcodeSession>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let records = this.as_records().clone();
        records.check_access(tx, Operation::Write).await?;
        let session_id = records.ensure_one()?.int()?;
        tx.savepoint(async move |tx| validate_session(records, tx, session_id).await)
            .await
    }

    /// Leave the current pallet and owner before counting another balance in this bin.
    #[method]
    #[rpc(effect=write)]
    pub async fn action_clear_scope(
        this: &RecordSet<StockBarcodeSession>,
        tx: &mut Transaction,
    ) -> Result<()> {
        this.as_records().ensure_one()?;
        this.as_records()
            .write(
                tx,
                RawVals::new()
                    .set_cell("package_id", Cell::Null)
                    .set_cell("owner_id", Cell::Null)
                    .set_cell("exact_scope", Cell::Bool(false))
                    .set_cell("barcode_input", Cell::Null)
                    .set_cell(
                        "last_message",
                        Cell::Str("Pallet and owner cleared.".into()),
                    ),
            )
            .await
    }

    /// Cancel an open barcode scanning session and take its scans off the open transfer.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_cancel_session(
        this: &RecordSet<StockBarcodeSession>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let records = this.as_records().clone();
        records.check_access(tx, Operation::Write).await?;
        let id = records.ensure_one()?.int()?;
        tx.savepoint(async move |tx| cancel_session(&records, tx, id).await)
            .await
    }
}

#[extend(StockMove, addon = "stock_barcode")]
pub struct StockMoveBarcode {
    /// Barcode session that added this product to the transfer.
    #[field(
        many2one,
        comodel = "stock.barcode.session",
        ondelete = "set null",
        index = "btree_not_null",
        readonly = true,
        copy = false,
        string = "Added by Barcode Session"
    )]
    pub scan_session_id: Option<RecId>,
}

#[extend(StockPicking, addon = "stock_barcode")]
pub struct StockPickingBarcode {}

#[methods(StockPicking, addon = "stock_barcode")]
impl StockPickingBarcode {
    #[method(override)]
    async fn _picked_line_pickings(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<Vec<i64>> {
        let mut scanned: Vec<i64> = sup.call(tx, this.as_records(), ()).await?;
        let rows = tx
            .query(
                "SELECT DISTINCT s.picking_id FROM stock_barcode_session s
             WHERE s.picking_id=ANY($1) AND s.mode='transfer' AND s.state<>'cancel'
               AND EXISTS (SELECT 1 FROM stock_barcode_scan_line l WHERE l.session_id=s.id)",
                &[&this.ids()],
            )
            .await?;
        for row in rows {
            scanned.push(row.try_get(0).map_err(db_err)?);
        }
        Ok(scanned)
    }

    /// A backorder decision or a manual validation finishes the same physical transfer.
    #[method(override)]
    #[rpc(effect=write)]
    async fn button_validate(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let (): () = sup.call(tx, this.as_records(), ()).await?;
        let ids = this.ids();
        let uid = this.env().uid();
        tx.flush().await?;
        let rows=tx.query("UPDATE stock_barcode_session s SET state='done',last_message='Transfer completed.',write_uid=$2,write_date=(now() AT TIME ZONE 'UTC')
               FROM stock_picking p WHERE p.id=ANY($1) AND p.state='done' AND s.picking_id=p.id AND s.company_id=p.company_id AND s.mode='transfer' AND s.state='open' RETURNING s.id", &[&ids,&uid]).await?;
        let ids = rows
            .iter()
            .map(|r| r.try_get::<_, i64>(0))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(db_err)?;
        if !ids.is_empty() {
            this.env()
                .records("stock.barcode.session")?
                .browse(ids)?
                .modified_external(tx, &["state", "last_message", "write_date"])
                .await?;
        }
        Ok(())
    }

    /// Open or create a barcode scanning session bound to this transfer.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_open_barcode(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let records = this.as_records();
        records.check_access(tx, Operation::Write).await?;
        let picking_id = records.ensure_one()?.int()?;
        tx.flush().await?;
        tx.query(
            "SELECT id FROM stock_picking WHERE id=$1 FOR UPDATE",
            &[&picking_id],
        )
        .await?;
        let env = records.env();
        let rows = tx
            .query(
                "SELECT id::int8 FROM stock_barcode_session \
                 WHERE picking_id = $1 AND state = 'open' ORDER BY id DESC LIMIT 1",
                &[&picking_id],
            )
            .await?;
        let session_id = if let Some(row) = rows.first() {
            row.try_get::<_, i64>(0).map_err(db_err)?
        } else {
            let p_rows = tx
                .query(
                    "SELECT company_id::int8 FROM stock_picking WHERE id = $1",
                    &[&picking_id],
                )
                .await?;
            let cid: i64 = p_rows
                .first()
                .ok_or_else(|| Error::missing("Transfer not found."))?
                .try_get(0)
                .map_err(db_err)?;
            let mut vals = RawVals::new();
            vals.insert("mode".into(), Cell::Str("transfer".into()));
            vals.insert("picking_id".into(), Cell::Id(picking_id));
            vals.insert("company_id".into(), Cell::Id(cid));
            let created = env
                .records("stock.barcode.session")?
                .create(tx, vec![vals])
                .await?;
            created
                .ids()
                .into_iter()
                .next()
                .ok_or_else(|| Error::invariant("Created barcode session returned no id."))?
        };
        let mut action = ValueMap::new();
        action.insert("type".into(), Value::str("ir.actions.act_window"));
        action.insert("name".into(), Value::str("Barcode Scanning"));
        action.insert("res_model".into(), Value::str("stock.barcode.session"));
        action.insert("res_id".into(), Value::Int(session_id));
        action.insert(
            "views".into(),
            Value::list([Value::list([Value::False, Value::str("form")])]),
        );
        action.insert("target".into(), Value::str("current"));
        Ok(Value::Map(action.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_whole_pallet_labels_from_product_counts() {
        let label = decode_scan_input("(00)123456789012345678", ",").unwrap();
        assert_eq!(
            label.package_reference.as_deref(),
            Some("123456789012345678")
        );
        assert!(label.product_key.is_empty());
        let content =
            decode_scan_input("(00)123456789012345678(01)09501101530003(10)A", ",").unwrap();
        assert_eq!(content.product_key, "09501101530003");
        assert_eq!(content.package_reference, label.package_reference);
        assert_eq!(
            decode_scan_input("PALLET:PACK001", ",")
                .unwrap()
                .package_reference
                .as_deref(),
            Some("PACK001")
        );
    }

    #[test]
    fn decodes_gs1_and_combined_barcodes() {
        let gs1 = decode_scan_input("(01)09501101530003(10)LOT42(30)5", ",").expect("gs1");
        assert_eq!(gs1.product_key, "09501101530003");
        assert_eq!(gs1.lot_name.as_deref(), Some("LOT42"));
        assert_eq!(gs1.quantity, Decimal::from(5));

        let combined = decode_scan_input("MS-001|LOT-9|3", "|").expect("combined");
        assert_eq!(combined.product_key, "MS-001");
        assert_eq!(combined.lot_name.as_deref(), Some("LOT-9"));
        assert_eq!(combined.quantity, Decimal::from(3));

        let plain = decode_scan_input("MS-001", ",").expect("plain");
        assert_eq!(plain.product_key, "MS-001");
        assert_eq!(plain.lot_name, None);
        assert_eq!(plain.quantity, Decimal::ONE);
    }

    #[test]
    fn weight_scans_require_one_product_and_one_positive_quantity() {
        let label = "(01)09506000134352(3203)002500";
        let decoded = decode_scan_input(label, ",").unwrap();
        assert_eq!(decoded.quantity, Decimal::new(2500, 3));
        assert_eq!(decoded.unit, Some(WeightUnit::Pound));
        for raw in [
            "01095060001343523203002500",
            "]C101095060001343523203002500",
        ] {
            assert_eq!(decode_scan_input(raw, ",").unwrap(), decoded);
        }
        for raw in [
            "(3203)000010",
            "(00)123456789012345678(3200)000010",
            "(01)09506000134352(3103)000000",
        ] {
            assert!(decode_scan_input(raw, ",").is_err(), "{raw}");
        }
        for suffix in ["(30)1", "(3100)000001", "(02)09506000134369"] {
            assert!(decode_scan_input(&format!("{label}{suffix}"), ",").is_err());
        }
    }
}
