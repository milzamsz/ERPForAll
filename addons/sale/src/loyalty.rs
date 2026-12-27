// SPDX-License-Identifier: MIT OR Apache-2.0
//! Promotions, Loyalty Programs & Coupons (`loyalty.program`, `loyalty.rule`, `loyalty.reward`,
//! `loyalty.card`, and `sale.loyalty.coupon.wizard`).

use std::collections::BTreeSet;

use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RoundingTable};
use erp_sdk::Operation;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;

use crate::amounts::Head;
use crate::order::{SaleOrder, strip_default_context};

/// Pure exact-decimal loyalty reward discount calculation.
/// For `discount_mode == "percent"`, computes `price * discount / 100` (rounded to 2dp).
/// For `discount_mode == "per_order"`, caps the fixed reward at `price`.
pub fn compute_loyalty_reward_discount(
    price: Decimal,
    discount: Decimal,
    discount_mode: &str,
) -> Result<Decimal> {
    if price <= Decimal::ZERO {
        return Err(Error::user(
            "Add at least one positive order line before redeeming a coupon.",
        ));
    }
    if discount <= Decimal::ZERO {
        return Err(Error::user("Reward discount must be greater than zero."));
    }
    match discount_mode {
        "percent" => {
            if discount > Decimal::from(100) {
                return Err(Error::user("Reward percentage cannot exceed 100%."));
            }
            let raw = price
                .checked_mul(discount)
                .and_then(|v| v.checked_div(Decimal::from(100)))
                .ok_or_else(|| Error::validation("Reward discount calculation overflowed."))?;
            Ok(raw.round_dp(2))
        }
        "per_order" => Ok(discount.min(price).round_dp(2)),
        other => Err(Error::validation(format!(
            "Unknown loyalty discount mode '{other}'."
        ))),
    }
}

fn db(err: impl std::fmt::Display) -> Error {
    Error::db(format!("Loyalty query failed: {err}"))
}

/// `loyalty.program`: coupon, promotion, or loyalty card program.
#[model(
    name = "loyalty.program",
    description = "Discount & Loyalty Program",
    order = "name, id",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "ancestor", empty = "deny")
)]
pub struct LoyaltyProgram {
    /// Program name.
    #[field(char, required = true, string = "Program Name")]
    pub name: Option<Arc<str>>,
    /// Program category.
    #[field(
        selection,
        selection = [
            ("coupons", "Coupons"),
            ("promotion", "Promotions"),
            ("loyalty", "Loyalty Cards"),
        ],
        required = true,
        default = "coupons",
        string = "Program Type"
    )]
    pub program_type: Option<Arc<str>>,
    /// How this program is applied: with a code. `auto` stays readable for programs stored by an
    /// earlier version; no order ever applied one by itself.
    #[field(
        selection,
        selection = [("with_code", "Use a code"), ("auto", "Automatic")],
        required = true,
        copy = false,
        default = "with_code",
        string = "Trigger"
    )]
    pub trigger: Option<Arc<str>>,
    /// Active flag.
    #[field(boolean, default = true, string = "Active")]
    pub active: bool,
    /// Owning company.
    #[field(many2one, comodel = "res.company", required = true, string = "Company")]
    pub company_id: Option<RecId>,
    /// Company currency.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Optional start date.
    #[field(date, string = "Start Date")]
    pub date_from: Option<Date>,
    /// Optional end date.
    #[field(date, string = "End Date")]
    pub date_to: Option<Date>,
    /// Conditional rules (minimum order amount/qty, promo code).
    #[field(
        one2many,
        comodel = "loyalty.rule",
        inverse_name = "program_id",
        string = "Rules"
    )]
    pub rule_ids: Vec<RecId>,
    /// Rewards granted when redeemed.
    #[field(
        one2many,
        comodel = "loyalty.reward",
        inverse_name = "program_id",
        string = "Rewards"
    )]
    pub reward_ids: Vec<RecId>,
    /// Issued coupons / loyalty cards.
    #[field(
        one2many,
        comodel = "loyalty.card",
        inverse_name = "program_id",
        string = "Coupons & Cards"
    )]
    pub card_ids: Vec<RecId>,
    /// Count of issued cards.
    #[field(integer, compute = "_compute_coupon_count", string = "Coupons")]
    pub coupon_count: i32,
}

