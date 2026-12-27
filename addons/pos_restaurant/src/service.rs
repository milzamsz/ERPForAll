// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{
    bills,
    checkout::returned,
    kitchen,
    models::{Check, Register, Session},
};
use erp_sdk::{
    ErrorKind, Operation, SearchOptions,
    prelude::*,
    serde_json::{Value as Json, json},
};

const MAX_ITEMS: usize = 256;
const MAX_GUESTS: i32 = 1000;
const CASHIER: &str = "point_of_sale.group_cashier";
const TAKEAWAY: &str = "Takeaway #";

pub(crate) fn privileged(record: &Records) -> Env {
    record.env().without_default_overrides().sudo(true)
}

pub(crate) async fn write(tx: &mut Transaction, rec: &Records, vals: RawVals) -> Result<()> {
    rec.with_env(privileged(rec)).write(tx, vals).await
}

pub(crate) async fn children(
    tx: &mut Transaction,
    parent: &Records,
    model: &str,
    field: &str,
) -> Result<Records> {
    parent
        .env()
        .records(model)?
        .search(tx, &Domain::field(field)?.eq(parent.int()?))
        .await
}

pub(crate) async fn number(tx: &mut Transaction, record: &Records, field: &str) -> Result<Decimal> {
    match record.cell(tx, field).await? {
        Cell::Decimal(n) => Ok(n),
        _ => Err(Error::invariant(format!("Missing decimal {field}."))),
    }
}

pub(crate) async fn string(tx: &mut Transaction, record: &Records, field: &str) -> Result<String> {
    match record.cell(tx, field).await? {
        Cell::Str(s) => Ok(s.to_string()),
        _ => Err(Error::invariant(format!("Missing text {field}."))),
    }
}

pub(super) async fn linked(
    tx: &mut Transaction,
    rec: &Records,
    field: &str,
    model: &str,
) -> Result<Records> {
    let Cell::Id(id) = rec.cell(tx, field).await? else {
        return Err(Error::invariant(format!("Missing {field}.")));
    };
    visible(tx, rec.env(), model, id).await
}

pub(super) async fn visible(
    tx: &mut Transaction,
    env: &Env,
    model: &str,
    id: i64,
) -> Result<Records> {
    if id <= 0 {
        return Err(Error::validation("Record IDs must be positive."));
    }
    let r = env.records(model)?.browse([id])?;
    r.check_access(tx, Operation::Read).await?;
    if r.exists(tx).await?.is_empty() {
        return Err(Error::validation("The selected record no longer exists."));
    }
    Ok(r)
}

async fn staff(tx: &mut Transaction, env: &Env) -> Result<()> {
    if !env.su() && !tx.has_group(env, CASHIER).await? {
        return Err(Error::access(
            "Restaurant service requires POS cashier access.",
        ));
    }
    Ok(())
}

pub(super) async fn cashier(tx: &mut Transaction, r: &Records) -> Result<()> {
    r.ensure_one()?;
    staff(tx, r.env()).await?;
    r.check_access(tx, Operation::Read).await
}

/// Every cashier of the company serves on a register's shift, but only its owner may read it:
/// it holds the closing figures. The caller's right to the register decides.
async fn served_shift(tx: &mut Transaction, s: &Records) -> Result<Records> {
    s.ensure_one()?;
    staff(tx, s.env()).await?;
    let unavailable = || Error::access("This shift is not available. Reload the terminal.");
    let shift = s.with_env(privileged(s));
    if shift.exists(tx).await?.is_empty() {
        return Err(unavailable());
    }
    let register = config_id(tx, &shift).await?;
    match visible(tx, s.env(), "pos.config", register).await {
        Ok(_) => Ok(shift),
        Err(error) if error.kind() == ErrorKind::Access => Err(unavailable()),
        Err(error) => Err(error),
    }
}

