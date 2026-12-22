// SPDX-License-Identifier: MIT OR Apache-2.0
//! One immutable revision per review. The scheduler and the manual action
//! both reference this source. Neither can supply code, scope or an identity.
mod run;

use crate::db;
use erp_addon_approvals::{documents, native};
use erp_sdk::{Cell, Operation, PrincipalKind, UserId, prelude::*};

const MANAGER: &str = "sales_team.group_sale_manager";
const SELLER: &str = "sales_team.group_sale_salesman";

#[erp_sdk::__private::linkme::distributed_slice(erp_addon_approvals::native::DOCUMENT_ACTIONS)]
#[linkme(crate = erp_sdk::__private::linkme)]
static ACTIONS: native::DocumentActions = native::DocumentActions {
    model: "sale.quotation.automation",
    setting: "",
    methods: &["action_submit", "action_approve"],
};

#[model(name="sale.quotation.automation",description="Quotation follow-up revision",
    company_access=direct(field="company_id",branch="exact",empty="deny"),
    inherit=[erp_addon_approvals::documents::DocumentMixin],
    constraints=[("_roles", "CHECK (reviewer_id <> create_uid AND executor_id <> reviewer_id AND executor_id <> create_uid)", "Choose a different author, reviewer and execution account."),
        ("_source", "CHECK (octet_length(code) BETWEEN 1 AND 16384)", "Enter a script of at most 16 KiB.")])]
pub struct Revision {
    #[field(char, required)]
    pub name: Option<Arc<str>>,
    #[field(many2one, comodel = "res.company", required, ondelete = "restrict")]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        required,
        ondelete = "restrict",
        string = "Reviewing sales manager"
    )]
    pub reviewer_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        required,
        ondelete = "restrict",
        string = "Execution account"
    )]
    pub executor_id: Option<RecId>,
    #[field(text, required, string = "Luau quotation selection")]
    pub code: Option<Arc<str>>,
    #[field(selection,selection=[("draft","Draft"),("pending","In review"),("approved","Approved"),("denied","Denied"),("revoked","Revoked")],required,default="draft",copy=false,readonly)]
    pub state: Option<Arc<str>>,
    #[field(
        one2many,
        comodel = "sale.quotation.automation.run",
        inverse_name = "revision_id",
        readonly,
        copy = false
    )]
    pub run_ids: Vec<RecId>,
}

struct Scope {
    author: i64,
    reviewer: i64,
    executor: i64,
    company: i64,
}

fn individual(env: &Env) -> Result<()> {
    let actor = env.principal();
    if env.su()
        || actor.kind() != PrincipalKind::User
        || actor.actor().is_some()
        || actor.scope().is_some()
    {
        return Err(Error::access("Use an individual, non-elevated account."));
    }
    Ok(())
}

async fn scope(tx: &mut Transaction, id: i64) -> Result<Scope> {
    let rows = tx
        .query(
            "SELECT r.create_uid,r.reviewer_id,r.executor_id,r.company_id
         FROM sale_quotation_automation r JOIN res_company c ON c.id=r.company_id AND c.active
         WHERE r.id=$1 AND r.state NOT IN ('revoked','denied')
           AND 3=(SELECT count(*) FROM res_users u JOIN res_company_users_rel m ON m.user_id=u.id
                    WHERE u.id IN (r.create_uid,r.reviewer_id,r.executor_id) AND u.active
                    AND NOT u.share AND u.id<>1 AND m.cid=c.id)",
            &[&id],
        )
        .await?;
    let row = rows.first().ok_or_else(|| {
        Error::access("Check the revision, company and all three active internal accounts.")
    })?;
    let s = Scope {
        author: row.try_get(0).map_err(db)?,
        reviewer: row.try_get(1).map_err(db)?,
        executor: row.try_get(2).map_err(db)?,
        company: row.try_get(3).map_err(db)?,
    };
    let env = tx.env();
    for (uid, group) in [
        (s.author, MANAGER),
        (s.reviewer, MANAGER),
        (s.executor, SELLER),
    ] {
        if !tx.user_has_group(&env, UserId::new(uid)?, group).await? {
            return Err(Error::access(
                "Choose two sales managers and an execution account with sales access.",
            ));
        }
    }
    if tx
        .user_has_group(&env, UserId::new(s.executor)?, "base.group_system")
        .await?
    {
        return Err(Error::access(
            "The execution account must not administer the database.",
        ));
    }
    Ok(s)
}

