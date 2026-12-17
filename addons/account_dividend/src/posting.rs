// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_sdk::{Command, Context};

async fn account(doc: &Records, tx: &mut Transaction, field: &str, kinds: &[&str]) -> Result<i64> {
    let account = doc.related(tx, field).await?;
    if account.is_empty()
        || !matches!(account.cell(tx,"account_type").await?,Cell::Str(t) if kinds.contains(&t.as_ref()))
    {
        return Err(Error::validation(format!(
            "Choose an account of type {} for {field}.",
            kinds.join(" or ")
        )));
    }
    account.int()
}

pub(crate) async fn post(tx: &mut Transaction, doc: &Records) -> Result<()> {
    manager(doc.env(), tx).await?;
    match resolution::state(doc, tx).await?.as_ref() {
        "posted" => return Ok(()),
        "approved" => {}
        _ => return Err(Error::user("Approve the dividend before posting.")),
    }
    let company = doc.related(tx, "company_id").await?.int()?;
    let register = doc.related(tx, "register_id").await?;
    register.check_access(tx, Operation::Read).await?;
    let journal = doc.related(tx, "journal_id").await?;
    if journal.is_empty()
        || journal.cell(tx, "type").await? != Cell::Str("general".into())
        || journal.cell(tx, "company_id").await? != Cell::Id(company)
    {
        return Err(Error::validation(
            "Choose a general journal for this issuer.",
        ));
    }
    let equity = account(doc, tx, "equity_account_id", &["equity"]).await?;
    let payable = account(
        doc,
        tx,
        "payable_account_id",
        &["liability_current", "liability_payable"],
    )
    .await?;
    let gross = resolution::amount(doc, tx, "gross_amount").await?;
    let tax = resolution::amount(doc, tx, "tax_amount").await?;
    let reference = doc.cell(tx, "name").await?;
    let date = doc.cell(tx, "declaration_date").await?;
    let due = doc.cell(tx, "payment_date").await?;
    let currency = doc.cell(tx, "currency_id").await?;
    let line = |id, amount| {
        RawVals::new()
            .set_cell("account_id", Cell::Id(id))
            .set_cell("name", reference.clone())
            .set_cell("currency_id", currency.clone())
            .set_cell("balance", Cell::Decimal(amount))
    };
    let mut entries = vec![Command::create(line(equity, gross))];
    let mut total = Decimal::ZERO;
    let lines = doc.related(tx, "line_ids").await?;
    lines
        .related(tx, "partner_id")
        .await?
        .check_access(tx, Operation::Read)
        .await?;
    register::validate_links(tx, register.int()?).await?;
    lines.check_access(tx, Operation::Read).await?;
    for id in lines.ids() {
        let item = lines.browse([id])?;
        let net = resolution::amount(&item, tx, "net_amount").await?;
        if item.cell(tx, "currency_id").await? != currency {
            return Err(Error::validation(
                "Company currency changed. Recalculate the dividend.",
            ));
        }
        if net > Decimal::ZERO {
            total += net;
            entries.push(Command::create(
                line(payable, -net)
                    .set_cell("partner_id", item.cell(tx, "partner_id").await?)
                    .set_cell("date_maturity", due.clone()),
            ));
        }
    }
    if total + tax != gross || lines.is_empty() {
        return Err(Error::validation(
            "Dividend entitlements do not balance. Review the allocation.",
        ));
    }
    if tax > Decimal::ZERO {
        let withholding = account(doc, tx, "tax_account_id", &["liability_current"]).await?;
        if withholding == payable {
            return Err(Error::validation(
                "Use a separate withholding liability account.",
            ));
        }
        entries.push(Command::create(line(withholding, -tax)));
    }
    let env = doc
        .env()
        .with_context_replaced(Context::new().with_company_id(company));
    let entry = env
        .records("account.move")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", Cell::Str("entry".into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("currency_id", currency)
                    .set_cell("journal_id", Cell::Id(journal.int()?))
                    .set_cell("date", date.clone())
                    .set_cell("ref", reference)
                    .set_commands("line_ids", entries),
            ],
        )
        .await?;
    entry.call::<_, ()>(tx, "_post_required", ()).await?;
    if entry.cell(tx, "date").await? != date {
        return Err(Error::user(
            "The period lock would move this dividend away from its declaration date.",
        ));
    }
    transition(
        tx,
        doc,
        RawVals::new()
            .set_cell("move_id", Cell::Id(entry.int()?))
            .set_cell("state", Cell::Str("posted".into())),
    )
    .await
}

#[derive(Default)]
struct Reversing(Option<i64>);

pub(crate) async fn reverse(tx: &mut Transaction, doc: &Records) -> Result<()> {
    manager(doc.env(), tx).await?;
    match resolution::state(doc, tx).await?.as_ref() {
        "reversed" => return Ok(()),
        "posted" => {}
        _ => return Err(Error::user("Only a posted dividend can be reversed.")),
    }
    let company = doc.related(tx, "company_id").await?.int()?;
    let env = doc
        .env()
        .with_context_replaced(Context::new().with_company_id(company));
    let entry = doc.related(tx, "move_id").await?.with_env(env);
    let source = entry.int()?;
    tx.extension::<Reversing>().0 = Some(source);
    let action = entry.call::<_, Value>(tx, "action_reverse", ()).await;
    tx.extension::<Reversing>().0 = None;
    let Value::Map(action) = action? else {
        return Err(Error::invariant("Missing reversal entry."));
    };
    let Some(Value::Int(id)) = action.get("res_id") else {
        return Err(Error::invariant("Missing reversal ID."));
    };
    entry
        .browse([*id])?
        .call::<_, ()>(tx, "_post_required", ())
        .await?;
    transition(
        tx,
        doc,
        RawVals::new()
            .set_cell("reversal_id", Cell::Id(*id))
            .set_cell("state", Cell::Str("reversed".into())),
    )
    .await
}

erp_sdk::model_ref!(pub Move="account.move");
#[extend(Move, addon = "account_dividend")]
pub struct DividendJournal {}
#[methods(Move, addon = "account_dividend")]
impl DividendJournal {
    #[method(override)]
    async fn _check_subledger_change(
        this: &RecordSet<Move>,
        tx: &mut Transaction,
        reverse: bool,
        sup: Super,
    ) -> Result<()> {
        let ids = this.as_records().ids();
        let allowed = reverse && tx.extension::<Reversing>().0.is_some_and(|id| ids == [id]);
        if !allowed && !tx.query("SELECT 1 FROM account_dividend WHERE move_id=ANY($1) OR reversal_id=ANY($1) LIMIT 1",&[&ids]).await?.is_empty(){
            return Err(Error::user("Reverse dividend entries from their resolution."));
        }
        sup.call(tx, this.as_records(), (reverse,)).await
    }
}
