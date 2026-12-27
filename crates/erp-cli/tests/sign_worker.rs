// SPDX-License-Identifier: MIT OR Apache-2.0
//! The signing worker as it is served: the `erp` program checks a PDF and its fields in a process
//! of its own and refuses, with the cause, what it could not seal later.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration fixtures and assertions"
)]

use erp_sign_worker::{Client, FieldKind, Mark, Placement, WorkerError};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};

/// A public certificate only: checking a PDF needs no key.
const CERTIFICATE: &str = "\
-----BEGIN CERTIFICATE-----\n\
MIIBfDCCASKgAwIBAgIURqH11pJo5f+cP54glqIZ28ZaDnMwCgYIKoZIzj0EAwIw\n\
IzEhMB8GA1UEAwwYVGVzdCBPcmdhbml6YXRpb24gU2lnbmVyMCAXDTI2MTIyNjAz\n\
MTcwN1oYDzIxMjYxMjAyMDMxNzA3WjAjMSEwHwYDVQQDDBhUZXN0IE9yZ2FuaXph\n\
dGlvbiBTaWduZXIwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQ8JVXXJngV23TQ\n\
lDKWlzjzZzODthD3cYZdjOFQkEMbbIgjXUbuZFLQH0PPr+dYrhX/8JKtfLRiJlAc\n\
sviqAI2dozIwMDAdBgNVHQ4EFgQU//3S63jxD4anxopzJtL7BWPkgmUwDwYDVR0T\n\
AQH/BAUwAwEB/zAKBggqhkjOPQQDAgNIADBFAiEAls0BmXPuzALyq+1yl5HGHuIu\n\
vESWAN/2v9qvoz4QVUECIBMkti1Pquiiw/W/sbTrsSFULLPpZHFvb13Ed01nr0fR\n\
-----END CERTIFICATE-----\n";

fn served() -> (tempfile::TempDir, Client) {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("signer.pem"), CERTIFICATE).unwrap();
    let config = folder.path().join("profiles.json");
    std::fs::write(
        &config,
        serde_json::to_vec(&serde_json::json!({"profiles": [{
            "company": 1, "id": "main", "active": true,
            "certificate": "signer.pem", "signer_roots": "signer.pem",
            "credential": {"kind": "pkcs12", "bundle": "signer.p12", "password_file": "password"},
            "tsa_url": "https://timestamp.example.invalid", "tsa_roots": "signer.pem"
        }]}))
        .unwrap(),
    )
    .unwrap();
    let client = Client::new(env!("CARGO_BIN_EXE_erp").into(), config).unwrap();
    (folder, client)
}

/// One A4 page, with `edit` applied to its catalog and its page.
fn a4(edit: impl FnOnce(&mut Document, ObjectId, ObjectId)) -> Vec<u8> {
    let mut doc = Document::with_version("1.7");
    let tree = doc.new_object_id();
    let contents = doc.add_object(Stream::new(Dictionary::new(), b"q Q".to_vec()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => tree, "Contents" => contents,
        "Resources" => dictionary! {},
        "MediaBox" => vec![0.into(), 0.into(), Object::Real(595.28), Object::Real(841.89)],
    });
    doc.objects.insert(
        tree,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1
        }),
    );
    let catalog = doc.add_object(dictionary! {"Type" => "Catalog", "Pages" => tree});
    doc.trailer.set("Root", catalog);
    edit(&mut doc, catalog, page);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    bytes
}

fn set(doc: &mut Document, id: ObjectId, key: &str, value: impl Into<Object>) {
    doc.get_dictionary_mut(id).unwrap().set(key, value);
}

/// A page with one annotation of the kind `subtype`.
fn annotated(subtype: &str, action: Option<Dictionary>) -> Vec<u8> {
    a4(|doc, _, page| {
        let mut entry = dictionary! {
            "Type" => "Annot", "Subtype" => subtype,
            "Rect" => vec![10.into(), 10.into(), 90.into(), 30.into()],
        };
        if let Some(action) = action {
            entry.set("A", action);
        }
        let entry = doc.add_object(entry);
        set(doc, page, "Annots", vec![Object::Reference(entry)]);
    })
}

fn web() -> Dictionary {
    dictionary! {"S" => "URI", "URI" => Object::string_literal("https://example.invalid")}
}

fn script() -> Dictionary {
    dictionary! {"S" => "JavaScript", "JS" => Object::string_literal("app.alert(1)")}
}

/// A field of the size that the editor gives to a new one.
fn field(kind: FieldKind) -> Placement {
    Placement {
        key: "address".into(),
        role: "customer".into(),
        page: 1,
        x: 0.1,
        y: 0.2,
        width: 0.23,
        height: 0.06,
        kind,
        required: true,
        options: Vec::new(),
    }
}

fn text(value: &str) -> Vec<Mark> {
    vec![Mark {
        placement: field(FieldKind::Text),
        value: value.into(),
    }]
}