#[methods(LoyaltyProgram, addon = "sale")]
impl LoyaltyProgram {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<LoyaltyProgram>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        if names.iter().any(|n| n == "company_id")
            && !values.contains_key("company_id")
            && let Some(cid) = this.env().company_id()?
        {
            values.insert("company_id".to_owned(), Value::Int(cid));
        }
        Ok(values)
    }

    #[constrains("trigger")]
    async fn _check_trigger(this: &RecordSet<LoyaltyProgram>, tx: &mut Transaction) -> Result<()> {
        if this
            .mapped(tx, LoyaltyProgram::TRIGGER)
            .await?
            .iter()
            .any(|trigger| trigger.as_deref() == Some("auto"))
        {
            return Err(Error::validation(
                "Automatic promotions are not available for sales orders. Give the program a promo code or generate coupons.",
            ));
        }
        Ok(())
    }

    #[compute(depends = ["card_ids"])]
    async fn _compute_coupon_count(
        this: &RecordSet<LoyaltyProgram>,
        tx: &mut Transaction,
        out: &mut Assign<'_, LoyaltyProgram>,
    ) -> Result<()> {
        tx.flush().await?;
        let real_ids: Vec<i64> = this
            .as_records()
            .rec_ids()
            .iter()
            .filter_map(|r| r.as_real().map(|id| id.get()))
            .collect();
        let mut counts = std::collections::BTreeMap::<i64, i32>::new();
        if !real_ids.is_empty() {
            let rows = tx
                .query(
                    "SELECT program_id::int8, count(*)::int4 FROM loyalty_card \
                     WHERE program_id = ANY($1) GROUP BY program_id",
                    &[&real_ids],
                )
                .await?;
            for row in rows {
                let pid: i64 = row.try_get(0).map_err(db)?;
                let cnt: i32 = row.try_get(1).map_err(db)?;
                counts.insert(pid, cnt);
            }
        }
        for (i, rid) in this.as_records().rec_ids().iter().enumerate() {
            let cnt = rid
                .as_real()
                .and_then(|r| counts.get(&r.get()).copied())
                .unwrap_or(0);
            out.set(i, LoyaltyProgram::COUPON_COUNT, cnt)?;
        }
        Ok(())
    }

    /// Issues a fresh coupon code (`COUP-00001`) with 1 point for immediate use on orders.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_generate_coupon(
        this: &RecordSet<LoyaltyProgram>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let prog = this.ensure_one()?;
        prog.as_records().check_access(tx, Operation::Write).await?;
        let card_model = prog.env().records("loyalty.card")?;
        card_model.check_access(tx, Operation::Create).await?;
        let pid = prog.as_records().ids()[0];
        let rows = tx
            .query(
                "SELECT nextval(pg_get_serial_sequence('loyalty_card', 'id'))::int8",
                &[],
            )
            .await?;
        let next: i64 = rows
            .first()
            .ok_or_else(|| Error::invariant("Failed to allocate next loyalty coupon number."))?
            .try_get(0)
            .map_err(db)?;
        let code = format!("COUP-{next:05}");
        let mut vals = RawVals::new();
        vals.insert("program_id".into(), Cell::Id(pid));
        vals.insert("code".into(), Cell::Str(code.as_str().into()));
        vals.insert("points".into(), Cell::Decimal(Decimal::ONE));
        card_model.create(tx, vec![vals]).await?;
        tx.invalidate_records(prog.as_records(), Some(&["card_ids", "coupon_count"]))
            .await?;
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.client",
            "tag": "display_notification",
            "params": {
                "message": format!("Generated coupon code {code}."),
                "type": "success",
            },
        }))))
    }
}

/// `loyalty.rule`: eligibility rule (minimum quantity/amount or promo code).
#[model(
    name = "loyalty.rule",
    description = "Loyalty Rule",
    order = "id",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "ancestor", empty = "deny")
)]
pub struct LoyaltyRule {
    /// Parent program.
    #[field(
        many2one,
        comodel = "loyalty.program",
        required = true,
        ondelete = "cascade",
        string = "Program"
    )]
    pub program_id: Option<RecId>,
    /// Owning company.
    #[field(
        many2one,
        comodel = "res.company",
        related = "program_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Currency.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Optional promo code that activates this rule.
    #[field(char, string = "Promo Code")]
    pub code: Option<Arc<str>>,
    /// Minimum product quantity required on the order.
    #[field(float, digits = (16, 2), default = 0, string = "Minimum Quantity")]
    pub minimum_qty: Decimal,
    /// Minimum untaxed order amount required.
    #[field(monetary, currency_field = "currency_id", string = "Minimum Purchase")]
    pub minimum_amount: Decimal,
    /// Points for a qualifying order. No order grants points yet, so no screen shows it: a Sales
    /// Administrator enters the points of a card.
    #[field(float, digits = (16, 2), default = 1, string = "Grant Points")]
    pub reward_point_amount: Decimal,
}

