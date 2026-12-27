// SPDX-License-Identifier: MIT OR Apache-2.0
//! Receive opening stock through Inventory and schedule a cashier when the retail demo is installed.
use crate::{models::PosConfig, wire};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};

#[methods(PosConfig, addon = "point_of_sale")]
impl PosConfig {
    #[method]
    #[data_callable]
    async fn _seed_demo_opening(
        this: &RecordSet<PosConfig>,
        tx: &mut Transaction,
        sale_product: i64,
        gift_reward: i64,
        cashier: i64,
        employee: i64,
    ) -> Result<()> {
        if !this.env().su() || this.env().context().get("install_demo") != Some(Value::Bool(true)) {
            return Err(Error::access(
                "Retail opening examples can only be created by the demo installer.",
            ));
        }
        let register = this.as_records();
        register.ensure_one()?;
        let company = register.related(tx, "company_id").await?.int()?;
        let env = register
            .env()
            .with_context_replaced(erp_sdk::Context::new().with_company_id(company))
            .without_default_overrides();
        let origin = format!("POS-DEMO-OPEN/{}", register.int()?);
        let dated = tx.now().unwrap_or_else(DateTime::now);
        let gift = env
            .records("membership.reward")?
            .browse([gift_reward])?
            .related(tx, "product_id")
            .await?;
        let merchandise = env.records("product.product")?.browse([sale_product])?;
        receive_demo_stock(
            tx,
            register,
            &env,
            origin,
            dated,
            &[(merchandise, 100), (gift, 50)],
        )
        .await?;

        let name = format!("Giliran pembukaan · {}", register.int()?);
        let shifts = env.records("pos.session")?;
        let prior = shifts
            .search(
                tx,
                &(Domain::field("config_id")?.eq(register.int()?)
                    & Domain::field("name")?.eq(name.clone())),
            )
            .await?;
        if prior.is_empty() {
            shifts
                .create(
                    tx,
                    vec![
                        RawVals::new()
                            .set_cell("name", Cell::Str(name.into()))
                            .set_cell("config_id", Cell::Id(register.int()?))
                            .set_cell("cashier_id", Cell::Id(cashier))
                            .set_cell("employee_id", Cell::Id(employee))
                            .set_cell("starts_at", Cell::DateTime(dated))
                            .set_cell(
                                "ends_at",
                                Cell::DateTime(DateTime::from_micros(
                                    dated.micros() + 8 * 60 * 60 * 1_000_000,
                                )),
                            )
                            .set_cell("opening_cash", Cell::Decimal(Decimal::from(200_000))),
                    ],
                )
                .await?;
        }
        seed_member_sale(tx, &env, register, cashier, employee, dated).await
    }
    /// A separate transfer lets already-seeded registers load the new examples without
    /// replaying their original opening balances or replacing their live assortment.
    #[method]
    #[data_callable]
    async fn _seed_demo_bundles(this: &RecordSet<PosConfig>, tx: &mut Transaction) -> Result<()> {
        if !this.env().su() || this.env().context().get("install_demo") != Some(Value::Bool(true)) {
            return Err(Error::access(
                "Only the demo installer can seed the bundle example.",
            ));
        }
        let register = this.ensure_one()?.as_records();
        let company = register.related(tx, "company_id").await?.int()?;
        let env = register
            .env()
            .with_company(company)?
            .without_default_overrides();
        let expected = demo_ref(tx, &env, "point_of_sale.demo_register").await?;
        if register.int()? != expected.int()? {
            return Err(Error::validation("Select the demo Gerai Jakarta register."));
        }
        let current: std::collections::BTreeSet<_> = register
            .related(tx, "product_ids")
            .await?
            .ids()
            .into_iter()
            .collect();
        let mut opening = Vec::new();
        let mut assortment = Vec::new();
        for (key, quantity, sell) in [
            ("point_of_sale.demo_bundle_coffee", 12, false),
            ("point_of_sale.demo_bundle_cup", 12, false),
            ("point_of_sale.demo_bundle_keyboard", 12, true),
            ("point_of_sale.demo_bundle_mouse", 24, true),
            ("point_of_sale.demo_bundle_mouse_pro", 8, true),
            ("point_of_sale.demo_bundle_office", 0, true),
            ("point_of_sale.demo_bundle_hamper", 0, true),
        ] {
            let product = demo_ref(tx, &env, key).await?;
            if sell && !current.contains(&product.int()?) {
                assortment.push(Command::link(product.rec_ids()[0]));
            }
            if quantity > 0 {
                opening.push((product, quantity));
            }
        }
        if !assortment.is_empty() {
            register
                .write(tx, RawVals::new().set_commands("product_ids", assortment))
                .await?;
        }
        let dated = tx.now().unwrap_or_else(DateTime::now);
        receive_demo_stock(
            tx,
            register,
            &env,
            format!("POS-DEMO-BUNDLES/{}", register.int()?),
            dated,
            &opening,
        )
        .await
    }
}