/// Only the cashier who counts the drawer, or a manager, passes the open checks of a shift on.
async fn shift_owner(tx: &mut Transaction, s: &Records) -> Result<()> {
    cashier(tx, s).await?;
    let env = s.env();
    if env.su()
        || s.cell(tx, "cashier_id").await? == Cell::Id(env.uid())
        || tx.has_group(env, "point_of_sale.group_manager").await?
    {
        return Ok(());
    }
    Err(Error::access(
        "Only the cashier of this shift or a retail manager can hand over its checks.",
    ))
}

/// Closing a shift and opening or moving its checks change different rows. Touch the common
/// session so REPEATABLE READ forces a retry instead of closing over an invisible check.
async fn touch(tx: &mut Transaction, shift: &Records) -> Result<()> {
    let Cell::Int(current) = shift.cell(tx, "revision").await? else {
        return Err(Error::invariant("Missing session revision."));
    };
    let next = current
        .checked_add(1)
        .ok_or_else(|| Error::invariant("Session revision exhausted."))?;
    write(
        tx,
        shift,
        RawVals::new().set_cell("revision", Cell::Int(next)),
    )
    .await
}

/// The checks that keep a shift from closing, of every waiter.
async fn active_checks(
    tx: &mut Transaction,
    shift: &Records,
    options: &SearchOptions,
) -> Result<Records> {
    privileged(shift)
        .records("pos.restaurant.check")?
        .search_with(
            tx,
            &(Domain::field("session_id")?.eq(shift.int()?)
                & (Domain::field("state")?.eq("open") | Domain::field("state")?.eq("paid"))),
            options,
        )
        .await
}

/// The next number after every one this shift has used: a finished takeaway, one that moved to a
/// table or one that waits in the next shift does not free its number.
async fn takeaway_name(tx: &mut Transaction, shift: &Records) -> Result<String> {
    let register = config_id(tx, shift).await?;
    let used = privileged(shift)
        .records("pos.restaurant.check")?
        .search(
            tx,
            &(Domain::field("config_id")?.eq(register)
                & Domain::field("session_id.state")?.ne("closed")
                & Domain::field("name")?.like(TAKEAWAY)),
        )
        .await?;
    let mut last = 0u32;
    for check in used.iter() {
        let name = string(tx, &check, "name").await?;
        if let Some(n) = name.strip_prefix(TAKEAWAY).and_then(|n| n.parse().ok()) {
            last = last.max(n);
        }
    }
    Ok(format!("{TAKEAWAY}{}", last.saturating_add(1)))
}

/// A check has no place for a lot, a serial number or bundle choices. Refuse the item before it is
/// cooked: once served, a check that the receipt refuses can be neither paid nor cancelled.
async fn sold_by_quantity(tx: &mut Transaction, product: &Records) -> Result<()> {
    let template = product.related(tx, "product_tmpl_id").await?;
    if template.cell(tx, "type").await? == Cell::Str("combo".into())
        || template.cell(tx, "is_prepacked_bundle").await? == Cell::Bool(true)
    {
        return Err(Error::validation(
            "A restaurant check cannot hold a bundle. Add its items one by one, or sell it in the Retail Terminal.",
        ));
    }
    if product.cell(tx, "is_storable").await? == Cell::Bool(true)
        && template.cell(tx, "tracking").await? != Cell::Str("none".into())
    {
        return Err(Error::validation(
            "A restaurant check cannot hold a product with lot or serial numbers. Sell it in the Retail Terminal, where you can enter its number.",
        ));
    }
    Ok(())
}

pub(super) async fn session(tx: &mut Transaction, check: &Records) -> Result<Records> {
    linked(tx, check, "session_id", "pos.session").await
}

fn check_revision(actual: i32, expected: i64) -> Result<i32> {
    if i64::from(actual) != expected {
        return Err(Error::conflict(
            "The restaurant check was changed. Reload the check before retrying.",
        ));
    }
    actual
        .checked_add(1)
        .ok_or_else(|| Error::invariant("Check revision exhausted."))
}