#[methods(LoyaltyRule, addon = "sale")]
impl LoyaltyRule {}

/// `loyalty.reward`: discount reward granted by a loyalty program.
#[model(
    name = "loyalty.reward",
    description = "Loyalty Reward",
    order = "id",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "ancestor", empty = "deny")
)]
pub struct LoyaltyReward {
    /// Parent program.
    #[field(
        many2one,
        comodel = "loyalty.program",
        required = true,
        ondelete = "cascade",
        string = "Program"
    )]
    pub program_id: Option<RecId>,
    /// Owning company.
    #[field(
        many2one,
        comodel = "res.company",
        related = "program_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Currency.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Description shown on the discount line of the sales order.
    #[field(char, required = true, string = "Description")]
    pub description: Option<Arc<str>>,
    /// Reward mode.
    #[field(
        selection,
        selection = [
            ("percent", "Percent (%)"),
            ("per_order", "Fixed Amount on Order"),
        ],
        required = true,
        default = "percent",
        string = "Discount Mode"
    )]
    pub discount_mode: Option<Arc<str>>,
    /// Discount percentage or fixed amount.
    #[field(float, digits = (16, 2), default = 10, string = "Discount")]
    pub discount: Decimal,
    /// Points consumed on redemption.
    #[field(float, digits = (16, 2), default = 1, string = "Required Points")]
    pub required_points: Decimal,
}

#[methods(LoyaltyReward, addon = "sale")]
impl LoyaltyReward {}

/// `loyalty.card`: issued coupon or customer loyalty card with point balance.
#[model(
    name = "loyalty.card",
    description = "Coupon / Loyalty Card",
    order = "id desc",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "ancestor", empty = "deny"),
    keys = [key(
        name = "_loyalty_card_code_uniq",
        fields = ["code"],
        message = "This coupon code already exists."
    )]
)]
pub struct LoyaltyCard {
    /// Unique coupon or card code.
    #[field(char, required = true, index = true, string = "Code")]
    pub code: Option<Arc<str>>,
    /// Parent program.
    #[field(
        many2one,
        comodel = "loyalty.program",
        required = true,
        ondelete = "cascade",
        string = "Program"
    )]
    pub program_id: Option<RecId>,
    /// Owning company.
    #[field(
        many2one,
        comodel = "res.company",
        related = "program_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Optional customer owner.
    #[field(
        many2one,
        comodel = "res.partner",
        check_company = true,
        string = "Customer"
    )]
    pub partner_id: Option<RecId>,
    /// Remaining redeemable points.
    #[field(float, digits = (16, 2), default = 1, string = "Balance (Points)")]
    pub points: Decimal,
    /// Optional expiration date.
    #[field(date, string = "Expiration Date")]
    pub expiration_date: Option<Date>,
    /// Active flag.
    #[field(boolean, default = true, string = "Active")]
    pub active: bool,
}

