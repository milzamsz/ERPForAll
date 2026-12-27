// SPDX-License-Identifier: MIT OR Apache-2.0
//! Expense journals use standard posting, currency conversion, lock dates and open-item matching.
use crate::workflow::{finance, get_state, locked, update};
use erp_sdk::{Operation, ValueMap, prelude::*};

pub(crate) async fn amount(tx: &mut Transaction, r: &Records, field: &str) -> Result<Decimal> {
    match r.cell(tx, field).await? {
        Cell::Decimal(d) => Ok(d),
        Cell::Null => Ok(Decimal::ZERO),
        _ => Err(Error::invariant(format!(
            "Expected a monetary amount in {field}."
        ))),
    }
}
async fn id(tx: &mut Transaction, r: &Records, field: &str) -> Result<i64> {
    r.related(tx, field)
        .await?
        .ensure_one()
        .and_then(|r| r.int())
        .map_err(|_| Error::validation(format!("Configure {field} before posting.")))
}
async fn partner(tx: &mut Transaction, r: &Records) -> Result<i64> {
    // An accountant can post this source without access to the claimant's private user profile.
    // Resolve only the employee's accounting contact in the authorized document's company.
    let employee = id(tx, r, "employee_id").await?;
    let company = id(tx, r, "company_id").await?;
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT u.partner_id FROM hr_employee e JOIN res_users u ON u.id=e.user_id
                       WHERE e.id=$1 AND e.company_id=$2 AND u.partner_id IS NOT NULL",
            &[&employee, &company],
        )
        .await?;
    let contact:i64 = rows.first().ok_or_else(|| Error::validation("Link the employee in this company to their user and accounting contact before posting."))?
        .try_get(0).map_err(|e| Error::db(format!("Could not resolve the employee's accounting contact: {e}")))?;
    r.env()
        .records("res.partner")?
        .browse([contact])?
        .check_access(tx, Operation::Read)
        .await?;
    Ok(contact)
}
async fn account(
    tx: &mut Transaction,
    row: &Records,
    field: &str,
    predicate: impl FnOnce(&str) -> bool,
    reconcile: bool,
) -> Result<i64> {
    let item = row.related(tx, field).await?;
    if item.is_empty() {
        return Err(Error::validation(format!("Configure the {field} account.")));
    }
    item.check_access(tx, Operation::Read).await?;
    let kind = item.cell(tx, "account_type").await?;
    if item.cell(tx, "active").await? != Cell::Bool(true)
        || !matches!(kind,Cell::Str(s) if predicate(&s))
        || reconcile && item.cell(tx, "reconcile").await? != Cell::Bool(true)
    {
        return Err(Error::validation(format!(
            "Choose an active account of the correct type for {field}{}.",
            if reconcile {
                " with reconciliation enabled"
            } else {
                ""
            }
        )));
    }
    item.int()
}
pub(crate) fn form(model: &str, id: i64) -> Value {
    Value::Map(
        ValueMap::from([
            ("type".into(), Value::str("ir.actions.act_window")),
            ("res_model".into(), Value::str(model)),
            ("res_id".into(), Value::Int(id)),
            (
                "views".into(),
                Value::list([Value::list([Value::False, Value::str("form")])]),
            ),
            ("target".into(), Value::str("current")),
        ])
        .into(),
    )
}
fn preview(text: String) -> Value {
    Value::Map(
        ValueMap::from([
            ("type".into(), Value::str("ir.actions.act_window")),
            ("name".into(), Value::str("Journal preview")),
            ("res_model".into(), Value::str("hr.expense.preview")),
            (
                "context".into(),
                Value::Map(ValueMap::from([("default_summary".into(), Value::str(text))]).into()),
            ),
            (
                "views".into(),
                Value::list([Value::list([Value::False, Value::str("form")])]),
            ),
            ("target".into(), Value::str("new")),
        ])
        .into(),
    )
}
#[derive(Debug)]
struct JournalLine {
    account: i64,
    balance: Decimal,
    center: Option<i64>,
    distribution: Cell,
    base_tax: Option<RecId>,
    tax_part: Option<i64>,
    label: &'static str,
}
impl JournalLine {
    fn new(account: i64, balance: Decimal, label: &'static str) -> Self {
        Self {
            account,
            balance,
            center: None,
            distribution: Cell::Null,
            base_tax: None,
            tax_part: None,
            label,
        }
    }
}
async fn post_entry(
    tx: &mut Transaction,
    source: &Records,
    journal: i64,
    partner: i64,
    lines: &[JournalLine],
) -> Result<Records> {
    let company = id(tx, source, "company_id").await?;
    let env = source
        .env()
        .with_context_replaced(erp_sdk::Context::new().with_company_id(company));
    let currency = source
        .related(tx, "company_id")
        .await?
        .cell(tx, "currency_id")
        .await?;
    let prefix = source.cell(tx, "name").await?;
    let Cell::Str(description) = prefix else {
        return Err(Error::validation("Enter a description."));
    };
    let total: Decimal = lines.iter().map(|l| l.balance).sum();
    if !total.is_zero() {
        return Err(Error::invariant(
            "The proposed expense journal is out of balance.",
        ));
    }
    let commands = lines
        .iter()
        .filter(|l| !l.balance.is_zero())
        .map(|line| {
            let mut vals = RawVals::new()
                .set_cell(
                    "name",
                    Cell::Str(format!("{} · {}", description, line.label).into()),
                )
                .set_cell("account_id", Cell::Id(line.account))
                .set_cell("balance", Cell::Decimal(line.balance))
                .set_cell("partner_id", Cell::Id(partner))
                .set_cell("currency_id", currency.clone());
            if !matches!(line.distribution, Cell::Null) {
                vals.insert("analytic_distribution".into(), line.distribution.clone());
            }
            if let Some(tax) = line.base_tax {
                vals = vals.set_commands("tax_ids", [Command::set([tax])]);
            }
            if let Some(part) = line.tax_part {
                vals.insert("tax_repartition_line_id".into(), Cell::Id(part));
            }
            if let Some(center) = line.center {
                vals.insert("analytic_account_id".into(), Cell::Id(center));
            }
            Command::create(vals)
        })
        .collect::<Vec<_>>();
    let vals = RawVals::new()
        .set_cell("move_type", Cell::Str("entry".into()))
        .set_cell("company_id", Cell::Id(company))
        .set_cell("date", source.cell(tx, "date").await?)
        .set_cell(
            "ref",
            Cell::Str(format!("{} #{} · {description}", source.model_name(), source.int()?).into()),
        )
        .set_cell("journal_id", Cell::Id(journal))
        .set_cell("partner_id", Cell::Id(partner))
        .set_cell("currency_id", currency)
        .set_commands("line_ids", commands);
    let entry = env.records("account.move")?.create(tx, vec![vals]).await?;
    entry.call::<_, ()>(tx, "_post_generated", ()).await?;
    Ok(entry)
}
pub(crate) async fn distribution(
    tx: &mut Transaction,
    claim: &Records,
) -> Result<Vec<(Option<i64>, Decimal)>> {
    let splits = claim.related(tx, "split_ids").await?;
    if matches!(
        claim.cell(tx, "analytic_distribution").await?,
        Cell::Json(_)
    ) {
        if !splits.is_empty() {
            return Err(Error::validation(
                "Use analytic distribution or legacy cost center splits on an expense.",
            ));
        }
        // Finance allocates this single cost line exactly once across the selected intersections.
        return Ok(vec![(None, Decimal::from(100))]);
    }
    if splits.is_empty() {
        return Ok(vec![(
            claim.related(tx, "center_id").await?.ids().first().copied(),
            Decimal::from(100),
        )]);
    }
    if !claim.related(tx, "center_id").await?.is_empty() {
        return Err(Error::user(
            "Choose one cost center or fill in a distribution.",
        ));
    }
    let mut shares = Vec::new();
    for split in splits.iter() {
        shares.push((
            Some(id(tx, &split, "center_id").await?),
            amount(tx, &split, "percent").await?,
        ));
    }
    shares.sort_by_key(|(center, _)| *center);
    if shares.iter().map(|(_, pct)| *pct).sum::<Decimal>() != Decimal::from(100) {
        return Err(Error::validation(
            "The cost-center distribution must total 100%.",
        ));
    }
    Ok(shares)
}
fn split_amount(
    total: Decimal,
    shares: &[(Option<i64>, Decimal)],
    increment: erp_sdk::money::Increment,
) -> Result<Vec<Decimal>> {
    let mut result = Vec::new();
    let mut accumulated = Decimal::ZERO;
    let mut previous = Decimal::ZERO;
    for (_, pct) in shares {
        accumulated += *pct;
        let cumulative = increment.quantize(
            total * accumulated / Decimal::from(100),
            erp_sdk::money::RoundingMode::HalfAwayFromZero,
        )?;
        result.push(cumulative - previous);
        previous = cumulative;
    }
    if previous != total {
        return Err(Error::invariant(
            "Expense shares do not sum to the rounded cost.",
        ));
    }
    Ok(result)
}
async fn account_items(tx: &mut Transaction, entry: &Records, account_id: i64) -> Result<Records> {
    entry
        .related(tx, "line_ids")
        .await?
        .filtered_domain(tx, &Domain::field("account_id")?.eq(account_id))
        .await
}
async fn journal_line(tx: &mut Transaction, entry: &Records, account_id: i64) -> Result<Records> {
    account_items(tx, entry, account_id)
        .await?
        .ensure_one()
        .cloned()
}
async fn match_lines(tx: &mut Transaction, original: &Records, other: &Records) -> Result<()> {
    original
        .browse([original.int()?, other.int()?])?
        .call(tx, "reconcile", ())
        .await
}
pub(crate) async fn expense(tx: &mut Transaction, claim: &Records, post: bool) -> Result<Value> {
    if post {
        locked(tx, claim).await?;
    } else {
        claim
            .ensure_one()?
            .check_access(tx, Operation::Read)
            .await?;
    }
    finance(tx, claim.env()).await?;
    let state = get_state(tx, claim).await?;
    if state.as_ref() == "posted" {
        return Ok(form("account.move", id(tx, claim, "move_id").await?));
    }
    if state.as_ref() != "approved" {
        return Err(Error::user(
            "Expense approval is required before journal review.",
        ));
    }
    let category = claim.related(tx, "category_id").await?;
    let gross = amount(tx, claim, "amount_total").await?;
    let tax = amount(tx, claim, "recoverable_tax").await?;
    let currency = claim.related(tx, "currency_id").await?;
    let company = claim.related(tx, "company_id").await?;
    let home = company.related(tx, "currency_id").await?;
    let Cell::Date(day) = claim.cell(tx, "date").await? else {
        return Err(Error::user("Choose the expense date."));
    };
    let to = home.ensure_one()?.rec_ids()[0];
    let cid = company.ensure_one()?.rec_ids()[0];
    let (gross, factor): (Decimal, String) = currency
        .call(tx, "_convert_with_factor", (to, cid, day, gross))
        .await?;
    let (tax, _): (Decimal, String) = currency
        .call(tx, "_convert_with_factor", (to, cid, day, tax))
        .await?;
    if gross <= Decimal::ZERO {
        return Err(Error::user(
            "The receipt rounds to zero in company currency.",
        ));
    }
    let cost = gross - tax;
    let exp = account(
        tx,
        &category,
        "account_id",
        |t| t.starts_with("expense"),
        false,
    )
    .await?;
    let shares = distribution(tx, claim).await?;
    let allocation = claim.cell(tx, "analytic_distribution").await?;
    let rounding = amount(tx, &home, "rounding").await?;
    let portions = split_amount(cost, &shares, erp_sdk::money::Increment::new(rounding)?)?;
    let mut lines = Vec::new();
    for ((center, _), balance) in shares.into_iter().zip(portions) {
        lines.push(JournalLine {
            center,
            distribution: allocation.clone(),
            ..JournalLine::new(exp, balance, "Expense")
        });
    }
    if !tax.is_zero() {
        let input = account(
            tx,
            &category,
            "tax_account_id",
            |t| t == "asset_current",
            false,
        )
        .await?;
        let mut input_line = JournalLine::new(input, tax, "Recoverable input tax");
        if let Cell::Id(tax_id) = category.cell(tx, "purchase_tax_id").await? {
            let purchase = category.env().records("account.tax")?.browse([tax_id])?;
            if purchase.cell(tx, "active").await? != Cell::Bool(true)
                || purchase.cell(tx, "type_tax_use").await? != Cell::Str("purchase".into())
            {
                return Err(Error::validation(
                    "Choose an active purchase tax on the expense category.",
                ));
            }
            let mut matching = None;
            for part in purchase
                .related(tx, "invoice_repartition_line_ids")
                .await?
                .iter()
            {
                if part.cell(tx, "repartition_type").await? != Cell::Str("tax".into())
                    || part.cell(tx, "account_id").await? != Cell::Id(input)
                {
                    continue;
                }
                if matching.replace(part.int()?).is_some() {
                    return Err(Error::validation(
                        "Choose a purchase tax with a single tax line for the recoverable input tax account.",
                    ));
                }
            }
            input_line.tax_part = Some(matching.ok_or_else(|| Error::validation(
                "The purchase tax must post to the recoverable input tax account of the expense category.",
            ))?);
            let tax = RecId::from_real(tax_id)
                .ok_or_else(|| Error::invariant("Invalid purchase tax."))?;
            for line in &mut lines {
                line.base_tax = Some(tax);
            }
        }
        lines.push(input_line);
    }
    let employee_paid = claim.cell(tx, "paid_by").await? == Cell::Str("employee".into());
    let mut remaining = gross;
    let advance = claim.related(tx, "advance_id").await?;
    let mut matching = None;
    if !advance.is_empty() {
        if !employee_paid
            || advance.cell(tx, "employee_id").await? != claim.cell(tx, "employee_id").await?
            || get_state(tx, &advance).await?.as_ref() != "issued"
        {
            return Err(Error::user(
                "Choose an issued advance for the same employee on an employee-paid claim.",
            ));
        }
        if post {
            locked(tx, &advance).await?;
        }
        if let Cell::Date(issued) = advance.cell(tx, "date").await?
            && day < issued
        {
            return Err(Error::user(
                "The expense date precedes the advance issue date.",
            ));
        }
        let original = advance.related(tx, "asset_line_id").await?;
        let applied = remaining.min(amount(tx, &original, "amount_residual").await?);
        // Earlier claims may have used all of it: the whole claim is then payable to the employee.
        if applied > Decimal::ZERO {
            let acc = id(tx, &original, "account_id").await?;
            lines.push(JournalLine::new(acc, -applied, "Advance settlement"));
            remaining -= applied;
            matching = Some((original, acc));
        }
    }
    let mut payable = None;
    if !remaining.is_zero() {
        let (account_id, label) = if employee_paid {
            let acc = account(
                tx,
                &category,
                "payable_id",
                |t| t == "liability_payable",
                true,
            )
            .await?;
            payable = Some(acc);
            (acc, "Employee reimbursement")
        } else {
            (
                account(tx, &category, "clearing_id", liquidity, false).await?,
                "Company payment",
            )
        };
        lines.push(JournalLine::new(account_id, -remaining, label));
    }
    if !post {
        let mut text = format!("Company currency · exchange factor {factor}\n");
        for line in lines.iter().filter(|l| !l.balance.is_zero()) {
            let account = claim
                .env()
                .records("account.account")?
                .browse([line.account])?;
            let Cell::Str(name) = account.cell(tx, "name").await? else {
                return Err(Error::invariant("Missing account name."));
            };
            text.push_str(&format!(
                "\n{} {}    {} · {}",
                if line.balance > Decimal::ZERO {
                    "Debit"
                } else {
                    "Credit"
                },
                line.balance.abs(),
                name,
                line.label
            ));
        }
        return Ok(preview(text));
    }
    let journal = id(tx, &category, "journal_id").await?;
    let contact = partner(tx, claim).await?;
    let entry = post_entry(tx, claim, journal, contact, &lines).await?;
    let department = claim.cell(tx, "department_id").await?;
    publish_actuals(tx, claim, &entry, exp, department).await?;
    if let Some((orig, acc)) = matching {
        let counterpart = journal_line(tx, &entry, acc).await?;
        match_lines(tx, &orig, &counterpart).await?;
    }
    let mut vals = RawVals::new()
        .set_cell("move_id", Cell::Id(entry.int()?))
        .set_cell("state", Cell::Str("posted".into()))
        .set_cell("booked_cost", Cell::Decimal(cost))
        .set_cell("booked_tax", Cell::Decimal(tax))
        .set_cell("exchange_factor", Cell::Str(factor.into()))
        .set_cell("posted_by", Cell::Id(claim.env().uid()));
    if let Some(acc) = payable {
        vals.insert(
            "payable_line_id".into(),
            Cell::Id(journal_line(tx, &entry, acc).await?.int()?),
        );
    }
    update(tx, claim, vals).await?;
    Ok(form("account.move", entry.int()?))
}
fn liquidity(kind: &str) -> bool {
    matches!(
        kind,
        "asset_cash" | "liability_credit_card" | "liability_current" | "asset_current"
    )
}
pub(crate) async fn issue(tx: &mut Transaction, advance: &Records) -> Result<Value> {
    locked(tx, advance).await?;
    finance(tx, advance.env()).await?;
    match get_state(tx, advance).await?.as_ref() {
        "issued" => return Ok(form("account.move", id(tx, advance, "move_id").await?)),
        "draft" => (),
        _ => {
            return Err(Error::user(
                "Create a new transaction to replace a reversed entry.",
            ));
        }
    }
    let asset = account(
        tx,
        advance,
        "asset_id",
        |t| {
            matches!(
                t,
                "asset_current" | "asset_prepayments" | "asset_receivable"
            )
        },
        true,
    )
    .await?;
    let cash = account(tx, advance, "liquidity_id", liquidity, false).await?;
    if asset == cash {
        return Err(Error::user(
            "Choose distinct advance and disbursement accounts.",
        ));
    }
    let amount = amount(tx, advance, "amount").await?;
    let journal = id(tx, advance, "journal_id").await?;
    let payee = partner(tx, advance).await?;
    let entry = post_entry(
        tx,
        advance,
        journal,
        payee,
        &[
            JournalLine::new(asset, amount, "Employee advance"),
            JournalLine::new(cash, -amount, "Disbursement"),
        ],
    )
    .await?;
    let item = journal_line(tx, &entry, asset).await?;
    update(
        tx,
        advance,
        RawVals::new()
            .set_cell("state", Cell::Str("issued".into()))
            .set_cell("move_id", Cell::Id(entry.int()?))
            .set_cell("asset_line_id", Cell::Id(item.int()?)),
    )
    .await?;
    Ok(form("account.move", entry.int()?))
}
pub(crate) async fn settle(
    tx: &mut Transaction,
    payment: &Records,
    reviewed: bool,
) -> Result<Value> {
    locked(tx, payment).await?;
    finance(tx, payment.env()).await?;
    match (get_state(tx, payment).await?.as_ref(), reviewed) {
        ("posted", false) => return Ok(form("account.move", id(tx, payment, "move_id").await?)),
        ("submitted", false) => return erp_addon_approvals::documents::open(tx, payment).await,
        ("draft", false) | ("submitted", true) => (),
        _ => {
            return Err(Error::user(
                "Choose a draft payment or its pending reimbursement review.",
            ));
        }
    }
    let advance = payment.related(tx, "advance_id").await?;
    let refund = !advance.is_empty();
    if reviewed && refund {
        return Err(Error::validation(
            "A cash return cannot use a reimbursement approval.",
        ));
    }
    let source = if refund {
        advance
    } else {
        payment.related(tx, "expense_id").await?
    };
    locked(tx, &source).await?;
    if let (Cell::Date(payment_date), Cell::Date(source_date)) = (
        payment.cell(tx, "date").await?,
        source.cell(tx, "date").await?,
    ) && payment_date < source_date
    {
        return Err(Error::user(
            "Set a payment date on or after the source date.",
        ));
    }
    let original = source
        .related(
            tx,
            if refund {
                "asset_line_id"
            } else {
                "payable_line_id"
            },
        )
        .await?;
    if original.is_empty() || (!refund && get_state(tx, &source).await?.as_ref() != "posted") {
        return Err(Error::user(
            "Choose a posted source with an outstanding balance.",
        ));
    }
    let cash = account(tx, payment, "liquidity_id", liquidity, false).await?;
    let counter = id(tx, &original, "account_id").await?;
    if cash == counter {
        return Err(Error::user(
            "The cash and settlement accounts must be different.",
        ));
    }
    let requested = amount(tx, payment, "amount").await?;
    let residual = amount(tx, &original, "amount_residual").await?;
    let expected = if refund { -requested } else { requested };
    if (expected > Decimal::ZERO) == (residual > Decimal::ZERO) || requested > residual.abs() {
        return Err(Error::user(
            "This payment exceeds the current outstanding balance.",
        ));
    }
    let journal = id(tx, payment, "journal_id").await?;
    let payee = id(tx, &original, "partner_id").await?;
    if !refund && !reviewed && crate::reimbursements::enabled(tx, payment).await? {
        return crate::reimbursements::submit(tx, payment, &source, payee, requested).await;
    }
    let entry = post_entry(
        tx,
        payment,
        journal,
        payee,
        &[
            JournalLine::new(counter, expected, "Settlement"),
            JournalLine::new(cash, -expected, "Bank or cash"),
        ],
    )
    .await?;
    let line = journal_line(tx, &entry, counter).await?;
    match_lines(tx, &original, &line).await?;
    update(
        tx,
        payment,
        RawVals::new()
            .set_cell("state", Cell::Str("posted".into()))
            .set_cell("move_id", Cell::Id(entry.int()?)),
    )
    .await?;
    Ok(form("account.move", entry.int()?))
}
/// Reverse cash movements and reopen the affected open item. A used advance must first be cleared of applications.
pub(crate) async fn reverse_cash(
    tx: &mut Transaction,
    source: &Records,
    is_advance: bool,
) -> Result<Value> {
    locked(tx, source).await?;
    finance(tx, source.env()).await?;
    match get_state(tx, source).await?.as_ref() {
        "reversed" => return Ok(form("account.move", id(tx, source, "reversal_id").await?)),
        "posted" | "issued" => (),
        _ => {
            return Err(Error::user(
                "Post this transaction before creating a reversal.",
            ));
        }
    }
    let original = source.related(tx, "move_id").await?;
    let item = if is_advance {
        let asset = source.related(tx, "asset_line_id").await?;
        if amount(tx, &asset, "amount_residual").await? != amount(tx, &asset, "balance").await? {
            return Err(Error::user(
                "Reverse cash returns and applied expenses before reversing this advance.",
            ));
        }
        asset
    } else {
        let advance = source.related(tx, "advance_id").await?;
        let parent = if advance.is_empty() {
            source.related(tx, "expense_id").await?
        } else {
            advance
        };
        locked(tx, &parent).await?;
        let field = if parent.model_name() == "hr.expense" {
            "payable_line_id"
        } else {
            "asset_line_id"
        };
        let open_item = parent.related(tx, field).await?;
        let account = id(tx, &open_item, "account_id").await?;
        let line = journal_line(tx, &original, account).await?;
        // Only the payment leg is unmatched. Other reimbursements on the parent stay reconciled.
        line.call::<_, ()>(tx, "remove_move_reconcile", ()).await?;
        line
    };
    let reversal = reverse_entry(tx, &original).await?;
    let counter_account = id(tx, &item, "account_id").await?;
    let opposite = journal_line(tx, &reversal, counter_account).await?;
    match_lines(tx, &item, &opposite).await?;
    update(
        tx,
        source,
        RawVals::new()
            .set_cell("state", Cell::Str("reversed".into()))
            .set_cell("reversal_id", Cell::Id(reversal.int()?)),
    )
    .await?;
    Ok(form("account.move", reversal.int()?))
}