pub(super) async fn lock_check(
    tx: &mut Transaction,
    rec: &Records,
    expected: i64,
    allow_paid: bool,
) -> Result<i32> {
    cashier(tx, rec).await?;
    rec.lock_for_update(tx, true).await?;
    let state = string(tx, rec, "state").await?;
    if state != "open" && !(allow_paid && state == "paid") {
        return Err(Error::validation(
            "This check is no longer open for this operation.",
        ));
    }
    let Cell::Int(rev) = rec.cell(tx, "revision").await? else {
        return Err(Error::invariant("Missing check revision."));
    };
    check_revision(rev, expected)
}

pub(super) async fn bump(tx: &mut Transaction, c: &Records, rev: i32, vals: RawVals) -> Result<()> {
    write(tx, c, vals.set_cell("revision", Cell::Int(rev))).await
}

async fn check_scope(
    tx: &mut Transaction,
    config: i64,
    record: &Records,
    table: bool,
) -> Result<()> {
    let owner = if table {
        linked(tx, record, "floor_id", "pos.restaurant.floor").await?
    } else {
        record.clone()
    };
    if owner.cell(tx, "config_id").await? != Cell::Id(config) {
        return Err(Error::validation(
            "Choose a table or station from this point of sale.",
        ));
    }
    Ok(())
}

async fn config_id(tx: &mut Transaction, record: &Records) -> Result<i64> {
    let Cell::Id(id) = record.cell(tx, "config_id").await? else {
        return Err(Error::invariant("Missing POS configuration."));
    };
    Ok(id)
}

pub(super) fn parsed(payload: &str) -> Result<Json> {
    if payload.len() > 65_536 {
        return Err(Error::validation(
            "Restaurant requests are limited to 64 KiB.",
        ));
    }
    erp_sdk::serde_json::from_str(payload)
        .map_err(|_| Error::validation("Invalid restaurant request JSON."))
}

pub(super) fn result(v: Json) -> Value {
    Value::Json(Arc::new(v))
}

#[extend(Session, addon = "pos_restaurant")]
pub struct DiningSession {}

#[methods(Session, addon = "pos_restaurant")]
impl DiningSession {
    #[method]
    #[rpc(effect=write)]
    async fn open_check_v1(
        this: &RecordSet<Session>,
        tx: &mut Transaction,
        name: String,
        guests: i64,
        table_id: Option<i64>,
    ) -> Result<Value> {
        let s = &served_shift(tx, this.as_records()).await?;
        s.lock_for_update(tx, true).await?;
        if string(tx, s, "state").await? != "open" {
            return Err(Error::validation("Open the POS session first."));
        }
        let name = if name.trim().is_empty() && table_id.is_none() {
            takeaway_name(tx, s).await?
        } else {
            name
        };
        if name.trim().is_empty()
            || name.chars().count() > 100
            || !(1..=i64::from(MAX_GUESTS)).contains(&guests)
        {
            return Err(Error::validation(
                "A check needs a name (up to 100 characters) and 1 to 1000 guests.",
            ));
        }
        let mut vals = RawVals::new()
            .set_cell("name", Cell::Str(name.trim().into()))
            .set_cell("session_id", Cell::Id(s.int()?))
            .set_cell("guests", Cell::Int(guests as i32))
            .set_cell(
                "service_mode",
                Cell::Str(
                    if table_id.is_some() {
                        "dine_in"
                    } else {
                        "takeaway"
                    }
                    .into(),
                ),
            );
        if let Some(id) = table_id {
            let table = visible(tx, this.env(), "pos.restaurant.table", id).await?;
            let cfg = config_id(tx, s).await?;
            check_scope(tx, cfg, &table, true).await?;
            vals.insert("table_id".into(), Cell::Id(id));
        }
        touch(tx, s).await?;
        let check = privileged(s)
            .records("pos.restaurant.check")?
            .create(tx, vec![vals])
            .await?;
        Ok(result(json!({"check_id":check.int()?,"revision":1})))
    }

    #[method(override)]
    async fn _pos_before_close_v1(
        this: &RecordSet<Session>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let s = this.as_records();
        for row in s.iter() {
            // Session close already authorized and locked the session.
            let pending = active_checks(tx, &row, &SearchOptions::new().limit(1)).await?;
            if !pending.is_empty() {
                return Err(Error::validation(
                    "This shift still has open restaurant checks. Settle or cancel them and serve the paid orders, or hand them over to the next shift in Floor & Kitchen. Then close the shift.",
                ));
            }
        }
        sup.call(tx, s, ()).await
    }