#[methods(LoyaltyCard, addon = "sale")]
impl LoyaltyCard {
    #[method(override)]
    async fn write(
        this: &RecordSet<LoyaltyCard>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let env = this.env();
        if !env.su() && !tx.has_group(env, crate::LOCK_GROUP).await? {
            return Err(Error::access(
                "Only a Sales Administrator can modify coupons or loyalty cards directly.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
}

/// `sale.loyalty.coupon.wizard`: modal dialog to redeem a coupon or promo code on a sales order.
#[model(
    name = "sale.loyalty.coupon.wizard",
    description = "Enter Promotion or Coupon Code",
    kind = "transient",
    transient_max_age_seconds = 3600,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct SaleLoyaltyCouponWizard {
    /// Target sales order.
    #[field(
        many2one,
        comodel = "sale.order",
        required = true,
        ondelete = "cascade",
        string = "Sales Order"
    )]
    pub order_id: Option<RecId>,
    /// Company from the order.
    #[field(
        many2one,
        comodel = "res.company",
        related = "order_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Coupon code or promo code entered by the user.
    #[field(char, required = true, string = "Code")]
    pub coupon_code: Option<Arc<str>>,
}

#[methods(SaleLoyaltyCouponWizard, addon = "sale")]
impl SaleLoyaltyCouponWizard {
    #[method]
    #[rpc(effect = write)]
    pub async fn action_apply(
        this: &RecordSet<SaleLoyaltyCouponWizard>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let wizard = this.ensure_one()?;
        wizard
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        let order_id = wizard
            .get(tx, SaleLoyaltyCouponWizard::ORDER_ID)
            .await?
            .ok_or_else(|| Error::validation("Choose a sales order."))?
            .get();
        let raw_code = wizard
            .get(tx, SaleLoyaltyCouponWizard::COUPON_CODE)
            .await?
            .unwrap_or_default();
        let code = raw_code.trim();
        if code.is_empty() {
            return Err(Error::user("Enter a coupon or promotion code."));
        }

        let env = strip_default_context(wizard.env());
        let order_rec = env.records("sale.order")?.browse([order_id])?;
        order_rec.check_access(tx, Operation::Write).await?;
        let code_owned = code.to_owned();
        let uid = env.uid();

        let (desc, disc_amount) = tx
            .savepoint(async |tx| {
                tx.flush().await?;
                order_rec.lock_for_update(tx, true).await?;

                let state = match order_rec.cell(tx, "state").await? {
                    Cell::Str(s) => s.to_string(),
                    other => {
                        return Err(Error::invariant(format!(
                            "sale.order.state returned {other:?}"
                        )));
                    }
                };
                if state != "draft" && state != "sent" {
                    return Err(Error::user(
                        "Coupons can only be redeemed on draft or sent quotations.",
                    ));
                }
                if order_rec.cell(tx, "locked").await? == Cell::Bool(true) {
                    return Err(Error::user(
                        "This sales order is locked and cannot accept a coupon.",
                    ));
                }
                let head = crate::amounts::heads(tx, &env, &BTreeSet::from([order_id]))
                    .await?
                    .remove(&order_id)
                    .ok_or_else(|| Error::invariant("The order was not read."))?;
                let company_id = head.company;
                let today = env.context_today()?;

                // An active coupon first, then the promo code of a rule. A coupon that this order
                // used up is found too, so that a second try says what happened.
                let coupons = tx
                    .query(
                        "SELECT c.program_id::int8, p.date_from, p.date_to, c.id::int8, \
                                COALESCE(c.points, 0), c.expiration_date \
                         FROM loyalty_card c \
                         JOIN loyalty_program p ON p.id = c.program_id \
                         WHERE lower(c.code) = lower($1) AND p.active = true \
                           AND p.company_id = $2 AND (c.active = true OR EXISTS ( \
                               SELECT 1 FROM sale_order_line l WHERE l.order_id = $3 \
                                 AND l.loyalty_card_id = c.id AND l.product_uom_qty <> 0)) \
                         ORDER BY (c.active IS TRUE) DESC, c.id LIMIT 1 FOR UPDATE OF c",
                        &[&code_owned, &company_id, &order_id],
                    )
                    .await?;
                let (found, card) = match coupons.into_iter().next() {
                    Some(row) => {
                        let expires: Option<Date> = row.try_get(5).map_err(db)?;
                        if let Some(expires) = expires
                            && today > expires
                        {
                            return Err(Error::user(format!(
                                "Coupon {code_owned} expired on {expires}."
                            )));
                        }
                        let card: (i64, Decimal) =
                            (row.try_get(3).map_err(db)?, row.try_get(4).map_err(db)?);
                        (row, Some(card))
                    }
                    None => {
                        let rules = tx
                            .query(
                                "SELECT r.program_id::int8, p.date_from, p.date_to \
                                 FROM loyalty_rule r \
                                 JOIN loyalty_program p ON p.id = r.program_id \
                                 WHERE lower(r.code) = lower($1) AND p.active = true \
                                   AND p.company_id = $2 ORDER BY r.id LIMIT 1",
                                &[&code_owned, &company_id],
                            )
                            .await?;
                        let Some(row) = rules.into_iter().next() else {
                            return Err(Error::user(format!(
                                "Coupon or promo code '{code_owned}' was not found, is inactive or was already used."
                            )));
                        };
                        (row, None)
                    }
                };
                let program_id: i64 = found.try_get(0).map_err(db)?;
                let starts: Option<Date> = found.try_get(1).map_err(db)?;
                let ends: Option<Date> = found.try_get(2).map_err(db)?;
                if let Some(starts) = starts
                    && today < starts
                {
                    return Err(Error::user(format!("This promotion starts on {starts}.")));
                }
                if let Some(ends) = ends
                    && today > ends
                {
                    return Err(Error::user(format!("This promotion ended on {ends}.")));
                }
                let card_id = card.map(|(id, _)| id);
                let applied = tx
                    .query(
                        "SELECT 1 FROM sale_order_line WHERE order_id = $1 \
                           AND loyalty_program_id = $2 \
                           AND loyalty_card_id IS NOT DISTINCT FROM $3::int8 \
                           AND product_uom_qty <> 0 LIMIT 1",
                        &[&order_id, &program_id, &card_id],
                    )
                    .await?;
                if !applied.is_empty() {
                    return Err(Error::user(
                        "This promotion is already on the quotation. Delete its discount line to apply it again.",
                    ));
                }
                if let Some(why) =
                    unmet(tx, &env, &head, order_id, program_id, card_id, &code_owned).await?
                {
                    return Err(Error::user(why));
                }

                let reward_rows = tx
                    .query(
                        "SELECT description::text, discount_mode::text, COALESCE(discount, 0), \
                                COALESCE(required_points, 1) \
                         FROM loyalty_reward WHERE program_id = $1 ORDER BY id LIMIT 1",
                        &[&program_id],
                    )
                    .await?;
                let Some(rw) = reward_rows.first() else {
                    return Err(Error::user(
                        "This promotion program has no reward configured yet.",
                    ));
                };
                let desc: String = rw.try_get(0).map_err(db)?;
                let mode: String = rw.try_get(1).map_err(db)?;
                let mut disc_val: Decimal = rw.try_get(2).map_err(db)?;
                if mode == "per_order" {
                    disc_val = head.company_amount(tx, &env, disc_val).await?;
                }
                let req_pts: Decimal = rw.try_get(3).map_err(db)?;
                if let Some((_, points)) = card
                    && points < req_pts
                {
                    return Err(Error::user(format!(
                        "Coupon {code_owned} has {points} point(s), but {req_pts} point(s) are required."
                    )));
                }

                let cur_rec = RecId::from_real(head.currency)
                    .ok_or_else(|| Error::invariant("Invalid order currency id."))?;
                let rounding = RoundingTable::load(&env, tx, &[cur_rec]).await?;
                let inc = rounding.get(cur_rec)?.increment();
                let prices =
                    crate::discount::price_by_taxes(tx, order_id, inc, false, None).await?;
                let raw_disc =
                    compute_loyalty_reward_discount(prices.values().sum(), disc_val, &mode)?;
                let disc_amount = inc.quantize(raw_disc, CURRENCY_ROUNDING_MODE)?;
                if disc_amount.is_zero() {
                    return Err(Error::user(
                        "This order is too small for the reward: nothing would come off its price.",
                    ));
                }

                let uom_id = crate::discount::default_unit_uom_id(tx).await?;
                let name = format!("{desc} [{code_owned}]");
                let lines = crate::discount::share(&prices, disc_amount, inc)?
                    .iter()
                    .map(|(taxes, part)| {
                        crate::discount::discount_line(order_id, &name, uom_id, *part, taxes)
                    })
                    .collect::<Vec<_>>();
                let lines = env.records("sale.order.line")?.create(tx, lines).await?;
                let mut link = RawVals::new()
                    .set_cell("loyalty_program_id", Cell::Id(program_id))
                    .set_cell("loyalty_code", Cell::Str(code_owned.as_str().into()));
                if let Some((cid, _)) = card {
                    link.insert("loyalty_card_id".into(), Cell::Id(cid));
                    link.insert("loyalty_points".into(), Cell::Decimal(req_pts));
                }
                lines.write_base(tx, link).await?;

                if let Some((cid, pts)) = card {
                    let new_pts = pts
                        .checked_sub(req_pts)
                        .ok_or_else(|| Error::validation("Coupon point calculation overflowed."))?;
                    let still_active = new_pts > Decimal::ZERO;
                    tx.execute(
                        "UPDATE loyalty_card SET points = $2, active = $3, write_uid = $4, \
                         write_date = now() AT TIME ZONE 'UTC' WHERE id = $1",
                        &[&cid, &new_pts, &still_active, &uid],
                    )
                    .await?;
                    let card_rec = env.sudo(true).records("loyalty.card")?.browse([cid])?;
                    tx.invalidate_records(&card_rec, Some(&["points", "active"]))
                        .await?;
                }

                wizard.as_records().unlink(tx).await?;
                Ok((desc, disc_amount))
            })
            .await?;

        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.client",
            "tag": "display_notification",
            "params": {
                "message": format!("Applied '{desc}' (-{disc_amount}) using code {code}."),
                "type": "success",
                "next": {"type": "ir.actions.act_window_close"},
            },
        }))))
    }
}

