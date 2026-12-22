// SPDX-License-Identifier: MIT OR Apache-2.0
//! Compose public routes with the installed addons and an issuer-scoped upload.
use erp_addon_base::attachments::{StageRequest, Uploader};
use erp_addon_documents::public::{self as share, Purpose};
use erp_addon_sign::recipient::{self, PublicReply};
use erp_addon_survey::public as survey;
use erp_fields::{Error, Result, Value};
use erp_orm::{BeginOptions, BoxFuture, Context, Orm, SUPERUSER_ID, UserId};
use erp_server::web::{DocumentPortal, FilePortal, PortalOperation, PortalReply};
use serde_json::json;

pub(crate) struct BusinessFiles;

fn issuer(user: i64, company: i64) -> Result<BeginOptions> {
    Ok(BeginOptions::caller(UserId::new(user)?)?
        .on_primary()
        .context(Context::from_pairs([(
            "allowed_company_ids",
            Value::list([Value::Int(company)]),
        )])))
}
fn unavailable() -> Error {
    Error::access("This document link is unavailable.")
}

impl DocumentPortal for BusinessFiles {
    fn installed(&self, orm: &Orm, portal: FilePortal) -> bool {
        orm.registry()
            .model(match portal {
                FilePortal::Share => "documents.document",
                FilePortal::Sign => "sign.request",
                FilePortal::Survey => "survey.survey",
            })
            .is_some()
    }
    fn asset(&self, portal: FilePortal, script: bool) -> &'static str {
        match (portal, script) {
            (FilePortal::Share, false) => {
                include_str!("../../../addons/documents/static/public/index.html")
            }
            (FilePortal::Share, true) => {
                include_str!("../../../addons/documents/static/public/client.js")
            }
            (FilePortal::Sign, false) => {
                include_str!("../../../addons/sign/static/public/index.html")
            }
            (FilePortal::Sign, true) => {
                include_str!("../../../addons/sign/static/public/client.js")
            }
            (FilePortal::Survey, false) => {
                include_str!("../../../addons/survey/static/public/index.html")
            }
            (FilePortal::Survey, true) => {
                include_str!("../../../addons/survey/static/public/client.js")
            }
        }
    }
    fn call<'a>(
        &'a self,
        orm: &'a Orm,
        portal: FilePortal,
        token: &'a str,
        operation: PortalOperation,
    ) -> BoxFuture<'a, Result<PortalReply>> {
        Box::pin(async move {
            let mut lookup = orm.begin(SUPERUSER_ID).await?;
            if portal == FilePortal::Survey {
                let PortalOperation::Message(message) = operation else {
                    return Err(unavailable());
                };
                let action = serde_json::from_value(message)
                    .map_err(|_| Error::validation("Invalid survey action."))?;
                let (sender, company) = survey::issuer(&mut lookup, token, &action).await?;
                lookup.commit().await?;
                drop(lookup);
                let mut tx = orm.begin_opts(issuer(sender, company)?).await?;
                let reply = survey::execute(&mut tx, token, action).await?;
                tx.commit().await?;
                return Ok(PortalReply::Json(reply));
            }
            if portal == FilePortal::Sign {
                let PortalOperation::Message(message) = operation else {
                    return Err(unavailable());
                };
                let action = serde_json::from_value(message)
                    .map_err(|_| Error::validation("Invalid signing action."))?;
                let (sender, company) = recipient::issuer(&mut lookup, token, &action).await?;
                lookup.commit().await?;
                drop(lookup);
                let mut tx = orm.begin_opts(issuer(sender, company)?).await?;
                let reply = recipient::execute(&mut tx, token, action).await?;
                tx.commit().await?;
                return Ok(match reply {
                    PublicReply::Json(data) => PortalReply::Json(data),
                    PublicReply::Pdf { name, bytes } => PortalReply::File {
                        name,
                        bytes,
                        mimetype: "application/pdf".into(),
                    },
                });
            }
            let (purpose, candidate, preview) = match &operation {
                PortalOperation::Message(message) if *message == json!({"action":"preview"}) => {
                    if let Some(grant) =
                        share::resolve(&mut lookup, token, Purpose::Download).await?
                    {
                        (Purpose::Download, Some(grant), true)
                    } else {
                        (
                            Purpose::Upload,
                            share::resolve(&mut lookup, token, Purpose::Upload).await?,
                            true,
                        )
                    }
                }
                PortalOperation::Message(message) if *message == json!({"action":"download"}) => (
                    Purpose::Download,
                    share::resolve(&mut lookup, token, Purpose::Download).await?,
                    false,
                ),
                PortalOperation::Upload { .. } => (
                    Purpose::Upload,
                    share::resolve(&mut lookup, token, Purpose::Upload).await?,
                    false,
                ),
                _ => return Err(Error::validation("Invalid shared-file action.")),
            };
            let grant = candidate.ok_or_else(unavailable)?;
            lookup.commit().await?;
            let mut tx = orm
                .begin_opts(issuer(grant.issuer_id(), grant.company_id())?)
                .await?;
            if preview {
                share::check(&mut tx, &grant, purpose).await?;
                tx.commit().await?;
                return Ok(PortalReply::Json(
                    json!({"purpose":if purpose==Purpose::Download {"download"} else {"upload"}}),
                ));
            }
            match operation {
                PortalOperation::Message(_) => {
                    let file = share::download(&mut tx, &grant).await?;
                    tx.commit().await?;
                    Ok(PortalReply::File {
                        name: file.name,
                        mimetype: file.mimetype,
                        bytes: file.bytes,
                    })
                }
                PortalOperation::Upload {
                    name, mut stream, ..
                } => {
                    share::check(&mut tx, &grant, purpose).await?;
                    let env = tx.env();
                    tx.commit().await?;
                    let uploader = Uploader::new(orm);
                    let receipt = uploader
                        .stage(
                            &env,
                            &mut stream,
                            StageRequest::named(name.clone()).with_file_limit(16 * 1024 * 1024),
                        )
                        .await?;
                    let result = async {
                        let mut tx = orm
                            .begin_opts(issuer(grant.issuer_id(), grant.company_id())?)
                            .await?;
                        share::submit(&mut tx, &grant, &name, receipt.id.as_str()).await?;
                        tx.commit().await
                    }
                    .await;
                    if let Err(error) = result {
                        uploader
                            .discard(&env, &receipt.id, "Shared file intake did not complete.")
                            .await;
                        return Err(error);
                    }
                    Ok(PortalReply::Json(json!({"status":"received"})))
                }
            }
        })
    }
}