    /// The scheduled shifts of this register that can take over its checks. An ordinary cashier
    /// cannot read a colleague's shift, so only what the choice needs is returned.
    #[method]
    #[rpc(effect=read)]
    async fn handover_shifts_v1(this: &RecordSet<Session>, tx: &mut Transaction) -> Result<Value> {
        let s = this.as_records();
        shift_owner(tx, s).await?;
        let register = config_id(tx, s).await?;
        let now = tx.now().unwrap_or_else(DateTime::now);
        let shifts = privileged(s)
            .records("pos.session")?
            .search_with(
                tx,
                &(Domain::field("config_id")?.eq(register)
                    & Domain::field("state")?.eq("scheduled")
                    & Domain::field("ends_at")?.gt(now.to_string())),
                &SearchOptions::new().order("starts_at, id").limit(20),
            )
            .await?;
        let mut rows = Vec::new();
        for shift in shifts.iter() {
            let cashier = shift.related(tx, "cashier_id").await?;
            let Cell::DateTime(starts_at) = shift.cell(tx, "starts_at").await? else {
                return Err(Error::invariant("Missing shift start."));
            };
            rows.push(json!({"id":shift.int()?,"name":string(tx, &shift, "name").await?,
                "cashier":string(tx, &cashier, "display_name").await?,"starts_at":starts_at.to_string()}));
        }
        Ok(result(json!(rows)))
    }

    /// Move every open or unserved check to the next shift, so that this one can close while
    /// guests are still eating. Receipts and cash stay with the shift that took the payment.
    #[method]
    #[rpc(effect=write)]
    async fn hand_over_checks_v1(
        this: &RecordSet<Session>,
        tx: &mut Transaction,
        target_session_id: i64,
    ) -> Result<i64> {
        let s = this.as_records();
        shift_owner(tx, s).await?;
        // One answer for every shift that cannot take over: the caller may not read them.
        let unavailable = || Error::validation("Choose a scheduled shift of the same register.");
        if target_session_id <= 0 {
            return Err(unavailable());
        }
        let next = privileged(s)
            .records("pos.session")?
            .browse([target_session_id])?;
        if next.exists(tx).await?.is_empty()
            || config_id(tx, &next).await? != config_id(tx, s).await?
        {
            return Err(unavailable());
        }
        // Checkout locks its check before the shift. Keep that order.
        let checks = active_checks(tx, s, &SearchOptions::new().order("id")).await?;
        checks.lock_for_update(tx, true).await?;
        s.lock_for_update(tx, true).await?;
        next.lock_for_update(tx, true).await?;
        if string(tx, &next, "state").await? != "scheduled" {
            return Err(unavailable());
        }
        if checks.is_empty() {
            return Err(Error::validation(
                "This shift has no open restaurant checks to hand over.",
            ));
        }
        touch(tx, s).await?;
        touch(tx, &next).await?;
        for check in checks.iter() {
            let Cell::Int(current) = check.cell(tx, "revision").await? else {
                return Err(Error::invariant("Missing check revision."));
            };
            let revision = check_revision(current, i64::from(current))?;
            let vals = RawVals::new().set_cell("session_id", Cell::Id(next.int()?));
            bump(tx, &check, revision, vals).await?;
        }
        i64::try_from(checks.len()).map_err(|_| Error::invariant("Too many restaurant checks."))
    }
}

#[extend(Register, addon = "pos_restaurant")]
pub struct DiningRegister {}