/// Why the goods or the customer of `order` do not earn `code`, if so. The minimum is that of the
/// rule with the promo code, or of any rule of a coupon's program. Coupon lines do not count: an
/// order keeps the minimum it had before its coupon.
async fn unmet(
    tx: &mut Transaction,
    env: &Env,
    head: &Head,
    order: i64,
    program: i64,
    card: Option<i64>,
    code: &str,
) -> Result<Option<String>> {
    let foreign = tx
        .query(
            "SELECT 1 FROM loyalty_card c, sale_order o \
             WHERE c.id = $1::int8 AND o.id = $2 AND c.partner_id <> o.partner_id",
            &[&card, &order],
        )
        .await?;
    if !foreign.is_empty() {
        return Ok(Some(format!(
            "The coupon '{code}' belongs to a different customer."
        )));
    }
    let rules = tx
        .query(
            "SELECT COALESCE(minimum_qty, 0), COALESCE(minimum_amount, 0) FROM loyalty_rule \
             WHERE program_id = $1 AND ($2 OR lower(code) = lower($3)) ORDER BY id",
            &[&program, &card.is_some(), &code],
        )
        .await?;
    if rules.is_empty() {
        return Ok(None);
    }
    let untaxed: Decimal = tx
        .query(
            "SELECT COALESCE(SUM(price_subtotal), 0) FROM sale_order_line \
             WHERE order_id = $1 AND loyalty_code IS NULL",
            &[&order],
        )
        .await?
        .first()
        .ok_or_else(|| Error::invariant("Missing sum row for the order amount."))?
        .try_get(0)
        .map_err(db)?;
    let products = tx
        .query(
            "SELECT product_id::int8, product_uom_id::int8, SUM(product_uom_qty) \
             FROM sale_order_line WHERE order_id = $1 AND product_id IS NOT NULL \
               AND NOT COALESCE(is_downpayment, false) AND product_uom_qty > 0 GROUP BY 1, 2",
            &[&order],
        )
        .await?;
    let mut quantity = Decimal::ZERO;
    for row in products {
        let (sold, _, _) = crate::amounts::product_quantity(
            tx,
            &env.with_company(head.company)?,
            row.try_get(0).map_err(db)?,
            row.try_get(2).map_err(db)?,
            row.try_get(1).map_err(db)?,
        )
        .await?;
        quantity = quantity
            .checked_add(sold)
            .ok_or_else(|| Error::validation("The order quantity is out of range."))?;
    }
    let mut first = None;
    for row in rules {
        let least: Decimal = row.try_get(0).map_err(db)?;
        // programs are set up in the company currency
        let amount = head
            .company_amount(tx, env, row.try_get(1).map_err(db)?)
            .await?;
        let why = if quantity < least {
            format!(
                "The minimum quantity for '{code}' is {}; the products on this order come to {}.",
                least.normalize(),
                quantity.normalize()
            )
        } else if untaxed < amount {
            format!(
                "The minimum purchase for '{code}' is {}; this order has {} before taxes and coupons.",
                amount.normalize(),
                untaxed.normalize()
            )
        } else {
            return Ok(None);
        };
        first.get_or_insert(why);
    }
    Ok(first)
}

