// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_orm::{Records, Spec, SpecItem, Transaction};
use erp_sdk::{Value, ValueMap};
use serde_json::Value as Json;
use sha2::{Digest, Sha256};

use super::{CERTIFICATE, ORIGINAL_PDF};

pub(super) async fn check_request(tx: &mut Transaction, request: i64, document: i64) {
    let parent = tx
        .env()
        .records("sign.request")
        .unwrap()
        .browse([request])
        .unwrap();
    let form = views(tx, &parent, &["form", "list", "search"]).await;
    let list = &form["views"][1]["nodes"];
    assert!(
        list.as_array()
            .unwrap()
            .iter()
            .any(|node| { node["field"]["name"] == "state" && node["widget"] == "badge" })
    );
    for field in ["sender_id", "recipient_ids", "validity_days", "expires_at"] {
        assert!(
            list.as_array()
                .unwrap()
                .iter()
                .any(|node| node["field"]["name"] == field)
        );
    }
    for field in ["expires_at", "decline_reason"] {
        assert!(
            form["views"][0]["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|node| node["field"]["name"] == field)
        );
    }
    let search = form["views"][2]["nodes"].as_array().unwrap();
    assert!(
        search
            .iter()
            .any(|node| node["name"] == "awaiting_signatures")
    );
    let documents = lines(
        tx,
        &parent,
        &form,
        "document_ids",
        "sign.document",
        "sign.document_list",
    )
    .await;
    assert_eq!(documents.len(), 1);
    let row = documents[0].dict().unwrap();
    assert_eq!(row.get("id").unwrap(), Value::Int(document));
    assert_eq!(row.get("name").unwrap(), Value::str("contract.pdf"));
    assert_eq!(
        row.get("source_sha256").unwrap(),
        Value::str(hex::encode(Sha256::digest(ORIGINAL_PDF)))
    );
    assert_eq!(
        row.get("certificate_sha256").unwrap(),
        Value::str(CERTIFICATE)
    );

    let recipients = lines(
        tx,
        &parent,
        &form,
        "recipient_ids",
        "sign.recipient",
        "sign.recipient_list",
    )
    .await;
    assert_eq!(recipients.len(), 1);
    let row = recipients[0].dict().unwrap();
    assert_eq!(
        row.get("email").unwrap(),
        Value::str("customer@example.invalid")
    );
    assert_eq!(row.get("state").unwrap(), Value::str("signed"));
    assert!(row.get("challenge_nonce").is_err());

    let evidence = lines(
        tx,
        &parent,
        &form,
        "evidence_ids",
        "sign.evidence",
        "sign.evidence_list",
    )
    .await;
    assert!(evidence.iter().any(|row| {
        let row = row.dict().unwrap();
        row.get("name").unwrap() == Value::str("signed")
            && row.get("recipient_id").unwrap().is_truthy()
            && row.get("occurred_at").unwrap().is_truthy()
            && row.get("occurred_epoch").is_err()
    }));
}

pub(super) async fn check_template(tx: &mut Transaction, company: i64) {
    let template: i64 = tx.query(
        "INSERT INTO sign_template (name, company_id, active) VALUES ('Fixture', $1, TRUE) RETURNING id",
        &[&company],
    ).await.unwrap()[0].get(0);
    let hash = hex::encode(Sha256::digest(ORIGINAL_PDF));
    tx.execute(
        "INSERT INTO sign_document (name, company_id, template_id, source_sha256)
         VALUES ('template.pdf', $1, $2, $3)",
        &[&company, &template, &hash],
    )
    .await
    .unwrap();
    let parent = tx
        .env()
        .records("sign.template")
        .unwrap()
        .browse([template])
        .unwrap();
    let form = views(tx, &parent, &["form"]).await;
    let documents = lines(
        tx,
        &parent,
        &form,
        "document_ids",
        "sign.document",
        "sign.template_document_list",
    )
    .await;
    assert_eq!(documents.len(), 1);
    let row = documents[0].dict().unwrap();
    assert_eq!(row.get("name").unwrap(), Value::str("template.pdf"));
    assert_eq!(row.get("source_sha256").unwrap(), Value::str(hash));
    assert_eq!(row.get("sealed_attachment_id").unwrap(), Value::False);
}

pub(super) async fn check_document_link(
    tx: &mut Transaction,
    source: i64,
    version: i64,
    request: i64,
) {
    let parent = tx
        .env()
        .records("documents.document")
        .unwrap()
        .browse([source])
        .unwrap();
    let form = views(tx, &parent, &["form"]).await;
    let links = lines(
        tx,
        &parent,
        &form,
        "signing_link_ids",
        "documents.sign.link",
        "documents_sign.signing_link_list",
    )
    .await;
    assert_eq!(links.len(), 1);
    let row = links[0].dict().unwrap();
    for (field, id) in [("request_id", request), ("version_id", version)] {
        assert_eq!(
            row.get(field).unwrap().dict().unwrap().get("id").unwrap(),
            Value::Int(id)
        );
    }
}

pub(super) async fn views(tx: &mut Transaction, records: &Records, types: &[&str]) -> Json {
    let requested = types
        .iter()
        .map(|kind| Value::list([Value::False, Value::str(kind)]))
        .collect::<Vec<_>>();
    let reply: Value = records
        .call(tx, "get_views", (requested, 1_u64, None::<ValueMap>))
        .await
        .unwrap_or_else(|error| panic!("{} get_views {types:?}: {error}", records.model_name()));
    let Value::Json(description) = reply else {
        panic!("get_views did not return a description")
    };
    description.as_ref().clone()
}

/// Reproduce the client's combined one2many view request and nested record read.
async fn lines(
    tx: &mut Transaction,
    parent: &Records,
    parent_view: &Json,
    field: &str,
    comodel: &str,
    list_ref: &str,
) -> Vec<Value> {
    let node = parent_view["views"][0]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["field"]["name"] == field)
        .unwrap_or_else(|| panic!("{} form omits {field}", parent.model_name()));
    let context = node["options"]["context"]["nodes"].as_array().unwrap();
    assert_eq!(context[0]["value"]["value"], "list_view_ref");
    assert_eq!(context[1]["value"]["value"], list_ref);
    let related = tx
        .env()
        .records(comodel)
        .unwrap()
        .with_context([("list_view_ref", Value::str(list_ref))]);
    let child = views(tx, &related, &["list", "form"]).await;
    let list = &child["views"][0];
    let form = &child["views"][1];
    assert_eq!(list["type"], "list");
    assert_eq!(form["type"], "form");
    let root = &form["nodes"][form["root"].as_u64().unwrap() as usize];
    assert_eq!(root["record_mode"], "record");
    for attr in ["create", "edit", "delete"] {
        assert_eq!(root[attr], false);
    }
    let (module, xml_id) = list_ref.split_once('.').unwrap();
    let list_id: i64 = tx
        .query(
            "SELECT res_id FROM ir_model_data WHERE module = $1 AND name = $2",
            &[&module, &xml_id],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(list["identity"]["id"], list_id);

    let mut spec = Spec::new().field("display_name");
    let metadata = &child["fields"][comodel];
    for node in [list, form]
        .iter()
        .flat_map(|view| view["nodes"].as_array().unwrap())
    {
        if let Some(name) = node["field"]["name"].as_str() {
            spec = if metadata[name]["type"] == "many2one" {
                spec.with(name, SpecItem::fields(Spec::new().field("display_name")))
            } else {
                spec.field(name)
            };
        }
    }
    let parent_rows = parent
        .web_read(tx, Spec::new().with(field, SpecItem::fields(spec)))
        .await
        .unwrap();
    assert_eq!(parent_rows.len(), 1);
    let Value::Rows(rows) = parent_rows[0].dict().unwrap().get(field).unwrap() else {
        panic!("{field} did not return nested rows");
    };
    rows.iter().unwrap().map(Value::Row).collect()
}
