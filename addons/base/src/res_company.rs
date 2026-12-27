//! `res.company`: company model.

use erp_sdk::prelude::*;
use erp_sdk::{Command, Operation, ValueMap};

/// `res.company`.
#[model(
    name = "res.company",
    description = "Company",
    parent_store = true,
    parent_name = "parent_id",
    signal_triggers = [("_membership_bump", "membership", update_of = ["active"])],
)]
pub struct ResCompany {
    /// Company name.
    #[field(char, required = true)]
    pub name: Option<Arc<str>>,
    /// Parent company.
    #[field(many2one, comodel = "res.company", ondelete = "restrict", index = true)]
    pub parent_id: Option<RecId>,
    /// Active companies participate in normal lists and company membership.
    #[field(boolean, default = true)]
    pub active: bool,
    /// Active direct branches.
    #[field(one2many, comodel = "res.company", inverse_name = "parent_id")]
    pub child_ids: Vec<RecId>,
    /// Direct branches, including archived companies. Read-only: `child_ids` takes the edits, and
    /// a form that holds both lists would save every new branch twice.
    #[field(one2many, comodel = "res.company", inverse_name = "parent_id", context = [("active_test", false)], readonly = true)]
    pub all_child_ids: Vec<RecId>,
    /// Materialized path of the company hierarchy.
    #[field(char, index = true)]
    pub parent_path: Option<Arc<str>>,
    /// Topmost company, resolved from the validated tree. Search/group/order are unsupported.
    #[field(
        many2one,
        comodel = "res.company",
        compute = "_compute_root_id",
        readonly = true,
        compute_sudo = false
    )]
    pub root_id: Option<RecId>,
    /// Partner representing this company.
    #[field(many2one, comodel = "res.partner", ondelete = "restrict")]
    pub partner_id: Option<RecId>,
    /// IANA time zone for company business dates.
    #[field(char, string = "Business Time Zone", required = true, default = "UTC")]
    pub tz: Option<Arc<str>>,
    /// Company currency.
    #[field(many2one, comodel = "res.currency", required = true)]
    pub currency_id: Option<RecId>,
    /// Street line 1 of the company contact (the partner's).
    #[field(
        char,
        related = "partner_id.street",
        readonly = false,
        compute_sudo = true
    )]
    pub street: Option<Arc<str>>,
    /// Street line 2 of the company contact.
    #[field(
        char,
        string = "Street 2",
        related = "partner_id.street2",
        readonly = false,
        compute_sudo = true
    )]
    pub street2: Option<Arc<str>>,
    /// Postal code of the company contact.
    #[field(
        char,
        string = "ZIP",
        related = "partner_id.zip",
        readonly = false,
        compute_sudo = true
    )]
    pub zip: Option<Arc<str>>,
    /// City of the company contact.
    #[field(
        char,
        related = "partner_id.city",
        readonly = false,
        compute_sudo = true
    )]
    pub city: Option<Arc<str>>,
    /// Email of the company contact.
    #[field(
        char,
        related = "partner_id.email",
        readonly = false,
        compute_sudo = true
    )]
    pub email: Option<Arc<str>>,
    /// Phone of the company contact.
    #[field(
        char,
        related = "partner_id.phone",
        readonly = false,
        compute_sudo = true
    )]
    pub phone: Option<Arc<str>>,
    /// Website of the company contact.
    #[field(
        char,
        related = "partner_id.website",
        readonly = false,
        compute_sudo = true
    )]
    pub website: Option<Arc<str>>,
    /// Tax ID of the company contact.
    #[field(
        char,
        related = "partner_id.vat",
        string = "Tax ID",
        readonly = false,
        compute_sudo = true
    )]
    pub vat: Option<Arc<str>>,
    /// The company logo: the picture of the company contact (the partner's `image_1920`), so a
    /// write here changes the partner's picture and its stored sizes. Ships empty.
    #[field(
        image,
        related = "partner_id.image_1920",
        string = "Company Logo",
        readonly = false,
        compute_sudo = true
    )]
    pub logo: Option<Blob>,
    /// The logo at most 180 pixels wide (any height), stored, for page headers. Filled from the
    /// company contact's picture when that changes; never written on its own.
    #[field(
        image,
        max_width = 180,
        related = "partner_id.image_1920",
        store = true,
        string = "Logo Web"
    )]
    pub logo_web: Option<Blob>,
    /// The paper format of the company's reports when a report names none.
    #[field(
        many2one,
        comodel = "report.paperformat",
        ondelete = "set null",
        string = "Paper format"
    )]
    pub paperformat_id: Option<RecId>,
}