/// Why a coupon on one of `orders` stops its confirmation, if so: the goods, the prices or the
/// customer may have changed since it was applied. Its dates are not asked again, as it was
/// redeemed in time. Its minimum and percentage are those of the promotion today: the order keeps
/// no copy of them.
pub(crate) async fn confirmation_refusal(
    tx: &mut Transaction,
    orders: &Records,
) -> Result<Option<String>> {
    tx.flush().await?;
    let coupons = tx
        .query(
            "SELECT o.id::int8, o.name, l.loyalty_code, l.loyalty_program_id::int8, \
                    l.loyalty_card_id::int8, ARRAY_AGG(l.id::int8) \
             FROM sale_order_line l JOIN sale_order o ON o.id = l.order_id \
             WHERE l.order_id = ANY($1) AND l.loyalty_code IS NOT NULL AND l.product_uom_qty <> 0 \
             GROUP BY 1, 2, 3, 4, 5 ORDER BY 1, 3",
            &[&orders.ids()],
        )
        .await?;
    let env = orders.env();
    for row in coupons {
        let order: i64 = row.try_get(0).map_err(db)?;
        let name: String = row.try_get(1).map_err(db)?;
        let code: String = row.try_get(2).map_err(db)?;
        let program: Option<i64> = row.try_get(3).map_err(db)?;
        let lines: Vec<i64> = row.try_get(5).map_err(db)?;
        let Some(program) = program else { continue };
        let head = crate::amounts::heads(tx, env, &BTreeSet::from([order]))
            .await?
            .remove(&order)
            .ok_or_else(|| Error::invariant("The order was not read."))?;
        let card = row.try_get(4).map_err(db)?;
        let why = match unmet(tx, env, &head, order, program, card, &code).await? {
            Some(why) => Some(why),
            None => excess(tx, env, &head, order, program, &lines)
                .await?
                .map(|why| format!("The discount of '{code}' {why}.")),
        };
        if let Some(why) = why {
            return Ok(Some(format!(
                "{name} cannot be confirmed with its coupon. {why} Delete the discount line of '{code}', or delete it and apply the code again."
            )));
        }
    }
    Ok(None)
}

