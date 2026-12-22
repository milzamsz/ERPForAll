// SPDX-License-Identifier: MIT OR Apache-2.0
//! Delegation is read only and respects both the tool and the source allowlists.
use super::*;
use erp_orm::{ApiKeyId, BeginOptions, MethodAllow, ModelAllow, PrincipalBuilder, Scope};

async fn connection(
    orm: &Orm,
    subject: i64,
    models: &[&str],
    method: &str,
    read_only: bool,
) -> Transaction {
    let user = UserId::new(subject).unwrap();
    let mut session = orm.begin(user).await.unwrap();
    let principal = session.env().principal().clone();
    session.rollback().await.unwrap();
    let key = ApiKeyId::new(41).unwrap();
    let scope = Scope::builder(key, "ERX test")
        .models(ModelAllow::named(models).unwrap())
        .methods(MethodAllow::named([method]).unwrap())
        .read_only(read_only)
        .build()
        .unwrap();
    let actor = PrincipalBuilder::agent(user, key)
        .unwrap()
        .resolution(principal.resolution().as_ref().clone())
        .companies(principal.companies().allowed().to_vec())
        .scope(scope)
        .build()
        .unwrap();
    orm.begin_opts(BeginOptions::for_principal(actor))
        .await
        .unwrap()
}

async fn brief(tx: &mut Transaction) -> erp_fields::Result<Json> {
    let work = tx.env().records("erx.work")?;
    work.check_access(tx, erp_sdk::Operation::Read).await?;
    let result = work.call::<_, Value>(tx, "agent_brief", ()).await?;
    value_to_json(&result)
}

pub(super) async fn verify(orm: &Orm, seller: i64, denied: i64) {
    let both = &["erx.work", "sale.order"][..];
    let mut authorized = connection(orm, seller, both, "agent_brief", true).await;
    let result = brief(&mut authorized).await.unwrap();
    let groups = result["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert!(result["asOf"].is_string());
    assert_eq!(result.as_object().unwrap().len(), 2);
    assert_eq!(groups[0]["key"], "sale_expiring");
    assert_eq!(groups[0]["count"], 2);
    assert_eq!(groups[0]["document_count"], 2);
    assert_eq!(groups[0]["priority_rank"], 1);
    assert_eq!(groups[0].as_object().unwrap().len(), 8);
    for field in ["key", "priority", "domain", "hint", "name"] {
        assert!(groups[0][field].is_string());
    }
    assert_eq!(
        open_source(&mut authorized, "sale_expiring")
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Access
    );
    assert_eq!(
        open_queue(&mut authorized).await.unwrap_err().kind(),
        ErrorKind::Access
    );
    authorized.rollback().await.unwrap();
    for (actor, models, method, read_only) in [
        (denied, both, "agent_brief", true),
        (seller, &["erx.work"][..], "agent_brief", true),
        (seller, &["sale.order"][..], "agent_brief", true),
        (seller, both, "preview", true),
        (seller, both, "agent_brief", false),
    ] {
        let mut tx = connection(orm, actor, models, method, read_only).await;
        assert_eq!(brief(&mut tx).await.unwrap_err().kind(), ErrorKind::Access);
        tx.rollback().await.unwrap();
    }
}