// `logo` mirrors the partner's picture the same way and declares `compute_sudo = true` for the same
// reason. It is not in `PARTNER_MIRRORED` (the values copied into the partner that `create` makes):
// a logo in the create values is left to the related field's own write. No test covers a logo
// given at creation yet (task IMG.FIELD tests the write on an existing company).
//
// Without it a related field is company-bound
// and refuses a company partner whose `company_id` lies outside the reader's active companies.

const PARTNER_MIRRORED: [&str; 8] = [
    "street", "street2", "zip", "city", "email", "phone", "website", "vat",
];

/// Add `created` to `company_ids` of the environment's user and of the superuser.
/// Elevated, through the ORM, with the ids of `created` only; see `ResCompany::create`.
async fn link_to_creators(tx: &mut Transaction, created: &Records) -> Result<()> {
    if created.is_empty() {
        return Ok(());
    }
    let links: Vec<Command> = created
        .rec_ids()
        .iter()
        .map(|id| Command::link(*id))
        .collect();
    let mut users = vec![created.env().uid()];
    let superuser = erp_sdk::SUPERUSER_ID.get();
    if !users.contains(&superuser) {
        users.push(superuser);
    }
    created
        .env()
        .sudo(true)
        .records("res.users")?
        .browse(users)?
        .write(tx, RawVals::new().set_commands("company_ids", links))
        .await
}

/// The contacts of those of `companies` that `name` renames: documents print the contact's name as
/// the address of the company. Elevated like the company's address fields, which are the contact's
/// as well: whoever may write the company need not have rights on contacts.
async fn contacts_to_rename(
    companies: &Records,
    tx: &mut Transaction,
    name: &Cell,
) -> Result<Records> {
    let companies = companies.sudo(true);
    let held = companies.cells(tx, "name").await?;
    let renamed = companies
        .ids()
        .into_iter()
        .zip(held)
        .filter(|(_, held)| held != name)
        .map(|(id, _)| id);
    companies.browse(renamed)?.related(tx, "partner_id").await
}

#[methods(ResCompany, addon = "base")]
impl ResCompany {
    /// Native addons share the same company calendar and transaction timestamp as the ledger.
    #[method(sealed)]
    async fn _business_dates(
        this: &RecordSet<ResCompany>,
        tx: &mut Transaction,
    ) -> Result<std::collections::BTreeMap<i64, Date>> {
        Ok(
            crate::company_calendar::business_days(tx, this.env(), &this.as_records().ids())
                .await?
                .into_iter()
                .map(|(company, day)| (company, day.date))
                .collect(),
        )
    }

    /// Resolve roots in a batch without retaining hierarchy state across calls or rollback.
    #[compute(depends = ["parent_id", "parent_path"])]
    async fn _compute_root_id(
        this: &RecordSet<ResCompany>,
        tx: &mut Transaction,
        out: &mut Assign<'_, ResCompany>,
    ) -> Result<()> {
        let saved: Vec<i64> = this
            .as_records()
            .rec_ids()
            .iter()
            .filter_map(|id| id.as_real().map(|real| real.get()))
            .collect();
        let roots = crate::company_tree::roots(tx, &saved).await?;
        for (index, id) in this.as_records().rec_ids().iter().enumerate() {
            let root = if let Some(real) = id.as_real() {
                let raw = roots
                    .get(&real.get())
                    .copied()
                    .ok_or_else(|| Error::programming("The company root was not resolved."))?;
                RecId::from_real(raw).ok_or_else(|| {
                    Error::programming("The company root has an invalid identity.")
                })?
            } else {
                crate::company_tree::draft_root(tx, this.as_records(), *id).await?
            };
            out.set(index, ResCompany::ROOT_ID, Some(root))?;
        }
        Ok(())
    }