fn cause(result: Result<(), WorkerError>) -> String {
    match result {
        Ok(()) => "accepted".to_owned(),
        Err(error) => {
            assert!(error.is_refusal(), "{error}");
            format!("{error:?}")
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_value_that_cannot_be_written_into_its_field_is_refused_before_anybody_signs() {
    let (_folder, worker) = served();
    let plain = a4(|_, _, _| {});
    let address =
        "Jl. Jenderal Sudirman Kav. 52-53, Senayan, Kebayoran Baru, Jakarta Selatan 12190";
    worker
        .validate(plain.clone(), vec![], text(address))
        .await
        .expect("an address of 80 characters fits into the field of the editor");
    let long = worker
        .validate(plain.clone(), vec![], text(&"agreed ".repeat(585)))
        .await;
    assert_eq!(cause(long), "Fit { page: 1 }");

    // What the sender decides is checked for every value that a signer may give.
    let mut choice = field(FieldKind::Selection);
    choice.options = vec!["Yes".into(), "No, because ".repeat(15)];
    let mut fields = vec![
        field(FieldKind::Date),
        field(FieldKind::Text),
        field(FieldKind::Signature),
        field(FieldKind::Checkbox),
        choice.clone(),
    ];
    worker
        .validate(plain.clone(), fields.clone(), vec![])
        .await
        .expect("the default size holds every kind of field");
    choice.width = 0.02;
    fields.push(choice);
    let narrow = worker.validate(plain.clone(), fields, vec![]).await;
    assert_eq!(cause(narrow), "Fit { page: 1 }");
    let mut outside = field(FieldKind::Signature);
    outside.page = 2;
    assert_eq!(
        cause(worker.validate(plain, vec![outside], vec![]).await),
        "Mark"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pdf_is_accepted_with_links_and_refused_with_the_cause_when_it_can_change() {
    let (_folder, worker) = served();
    let place = |page| vec![Object::Reference(page), "Fit".into()];
    let mut chained = web();
    chained.set("Next", script());
    let files = [
        ("accepted", annotated("Link", Some(web()))),
        ("accepted", annotated("Link", None)),
        (
            "accepted",
            a4(|doc, _, page| set(doc, page, "Annots", Vec::<Object>::new())),
        ),
        (
            "accepted",
            a4(|doc, root, page| {
                set(doc, root, "OpenAction", place(page));
                let names = vec![Object::string_literal("top"), place(page).into()];
                let tree = dictionary! {"Names" => names};
                set(doc, root, "Names", dictionary! {"Dests" => tree});
            }),
        ),
        (
            "accepted",
            a4(|doc, root, page| {
                let open = dictionary! {"S" => "GoTo", "D" => place(page)};
                set(doc, root, "OpenAction", open);
            }),
        ),
        ("Active", annotated("Link", Some(script()))),
        ("Active", annotated("Link", Some(chained))),
        (
            "Active",
            a4(|doc, root, _| set(doc, root, "OpenAction", script())),
        ),
        (
            "Active",
            a4(|doc, root, _| {
                let files = dictionary! {"EmbeddedFiles" => dictionary! {}};
                set(doc, root, "Names", files);
            }),
        ),
        ("Annotation", annotated("Text", None)),
        ("Form", annotated("Widget", None)),
        (
            "Form",
            a4(|doc, root, _| set(doc, root, "AcroForm", dictionary! {})),
        ),
        (
            "Layers",
            a4(|doc, root, _| set(doc, root, "OCProperties", dictionary! {})),
        ),
    ];
    for (index, (expected, pdf)) in files.into_iter().enumerate() {
        let fields = vec![field(FieldKind::Signature)];
        let checked = cause(worker.validate(pdf.clone(), fields, vec![]).await);
        assert_eq!(checked, expected, "file {index}");
        // The check at upload knows no fields and gives the same answer.
        let uploaded = cause(worker.validate(pdf, vec![], vec![]).await);
        assert_eq!(uploaded, expected, "file {index} without fields");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_archive_file_is_refused_when_a_field_is_placed_on_it() {
    let (_folder, worker) = served();
    let intent = a4(|doc, root, _| {
        let intent = dictionary! {"Type" => "OutputIntent", "S" => "GTS_PDFA1"};
        set(doc, root, "OutputIntents", vec![intent.into()]);
    });
    let metadata = a4(|doc, root, _| {
        let packet = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF
            xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description
            xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/" pdfaid:part="2"
            pdfaid:conformance="B"/></rdf:RDF></x:xmpmeta>"#;
        let packet = doc.add_object(Stream::new(
            dictionary! {"Type" => "Metadata", "Subtype" => "XML"},
            packet.as_bytes().to_vec(),
        ));
        set(doc, root, "Metadata", packet);
    });
    for pdf in [intent, metadata] {
        // Nothing is written into a file without fields, so it is sealed as it is.
        assert_eq!(
            cause(worker.validate(pdf.clone(), vec![], vec![]).await),
            "accepted"
        );
        let placed = worker
            .validate(pdf, vec![field(FieldKind::Signature)], vec![])
            .await;
        assert_eq!(cause(placed), "Archive");
    }
}