pub(crate) async fn reverse(tx: &mut Transaction, claim: &Records) -> Result<Value> {
    locked(tx, claim).await?;
    finance(tx, claim.env()).await?;
    if get_state(tx, claim).await?.as_ref() == "reversed" {
        return Ok(form("account.move", id(tx, claim, "reversal_id").await?));
    }
    if get_state(tx, claim).await?.as_ref() != "posted" {
        return Err(Error::user("Only posted expenses can be reversed."));
    }
    if !tx
        .query(
            "SELECT FROM hr_expense_settlement WHERE expense_id=$1 AND state='submitted' LIMIT 1",
            &[&claim.int()?],
        )
        .await?
        .is_empty()
    {
        return Err(Error::user(
            "Withdraw pending reimbursements before reversing the expense.",
        ));
    }
    let original = claim.related(tx, "move_id").await?;
    let advance = claim.related(tx, "advance_id").await?;
    let mut applied = None;
    if !advance.is_empty() {
        locked(tx, &advance).await?;
        let acc = id(tx, &advance, "asset_id").await?;
        // A claim on an advance that was already used up has no item on its account.
        let line = account_items(tx, &original, acc).await?;
        if !line.is_empty() {
            applied = Some(line.ensure_one()?.clone());
        }
    }
    for item in original.related(tx, "line_ids").await?.iter() {
        if let Some(advance_item) = &applied
            && advance_item.ids() == item.ids()
        {
            continue;
        }
        if !item.related(tx, "matched_debit_ids").await?.is_empty()
            || !item.related(tx, "matched_credit_ids").await?.is_empty()
        {
            return Err(Error::user(
                "Reverse posted reimbursements or remove other accounting matches before reversing the expense.",
            ));
        }
    }
    if let Some(line) = &applied {
        line.call::<_, ()>(tx, "remove_move_reconcile", ()).await?;
    }
    let reversed = reverse_entry(tx, &original).await?;
    if let Some(line) = applied {
        let acc = id(tx, &line, "account_id").await?;
        let opposite = journal_line(tx, &reversed, acc).await?;
        match_lines(tx, &line, &opposite).await?;
    }
    let original_items = claim
        .env()
        .records("hr.expense.posting")?
        .search(tx, &Domain::field("move_id")?.eq(original.int()?))
        .await?;
    if let Some(first) = original_items.iter().next() {
        let item = first.related(tx, "item_id").await?;
        let exp = id(tx, &item, "account_id").await?;
        let department = first.cell(tx, "department_id").await?;
        publish_actuals(tx, claim, &reversed, exp, department).await?;
    }
    let payable = claim.related(tx, "payable_line_id").await?;
    if !payable.is_empty() {
        let acc = id(tx, &payable, "account_id").await?;
        let other = journal_line(tx, &reversed, acc).await?;
        match_lines(tx, &payable, &other).await?;
    }
    update(
        tx,
        claim,
        RawVals::new()
            .set_cell("state", Cell::Str("reversed".into()))
            .set_cell("reversal_id", Cell::Id(reversed.int()?)),
    )
    .await?;
    Ok(form("account.move", reversed.int()?))
}