#[methods(Register, addon = "pos_restaurant")]
impl DiningRegister {
    /// The open shift of this register for every waiter and kitchen screen: who runs it and what it
    /// sells, never its cash figures. A device names the shift it already shows to save the catalog.
    #[method]
    #[rpc(effect=write)]
    async fn dining_shift_v1(
        this: &RecordSet<Register>,
        tx: &mut Transaction,
        known_session_id: Option<i64>,
    ) -> Result<Value> {
        let register = this.as_records();
        cashier(tx, register).await?;
        let shift = privileged(register)
            .records("pos.session")?
            .search(tx, &Domain::field("live_register_id")?.eq(register.int()?))
            .await?;
        if shift.is_empty() {
            return Ok(result(json!({"session":null,"catalog":null})));
        }
        let owner = shift.related(tx, "cashier_id").await?;
        let catalog = if known_session_id == Some(shift.int()?) {
            Json::Null
        } else {
            returned(shift.call(tx, "catalog_v1", ()).await?)?
        };
        Ok(result(json!({
            "session":{"id":shift.int()?,"name":string(tx, &shift, "name").await?,
                "cashier_id":[owner.int()?,string(tx, &owner, "display_name").await?],"state":"open"},
            "catalog":catalog
        })))
    }
}

#[methods(Check, addon = "pos_restaurant")]
impl Check {
    #[method]
    #[rpc(effect=write)]
    async fn add_item_v1(
        this: &RecordSet<Check>,
        tx: &mut Transaction,
        expected_revision: i64,
        item: String,
    ) -> Result<Value> {
        let c = this.as_records();
        let revision = lock_check(tx, c, expected_revision, false).await?;
        let item = parsed(&item)?;
        if item.as_object().is_none_or(|m| {
            m.keys().any(|k| {
                !["product_id", "station_id", "course", "qty", "note"].contains(&k.as_str())
            })
        }) {
            return Err(Error::validation("Invalid restaurant item fields."));
        }
        let id = |key: &str| {
            item[key]
                .as_i64()
                .filter(|n| *n > 0)
                .ok_or_else(|| Error::validation(format!("A positive {key} is required.")))
        };
        let product_id = id("product_id")?;
        let station_id = id("station_id")?;
        let course = id("course")?;
        let quantity = line_qty(
            item["qty"]
                .as_str()
                .ok_or_else(|| Error::validation("Specify qty as a decimal string."))?,
        )?;
        let note = match &item["note"] {
            Json::Null => None,
            Json::String(s) => Some(s.as_str()),
            _ => return Err(Error::validation("The kitchen note must be text.")),
        };
        if quantity.is_zero()
            || !(1..=99).contains(&course)
            || note.as_ref().is_some_and(|v| v.chars().count() > 256)
        {
            return Err(Error::validation(
                "Specify a positive item quantity, course 1–99 and a note up to 256 characters.",
            ));
        }
        let cfg = config_id(tx, c).await?;
        let station = visible(tx, c.env(), "pos.restaurant.station", station_id).await?;
        check_scope(tx, cfg, &station, false).await?;
        let product = visible(tx, c.env(), "product.product", product_id).await?;
        let assortment = visible(tx, c.env(), "pos.config", cfg)
            .await?
            .cell(tx, "product_ids")
            .await?;
        if !matches!(assortment, Cell::Ids(ids) if ids.iter().any(|id|id.get()==product_id)) {
            return Err(Error::validation(
                "Choose an item from the register assortment.",
            ));
        }
        sold_by_quantity(tx, &product).await?;
        if children(tx, c, "pos.restaurant.line", "check_id")
            .await?
            .ids()
            .len()
            >= MAX_ITEMS
        {
            return Err(Error::validation(
                "A restaurant check supports at most 256 item lines.",
            ));
        }
        let mut vals = RawVals::new()
            .set_cell("check_id", Cell::Id(c.int()?))
            .set_cell("product_id", Cell::Id(product_id))
            .set_cell("station_id", Cell::Id(station_id))
            .set_cell("course", Cell::Int(course as i32))
            .set_cell("qty", Cell::Decimal(quantity));
        if let Some(note) = note {
            vals.insert("note".into(), Cell::Str(note.into()));
        }
        let line = privileged(c)
            .records("pos.restaurant.line")?
            .create(tx, vec![vals])
            .await?;
        bump(tx, c, revision, RawVals::new()).await?;
        Ok(result(json!({"line_id":line.int()?,"revision":revision})))
    }

