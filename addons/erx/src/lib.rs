// SPDX-License-Identifier: MIT OR Apache-2.0
//! Company-scoped work across installed apps and internal quotation follow-ups.
//! Both reviewed and opt-in automatic execution recheck the source under lock.
mod proactive;
mod quotations;
mod work;

pub use proactive::job_kinds;
pub use work::Work;

use erp_sdk::client_actions::ClientActionDecl;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use erp_sdk::{Operation, PrincipalKind};
use quotations::{Quotation, Window};

erp_sdk::addon!(
    name = "erx",
    exact_only = true,
    depends = ["base", "web", "mail", "sale"]
);

fn actions() -> Result<Vec<ClientActionDecl>> {
    Ok(vec![
        ClientActionDecl::new("erx.work", "My work", |env, tx, params| {
            Box::pin(async move {
                if !params.is_empty() {
                    return Err(Error::validation("My work takes no parameters."));
                }
                authorize_work(tx, env).await?;
                Ok(Default::default())
            })
        })?,
        ClientActionDecl::new("erx.queue", "Quotation follow-ups", |env, tx, params| {
            Box::pin(async move {
                if !params.is_empty() {
                    return Err(Error::validation("This queue takes no parameters."));
                }
                authorize(tx, env).await?;
                Ok(Default::default())
            })
        })?,
    ])
}
erp_sdk::client_action_declarations!(actions);

fn direct_user(env: &Env) -> bool {
    let principal = env.principal();
    principal.kind() == PrincipalKind::User
        && principal.actor().is_none()
        && principal.scope().is_none()
        && !env.su()
}

async fn authorize_work(tx: &mut Transaction, env: &Env) -> Result<()> {
    if !direct_user(env) || !tx.has_group(env, "erx.group_work").await? {
        return Err(Error::access("My work requires ERX access."));
    }
    Ok(())
}

async fn authorize(tx: &mut Transaction, env: &Env) -> Result<()> {
    authorize_work(tx, env).await?;
    if !tx.has_group(env, "erx.group_user").await?
        || !tx.has_group(env, "sales_team.group_sale_salesman").await?
    {
        return Err(Error::access(
            "Quotation follow-ups require ERX and Sales access.",
        ));
    }
    env.records("erx.execution")?
        .check_access(tx, Operation::Read)
        .await
}

/// A receipt proves that the internal activity was scheduled. Its current status
/// and the commercial outcome of the order are separate facts.
#[model(
    name = "erx.execution",
    description = "Quotation Follow-up Receipt",
    order = "create_date DESC, id DESC",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [(
        "_quotation_cycle",
        "UNIQUE(company_id, order_id, validity_date)",
        "This quotation already had a follow-up for that expiration date. Refresh the queue."
    )]
)]
pub struct Execution {
    #[field(char, required = true, readonly, string = "Quotation Reference")]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        readonly,
        index = true,
        ondelete = "restrict"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        required = true,
        readonly,
        index = true,
        ondelete = "restrict",
        string = "Salesperson"
    )]
    pub user_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "sale.order",
        required = true,
        readonly,
        index = true,
        ondelete = "restrict",
        string = "Quotation"
    )]
    pub order_id: Option<RecId>,
    #[field(date, required = true, readonly, string = "Expiration")]
    pub validity_date: Option<Date>,
    #[field(date, required = true, readonly, string = "Scheduled Deadline")]
    pub date_deadline: Option<Date>,
    #[field(selection, selection = [("today", "Expires today"), ("upcoming", "Upcoming")], required = true, readonly)]
    pub priority: Option<Arc<str>>,
    // An activity can be removed later. Its original number must survive deletion.
    #[field(bigint, required = true, readonly, string = "Activity ID")]
    pub activity_ref: BigInt,
    #[field(char, required = true, readonly, string = "Source Revision")]
    pub source_revision: Option<Arc<str>>,
}

#[methods(Execution, addon = "erx")]
impl Execution {
    /// Inspect my sent quotations expiring today or within the following six dates.
    /// Use document_count for the full window. Other counts cover the displayed
    /// page only. Follow priority_rank, earliest expiry first regardless of status.
    #[method]
    #[rpc(effect = read, model, assistant = offer)]
    pub async fn preview(this: &RecordSet<Execution>, tx: &mut Transaction) -> Result<Value> {
        let env = this.env().without_default_overrides();
        authorize(tx, &env).await?;
        Window::current(tx, &env).await?.preview(tx, &env).await
    }

    /// Schedule a single internal activity for the salesperson after reviewing the queue.
    #[method]
    #[rpc(effect = write, model)]
    pub async fn action_schedule(
        this: &RecordSet<Execution>,
        tx: &mut Transaction,
        order_id: i64,
        source_revision: String,
    ) -> Result<Value> {
        let env = this.env().without_default_overrides();
        authorize(tx, &env).await?;
        tx.savepoint(async move |tx| schedule(tx, &env, order_id, &source_revision).await)
            .await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<Execution>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let _ = (this, tx, vals, sup);
        Err(Error::access("A follow-up receipt is immutable."))
    }