async fn receive_demo_stock(
    tx: &mut Transaction,
    register: &Records,
    env: &Env,
    origin: String,
    dated: DateTime,
    opening_products: &[(Records, i32)],
) -> Result<()> {
    let company = register.related(tx, "company_id").await?.int()?;
    let picking = env.records("stock.picking")?;
    let prior = picking
        .search(
            tx,
            &(Domain::field("origin")?.eq(origin.clone())
                & Domain::field("company_id")?.eq(company)),
        )
        .await?;
    if prior.is_empty() {
        let op = register.related(tx, "return_type_id").await?;
        let common = RawVals::new()
            .set_cell("company_id", Cell::Id(company))
            .set_cell("picking_type_id", Cell::Id(op.int()?))
            .set_cell("location_id", op.cell(tx, "default_location_src_id").await?)
            .set_cell(
                "location_dest_id",
                op.cell(tx, "default_location_dest_id").await?,
            )
            .set_cell("origin", Cell::Str(origin.into()));
        let receipt = picking
            .create(
                tx,
                vec![
                    common
                        .clone()
                        .set_cell("scheduled_date", Cell::DateTime(dated)),
                ],
            )
            .await?;
        let mut lines = Vec::new();
        for (product, quantity) in opening_products {
            lines.push(
                common
                    .clone()
                    .set_cell("picking_id", Cell::Id(receipt.int()?))
                    .set_cell("product_id", Cell::Id(product.int()?))
                    .set_cell("uom_id", product.cell(tx, "uom_id").await?)
                    .set_cell("warehouse_id", op.cell(tx, "warehouse_id").await?)
                    .set_cell("product_uom_qty", Cell::Decimal(Decimal::from(*quantity)))
                    .set_cell("date", Cell::DateTime(dated)),
            );
        }
        env.records("stock.move")?.create(tx, lines).await?;
        let () = receipt.call(tx, "button_validate", ()).await?;
        if receipt.cell(tx, "state").await? != Cell::Str("done".into()) {
            return Err(Error::validation(
                "The opening inventory receipt was not completed.",
            ));
        }
    } else if prior.cell(tx, "state").await? != Cell::Str("done".into()) {
        return Err(Error::validation(
            "An incomplete retail demo opening receipt already exists.",
        ));
    }

    Ok(())
}

async fn demo_ref(tx: &mut Transaction, env: &Env, name: &str) -> Result<Records> {
    let key = erp_sdk::script::XmlId::parse(name).map_err(|e| Error::invariant(e.to_string()))?;
    erp_sdk::script::env_ref(tx, env, &key, true)
        .await?
        .ok_or_else(|| Error::invariant(format!("Retail demo fixture {name} not found.")))
}

async fn receipt_call(
    tx: &mut Transaction,
    shift: &Records,
    method: &'static str,
    cart: &Json,
) -> Result<Json> {
    match shift
        .call::<_, Value>(tx, method, (cart.to_string(),))
        .await?
    {
        Value::Json(result) => Ok((*result).clone()),
        _ => Err(Error::invariant("Demo checkout expected a receipt object.")),
    }
}

