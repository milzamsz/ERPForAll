// SPDX-License-Identifier: MIT OR Apache-2.0
//! A portal contact can review and accept a sent quotation without Sales Order CRUD.
use crate::{SaleOrder, settings};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use erp_sdk::{Context, PrincipalKind, PublicOrigin, client_actions::ClientActionDecl};

const PAGE: usize = 30;

fn unavailable() -> Error {
    Error::access("This quotation is unavailable.")
}

fn offline() -> Error {
    Error::user("This quotation cannot be confirmed online. Contact your salesperson.")
}

struct Customer {
    company: i64,
    partner: i64,
    name: String,
}

impl Customer {
    async fn identify(tx: &mut Transaction, env: &Env) -> Result<Self> {
        let principal = env.principal();
        if principal.kind() != PrincipalKind::User
            || principal.actor().is_some()
            || principal.scope().is_some()
            || !tx.has_group(env, "base.group_portal").await?
        {
            return Err(unavailable());
        }
        let company = tx
            .companies(env)
            .await?
            .first()
            .ok_or_else(unavailable)?
            .get();
        let rows = tx
            .query(
                "SELECT u.partner_id::bigint, u.name FROM res_users u
             JOIN res_company_users_rel r ON r.user_id=u.id AND r.cid=$2
             WHERE u.id=$1 AND u.active AND u.partner_id IS NOT NULL AND btrim(u.name)<>''",
                &[&env.uid(), &company],
            )
            .await?;
        let row = rows.first().ok_or_else(unavailable)?;
        Ok(Self {
            company,
            partner: row.get(0),
            name: row.get(1),
        })
    }

    async fn detail(&self, tx: &mut Transaction, id: i64) -> Result<Json> {
        let rows = tx
            .query(
                include_str!("portal_quotation.sql"),
                &[&self.company, &self.partner, &id],
            )
            .await?;
        rows.first().map(|r| r.get(0)).ok_or_else(unavailable)
    }
}

pub(crate) async fn quotation_link(
    tx: &mut Transaction,
    order: &Records,
) -> Result<Option<String>> {
    let Some(origin) = tx.env().optional_generation_attachment::<PublicOrigin>()? else {
        return Ok(None);
    };
    let rows = tx
        .query(
            "SELECT res_id::bigint FROM ir_model_data WHERE module='sale'
                          AND name='portal_quotations_action' AND model='ir.actions.client'",
            &[],
        )
        .await?;
    let action: i64 = rows
        .first()
        .ok_or_else(|| Error::invariant("Missing quotation portal action."))?
        .get(0);
    let Cell::Id(company) = order.cell(tx, "company_id").await? else {
        return Err(unavailable());
    };
    Ok(Some(format!(
        "{}/erp/action-{action}?cids={company}&active_id={}",
        origin.0.trim_end_matches('/'),
        order.int()?
    )))
}

fn actions() -> Result<Vec<ClientActionDecl>> {
    Ok(vec![
        ClientActionDecl::new("sale.my_quotations", "My Quotations", |_, _, params| {
            Box::pin(async move {
                if !params.is_empty() {
                    return Err(Error::validation("Unexpected quotation portal parameters."));
                }
                Ok(Default::default())
            })
        })?
        .portal(),
    ])
}
erp_sdk::client_action_declarations!(actions);

#[methods(SaleOrder, addon = "sale")]
impl SaleOrder {
    #[method]
    #[rpc(effect = read, model)]
    async fn portal_quotations(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
        before_id: i64,
    ) -> Result<Value> {
        let customer = Customer::identify(tx, this.env()).await?;
        if before_id < 0 {
            return Err(Error::validation("Invalid quotation cursor."));
        }
        let rows = tx
            .query(
                "SELECT jsonb_build_object('id',o.id,'name',o.name,'state',o.state,
                 'total',o.amount_total::text,'currency',c.name)
             FROM sale_order o JOIN res_currency c ON c.id=o.currency_id
             WHERE o.company_id=$1 AND o.partner_id=$2 AND o.require_signature
             AND (o.state='sent' OR (o.state='sale' AND o.signed_on IS NOT NULL))
             AND ($3::bigint=0 OR o.id<$3) ORDER BY o.id DESC LIMIT $4",
                &[
                    &customer.company,
                    &customer.partner,
                    &before_id,
                    &(PAGE as i64 + 1),
                ],
            )
            .await?;
        let items: Vec<Json> = rows.iter().take(PAGE).map(|r| r.get(0)).collect();
        let next = if rows.len() > PAGE {
            items.last().and_then(|r| r["id"].as_i64())
        } else {
            None
        };
        Ok(Value::Json(Arc::new(json!({"items":items,"next":next}))))
    }

    #[method]
    #[rpc(effect = read, model)]
    async fn portal_quotation(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
        order_id: i64,
    ) -> Result<Value> {
        let customer = Customer::identify(tx, this.env()).await?;
        let mut quote = customer.detail(tx, order_id).await?;
        quote["online_signature"] =
            json!(settings::read_bool(tx, settings::PORTAL_CONFIRMATION_SIGN).await?);
        quote["customer"] = json!(customer.name);
        Ok(Value::Json(Arc::new(quote)))
    }

    #[method]
    #[rpc(effect = write, model)]
    async fn portal_accept_quotation(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
        order_id: i64,
        revision: String,
        accept_terms: bool,
    ) -> Result<()> {
        let customer = Customer::identify(tx, this.env()).await?;
        if !accept_terms {
            return Err(Error::validation(
                "Confirm that you accept the quotation and its terms.",
            ));
        }
        let enabled = settings::read_bool(tx, settings::PORTAL_CONFIRMATION_SIGN).await?;
        tx.savepoint(async |tx| {
            // Lock only a quotation addressed to this contact. Re-read its commercial facts under the lock.
            let rows = tx
                .query(
                    "SELECT id FROM sale_order
                 WHERE id=$1 AND company_id=$2 AND partner_id=$3 AND require_signature
                   AND (state='sent' OR (state='sale' AND signed_on IS NOT NULL))
                 FOR UPDATE",
                    &[&order_id, &customer.company, &customer.partner],
                )
                .await?;
            if rows.is_empty() {
                return Err(unavailable());
            }
            let quote = customer.detail(tx, order_id).await?;
            if quote["state"] == "sale" {
                return Ok(());
            }
            if quote["revision"].as_str() != Some(revision.as_str()) {
                return Err(Error::validation(
                    "This quotation has changed. Reopen it and review the latest terms.",
                ));
            }
            if quote["expired"] == true
                || quote["locked"] == true
                || quote["require_payment"] == true
            {
                return Err(offline());
            }
            if !enabled {
                return Err(Error::user("Online quotation signatures are disabled."));
            }
            // Use only the verified company and recipient. Caller defaults cannot influence confirmation.
            let env = this
                .env()
                .with_context_replaced(Context::new())
                .sudo(true)
                .with_company(customer.company)?;
            let order = env.records("sale.order")?.browse([order_id])?;
            // the reason tells the salesperson what to change
            if crate::loyalty::confirmation_refusal(tx, &order)
                .await?
                .is_some()
            {
                return Err(offline());
            }
            crate::send::sign_locked_order(tx, &order, customer.name.trim(), None).await
        })
        .await
    }
}