    #[method]
    #[rpc(effect=write)]
    async fn change_quantity_v1(
        this: &RecordSet<Check>,
        tx: &mut Transaction,
        expected_revision: i64,
        line_id: i64,
        qty: String,
    ) -> Result<i64> {
        let c = this.as_records();
        let rev = lock_check(tx, c, expected_revision, false).await?;
        let line = visible(tx, c.env(), "pos.restaurant.line", line_id).await?;
        if line.cell(tx, "check_id").await? != Cell::Id(c.int()?) {
            return Err(Error::validation("Item belongs to another check."));
        }
        let qty = line_qty(&qty)?;
        kitchen::reduce(tx, &line, qty).await?;
        write(
            tx,
            &line,
            RawVals::new().set_cell("qty", Cell::Decimal(qty)),
        )
        .await?;
        bump(tx, c, rev, RawVals::new()).await?;
        Ok(i64::from(rev))
    }

    #[method]
    #[rpc(effect=write)]
    async fn send_course_v1(
        this: &RecordSet<Check>,
        tx: &mut Transaction,
        expected_revision: i64,
        course: i64,
    ) -> Result<Value> {
        let c = this.as_records();
        let rev = lock_check(tx, c, expected_revision, false).await?;
        let course = i32::try_from(course)
            .ok()
            .filter(|v| (1..=99).contains(v))
            .ok_or_else(|| Error::validation("Choose a course from 1 to 99."))?;
        let lines = children(tx, c, "pos.restaurant.line", "check_id").await?;
        let mut tickets = Vec::new();
        for l in lines.iter() {
            if l.cell(tx, "course").await? == Cell::Int(course)
                && let Some(id) = kitchen::send(tx, &l).await?
            {
                tickets.push(id);
            }
        }
        if tickets.is_empty() {
            return Err(Error::validation("This course has no unsent items."));
        }
        bump(tx, c, rev, RawVals::new()).await?;
        Ok(result(json!({"revision":rev,"ticket_ids":tickets})))
    }

    #[method]
    #[rpc(effect=write)]
    async fn update_ticket_v1(
        this: &RecordSet<Check>,
        tx: &mut Transaction,
        expected_revision: i64,
        ticket_id: i64,
        state: String,
    ) -> Result<i64> {
        let c = this.as_records();
        let rev = lock_check(tx, c, expected_revision, true).await?;
        let ticket = visible(tx, c.env(), "pos.restaurant.ticket", ticket_id).await?;
        let line = linked(tx, &ticket, "line_id", "pos.restaurant.line").await?;
        if line.cell(tx, "check_id").await? != Cell::Id(c.int()?) {
            return Err(Error::validation("Ticket belongs to another check."));
        }
        kitchen::transition(&string(tx, &ticket, "state").await?, &state)?;
        write(
            tx,
            &ticket,
            RawVals::new().set_cell("state", Cell::Str(state.into())),
        )
        .await?;
        let mut vals = RawVals::new();
        if string(tx, c, "state").await? == "paid" && kitchen::finished(tx, c).await? {
            vals.insert("state".into(), Cell::Str("closed".into()));
        }
        bump(tx, c, rev, vals).await?;
        Ok(i64::from(rev))
    }

    /// A waiter confirms delivery of the entire check, including kitchens using paper slips.
    #[method]
    #[rpc(effect=write)]
    async fn serve_all_v1(
        this: &RecordSet<Check>,
        tx: &mut Transaction,
        expected_revision: i64,
    ) -> Result<i64> {
        let check = this.as_records();
        let rev = lock_check(tx, check, expected_revision, true).await?;
        let paid = string(tx, check, "state").await? == "paid";
        if !paid {
            for line in children(tx, check, "pos.restaurant.line", "check_id")
                .await?
                .iter()
            {
                if kitchen::dispatched(tx, &line).await? < number(tx, &line, "qty").await? {
                    return Err(Error::validation(
                        "Send every item to the kitchen before marking the check served.",
                    ));
                }
            }
        }
        // Check the caller can see the whole set before marking any ticket served.
        let pending = privileged(check)
            .records("pos.restaurant.ticket")?
            .search(tx, &kitchen::pending_tickets(check)?)
            .await?
            .with_env(check.env().clone());
        if pending.is_empty() {
            return Err(Error::validation(
                "There are no remaining tickets to serve.",
            ));
        }
        pending.check_access(tx, Operation::Read).await?;
        write(
            tx,
            &pending,
            RawVals::new().set_cell("state", Cell::Str("served".into())),
        )
        .await?;
        let mut vals = RawVals::new();
        if paid {
            vals.insert("state".into(), Cell::Str("closed".into()));
        }
        bump(tx, check, rev, vals).await?;
        Ok(i64::from(rev))
    }