/// Run the normal till and finance actions on separate, settled demo shifts.
/// The next cashier's scheduled shift and opening stock remain available.
async fn seed_member_sale(
    tx: &mut Transaction,
    env: &Env,
    register: &Records,
    cashier: i64,
    employee: i64,
    dated: DateTime,
) -> Result<()> {
    let program = register.related(tx, "membership_program_id").await?;
    let participant =
        program.cell(tx, "manager_id").await? != register.cell(tx, "company_id").await?;
    let name = if participant {
        "Demo anggota · Bandung"
    } else {
        "Demo anggota · Jakarta"
    };
    let sessions = env.records("pos.session")?;
    let prior = sessions
        .search(
            tx,
            &(Domain::field("config_id")?.eq(register.int()?) & Domain::field("name")?.eq(name)),
        )
        .await?;
    if !prior.is_empty() {
        if prior.cell(tx, "state").await? == Cell::Str("closed".into())
            && !prior.cell(tx, "move_id").await?.is_null()
        {
            return Ok(());
        }
        return Err(Error::validation(
            "An incomplete member demo shift already exists.",
        ));
    }

    let shift = sessions
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(name.into()))
                    .set_cell("config_id", Cell::Id(register.int()?))
                    .set_cell("cashier_id", Cell::Id(cashier))
                    .set_cell("employee_id", Cell::Id(employee))
                    .set_cell("starts_at", Cell::DateTime(dated))
                    .set_cell(
                        "ends_at",
                        Cell::DateTime(DateTime::from_micros(dated.micros() + 3_600_000_000)),
                    )
                    .set_cell("opening_cash", Cell::Decimal(Decimal::ZERO)),
            ],
        )
        .await?;
    shift.call::<_, ()>(tx, "action_open", ()).await?;
    let card = demo_ref(tx, env, "membership.demo_card").await?;
    let service = demo_ref(tx, env, "point_of_sale.demo_service").await?;
    let methods = env.records("pos.payment.method")?;
    let method = |kind| -> Result<Domain> {
        Ok(Domain::field("config_id")?.eq(register.int()?) & Domain::field("kind")?.eq(kind))
    };
    let cash_method = methods.search(tx, &method("cash")?).await?.int()?;
    let mut cart = json!({"key": if participant {"MEMBER-BDG"} else {"MEMBER-JKT"},
        "member_id":card.int()?, "partner_id":card.related(tx,"partner_id").await?.int()?,
        "lines":[{"key":"coffee-class","product_id":service.int()?, "qty":if participant {"1"} else {"2"}}],
        "payments":[]});
    let quote = receipt_call(tx, &shift, "quote_v1", &cart).await?;
    let total = wire::decimal(&quote["total"])?;
    let mut cash = total;
    let mut tenders = Vec::new();
    if participant {
        let reference = "DEMO-MEMBER-VOUCHER";
        let entry: i64 = card
            .call(tx, "redeem_voucher_v1", (reference.to_owned(), 5_i64))
            .await?;
        let voucher = env
            .records("membership.entry")?
            .browse([entry])?
            .related(tx, "voucher_id")
            .await?;
        let code: String = voucher
            .call(tx, "_pos_issued_code_v1", (reference.to_owned(),))
            .await?;
        let credit = wire::amount(voucher.cell(tx, "issued").await?)?;
        if credit >= total {
            return Err(Error::validation(
                "Member demo requires a positive cash remainder after the voucher.",
            ));
        }
        let held: i64 = env
            .records("membership.voucher")?
            .call(
                tx,
                "reserve_v1",
                (code, reference.to_owned(), credit.to_string()),
            )
            .await?;
        let voucher_method = methods.search(tx, &method("voucher")?).await?.int()?;
        tenders.push(json!({"method_id":voucher_method, "amount":credit.to_string(),"voucher_id":held,"reservation":reference}));
        cash -= credit;
    }
    tenders.push(json!({"method_id":cash_method,"amount":cash.to_string()}));
    cart["payments"] = Json::Array(tenders);
    let response = receipt_call(tx, &shift, "submit_v1", &cart).await?;
    let order = env
        .records("pos.order")?
        .browse([wire::id(&response["order_id"])?])?;
    let reference = wire::text(order.cell(tx, "name").await?)?;
    shift
        .call::<_, ()>(tx, "close_v1", (cash.to_string(), String::new()))
        .await?;
    // The next shift opens with the cash that this one leaves in the drawer.
    sessions
        .search(
            tx,
            &(Domain::field("config_id")?.eq(register.int()?)
                & Domain::field("state")?.eq("scheduled")),
        )
        .await?
        .write(
            tx,
            RawVals::new().set_cell("opening_cash", Cell::Decimal(cash)),
        )
        .await?;
    let company = register.related(tx, "company_id").await?.int()?;
    let clear = env
        .records("membership.settlement")?
        .search(
            tx,
            &(Domain::field("name")?.eq(reference)
                & Domain::field("program_id")?.eq(program.int()?)
                & Domain::field("company_id")?.eq(company)),
        )
        .await?;
    let expected = if participant { 2 } else { 1 };
    if clear.len() != expected {
        return Err(Error::validation(
            "Member demo was missing earned or spent benefits for its receipt.",
        ));
    }
    clear.call::<_, ()>(tx, "action_post", ()).await
}
