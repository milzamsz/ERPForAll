// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

#[model(name="mailing.list",description="Mailing List",company_access=direct(field="company_id",branch="exact",empty="deny"))]
pub struct MailingList {
    #[field(char, required)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        required,
        index,
        ondelete = "restrict"
    )]
    pub company_id: Option<RecId>,
    #[field(boolean, default = false, string = "Accept website subscriptions")]
    pub accept_subscriptions: bool,
    #[field(
        one2many,
        comodel = "mailing.contact",
        inverse_name = "list_id",
        groups = "mass_mailing.group_marketer"
    )]
    pub contact_ids: Vec<RecId>,
}

#[model(name="mailing.contact",description="Mailing Contact",company_access=parent(edge="list_id"),
constraints=[("_identity","UNIQUE(list_id,email)","This address already appears on the list."),("_normalized","CHECK (email=lower(btrim(email)))","Use a normalized mailing address.")],
indexes=[("_consent","(list_id,id) WHERE consent")])]
pub struct Contact {
    #[field(char, required)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "mailing.list",
        required,
        ondelete = "restrict",
        index
    )]
    pub list_id: Option<RecId>,
    #[field(char, required)]
    pub email: Option<Arc<str>>,
    #[field(char, string = "Audience tag")]
    pub audience_tag: Option<Arc<str>>,
    #[field(boolean, default = false, string = "Subscribed")]
    pub consent: bool,
    #[field(datetime, readonly, copy = false)]
    pub subscribed_at: Option<DateTime>,
    #[field(datetime, readonly, copy = false)]
    pub unsubscribed_at: Option<DateTime>,
}

#[model(name="mailing.blacklist",description="Blocked Mailing Address",rec_name="email",
company_access=direct(field="company_id",branch="exact",empty="deny"),
constraints=[("_identity","UNIQUE(company_id,email)","This address is already blocked for the company."),("_normalized","CHECK (email=lower(btrim(email)))","Use a normalized mailing address.")])]
pub struct Blacklist {
    #[field(char, required)]
    pub email: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        required,
        index,
        ondelete = "restrict"
    )]
    pub company_id: Option<RecId>,
    #[field(char)]
    pub reason: Option<Arc<str>>,
}

#[methods(MailingList, addon = "mass_mailing")]
impl MailingList {
    #[method(override)]
    async fn create(
        this: &RecordSet<MailingList>,
        tx: &mut Transaction,
        mut values: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut values {
            company_default(this.env(), vals)?;
        }
        sup.call(tx, this.as_records(), (values,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<MailingList>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("company_id") {
            return Err(Error::validation(
                "A mailing list keeps its original company.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    /// A website backend forwards the visitor's explicit opt-in using its signed callback binding.
    /// It also counts for an address that is on the list but was never asked. Replaying a request or
    /// submitting a withdrawn address never restores consent.
    #[method]
    #[rpc(effect=write)]
    async fn subscribe(
        this: &RecordSet<MailingList>,
        tx: &mut Transaction,
        name: String,
        email_address: String,
        consent: bool,
    ) -> Result<()> {
        if !consent || name.trim().is_empty() || name.len() > 256 {
            return Err(Error::validation(
                "Supply a contact name and explicit consent.",
            ));
        }
        let address = email(&email_address)?;
        if !tx
            .has_group(this.env(), "mass_mailing.group_subscribe")
            .await?
        {
            return Err(Error::access("Mailing list intake is required."));
        }
        let list = this.as_records().ensure_one()?;
        list.check_access(tx, Operation::Read).await?;
        let company = company(this.env())?;
        let rows=tx.query("SELECT id FROM mailing_list WHERE id=$1 AND company_id=$2 AND accept_subscriptions FOR SHARE",&[&list.int()?,&company]).await?;
        if rows.is_empty() {
            return Err(Error::access("This list does not accept subscriptions."));
        }
        let uid = this.env().uid();
        tx.execute("INSERT INTO mailing_contact(list_id,name,email,consent,subscribed_at,create_uid,write_uid,create_date,write_date)
          SELECT $1,$2,$3::text,true,now() AT TIME ZONE 'UTC',$4,$4,now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC' WHERE NOT EXISTS(SELECT 1 FROM mailing_blacklist WHERE company_id=$5 AND email=$3::text)
          ON CONFLICT(list_id,email) DO UPDATE SET consent=true,subscribed_at=now() AT TIME ZONE 'UTC',write_uid=$4,write_date=now() AT TIME ZONE 'UTC'
          WHERE mailing_contact.consent IS NOT TRUE AND mailing_contact.unsubscribed_at IS NULL",&[&list.int()?,&name.trim(),&address,&uid,&company]).await?;
        Ok(())
    }
}

fn consent_dates(vals: &mut RawVals) -> Result<()> {
    if vals.contains("subscribed_at") || vals.contains("unsubscribed_at") {
        return Err(Error::access(
            "Consent dates are recorded by the subscription workflow.",
        ));
    }
    if let Some(Cell::Bool(value)) = vals.get("consent") {
        let field = if *value {
            "subscribed_at"
        } else {
            "unsubscribed_at"
        };
        vals.insert(field.into(), Cell::DateTime(DateTime::now()));
    }
    Ok(())
}

#[methods(Contact, addon = "mass_mailing")]
impl Contact {
    #[method(override)]
    async fn create(
        this: &RecordSet<Contact>,
        tx: &mut Transaction,
        mut values: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut values {
            normalize(vals)?;
            consent_dates(vals)?;
        }
        let rows = this
            .as_records()
            .with_env(this.env().without_default_overrides());
        sup.call(tx, &rows, (values,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Contact>,
        tx: &mut Transaction,
        mut vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("email") || vals.contains("list_id") {
            return Err(Error::validation(
                "Create a new subscription to change the address or mailing list.",
            ));
        }
        let rows = this.as_records();
        let before = vals.clone();
        consent_dates(&mut vals)?;
        if let Some(Cell::Bool(consent)) = before.get("consent") {
            // A decision that is already recorded keeps its date.
            let date = if *consent {
                "subscribed_at"
            } else {
                "unsubscribed_at"
            };
            let stored = rows.cells(tx, "consent").await?;
            let dates = rows.cells(tx, date).await?;
            let (same, changed): (Vec<_>, Vec<_>) = rows
                .ids()
                .into_iter()
                .zip(stored.iter().zip(&dates))
                .partition(|(_, (value, date))| {
                    **value == Cell::Bool(*consent) && **date != Cell::Null
                });
            if changed.is_empty() {
                vals = before;
            } else if !same.is_empty() {
                for part in [same, changed] {
                    rows.browse(part.into_iter().map(|(id, _)| id))?
                        .write(tx, before.clone())
                        .await?;
                }
                return Ok(());
            }
        }
        sup.call(tx, rows, (vals,)).await
    }
    #[method(override)]
    async fn upsert(
        _this: &RecordSet<Contact>,
        _tx: &mut Transaction,
        _call: erp_sdk::UpsertCall,
        _sup: Super,
    ) -> Result<erp_sdk::UpsertResult> {
        Err(Error::validation(
            "Use the subscription workflow to record consent.",
        ))
    }
}

#[methods(Blacklist, addon = "mass_mailing")]
impl Blacklist {
    #[method(override)]
    async fn create(
        this: &RecordSet<Blacklist>,
        tx: &mut Transaction,
        mut values: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut values {
            company_default(this.env(), vals)?;
            normalize(vals)?;
        }
        sup.call(tx, this.as_records(), (values,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Blacklist>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("email") || vals.contains("company_id") {
            return Err(Error::validation(
                "Remove a blocked address and add its replacement.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
}
