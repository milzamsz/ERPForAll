// SPDX-License-Identifier: MIT OR Apache-2.0
//! A vendor advance that takes effect when it is paid, by a user of Purchase and Accounting.

use super::advances::{ago, importer};
use super::*;

/// The exchange accounts and journal of the company, and an input VAT of 10% that follows the tax
/// authority: 16,200 for the last six days.
async fn taxed(tx: &mut Transaction, world: &World, usd: i64) -> (i64, i64, i64) {
    let su = tx.env().with_company(world.company).unwrap();
    let mut accounts = Vec::new();
    for (code, kind) in [
        ("PT7100", "income_other"),
        ("PT7200", "expense"),
        ("PT1500", "asset_current"),
    ] {
        let vals = RawVals::new()
            .set_cell("code", text(code))
            .set_cell("name", text(code))
            .set_cell("account_type", text(kind));
        accounts.push(create(tx, &su, "account.account", vals).await.ids()[0]);
    }
    let [gain, loss, input] = accounts[..] else {
        unreachable!()
    };
    let exchange = journal(
        tx,
        &su,
        world.company,
        "P2P exchange",
        "PTX",
        "general",
        loss,
    )
    .await;
    rec(&su, "res.company", world.company)
        .write(
            tx,
            RawVals::new()
                .set_cell("currency_exchange_journal_id", Cell::Id(exchange.ids()[0]))
                .set_cell("income_currency_exchange_account_id", Cell::Id(gain))
                .set_cell("expense_currency_exchange_account_id", Cell::Id(loss)),
        )
        .await
        .unwrap();
    let country: i64 = scalar(tx, "SELECT min(id)::int8 FROM res_country", &[]).await;
    let group = create(
        tx,
        &su,
        "account.tax.group",
        RawVals::new()
            .set_cell("name", text("P2P taxes"))
            .set_cell("company_id", Cell::Id(world.company)),
    )
    .await;
    let tax = create(
        tx,
        &su,
        "account.tax",
        RawVals::new()
            .set_cell("name", text("P2P 10%"))
            .set_cell("type_tax_use", text("purchase"))
            .set_cell("country_id", Cell::Id(country))
            .set_cell("tax_group_id", Cell::Id(group.ids()[0]))
            .set_cell("amount_type", text("percent"))
            .set_cell("amount", Cell::Decimal(Decimal::TEN))
            .set_cell("exchange_rate", text("tax"))
            .set_cell("company_id", Cell::Id(world.company)),
    )
    .await
    .ids()[0];
    tx.flush().await.unwrap();
    tx.execute(
        "UPDATE account_tax_repartition_line SET account_id = $2 \
         WHERE tax_id = $1 AND repartition_type = 'tax'",
        &[&tax, &input],
    )
    .await
    .unwrap();
    tx.invalidate_model("account.tax.repartition.line", None)
        .await
        .unwrap();
    let kind = xmlid(tx, "base", "rate_type_tax").await;
    let idr = xmlid(tx, "base", "IDR").await;
    for (currency, value) in [(idr, "16200"), (usd, "1")] {
        create(
            tx,
            &su,
            "res.currency.rate",
            RawVals::new()
                .set_cell("name", Cell::Date(ago(world, 6)))
                .set_cell("rate", Cell::Decimal(dec(value)))
                .set_cell("currency_id", Cell::Id(currency))
                .set_cell("rate_type_id", Cell::Id(kind))
                .set_cell("company_id", Cell::Id(world.company)),
        )
        .await;
    }
    (tax, input, loss)
}

/// 30 dollars and 3 of tax, asked for at another rate and paid five days ago at 16,500: the bill
/// takes that rate, and the tax 16,200. The difference of the tax is a loss.
#[test]
fn a_vendor_advance_takes_the_rates_of_its_payment() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let tx = &mut tx;
        let (world, prepaid, usd) = importer(tx, "fifo").await;
        let (tax, input, loss) = taxed(tx, &world, usd).await;
        let team = team(tx, world.company).await;
        let su = tx.env().with_company(world.company).unwrap();
        rec(&su, "res.company", world.company)
            .write(
                tx,
                RawVals::new().set_cell("advance_recognition", text("payment")),
            )
            .await
            .unwrap();
        let clerk = env_for(tx, team.clerk, world.company);
        let item = Command::create(
            RawVals::new()
                .set_cell("product_id", Cell::Id(world.service))
                .set_cell("product_qty", Cell::Decimal(Decimal::ONE))
                .set_cell("price_unit", Cell::Decimal(dec("100")))
                .set_commands("tax_ids", [Command::set(RecId::from_real(tax))]),
        );
        let order = create(
            tx,
            &clerk,
            "purchase.order",
            RawVals::new()
                .set_cell("partner_id", Cell::Id(world.vendor))
                .set_cell("company_id", Cell::Id(world.company))
                .set_cell("currency_id", Cell::Id(usd))
                .set_commands("order_line", [item]),
        )
        .await;
        order
            .call::<(), ()>(tx, "button_confirm", ())
            .await
            .unwrap();
        let wizard = create(
            tx,
            &clerk,
            "purchase.deposit",
            RawVals::new()
                .set_cell("order_id", Cell::Id(order.ids()[0]))
                .set_cell("method", text("percentage"))
                .set_cell("amount", Cell::Decimal(dec("30"))),
        )
        .await;
        let request = document(tx, &wizard, "action_create_bill", "account.payment.request").await;
        assert_eq!(decimal_of(tx, &request, "amount_total").await, dec("33"));
        assert_eq!(decimal_of(tx, &order, "advance_requested").await, dec("33"));
        assert_eq!(balance(tx, world.company, prepaid).await, Decimal::ZERO);

        let wizard = create(
            tx,
            &clerk,
            "account.payment.request.prepare",
            RawVals::new()
                .set_cell("request_id", Cell::Id(request.ids()[0]))
                .set_cell("payment_date", Cell::Date(ago(&world, 5))),
        )
        .await;
        let draft = document(tx, &wizard, "action_prepare", "account.move").await;
        // the vendor dated its document earlier: only the payment day decides
        draft
            .write(
                tx,
                RawVals::new()
                    .set_cell("invoice_date", Cell::Date(ago(&world, 35)))
                    .set_cell("date", Cell::Date(ago(&world, 5))),
            )
            .await
            .unwrap();
        draft.call::<(), ()>(tx, "action_post", ()).await.unwrap();

        assert_eq!(text_of(tx, &draft, "state").await, "posted");
        assert_eq!(balance(tx, world.company, prepaid).await, dec("495000"));
        assert_eq!(balance(tx, world.company, input).await, dec("48600"));
        assert_eq!(balance(tx, world.company, loss).await, dec("900"));
        assert_eq!(
            balance(tx, world.company, world.books.outstanding).await,
            dec("-544500")
        );
        assert_open_payable(tx, world.company, world.books.payable, "0").await;
        assert_eq!(text_of(tx, &request, "state").await, "done");

        // its tax invoice arrives later
        draft
            .call::<(), ()>(tx, "action_tax_invoice_arrived", ())
            .await
            .unwrap();
        assert_eq!(
            draft.cell(tx, "tax_invoice_received").await.unwrap(),
            Cell::Bool(true)
        );
        entries_balance(tx, world.company).await;
        drop(db);
    });
}