async fn require_drafts(tx: &mut Transaction, source: &Records) -> Result<()> {
    if !tx
        .query(
            "SELECT 1 FROM sale_quotation_automation
         WHERE id=ANY($1) AND (state<>'draft' OR create_uid IS DISTINCT FROM $2)",
            &[&source.ids(), &source.env().uid()],
        )
        .await?
        .is_empty()
    {
        return Err(Error::access(
            "Only the author can edit a draft. Duplicate a submitted revision for a fresh review.",
        ));
    }
    Ok(())
}

async fn lock(tx: &mut Transaction, source: &Records) -> Result<()> {
    individual(source.env())?;
    source.check_access(tx, Operation::Write).await?;
    source.lock_for_update(tx, true).await?;
    tx.flush_model(source.spec().id).await
}

async fn set_status(tx: &mut Transaction, source: &Records, state: &str) -> Result<()> {
    let id = source.int()?;
    tx.execute(
        "UPDATE sale_quotation_automation SET state=$2 WHERE id=$1",
        &[&id, &state],
    )
    .await?;
    tx.invalidate_records(source, Some(&["state"])).await
}

#[methods(Revision)]
impl Revision {
    #[method(override)]
    async fn create(
        this: &RecordSet<Revision>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        individual(this.env())?;
        let created: Records = sup.call(tx, this.as_records(), (vals_list,)).await?;
        tx.flush_model(created.spec().id).await?;
        require_drafts(tx, &created).await?;
        Ok(created)
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<Revision>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let source = this.as_records();
        lock(tx, source).await?;
        if vals.contains("state") || vals.contains("create_uid") || vals.contains("run_ids") {
            return Err(Error::access(
                "Only the review workflow may change review and run history.",
            ));
        }
        require_drafts(tx, source).await?;
        sup.call(tx, source, (vals,)).await
    }

    #[method]
    #[rpc(effect=write)]
    async fn action_submit(this: &RecordSet<Revision>, tx: &mut Transaction) -> Result<()> {
        let source = this.as_records();
        lock(tx, source).await?;
        let id = source.ensure_one()?.int()?;
        let s = scope(tx, id).await?;
        if s.author != this.env().uid()
            || source.cell(tx, "state").await? != Cell::Str("draft".into())
        {
            return Err(Error::access("Only the author can submit a new draft."));
        }
        native::ensure_no_overlap(tx, source.model_name(), s.company).await?;
        tx.savepoint(async |tx| {
            let title = format!("Quotation follow-up revision #{id}");
            let request = documents::submit(
                tx,
                source,
                s.company,
                s.author,
                &title,
                &[documents::Stage::user("Sales manager", s.reviewer)],
            )
            .await?;
            native::ensure_reviewer(tx, request, "sales manager").await?;
            set_status(tx, source, "pending").await
        })
        .await
    }

    #[method]
    #[rpc(effect=write)]
    async fn action_approve(this: &RecordSet<Revision>, tx: &mut Transaction) -> Result<()> {
        documents::decide(tx, this.as_records(), true, "").await
    }

    #[method]
    async fn _approval_apply(
        this: &RecordSet<Revision>,
        tx: &mut Transaction,
        _stage: i64,
        approved: bool,
        _reason: String,
    ) -> Result<()> {
        let source = this.as_records();
        lock(tx, source).await?;
        let s = scope(tx, source.int()?).await?;
        if this.env().uid() != s.reviewer
            || source.cell(tx, "state").await? != Cell::Str("pending".into())
        {
            return Err(Error::access(
                "Only the assigned independent manager can decide this revision.",
            ));
        }
        set_status(tx, source, if approved { "approved" } else { "denied" }).await
    }

    #[method]
    #[rpc(effect=write)]
    async fn action_revoke(this: &RecordSet<Revision>, tx: &mut Transaction) -> Result<()> {
        let source = this.as_records();
        lock(tx, source).await?;
        source.ensure_one()?;
        if !tx.has_group(this.env(), MANAGER).await? {
            return Err(Error::access("Only a sales manager can revoke a revision."));
        }
        documents::cancel(tx, source, "Follow-up revision revoked").await?;
        set_status(tx, source, "revoked").await
    }

    #[method]
    #[rpc(effect=read)]
    async fn action_approval_history(
        this: &RecordSet<Revision>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        documents::open(tx, this.as_records()).await
    }
}
