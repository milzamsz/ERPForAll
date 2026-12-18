// SPDX-License-Identifier: MIT OR Apache-2.0
//! Snapshot the requester's department. A later transfer must not reassign prior requests.
use erp_addon_purchase::request::PurchaseRequest;
use erp_sdk::ValueMap;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;

erp_sdk::addon!(
    name = "purchase_hr",
    depends = ["base", "purchase", "hr"],
    exact_only = true
);

#[extend(PurchaseRequest, addon = "purchase_hr")]
struct RequestDepartment {
    #[field(
        many2one,
        comodel = "hr.department",
        check_company = true,
        ondelete = "restrict",
        copy = false,
        string = "Department"
    )]
    department_id: Option<RecId>,
}

async fn department(tx: &mut Transaction, env: &Env, company: i64) -> Result<Cell> {
    let employees = env
        .records("hr.employee")?
        .search(
            tx,
            &Domain::from_json(&json!([
                ["user_id", "=", env.uid()],
                ["company_id", "=", company],
                ["active", "=", true]
            ]))?,
        )
        .await?;
    let departments = employees.related(tx, "department_id").await?;
    // When the same user has several assignments let the buyer choose explicitly.
    Ok(match departments.ids().as_slice() {
        [id] => Cell::Id(*id),
        _ => Cell::Null,
    })
}

#[methods(PurchaseRequest, addon = "purchase_hr")]
impl RequestDepartment {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let mut values: ValueMap = sup.call(tx, this.as_records(), (names.clone(),)).await?;
        if names.iter().any(|n| n == "department_id")
            && !values.contains_key("department_id")
            && let Some(Value::Int(id)) = values.get("company_id")
            && let Cell::Id(dept) = department(tx, this.env(), *id).await?
        {
            values.insert("department_id".into(), Value::Int(dept));
        }
        Ok(values)
    }

    #[onchange("company_id")]
    async fn _onchange_request_department(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let records = this.as_records();
        let value = match records.cell(tx, "company_id").await? {
            Cell::Id(id) => department(tx, this.env(), id).await?,
            _ => Cell::Null,
        };
        records
            .write_base(tx, RawVals::new().set_cell("department_id", value))
            .await?;
        Ok(OnchangeResult::none())
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut vals_list {
            if !vals.contains("department_id") {
                let company = match vals.get("company_id") {
                    Some(Cell::Id(id)) => Some(*id),
                    _ => this.env().company_id()?,
                };
                if let Some(company) = company {
                    vals.insert(
                        "department_id".into(),
                        department(tx, this.env(), company).await?,
                    );
                }
            }
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }
}