    /// Selected companies reachable through active branch edges. Native-only.
    /// # Errors
    /// Admission, membership, missing-company and malformed-tree errors are propagated.
    #[method(sealed)]
    async fn _accessible_branches(
        this: &RecordSet<ResCompany>,
        tx: &mut Transaction,
    ) -> Result<Records> {
        crate::company_tree::accessible(tx, this.as_records()).await
    }

    /// Whether this recordset is exactly the active membership of its complete company trees.
    /// This can reveal that an omitted active sibling exists; it returns no hidden identity.
    /// # Errors
    /// Caller read access, validated company selection and hierarchy errors are propagated.
    #[method(sealed)]
    async fn _all_branches_selected(
        this: &RecordSet<ResCompany>,
        tx: &mut Transaction,
    ) -> Result<bool> {
        crate::company_tree::all_selected(tx, this.as_records()).await
    }

    /// The partner is created in the caller's environment with no default parent.
    ///
    /// The link is one `res.users` write with elevated rights: `company_ids` is
    /// administrator-only for ordinary writes, and the caller has already passed the create
    /// access check on `res.company`. Only the environment's own user id, the superuser and the
    /// ids this create returned reach that write; no caller-supplied id does. It runs inside the
    /// lifecycle guard and fence.
    ///
    /// The link can fail the create. The user checks of `res.users` run on that write, so an
    /// active creator with no default company, or whose default company is not among its
    /// allowed companies, is refused with that check's message and nothing is created. The
    /// check locks the creator's user row for share (and the membership row of its default
    /// company), so a concurrent update of that user becomes a retryable concurrency error. A
    /// branch created through the `child_ids` command of a saved company goes through this
    /// method too, so it is linked the same way.
    ///
    /// # Errors
    ///
    /// The create's own errors, and the errors of the `res.users` link write (the user checks
    /// above, or a creating user that has no `res.users` row).
    #[method(override)]
    async fn create(
        this: &RecordSet<ResCompany>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let records = this.as_records();
        records.check_access(tx, Operation::Create).await?;
        if vals_list.len() > 4096 {
            return Err(Error::validation(
                "Company lifecycle maximum visited companies of 4096 exceeded.",
            ));
        }
        for vals in &vals_list {
            erp_sdk::__private::base_check_write_fields(tx, records, vals)?;
        }
        let guard = crate::company_lifecycle::Guard::enter(tx, &[])?;
        crate::company_lifecycle::fence(tx).await?;
        let mut wanted = vec!["parent_id".to_owned()];
        if vals_list.iter().any(|vals| !vals.contains("tz")) {
            wanted.push("tz".to_owned());
        }
        let defaults: ValueMap = records.call(tx, "default_get", (wanted,)).await?;
        let defaults = records.vals_from_values(&defaults)?;
        for vals in &mut vals_list {
            if !vals.contains("tz")
                && let Some(zone) = defaults.get("tz")
            {
                vals.insert("tz".into(), zone.clone());
            }
            crate::company_calendar::validate(vals)?;
            if !vals.contains("parent_id")
                && let Some(parent) = defaults.get("parent_id")
            {
                vals.insert("parent_id".into(), parent.clone());
            }
            match vals.get("parent_id") {
                Some(Cell::Id(id)) => {
                    let parent = records.browse([*id])?;
                    let currency = crate::company_lifecycle::root_currency(tx, &parent).await?;
                    if !vals.contains("currency_id") {
                        vals.insert("currency_id".into(), currency);
                    }
                }
                Some(Cell::Null | Cell::Bool(false)) | None => {}
                Some(_) => {
                    return Err(Error::validation(
                        "Company parent must be a company reference or false.",
                    ));
                }
            }
        }
        let mut slots = Vec::new();
        let mut partner_vals = Vec::new();
        for (slot, vals) in vals_list.iter().enumerate() {
            let has_partner = vals
                .get("partner_id")
                .is_some_and(|cell| !matches!(cell, Cell::Null | Cell::Bool(false)));
            let name = match vals.get("name") {
                Some(Cell::Str(name)) if !name.trim().is_empty() => Some(name.clone()),
                _ => None,
            };
            let Some(name) = name.filter(|_| !has_partner) else {
                continue;
            };
            let mut partner = RawVals::new()
                .set_cell("name", Cell::Str(name))
                .set_cell("is_company", Cell::Bool(true));
            for field in PARTNER_MIRRORED {
                if let Some(cell) = vals.get(field)
                    && !matches!(cell, Cell::Null | Cell::Bool(false))
                {
                    partner = partner.set_cell(field, cell.clone());
                }
            }
            slots.push(slot);
            partner_vals.push(partner);
        }
        if !partner_vals.is_empty() {
            let mut context = this.env().context().clone();
            context.remove("default_parent_id");
            let env = this.env().with_context_replaced(context);
            let partners = env.records("res.partner")?.create(tx, partner_vals).await?;
            if partners.ids().len() != slots.len() {
                return Err(Error::programming(format!(
                    "res.company create: {} partners created for {} companies",
                    partners.ids().len(),
                    slots.len()
                )));
            }
            for (slot, partner) in slots.into_iter().zip(partners.ids()) {
                vals_list[slot].insert("partner_id".into(), Cell::Id(partner));
            }
        }
        let created: Records = sup.call(tx, this.as_records(), (vals_list,)).await?;
        guard.admit(&created.ids())?;
        link_to_creators(tx, &created).await?;
        // A value given
        // in the create values was already stored by the create and is kept.
        erp_sdk::apply_declared_defaults(tx, &created).await?;
        Ok(created)
    }