    #[method(override)]
    async fn unlink(this: &RecordSet<Execution>, tx: &mut Transaction, sup: Super) -> Result<()> {
        let _ = (this, tx, sup);
        Err(Error::access("A follow-up receipt is immutable."))
    }
}

async fn schedule(tx: &mut Transaction, env: &Env, order_id: i64, revision: &str) -> Result<Value> {
    let window = Window::current(tx, env).await?;
    let order = env.records("sale.order")?.browse([order_id])?;
    lock_order(tx, &order).await?;
    let quote = window.review(tx, env, order_id, revision).await?;
    record_followup(tx, env, &window, &quote).await
}

async fn lock_order(tx: &mut Transaction, order: &Records) -> Result<()> {
    order.check_access(tx, Operation::Read).await?;
    order.check_access(tx, Operation::Write).await?;
    order.lock_for_update(tx, false).await?;
    tx.invalidate_records(order, None).await
}

async fn record_followup(
    tx: &mut Transaction,
    env: &Env,
    window: &Window,
    quote: &Quotation,
) -> Result<Value> {
    let (execution_id, activity_ref, deadline, replayed) = if let Some(receipt) = &quote.receipt {
        (receipt.id, receipt.activity, receipt.deadline, true)
    } else {
        let activity = create_activity(tx, env, quote, window.today).await?;
        let id = append_receipt(tx, env, window, quote, activity).await?;
        (id, activity, window.today, false)
    };
    Ok(Value::Json(Arc::new(json!({
        "execution_id": execution_id, "activity_ref": activity_ref, "order_id": quote.id,
        "date_deadline": deadline.to_string(), "replayed": replayed
    }))))
}

async fn create_activity(
    tx: &mut Transaction,
    env: &Env,
    quote: &Quotation,
    deadline: Date,
) -> Result<i64> {
    follow_up(
        tx,
        env,
        "sale.order",
        quote.id,
        deadline,
        "Review expiring quotation",
        "Check the quotation and record the outcome of your follow-up.",
    )
    .await
}

async fn follow_up(
    tx: &mut Transaction,
    env: &Env,
    model: &str,
    source: i64,
    deadline: Date,
    summary: &str,
    note: &str,
) -> Result<i64> {
    let key = erp_sdk::script::XmlId::parse("mail.mail_activity_data_todo")
        .map_err(|_| Error::programming("Invalid follow-up activity type."))?;
    let todo = erp_sdk::script::env_ref(tx, env, &key, true)
        .await?
        .ok_or_else(|| Error::missing("The To-Do activity type is missing."))?
        .int()?;
    let vals = RawVals::new()
        .set_cell("res_model", Cell::Str(model.into()))
        .set_cell("res_id", Cell::Id(source))
        .set_cell("activity_type_id", Cell::Id(todo))
        .set_cell("user_id", Cell::Id(env.uid()))
        .set_cell("date_deadline", Cell::Date(deadline))
        .set_cell("automated", Cell::Bool(true))
        .set_cell("summary", Cell::Str(summary.into()))
        .set_cell("note", Cell::Str(note.into()));
    let activity = env.records("mail.activity")?.create(tx, vec![vals]).await?;
    tx.invalidate_records(&activity, None).await?;
    activity.check_access(tx, Operation::Read).await?;
    if activity.cell(tx, "res_model").await? != Cell::Str(model.into())
        || activity.cell(tx, "res_id").await? != Cell::Id(source)
        || activity.cell(tx, "activity_type_id").await? != Cell::Id(todo)
        || activity.cell(tx, "user_id").await? != Cell::Id(env.uid())
        || activity.cell(tx, "date_deadline").await? != Cell::Date(deadline)
        || activity.cell(tx, "active").await? != Cell::Bool(true)
    {
        return Err(Error::invariant(
            "The scheduled activity could not be verified.",
        ));
    }
    activity.int()
}

async fn append_receipt(
    tx: &mut Transaction,
    env: &Env,
    window: &Window,
    quote: &Quotation,
    activity: i64,
) -> Result<i64> {
    let vals = RawVals::new()
        .set_cell("name", Cell::Str(quote.name.clone()))
        .set_cell("company_id", Cell::Id(window.company))
        .set_cell("user_id", Cell::Id(env.uid()))
        .set_cell("order_id", Cell::Id(quote.id))
        .set_cell("validity_date", Cell::Date(quote.expiry))
        .set_cell("date_deadline", Cell::Date(window.today))
        .set_cell("priority", Cell::Str(quote.priority(window.today).into()))
        .set_cell("activity_ref", Cell::BigInt(BigInt::from_i64(activity)))
        .set_cell("source_revision", Cell::Str(quote.revision.as_str().into()));
    // The caller has read-only access to receipts. Only append server-derived
    // evidence after creating and verifying the activity with the caller's rights.
    let id = env
        .sudo(true)
        .records("erx.execution")?
        .create(tx, vec![vals])
        .await?
        .int()?;
    env.records("erx.execution")?
        .browse([id])?
        .check_access(tx, Operation::Read)
        .await?;
    Ok(id)
}