/// How the coupon on `lines` of `order` exceeds what the goods allow now, if it does.
async fn excess(
    tx: &mut Transaction,
    env: &Env,
    head: &Head,
    order: i64,
    program: i64,
    lines: &[i64],
) -> Result<Option<String>> {
    let currency = RecId::from_real(head.currency)
        .ok_or_else(|| Error::invariant("Invalid order currency id."))?;
    let rounding = RoundingTable::load(env, tx, &[currency]).await?;
    let inc = rounding.get(currency)?.increment();
    let prices = crate::discount::price_by_taxes(tx, order, inc, false, None).await?;
    if prices.values().sum::<Decimal>() < Decimal::ZERO {
        return Ok(Some("is larger than the price of the goods".to_owned()));
    }
    // without the other discounts, which may be newer than this one
    let goods = crate::discount::price_by_taxes(tx, order, inc, true, None).await?;
    let coupon = crate::discount::price_by_taxes(tx, order, inc, false, Some(lines)).await?;
    let terms = tx
        .query(
            "SELECT (SELECT COUNT(*) FROM sale_order_line \
                     WHERE order_id = $1 AND display_type IS NULL), \
                    (SELECT CASE discount_mode WHEN 'percent' THEN discount END \
                     FROM loyalty_reward WHERE program_id = $2 ORDER BY id LIMIT 1)",
            &[&order, &program],
        )
        .await?;
    let terms = terms
        .first()
        .ok_or_else(|| Error::invariant("Missing row for the terms of a coupon."))?;
    // a discount on all lines rounds each of them again; a reward is rounded to hundredths first
    let slack = inc.as_decimal().max(Decimal::new(1, 2))
        * Decimal::from(terms.try_get::<_, i64>(0).map_err(db)?);
    if coupon.iter().any(|(taxes, part)| {
        goods.get(taxes).copied().unwrap_or_default() + *part + slack < Decimal::ZERO
    }) {
        return Ok(Some(
            "is larger than the price of the goods with the same taxes".to_owned(),
        ));
    }
    let percent: Option<Decimal> = terms.try_get(1).map_err(db)?;
    let Some(percent) = percent else {
        return Ok(None);
    };
    let goods: Decimal = goods.values().sum();
    let given = -coupon.values().sum::<Decimal>();
    if given <= Decimal::ZERO || goods <= Decimal::ZERO {
        return Ok(None);
    }
    let allowed = inc.quantize(
        compute_loyalty_reward_discount(goods, percent, "percent")?,
        CURRENCY_ROUNDING_MODE,
    )?;
    Ok((given > allowed + slack).then(|| {
        format!(
            "is {}, but {}% of the goods is {} now",
            given.normalize(),
            percent.normalize(),
            allowed.normalize()
        )
    }))
}

/// The lines of `orders` whose discount came from a coupon or card.
pub(crate) async fn card_lines(tx: &mut Transaction, orders: &Records) -> Result<Records> {
    orders
        .env()
        .records("sale.order.line")?
        .search(
            tx,
            &Domain::and([
                Domain::condition("order_id", Operator::In, orders.ids())?,
                Domain::condition("loyalty_card_id", Operator::Ne, false)?,
            ]),
        )
        .await
}