    /// The hook runs for `res.company` whenever
    /// a module that declares or extends it is installed or upgraded, so an addon that adds such
    /// a field needs no code of its own. A second run changes nothing.
    ///
    /// # Errors
    ///
    /// Database errors; `Validation` when there are more companies than one company map may
    /// hold (`MAX_COMPANIES`).
    #[method(override)]
    async fn init(this: &RecordSet<ResCompany>, tx: &mut Transaction, sup: Super) -> Result<()> {
        sup.call(tx, this.as_records(), ()).await?;
        let rows = tx
            .query("SELECT id::int8 FROM res_company ORDER BY id", &[])
            .await?;
        let mut ids: Vec<i64> = Vec::with_capacity(rows.len());
        for row in &rows {
            ids.push(
                row.try_get(0)
                    .map_err(|error| Error::db(format!("res_company.id: {error}")))?,
            );
        }
        let companies = this.as_records().browse(ids)?;
        erp_sdk::apply_declared_defaults(tx, &companies).await
    }

    /// Parentage is fixed at creation; lifecycle changes serialize across all nodes.
    #[method(override)]
    async fn write(
        this: &RecordSet<ResCompany>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        records.check_access(tx, Operation::Write).await?;
        erp_sdk::__private::base_check_write_fields(tx, records, &vals)?;
        crate::company_calendar::validate(&vals)?;
        if vals.contains("parent_id") {
            return Err(Error::user("The company hierarchy cannot be changed."));
        }
        let lifecycle = vals.contains("currency_id") || vals.contains("active");
        let archives = matches!(vals.get("active"), Some(Cell::Bool(false)));
        let propagates = archives || vals.contains("currency_id");
        // Only lifecycle writes (active, currency) are bounded and serialized. Other fields, such
        // as a name written on many companies at once, keep the ordinary write path (
        // bounds lifecycle operations, not every write).
        let guard = if lifecycle {
            Some(crate::company_lifecycle::Guard::enter(tx, &records.ids())?)
        } else {
            None
        };
        let descendants = match &guard {
            Some(guard) => {
                crate::company_lifecycle::fence(tx).await?;
                // Unarchiving does not cascade, so it needs no subtree discovery.
                if propagates {
                    let descendants =
                        crate::company_lifecycle::descendants(tx, records, guard).await?;
                    crate::company_lifecycle::admit_write(tx, &descendants).await?;
                    if archives {
                        crate::company_lifecycle::protect_archive(
                            tx,
                            &records.union(&descendants)?,
                        )
                        .await?;
                    }
                    descendants
                } else {
                    records.browse([])?
                }
            }
            None => records.browse([])?,
        };
        let name = vals.get("name").filter(|_| !vals.contains("partner_id"));
        let contacts = match name {
            Some(name) => Some((contacts_to_rename(records, tx, name).await?, name)),
            None => None,
        };
        sup.call(tx, records, (vals.clone(),)).await?;
        if let Some((contacts, name)) = contacts {
            for ids in contacts.ids().chunks(1000) {
                let vals = RawVals::new().set_cell("name", name.clone());
                contacts
                    .browse(ids.iter().copied())?
                    .write(tx, vals)
                    .await?;
            }
        }
        if archives && !descendants.is_empty() {
            // Direct children recurse through normal overrides; preflight above included the entire tree.
            let direct = records.related(tx, "all_child_ids").await?;
            if !direct.is_empty() {
                direct
                    .write(tx, RawVals::new().set_cell("active", Cell::Bool(false)))
                    .await?;
            }
        }
        if let Some(currency) = vals.get("currency_id") {
            let guard = guard.as_ref().ok_or_else(|| {
                Error::programming("Company currency write ran without its lifecycle guard")
            })?;
            for company in records.iter() {
                if company.related(tx, "parent_id").await?.is_empty() {
                    let branches =
                        crate::company_lifecycle::descendants(tx, &company, guard).await?;
                    if !branches.is_empty() {
                        branches
                            .write(tx, RawVals::new().set_cell("currency_id", currency.clone()))
                            .await?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Explicit NULL is not an archive command; refuse it rather than bypassing the cascade.
    /// The post-write user check also protects composition with lower addon overrides.
    #[constrains("active")]
    async fn _check_company_active(
        this: &RecordSet<ResCompany>,
        tx: &mut Transaction,
    ) -> Result<()> {
        for company in this.as_records().iter() {
            match company.cell(tx, "active").await? {
                Cell::Bool(false) => {
                    crate::company_lifecycle::protect_archive(tx, &company).await?
                }
                Cell::Bool(true) => {}
                _ => return Err(Error::validation("Company active must be a boolean.")),
            }
        }
        Ok(())
    }

    /// A branch can never persist a currency different from its root.
    #[constrains("currency_id", "parent_id")]
    async fn _check_branch_currency(
        this: &RecordSet<ResCompany>,
        tx: &mut Transaction,
    ) -> Result<()> {
        for company in this.as_records().iter() {
            let parent = company.related(tx, "parent_id").await?;
            if !parent.is_empty()
                && company.cell(tx, "currency_id").await?
                    != crate::company_lifecycle::root_currency(tx, &company).await?
            {
                return Err(Error::validation(
                    "A branch must use its root company's currency.",
                ));
            }
        }
        Ok(())
    }

    /// Deletion shares lifecycle lock ordering with creation and user transitions.
    #[method(override)]
    async fn unlink(this: &RecordSet<ResCompany>, tx: &mut Transaction, sup: Super) -> Result<()> {
        this.as_records()
            .check_access(tx, Operation::Unlink)
            .await?;
        crate::company_lifecycle::fence(tx).await?;
        sup.call(tx, this.as_records(), ()).await
    }

    /// Fill the draft currency when a parent is selected; persistence is checked separately.
    #[onchange("parent_id")]
    async fn _onchange_branch_parent(
        this: &RecordSet<ResCompany>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let parent = this.as_records().related(tx, "parent_id").await?;
        if !parent.is_empty() {
            let currency = crate::company_lifecycle::root_currency(tx, &parent).await?;
            this.as_records()
                .write_base(tx, RawVals::new().set_cell("currency_id", currency))
                .await?;
        }
        Ok(OnchangeResult::none())
    }

    /// Open direct branches, including archived records, with ordinary caller access.
    #[method]
    #[rpc(effect = read, assistant = offer)]
    async fn action_all_company_branches(
        this: &RecordSet<ResCompany>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let records = this.as_records();
        records.check_access(tx, Operation::Read).await?;
        let id = records.ensure_one()?.int()?;
        if records.exists(tx).await?.is_empty() {
            return Err(Error::missing(
                "Branches action requires an existing company.",
            ));
        }
        let context = ValueMap::from([
            ("default_parent_id".to_owned(), Value::Int(id)),
            ("active_test".to_owned(), Value::Bool(false)),
        ]);
        Ok(Value::Map(Arc::new(ValueMap::from([
            ("type".to_owned(), Value::str("ir.actions.act_window")),
            ("name".to_owned(), Value::str("Branches")),
            ("res_model".to_owned(), Value::str("res.company")),
            ("target".to_owned(), Value::str("current")),
            (
                "views".to_owned(),
                Value::list([
                    Value::list([Value::False, Value::str("list")]),
                    Value::list([Value::False, Value::str("form")]),
                ]),
            ),
            (
                "domain".to_owned(),
                Value::list([Value::list([
                    Value::str("parent_id"),
                    Value::str("="),
                    Value::Int(id),
                ])]),
            ),
            ("context".to_owned(), Value::Map(Arc::new(context))),
        ]))))
    }

    /// A company assignment activates its currency and writes its row version.
    ///
    /// The write also serializes assignment against an archive from an older
    /// repeatable-read snapshot. Never skip it merely because active is already true.
    #[constrains("currency_id")]
    async fn _activate_company_currency(
        this: &RecordSet<ResCompany>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let mut ids = this
            .mapped(tx, ResCompany::CURRENCY_ID)
            .await?
            .into_iter()
            .flatten()
            .map(RecId::get)
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            return Ok(());
        }
        let currencies = this.env().records("res.currency")?.browse(ids)?;
        currencies
            .write(tx, RawVals::new().set_cell("active", Cell::Bool(true)))
            .await
    }

    /// A draft branch uses its context parent's root currency. Other companies resolve the
    /// acting user's home company, independent of the selected company.
    /// Lookup errors propagate; an absent user/company/currency supplies no default.
    #[method(override)]
    async fn default_get(
        this: &RecordSet<ResCompany>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let wants_zone = names.iter().any(|n| n == "tz");
        let wants_currency = names.iter().any(|n| n == "currency_id");
        let wants_parent = names.iter().any(|n| n == "parent_id");
        let mut requested = names;
        if wants_currency && !wants_parent {
            requested.push("parent_id".to_owned());
        }
        let mut out: ValueMap = sup.call(tx, this.as_records(), (requested,)).await?;
        if wants_zone && this.env().context().get("default_tz").is_none() {
            out.insert(
                "tz".to_owned(),
                crate::company_calendar::creator_zone(tx, this.env()).await?,
            );
        }
        if wants_currency {
            let defaults = this.as_records().vals_from_values(&out)?;
            if let Some(Cell::Id(parent)) = defaults.get("parent_id") {
                let parent = this.as_records().browse([*parent])?;
                let currency = crate::company_lifecycle::root_currency(tx, &parent).await?;
                let currency = <Option<RecId> as erp_sdk::FieldValue>::from_cell(&currency)?;
                if let Some(currency) = currency {
                    out.insert("currency_id".to_owned(), Value::Int(currency.get()));
                }
            }
        }
        if !wants_parent {
            out.shift_remove("parent_id");
        }
        if wants_currency && !out.contains_key("currency_id") {
            let env = this.env();
            let users = env
                .records("res.users")?
                .browse([env.uid()])?
                .exists(tx)
                .await?;
            if !users.is_empty() {
                let cell = users.cell(tx, "company_id").await?;
                let company_id = <Option<RecId> as erp_sdk::FieldValue>::from_cell(&cell)?;
                if let Some(company_id) = company_id {
                    let company = this.browse([company_id.get()])?;
                    if let Some(currency_id) = company.get(tx, ResCompany::CURRENCY_ID).await? {
                        out.insert("currency_id".to_owned(), Value::Int(currency_id.get()));
                    }
                }
            }
        }
        Ok(out)
    }
}