async fn publish_actuals(
    tx: &mut Transaction,
    claim: &Records,
    entry: &Records,
    expense_account: i64,
    department: Cell,
) -> Result<()> {
    let items = account_items(tx, entry, expense_account).await?;
    // Only this service can publish. The journal was posted with the accountant's principal.
    let rows = items
        .ids()
        .into_iter()
        .map(|item| {
            RawVals::new()
                .set_cell("expense_id", Cell::Id(claim.ids()[0]))
                .set_cell("item_id", Cell::Id(item))
                .set_cell("department_id", department.clone())
        })
        .collect::<Vec<_>>();
    if !rows.is_empty() {
        let postings = claim
            .env()
            .without_default_overrides()
            .sudo(true)
            .records("hr.expense.posting")?
            .create(tx, rows)
            .await?;
        crate::analysis::publish(tx, Some(&postings.ids())).await?;
    }
    Ok(())
}

async fn reverse_entry(tx: &mut Transaction, original: &Records) -> Result<Records> {
    tx.extension::<crate::move_guard::Reversing>().0 = Some(original.int()?);
    let result = original.call(tx, "action_reverse", ()).await;
    tx.extension::<crate::move_guard::Reversing>().0 = None;
    let action: Value = result?;
    let Value::Map(fields) = &action else {
        return Err(Error::invariant("Accounting returned an invalid reversal."));
    };
    let Some(Value::Int(reverse_id)) = fields.get("res_id") else {
        return Err(Error::invariant("The reversal entry is missing."));
    };
    let reversed = original.browse([*reverse_id])?;
    reversed.call::<_, ()>(tx, "_post_required", ()).await?;
    Ok(reversed)
}