/// Takes the coupons off cancelled `orders` that are quotations again: the cancellation gave their
/// points back, and they may be on another order by now. A line on a cancelled invoice cannot be
/// deleted, so its quantity becomes 0. A delivered quantity typed on a coupon stops neither.
pub(crate) async fn drop_cards(tx: &mut Transaction, orders: &Records) -> Result<()> {
    let lines = card_lines(tx, orders).await?;
    lines
        .write_base(
            tx,
            RawVals::new().set_cell("qty_delivered", Cell::Decimal(Decimal::ZERO)),
        )
        .await?;
    let billed = tx
        .query(
            "SELECT DISTINCT sale_line_id::int8 FROM sale_invoice_item WHERE sale_line_id = ANY($1)",
            &[&lines.ids()],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(db))
        .collect::<Result<Vec<i64>>>()?;
    let billed = lines.browse(billed)?;
    lines.difference(&billed)?.unlink(tx).await?;
    if billed.is_empty() {
        return Ok(());
    }
    billed
        .write(
            tx,
            RawVals::new().set_cell("product_uom_qty", Cell::Decimal(Decimal::ZERO)),
        )
        .await
}

/// Gives the points that `lines` took back to their cards, once: the discount leaves its order.
/// Goods with several taxes have several lines for one coupon; the points come back with the last
/// of them. The caller has checked the right to change the lines.
pub(crate) async fn release(tx: &mut Transaction, lines: &Records) -> Result<()> {
    tx.flush().await?;
    let (env, ids) = (lines.env(), lines.ids());
    let orders = tx
        .query(
            "SELECT DISTINCT order_id::int8 FROM sale_order_line \
             WHERE id = ANY($1) AND loyalty_points > 0",
            &[&ids],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(db))
        .collect::<Result<Vec<i64>>>()?;
    if orders.is_empty() {
        return Ok(());
    }
    env.records("sale.order")?
        .browse(orders)?
        .lock_for_update(tx, true)
        .await?;
    // a card archived by hand, with points left, stays archived
    let cards = tx
        .query(
            "UPDATE loyalty_card c SET points = COALESCE(c.points, 0) + back.points, \
                    active = COALESCE(c.active, false) OR COALESCE(c.points, 0) = 0, \
                    write_uid = $2, write_date = now() AT TIME ZONE 'UTC' \
             FROM (SELECT card, SUM(points) AS points FROM ( \
                       SELECT l.loyalty_card_id AS card, MAX(l.loyalty_points) AS points \
                       FROM sale_order_line l \
                       WHERE l.id = ANY($1) AND l.loyalty_points > 0 AND NOT EXISTS ( \
                           SELECT 1 FROM sale_order_line o WHERE o.order_id = l.order_id \
                             AND o.loyalty_card_id = l.loyalty_card_id \
                             AND o.loyalty_points > 0 AND o.id <> ALL($1)) \
                       GROUP BY l.order_id, l.loyalty_card_id) coupon GROUP BY card) back \
             WHERE c.id = back.card RETURNING c.id::int8",
            &[&ids, &env.uid()],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(db))
        .collect::<Result<Vec<i64>>>()?;
    tx.execute(
        "UPDATE sale_order_line SET loyalty_points = 0 WHERE id = ANY($1) AND loyalty_points > 0",
        &[&ids],
    )
    .await?;
    let cards = env.records("loyalty.card")?.browse(cards)?;
    tx.invalidate_records(&cards, Some(&["points", "active"]))
        .await?;
    tx.invalidate_records(lines, Some(&["loyalty_points"]))
        .await
}

#[methods(SaleOrder, addon = "sale")]
impl SaleOrder {
    /// Opens the Coupon / Promo Code wizard for this sales order.
    #[method]
    #[rpc(effect = read)]
    pub async fn action_open_coupon_wizard(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let rec = this.ensure_one()?;
        rec.as_records().check_access(tx, Operation::Write).await?;
        let oid = rec.as_records().ids()[0];
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window",
            "name": "Coupon Code",
            "res_model": "sale.loyalty.coupon.wizard",
            "target": "new",
            "views": [[false, "form"]],
            "context": {"default_order_id": oid},
        }))))
    }
}

#[cfg(test)]
mod tests {
    use super::compute_loyalty_reward_discount;
    use erp_sdk::Decimal;
    use std::str::FromStr;

    #[test]
    fn loyalty_reward_computes_exact_percent_and_capped_fixed_discount() {
        let untaxed = Decimal::from_str("120.00").unwrap();
        assert_eq!(
            compute_loyalty_reward_discount(untaxed, Decimal::from_str("10").unwrap(), "percent")
                .unwrap(),
            Decimal::from_str("12.00").unwrap()
        );
        assert_eq!(
            compute_loyalty_reward_discount(
                untaxed,
                Decimal::from_str("200").unwrap(),
                "per_order"
            )
            .unwrap(),
            Decimal::from_str("120.00").unwrap()
        );
    }
}