    #[method]
    #[rpc(effect=write)]
    async fn set_guests_v1(
        this: &RecordSet<Check>,
        tx: &mut Transaction,
        expected_revision: i64,
        guests: i64,
    ) -> Result<i64> {
        let check = this.as_records();
        let rev = lock_check(tx, check, expected_revision, false).await?;
        if !(1..=i64::from(MAX_GUESTS)).contains(&guests) {
            return Err(Error::validation("Enter 1 to 1000 guests."));
        }
        bump(
            tx,
            check,
            rev,
            RawVals::new().set_cell("guests", Cell::Int(guests as i32)),
        )
        .await?;
        Ok(i64::from(rev))
    }

    #[method]
    #[rpc(effect=write)]
    async fn move_table_v1(
        this: &RecordSet<Check>,
        tx: &mut Transaction,
        expected_revision: i64,
        table_id: i64,
    ) -> Result<i64> {
        let c = this.as_records();
        let rev = lock_check(tx, c, expected_revision, false).await?;
        let table = visible(tx, c.env(), "pos.restaurant.table", table_id).await?;
        let cfg = config_id(tx, c).await?;
        check_scope(tx, cfg, &table, true).await?;
        let mut vals = RawVals::new()
            .set_cell("table_id", Cell::Id(table_id))
            .set_cell("service_mode", Cell::Str("dine_in".into()));
        // A check named after its table follows it, because the next guests there open a check of
        // that name.
        if let Cell::Id(left) = c.cell(tx, "table_id").await? {
            let left = visible(tx, c.env(), "pos.restaurant.table", left).await?;
            if left.cell(tx, "name").await? == c.cell(tx, "name").await? {
                vals.insert("name".into(), table.cell(tx, "name").await?);
            }
        }
        bump(tx, c, rev, vals).await?;
        Ok(i64::from(rev))
    }

    #[method]
    #[rpc(effect=write)]
    async fn merge_check_v1(
        this: &RecordSet<Check>,
        tx: &mut Transaction,
        expected_revision: i64,
        source_id: i64,
        source_revision: i64,
    ) -> Result<i64> {
        let dest = this.as_records();
        let source = visible(tx, dest.env(), "pos.restaurant.check", source_id).await?;
        if dest.int()? == source_id {
            return Err(Error::validation("Select two different checks."));
        }
        let (drev, srev) = if dest.int()? < source_id {
            (
                lock_check(tx, dest, expected_revision, false).await?,
                lock_check(tx, &source, source_revision, false).await?,
            )
        } else {
            let srev = lock_check(tx, &source, source_revision, false).await?;
            (lock_check(tx, dest, expected_revision, false).await?, srev)
        };
        if dest.cell(tx, "session_id").await? != source.cell(tx, "session_id").await? {
            return Err(Error::validation(
                "Checks can merge only within the same POS session.",
            ));
        }
        let (Cell::Int(a), Cell::Int(b)) = (
            dest.cell(tx, "guests").await?,
            source.cell(tx, "guests").await?,
        ) else {
            return Err(Error::invariant("Missing guest count."));
        };
        let lines = children(tx, &source, "pos.restaurant.line", "check_id").await?;
        let destination_items = children(tx, dest, "pos.restaurant.line", "check_id").await?;
        if a + b > MAX_GUESTS || lines.ids().len() + destination_items.ids().len() > MAX_ITEMS {
            return Err(Error::validation(
                "The merged check would exceed 1000 guests or 256 items.",
            ));
        }
        if !lines.is_empty() {
            write(
                tx,
                &lines,
                RawVals::new().set_cell("check_id", Cell::Id(dest.int()?)),
            )
            .await?;
        }
        bump(
            tx,
            &source,
            srev,
            RawVals::new()
                .set_cell("state", Cell::Str("merged".into()))
                .set_cell("merged_into_id", Cell::Id(dest.int()?)),
        )
        .await?;
        bump(
            tx,
            dest,
            drev,
            RawVals::new().set_cell("guests", Cell::Int(a + b)),
        )
        .await?;
        Ok(i64::from(drev))
    }

