// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{
    ledger::*,
    models::{Card, Entry, Redeem},
    vouchers,
};
use erp_sdk::Operation;
use erp_sdk::prelude::*;

async fn check_service(tx: &mut Transaction, env: &Env) -> Result<()> {
    if !env.su() && !tx.has_group(env, "membership.group_member_service").await? {
        return Err(Error::access(
            "A member services operator must authorize exchanging points.",
        ));
    }
    Ok(())
}
async fn redeem(
    tx: &mut Transaction,
    owner: &Records,
    reference: &str,
    reward_id: Option<i64>,
    quantity: i32,
) -> Result<i64> {
    check_service(tx, owner.env()).await?;
    if quantity <= 0 || (reward_id.is_some() && quantity > 1000) {
        return Err(Error::validation(
            "Enter positive points or between 1 and 1,000 gift or coupon units.",
        ));
    }
    let (card, p) = card_scope(tx, owner).await?;
    let kind = if reward_id.is_some() {
        "reward"
    } else {
        "point_voucher"
    };
    if let Some(old) = previous(tx, &p, kind, reference).await? {
        if old.cell(tx, "card_id").await? != Cell::Id(card.int()?)
            || old.cell(tx, "reward_id").await? != reward_id.map_or(Cell::Null, Cell::Id)
            || integer(tx, &old, "quantity").await? != quantity
        {
            return Err(mismatch());
        }
        if old.cell(tx, "cancelled").await? == Cell::Bool(true) {
            return Err(Error::validation(
                "This redemption was cancelled. Redeem the points again.",
            ));
        }
        return old.int();
    }
    let points;
    let mut lottery = false;
    if let Some(rid) = reward_id {
        let reward = owner.env().records("membership.reward")?.browse([rid])?;
        reward.check_access(tx, Operation::Read).await?;
        let r = reward.with_env(elevated(reward.env()));
        r.lock_for_update(tx, true).await?;
        if r.cell(tx, "program_id").await? != Cell::Id(p.int()?)
            || r.cell(tx, "active").await? != Cell::Bool(true)
        {
            return Err(Error::validation(
                "Choose an active reward in this program.",
            ));
        }
        let now = day(tx, &p).await?;
        if !matches!(r.cell(tx,"date_from").await?,Cell::Date(d) if d<=now)
            || !matches!(r.cell(tx,"date_to").await?,Cell::Date(d) if d>=now)
        {
            return Err(Error::validation(
                "This reward is outside its issue period.",
            ));
        }
        let taken = integer(tx, &r, "consumed")
            .await?
            .checked_add(quantity)
            .ok_or_else(|| Error::validation("Reward quantity overflow."))?;
        if taken > integer(tx, &r, "quota").await? {
            return Err(Error::validation("Insufficient reward units remain."));
        }
        points = Decimal::from(quantity) * Decimal::from(integer(tx, &r, "points_cost").await?);
        lottery = r.cell(tx, "kind").await? == Cell::Str("lottery".into());
        r.write(tx, RawVals::new().set_cell("consumed", Cell::Int(taken)))
            .await?;
    } else {
        points = Decimal::from(quantity);
    }
    if num(tx, &card, "balance").await? < points {
        return Err(Error::validation(
            "Insufficient points for this redemption.",
        ));
    }
    let cash = points
        .checked_mul(num(tx, &p, "point_value").await?)
        .ok_or_else(|| Error::validation("Redemption value overflow."))?;
    let mut vals = delta(tx, &card, -points)
        .await?
        .set_cell("quantity", Cell::Int(quantity))
        .set_cell("amount", Cell::Decimal(cash));
    if let Some(id) = reward_id {
        vals = vals
            .set_cell("reward_id", Cell::Id(id))
            .set_cell("settlement_value", Cell::Decimal(-cash));
    } else {
        let voucher = vouchers::issue(tx, &p, cash, Some(card.int()?)).await?;
        vals = vals.set_cell("voucher_id", Cell::Id(voucher.int()?));
    }
    let entry = record(tx, &p, kind, reference, vals).await?;
    if lottery {
        let mut coupons = Vec::with_capacity(quantity as usize);
        for _ in 0..quantity {
            coupons.push(
                RawVals::new()
                    .set_cell("entry_id", Cell::Id(entry.int()?))
                    .set_cell("name", Cell::Str(vouchers::code("L")?.into())),
            );
        }
        p.env()
            .records("membership.coupon")?
            .create(tx, coupons)
            .await?;
    }
    entry.int()
}
#[methods(Card, addon = "membership")]
impl Card {
    #[method]
    #[rpc(effect=write)]
    async fn redeem_reward_v1(
        this: &RecordSet<Card>,
        tx: &mut Transaction,
        reference: String,
        reward_id: i64,
        quantity: i64,
    ) -> Result<i64> {
        redeem(
            tx,
            this.as_records(),
            &reference,
            Some(reward_id),
            i32::try_from(quantity).map_err(|_| Error::validation("Invalid quantity."))?,
        )
        .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn redeem_voucher_v1(
        this: &RecordSet<Card>,
        tx: &mut Transaction,
        reference: String,
        points: i64,
    ) -> Result<i64> {
        redeem(
            tx,
            this.as_records(),
            &reference,
            None,
            i32::try_from(points).map_err(|_| Error::validation("Invalid points."))?,
        )
        .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn refresh_balance_v1(this: &RecordSet<Card>, tx: &mut Transaction) -> Result<String> {
        let (card, _) = card_scope(tx, this.as_records()).await?;
        Ok(num(tx, &card, "balance").await?.to_string())
    }
}
#[methods(Redeem, addon = "membership")]
impl Redeem {
    #[method]
    #[rpc(effect=write)]
    async fn action_redeem(this: &RecordSet<Redeem>, tx: &mut Transaction) -> Result<Value> {
        let w = this.as_records();
        w.ensure_one()?;
        w.check_access(tx, Operation::Write).await?;
        let c = w.related(tx, "card_id").await?;
        let reward = match w.cell(tx, "kind").await? {
            Cell::Str(s) if s.as_ref() == "reward" => Some(id(tx, w, "reward_id").await?),
            Cell::Str(s) if s.as_ref() == "voucher" => None,
            _ => return Err(Error::validation("Select a redemption type.")),
        };
        let qty = integer(tx, w, "quantity").await?;
        let entry = redeem(tx, &c, &format!("CS/{}", w.int()?), reward, qty).await?;
        let (model, name, id) = if reward.is_some() {
            ("membership.entry", "Member redemption", entry)
        } else {
            let entry = this.env().records("membership.entry")?.browse([entry])?;
            (
                "membership.voucher",
                "Issued voucher",
                id(tx, &entry, "voucher_id").await?,
            )
        };
        Ok(Value::Json(Arc::new(erp_sdk::serde_json::json!({
            "type":"ir.actions.act_window", "res_model":model, "name":name, "res_id":id,
            "target":"current", "views":[[false,"form"]]
        }))))
    }
}
/// The delivery of a gift. A cancelled one handed nothing over, so it does not count.
async fn delivery(tx: &mut Transaction, entry: &Records) -> Result<Option<Records>> {
    let entry = entry.with_env(elevated(entry.env()));
    let pick = entry.related(tx, "picking_id").await?;
    if pick.is_empty() || pick.cell(tx, "state").await? == Cell::Str("cancel".into()) {
        return Ok(None);
    }
    Ok(Some(pick))
}
#[methods(Entry, addon = "membership")]
impl Entry {
    /// Prepare one outgoing stock transfer. Warehouse personnel confirm the physical handover there.
    #[method]
    #[rpc(effect=write)]
    async fn action_prepare_gift_delivery(
        this: &RecordSet<Entry>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let entry = this.as_records();
        entry.ensure_one()?;
        entry.check_access(tx, Operation::Read).await?;
        entry.lock_for_update(tx, true).await?;
        let program = entry.related(tx, "program_id").await?;
        admit(tx, this.env(), &program).await?;
        let co = company(this.env())?;
        if entry.cell(tx, "company_id").await? != Cell::Id(co) {
            return Err(Error::access("Prepare the gift at its redeeming company."));
        }
        if entry.cell(tx, "cancelled").await? == Cell::Bool(true) {
            return Err(Error::validation(
                "This redemption was cancelled. Redeem the gift again.",
            ));
        }
        if delivery(tx, entry).await?.is_some() {
            return Ok(());
        }
        let reward = entry.related(tx, "reward_id").await?;
        if entry.cell(tx, "kind").await? != Cell::Str("reward".into())
            || reward.is_empty()
            || reward.cell(tx, "kind").await? != Cell::Str("gift".into())
        {
            return Err(Error::validation(
                "Only stock gift redemptions have a delivery.",
            ));
        }
        let cfg = crate::settlement::profile(tx, &elevated(this.env()), program.int()?, co).await?;
        let op = cfg.related(tx, "gift_operation_id").await?;
        if op.is_empty()
            || op.cell(tx, "company_id").await? != Cell::Id(co)
            || op.cell(tx, "code").await? != Cell::Str("outgoing".into())
        {
            return Err(Error::validation(
                "Configure an outgoing gift operation in this company.",
            ));
        }
        let clean = this
            .env()
            .with_context_replaced(erp_sdk::Context::new().with_company_id(co))
            .without_default_overrides();
        let product = reward.related(tx, "product_id").await?;
        let name = entry.cell(tx, "name").await?;
        let common = RawVals::new()
            .set_cell("company_id", Cell::Id(co))
            .set_cell("picking_type_id", Cell::Id(op.int()?))
            .set_cell(
                "location_id",
                Cell::Id(id(tx, &op, "default_location_src_id").await?),
            )
            .set_cell(
                "location_dest_id",
                Cell::Id(id(tx, &op, "default_location_dest_id").await?),
            )
            .set_cell("origin", name.clone());
        let card = entry.related(tx, "card_id").await?;
        let partner = card.cell(tx, "partner_id").await?;
        let unit = id(tx, &product, "uom_id").await?;
        let warehouse = op.cell(tx, "warehouse_id").await?;
        let pick = clean
            .records("stock.picking")?
            .create(
                tx,
                vec![
                    common
                        .clone()
                        .set_cell("partner_id", partner)
                        .set_cell("scheduled_date", Cell::DateTime(DateTime::now())),
                ],
            )
            .await?;
        let qty = Decimal::from(integer(tx, entry, "quantity").await?);
        clean
            .records("stock.move")?
            .create(
                tx,
                vec![
                    common
                        .set_cell("picking_id", Cell::Id(pick.int()?))
                        .set_cell("product_id", Cell::Id(product.int()?))
                        .set_cell("uom_id", Cell::Id(unit))
                        .set_cell("product_uom_qty", Cell::Decimal(qty))
                        .set_cell("date", Cell::DateTime(DateTime::now()))
                        .set_cell("warehouse_id", warehouse),
                ],
            )
            .await?;
        let () = pick.call(tx, "action_confirm", ()).await?;
        entry
            .with_env(elevated(this.env()))
            .write(
                tx,
                RawVals::new().set_cell("picking_id", Cell::Id(pick.int()?)),
            )
            .await
    }

    /// Return the points and the reward units of a redemption that the member has not used.
    #[method]
    #[rpc(effect=write)]
    async fn action_cancel_redemption(this: &RecordSet<Entry>, tx: &mut Transaction) -> Result<()> {
        let entry = this.as_records();
        entry.ensure_one()?;
        entry.check_access(tx, Operation::Read).await?;
        check_service(tx, this.env()).await?;
        if entry.cell(tx, "company_id").await? != Cell::Id(company(this.env())?) {
            return Err(Error::access(
                "Cancel the redemption at the company that recorded it.",
            ));
        }
        entry.lock_for_update(tx, true).await?;
        let entry = entry.with_env(elevated(this.env()));
        if entry.cell(tx, "cancelled").await? == Cell::Bool(true) {
            return Ok(());
        }
        let kind = match entry.cell(tx, "kind").await? {
            Cell::Str(kind) if matches!(kind.as_ref(), "reward" | "point_voucher") => kind,
            _ => {
                return Err(Error::validation(
                    "Only a redemption of points can be cancelled.",
                ));
            }
        };
        if !entry.related(tx, "coupon_ids").await?.is_empty() {
            return Err(Error::validation(
                "The member already holds the lottery coupons of this redemption, so it cannot be cancelled.",
            ));
        }
        if let Some(pick) = delivery(tx, &entry).await? {
            let Cell::Str(name) = pick.cell(tx, "name").await? else {
                return Err(Error::invariant("The gift delivery has no number."));
            };
            return Err(Error::validation(format!(
                "Cancel the gift delivery {name} first. A redemption stays once its gift was delivered."
            )));
        }
        let card = entry.related(tx, "card_id").await?;
        let (card, program) = return_scope(tx, &card).await?;
        cycle(tx, &card, &program).await?;
        let Cell::Date(date) = entry.cell(tx, "date").await? else {
            return Err(Error::invariant("The redemption is missing its date."));
        };
        if date.ymd().0 < integer(tx, &card, "cycle_year").await?
            && program.cell(tx, "annual_reset").await? == Cell::Bool(true)
        {
            return Err(Error::validation(
                "The points of this redemption have expired with their year, so it can no longer be cancelled.",
            ));
        }
        let quantity = integer(tx, &entry, "quantity").await?;
        let reward = entry.related(tx, "reward_id").await?;
        if !reward.is_empty() {
            reward.lock_for_update(tx, true).await?;
            let left = integer(tx, &reward, "consumed").await? - quantity;
            reward
                .write(tx, RawVals::new().set_cell("consumed", Cell::Int(left)))
                .await?;
        }
        let voucher = entry.related(tx, "voucher_id").await?;
        if !voucher.is_empty() {
            vouchers::withdraw(tx, &voucher, &program).await?;
        }
        let points = num(tx, &entry, "points").await?;
        let mut vals = delta(tx, &card, -points)
            .await?
            .set_cell("source_id", Cell::Id(entry.int()?))
            .set_cell("quantity", Cell::Int(quantity))
            .set_cell(
                "settlement_value",
                Cell::Decimal(-num(tx, &entry, "settlement_value").await?),
            );
        for field in ["amount", "reward_id", "voucher_id"] {
            vals = vals.set_cell(field, entry.cell(tx, field).await?);
        }
        let Cell::Str(reference) = entry.cell(tx, "name").await? else {
            return Err(Error::invariant("The redemption is missing its reference."));
        };
        record(tx, &program, &format!("{kind}_cancel"), &reference, vals).await?;
        entry
            .write(tx, RawVals::new().set_cell("cancelled", Cell::Bool(true)))
            .await
    }
}
