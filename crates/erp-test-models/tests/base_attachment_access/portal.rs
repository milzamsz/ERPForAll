// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_addon_base::attachments::content::{ContentLookup, lookup_route};
use erp_orm::{
    ApiKeyId, BeginOptions, MethodAllow, ModelAllow, PrincipalBuilder, Resolution, Scope,
};
use erp_sdk::blob::ByteRange;
use erp_sdk::prelude::*;
use tokio::io::AsyncReadExt;

pub(super) static ADDON: erp_registry::AddonDescriptor = erp_registry::AddonDescriptor {
    name: "test_attachment_customer",
    depends: &["base"],
    exact_only: false,
};

#[model(name = "test.attachment.customer", addon = "test_attachment_customer", company_access=direct(field="company_id",branch="exact",empty="deny"))]
struct CustomerCopy {
    #[field(char)]
    name: Option<Arc<str>>,
    #[field(many2one, comodel = "res.company")]
    company_id: Option<RecId>,
    #[field(many2one, comodel = "res.users")]
    reader_id: Option<RecId>,
    #[field(many2one, comodel = "ir.attachment")]
    original_id: Option<RecId>,
}
#[methods(CustomerCopy, addon = "test_attachment_customer")]
impl CustomerCopy {
    #[method]
    async fn _can_read_portal_attachment(
        this: &RecordSet<CustomerCopy>,
        tx: &mut Transaction,
        attachment_id: i64,
    ) -> Result<bool> {
        let owner = this.as_records().ensure_one()?.int()?;
        let company = tx.companies(this.env()).await?.first().map(|c| c.get());
        Ok(!tx.query("SELECT 1 FROM test_attachment_customer WHERE id=$1 AND original_id=$2 AND reader_id=$3 AND company_id=$4", &[&owner,&attachment_id,&this.env().uid(),&company]).await?.is_empty())
    }
}

#[tokio::test]
async fn only_the_selected_original_streams_to_its_current_customer() {
    let w = world().await;
    let mut tx = w.orm.begin(erp_orm::SUPERUSER_ID).await.unwrap();
    let rows = tx
        .env()
        .records("test.attachment.customer")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Signed handover".into()))
                    .set_cell("company_id", Cell::Id(w.company))
                    .set_cell("reader_id", Cell::Id(w.portal)),
            ],
        )
        .await
        .unwrap();
    let parent = rows.int().unwrap();
    let attach = |name: &str| {
        bytes_attachment(
            name,
            b"Customer original",
            Some(ParentRef::new("test.attachment.customer", parent)),
        )
    };
    let files = attachments::create(
        &mut tx,
        vec![
            attach("approved.txt"),
            attach("private.txt"),
            bytes_attachment("other.txt", b"Other file", partner(w.visible)),
        ],
    )
    .await
    .unwrap();
    let (selected, unselected, unhandled) = (files[0].get(), files[1].get(), files[2].get());
    rows.write(
        &mut tx,
        RawVals::new().set_cell("original_id", Cell::Id(selected)),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = begin(&w, w.portal).await;
    assert!(
        tx.env()
            .records("test.attachment.customer")
            .unwrap()
            .browse([parent])
            .unwrap()
            .check_access(&mut tx, erp_sdk::Operation::Read)
            .await
            .is_err()
    );
    let ContentLookup::Found(found) = lookup_route(&mut tx, selected).await.unwrap() else {
        panic!("signed customer file")
    };
    assert_eq!(found.name(), "approved.txt");
    assert_eq!(found.size(), 17);
    assert!(
        found
            .download_handoff("text/plain", "attachment", true)
            .await
            .unwrap()
            .is_none()
    );
    let mut range = found.open(Some(ByteRange::new(9, 8))).await.unwrap();
    let mut slice = Vec::new();
    range.read_to_end(&mut slice).await.unwrap();
    assert_eq!(&slice, b"original");
    for file in [unselected, unhandled, i64::MAX] {
        assert!(matches!(
            lookup_route(&mut tx, file).await.unwrap(),
            ContentLookup::NotFound
        ));
    }
    drop(tx);
    let mut tx = begin(&w, w.other_portal).await;
    assert!(matches!(
        lookup_route(&mut tx, selected).await.unwrap(),
        ContentLookup::NotFound
    ));
    drop(tx);
    let mut tx = w
        .orm
        .begin_with(
            UserId::new(w.portal).unwrap(),
            erp_orm::Context::new().with_company_id(w.other_company),
        )
        .await
        .unwrap();
    assert!(matches!(
        lookup_route(&mut tx, selected).await.unwrap(),
        ContentLookup::NotFound
    ));
    drop(tx);
    let mut tx = w.orm.begin(erp_orm::SUPERUSER_ID).await.unwrap();
    tx.env()
        .records("test.attachment.customer")
        .unwrap()
        .browse([parent])
        .unwrap()
        .write(&mut tx, RawVals::new().set_cell("original_id", Cell::Null))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = begin(&w, w.portal).await;
    assert!(matches!(
        lookup_route(&mut tx, selected).await.unwrap(),
        ContentLookup::NotFound
    ));
}

#[tokio::test]
async fn an_employee_streams_the_original_of_a_record_they_cannot_open() {
    let w = world().await;
    let mut tx = w.orm.begin(erp_orm::SUPERUSER_ID).await.unwrap();
    let rows = tx
        .env()
        .records("test.attachment.customer")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("company_id", Cell::Id(w.company))
                    .set_cell("reader_id", Cell::Id(w.alice)),
            ],
        )
        .await
        .unwrap();
    let parent = || {
        Some(ParentRef::new(
            "test.attachment.customer",
            rows.int().unwrap(),
        ))
    };
    let files = attachments::create(
        &mut tx,
        vec![
            bytes_attachment("own.txt", b"Their original", parent()),
            bytes_attachment("private.txt", b"Another file", parent()),
        ],
    )
    .await
    .unwrap();
    rows.write(
        &mut tx,
        RawVals::new().set_cell("original_id", Cell::Id(files[0].get())),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = begin(&w, w.alice).await;
    let ContentLookup::Found(found) = lookup_route(&mut tx, files[0].get()).await.unwrap() else {
        panic!("the employee's own original")
    };
    assert_eq!(found.name(), "own.txt");
    // The grant is for the person at the screen, not for a key that acts for them.
    let person = Resolution::clone(tx.env().principal().resolution());
    let key = Scope::builder(ApiKeyId::new(7).unwrap(), "key")
        .models(ModelAllow::All)
        .methods(MethodAllow::All)
        .build()
        .unwrap();
    let key = PrincipalBuilder::user(UserId::new(w.alice).unwrap())
        .companies(person.all_companies().to_vec())
        .resolution(person)
        .scope(key)
        .build()
        .unwrap();
    drop(tx);
    let key = w.orm.begin_opts(BeginOptions::for_principal(key)).await;
    for (mut tx, file) in [
        (key.unwrap(), files[0].get()),
        (begin(&w, w.alice).await, files[1].get()),
        (begin(&w, w.bob).await, files[0].get()),
    ] {
        assert!(matches!(
            lookup_route(&mut tx, file).await.unwrap(),
            ContentLookup::NotFound
        ));
    }
}