    #[method]
    #[rpc(effect=write)]
    async fn cancel_check_v1(
        this: &RecordSet<Check>,
        tx: &mut Transaction,
        expected_revision: i64,
    ) -> Result<i64> {
        let c = this.as_records();
        let rev = lock_check(tx, c, expected_revision, false).await?;
        let served_items = c
            .env()
            .records("pos.restaurant.ticket")?
            .search_with(
                tx,
                &(Domain::field("line_id.check_id")?.eq(c.int()?)
                    & Domain::field("state")?.eq("served")),
                &SearchOptions::new().limit(1),
            )
            .await?;
        if !served_items.is_empty() {
            return Err(Error::validation(
                "Served portions cannot be cancelled. Use a POS return.",
            ));
        }
        for l in children(tx, c, "pos.restaurant.line", "check_id")
            .await?
            .iter()
        {
            kitchen::reduce(tx, &l, Decimal::ZERO).await?;
            write(
                tx,
                &l,
                RawVals::new().set_cell("qty", Cell::Decimal(Decimal::ZERO)),
            )
            .await?;
        }
        bump(
            tx,
            c,
            rev,
            RawVals::new().set_cell("state", Cell::Str("cancelled".into())),
        )
        .await?;
        Ok(i64::from(rev))
    }
}

fn line_qty(text: &str) -> Result<Decimal> {
    let qty = bills::dec(text)?;
    if qty < Decimal::ZERO || qty > Decimal::from(1_000_000) || qty.normalize().scale() > 6 {
        return Err(Error::validation(
            "Quantity must be 0–1,000,000 with at most six decimal places.",
        ));
    }
    Ok(qty)
}

use crate::models::Ticket;

/// Kitchen staff can also advance a ticket from its native form. Route through the same
/// aggregate and revision check used by a future kitchen screen.
async fn advance_ticket(tx: &mut Transaction, t: &Records, next: &str) -> Result<()> {
    cashier(tx, t).await?;
    let item = linked(tx, t, "line_id", "pos.restaurant.line").await?;
    let check = linked(tx, &item, "check_id", "pos.restaurant.check").await?;
    let Cell::Int(rev) = check.cell(tx, "revision").await? else {
        return Err(Error::invariant("Missing check revision."));
    };
    let _: i64 = check
        .call(
            tx,
            "update_ticket_v1",
            (i64::from(rev), t.int()?, next.to_owned()),
        )
        .await?;
    Ok(())
}

#[methods(Ticket, addon = "pos_restaurant")]
impl Ticket {
    #[method]
    #[rpc(effect=write)]
    async fn action_ready(this: &RecordSet<Ticket>, tx: &mut Transaction) -> Result<()> {
        advance_ticket(tx, this.as_records(), "ready").await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_serve(this: &RecordSet<Ticket>, tx: &mut Transaction) -> Result<()> {
        advance_ticket(tx, this.as_records(), "served").await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn revisions_detect_cross_terminal_conflict() {
        assert_eq!(check_revision(8, 8).unwrap(), 9);
        assert!(check_revision(8, 7).is_err());
    }
    #[test]
    fn quantity_preserves_precision_and_checks_bounds() {
        for bad in ["1.0000001", "-1", "1000001", "x"] {
            assert!(line_qty(bad).is_err());
        }
        assert_eq!(line_qty("0.125").unwrap(), Decimal::new(125, 3));
    }
}
