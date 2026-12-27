// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{
    ledger::*,
    models::{Card, Program, Reward},
    policy,
};
use erp_sdk::Operation;
use erp_sdk::prelude::*;

fn forbid(env: &Env, vals: &RawVals, fields: &[&str], creating: bool) -> Result<()> {
    if let Some(field) = fields.iter().find(|f| {
        vals.contains(f)
            || vals.commands(f).is_some()
            || (creating && env.context().default_field_names().any(|name| name == **f))
    }) {
        return Err(Error::validation(format!(
            "Membership actions maintain {field}."
        )));
    }
    Ok(())
}
#[methods(Program, addon = "membership")]
impl Program {
    #[constrains("currency_id", "manager_id", "company_ids", "timezone", "point_value")]
    async fn _check_network(this: &RecordSet<Program>, tx: &mut Transaction) -> Result<()> {
        for program in this.as_records().iter() {
            let currency = id(tx, &program, "currency_id").await?;
            let manager = id(tx, &program, "manager_id").await?;
            let operator = program.env().records("res.company")?.browse([manager])?;
            operator.check_access(tx, Operation::Read).await?;
            let owner = program.with_env(elevated(program.env()));
            let mut companies = owner.related(tx, "company_ids").await?.ids();
            companies.push(manager);
            let currencies = this.env().records("res.company")?.browse(companies)?;
            currencies.check_access(tx, Operation::Read).await?;
            for company in currencies.iter() {
                if id(tx, &company, "currency_id").await? != currency {
                    return Err(Error::validation(
                        "The operator and every participant must use the program currency.",
                    ));
                }
            }
            day(tx, &program).await?;
            let money = program.related(tx, "currency_id").await?;
            let rounding = num(tx, &money, "rounding").await?;
            if rounding <= Decimal::ZERO
                || num(tx, &program, "point_value").await? % rounding != Decimal::ZERO
            {
                return Err(Error::validation(
                    "A point's exchange value must follow currency rounding.",
                ));
            }
        }
        Ok(())
    }
    #[method(override)]
    async fn create(
        this: &RecordSet<Program>,
        tx: &mut Transaction,
        mut rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut rows {
            forbid(this.env(), vals, &["policy_locked"], true)?;
            vals.insert("policy_locked".into(), Cell::Bool(false));
        }
        sup.call(tx, this.as_records(), (rows,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Program>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        if !this.env().su() {
            forbid(this.env(), &vals, &["policy_locked"], false)?;
        }
        for row in records.iter() {
            row.check_access(tx, Operation::Write).await?;
            if vals.contains("currency_id")
                || vals.contains("manager_id")
                || vals.contains("point_value")
            {
                row.lock_for_update(tx, true).await?;
                if row.cell(tx, "policy_locked").await? == Cell::Bool(true) {
                    return Err(Error::validation(
                        "Currency, operator and redemption value are fixed once a program has issued benefits.",
                    ));
                }
            }
        }
        sup.call(tx, records, (vals,)).await
    }
    /// Run under the program operator for dormant cards; card operations also expire lazily.
    #[method]
    #[rpc(effect=write)]
    async fn action_expire_points(this: &RecordSet<Program>, tx: &mut Transaction) -> Result<()> {
        let prog = this.as_records();
        prog.ensure_one()?;
        prog.check_access(tx, Operation::Write).await?;
        if !this.env().su()
            && !tx
                .has_group(this.env(), "membership.group_member_manager")
                .await?
        {
            return Err(Error::access(
                "Only membership managers can close the annual cycle.",
            ));
        }
        let prog = prog.with_env(elevated(this.env()));
        if company(this.env())? != id(tx, &prog, "manager_id").await? {
            return Err(Error::access(
                "Close the annual point cycle from the program operator.",
            ));
        }
        let year = day(tx, &prog).await?.ymd().0;
        let cards = prog
            .env()
            .records("membership.card")?
            .with_context([("active_test", Value::Bool(false))])
            .search_with(
                tx,
                &(Domain::field("program_id")?.eq(prog.int()?)
                    & Domain::field("cycle_year")?.lt(i64::from(year))),
                &erp_sdk::SearchOptions::new().limit(1000),
            )
            .await?;
        for card in cards.iter() {
            card.lock_for_update(tx, true).await?;
            cycle(tx, &card, &prog).await?;
        }
        Ok(())
    }
}
#[methods(Card, addon = "membership")]
impl Card {
    #[method]
    async fn _pos_validate_v1(
        this: &RecordSet<Card>,
        tx: &mut Transaction,
        currency_id: i64,
    ) -> Result<i64> {
        let rec = this.as_records();
        rec.ensure_one()?;
        rec.check_access(tx, Operation::Read).await?;
        let private = rec.with_env(elevated(this.env()));
        let prog = private.related(tx, "program_id").await?;
        admit(tx, this.env(), &prog).await?;
        check_currency(tx, &prog, currency_id).await?;
        if private.cell(tx, "active").await? != Cell::Bool(true) {
            return Err(Error::validation("This member card is archived."));
        }
        id(tx, &private, "partner_id").await
    }
    #[method(override)]
    async fn create(
        this: &RecordSet<Card>,
        tx: &mut Transaction,
        mut rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for row in &mut rows {
            forbid(
                this.env(),
                row,
                &["balance", "cycle_year", "entry_ids", "voucher_ids"],
                true,
            )?;
            row.insert("balance".into(), Cell::Decimal(Decimal::ZERO));
            row.insert("cycle_year".into(), Cell::Int(0));
        }
        sup.call(tx, this.as_records(), (rows,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Card>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let cards = this.as_records();
        if this.env().su() {
            return sup.call(tx, cards, (vals,)).await;
        }
        forbid(
            this.env(),
            &vals,
            &["balance", "cycle_year", "entry_ids", "voucher_ids"],
            false,
        )?;
        let owner = vals.contains("partner_id") || vals.contains("program_id");
        let mut numbers = Vec::new();
        if owner || vals.contains("name") {
            cards.check_access(tx, Operation::Write).await?;
            cards.lock_for_update(tx, true).await?;
            for card in cards.with_env(elevated(this.env())).iter() {
                let used = Domain::field("card_id")?.eq(card.int()?);
                let entries = card.env().records("membership.entry")?;
                // Without history a wrong number or contact is only a typing mistake.
                if entries.search_count(tx, &used, Some(1)).await? == 0 {
                    continue;
                }
                if owner {
                    return Err(Error::validation(
                        "This card has point history, so its contact and program stay. Archive it and issue a new card instead.",
                    ));
                }
                numbers.push((card.clone(), card.cell(tx, "name").await?));
            }
        }
        sup.call(tx, cards, (vals,)).await?;
        for (card, old) in numbers {
            let Cell::Str(number) = &old else {
                return Err(Error::invariant("The card had no number."));
            };
            if card.cell(tx, "name").await? == old {
                continue;
            }
            let changes = Domain::field("card_id")?.eq(card.int()?)
                & Domain::field("kind")?.eq("card_number");
            let entries = card.env().records("membership.entry")?;
            let nth = entries.search_count(tx, &changes, None).await? + 1;
            let program = card.related(tx, "program_id").await?;
            let vals = delta(tx, &card, Decimal::ZERO).await?;
            let reference = format!("CARD/{}/{number}/{nth}", card.int()?);
            record(tx, &program, "card_number", &reference, vals).await?;
        }
        Ok(())
    }
    #[constrains("program_id", "partner_id", "type_id", "name")]
    async fn _check_identity(this: &RecordSet<Card>, tx: &mut Transaction) -> Result<()> {
        for card in this.as_records().iter() {
            let p = card.related(tx, "program_id").await?;
            if !this.env().su() {
                admit(tx, this.env(), &p.with_env(elevated(this.env()))).await?;
            }
            let customer = card.related(tx, "partner_id").await?;
            customer.check_access(tx, Operation::Read).await?;
            let kind = card.related(tx, "type_id").await?;
            if !kind.is_empty() && kind.cell(tx, "program_id").await? != Cell::Id(p.int()?) {
                return Err(Error::validation(
                    "The selected membership type belongs to a different program.",
                ));
            }
            let Cell::Str(code) = card.cell(tx, "name").await? else {
                return Err(Error::validation("Enter a card number."));
            };
            policy::key(&code)?;
        }
        Ok(())
    }
}
#[methods(Reward, addon = "membership")]
impl Reward {
    #[method(override)]
    async fn create(
        this: &RecordSet<Reward>,
        tx: &mut Transaction,
        mut rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for row in &mut rows {
            forbid(this.env(), row, &["consumed"], true)?;
            row.insert("consumed".into(), Cell::Int(0));
        }
        sup.call(tx, this.as_records(), (rows,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Reward>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            forbid(this.env(), &vals, &["consumed"], false)?;
        }
        for rec in this.as_records().iter() {
            if integer(tx, &rec, "consumed").await? > 0
                && ["program_id", "kind", "product_id"]
                    .iter()
                    .any(|f| vals.contains(f))
            {
                return Err(Error::validation(
                    "A claimed reward's product, program and type are immutable.",
                ));
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
}
