// SPDX-License-Identifier: MIT OR Apache-2.0
//! The steps of a signing request that several scenarios walk, as its sender and its recipients
//! take them.
use super::{
    ARCHIVE_PDF, ORIGINAL_PDF, Outside, REFUSED_PDF, caller, image, json, prepare_bridge_request,
    relation_views::views, stage_pdf, upload_counts,
};
use erp_addon_base::attachments::Uploader;
use erp_addon_sign::recipient::{PublicAction, PublicReply, execute, issuer};
use erp_addon_sign::{FieldKind, Placement, RecipientInput};
use erp_orm::{BeginOptions, Context, Orm, Records, SUPERUSER_ID, UserId, jobs::JobRunner};
use erp_sdk::{Cell, Error, ErrorKind, RawVals, Result, Transaction, Value as Cellular};
use erp_testkit::TestDb;
use serde_json::Value;
use std::{collections::BTreeMap, sync::atomic::Ordering};

const SENDER: &str = "signing.staff@example.invalid";

pub(super) struct Office<'a> {
    pub db: &'a TestDb,
    pub orm: &'a Orm,
    pub outside: &'a Outside,
    pub runner: JobRunner,
    /// The company that signs. The sender also works in `home`, which comes first for them.
    pub company: i64,
    pub home: i64,
    pub sender: i64,
    pub admin: i64,
    /// A colleague of the sender, and an employee of `home` only.
    pub clerk: i64,
    pub outsider: i64,
}

/// One row of the committed state.
macro_rules! row {
    ($office:expr, $sql:expr $(, $arg:expr)*) => {
        $office
            .db
            .client()
            .await
            .unwrap()
            .query_one($sql, &[$(&$arg),*])
            .await
            .unwrap()
    };
}

fn place(key: String, role: &str, kind: FieldKind, options: Vec<String>) -> Placement {
    Placement {
        key,
        role: role.to_owned(),
        page: 1,
        x: 0.1,
        y: 0.3,
        width: 0.23,
        height: 0.06,
        required: kind == FieldKind::Signature,
        kind,
        options,
    }
}

/// What a request holds: its state, PDFs, fields, recipients that wait and evidence.
fn contents(row: &erp_orm::Row) -> (String, i64, i64, i64, i64) {
    (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4))
}

/// A signature and a text field for every recipient.
fn fields(people: usize) -> Vec<Placement> {
    (0..people)
        .flat_map(|index| {
            let role = format!("signer{index}");
            [
                place(
                    format!("signature{index}"),
                    &role,
                    FieldKind::Signature,
                    vec![],
                ),
                place(format!("text{index}"), &role, FieldKind::Text, vec![]),
            ]
        })
        .collect()
}

impl Office<'_> {
    pub async fn begin(&self, user: i64, companies: &[i64]) -> Transaction {
        let options = BeginOptions::caller(UserId::new(user).unwrap())
            .unwrap()
            .context(Context::from_pairs([(
                "allowed_company_ids",
                Cellular::list(companies.iter().copied().map(Cellular::Int)),
            )]));
        self.orm.begin_opts(options).await.unwrap()
    }

    fn request(tx: &Transaction, id: i64) -> Records {
        let requests = tx.env().records("sign.request").unwrap();
        requests.browse([id]).unwrap()
    }

    /// A draft in the signing company with one PDF. The recipients sign one after the other.
    pub async fn draft(&self, name: &str, people: &[&str]) -> i64 {
        let upload = stage_pdf(self.orm, self.company, self.sender, ORIGINAL_PDF).await;
        let mut tx = self.begin(self.sender, &[self.company]).await;
        let draft = tx
            .env()
            .records("sign.request")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str(name.into()))],
            )
            .await
            .unwrap();
        let _: i64 = draft
            .call(&mut tx, "erp_add_document", (format!("{name}.pdf"), upload))
            .await
            .unwrap();
        let id = draft.int().unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        Uploader::flush_outcomes().await;
        self.prepare(id, people).await;
        id
    }

    /// Place the fields on the first PDF of a draft and name its recipients.
    pub async fn prepare(&self, request: i64, people: &[&str]) {
        let document: i64 = row!(
            self,
            "SELECT min(id)::bigint FROM sign_document WHERE request_id=$1",
            request
        )
        .get(0);
        let mut tx = self.begin(self.sender, &[self.company]).await;
        let draft = Self::request(&tx, request);
        let _: () = draft
            .call(&mut tx, "erp_set_fields", (document, fields(people.len())))
            .await
            .unwrap();
        let recipients: Vec<RecipientInput> = (0i32..)
            .zip(people)
            .map(|(index, address)| RecipientInput {
                name: format!("Recipient {index}"),
                email: (*address).to_owned(),
                role: format!("signer{index}"),
                sequence: index + 1,
            })
            .collect();
        let _: () = draft
            .call(&mut tx, "erp_set_recipients", (recipients,))
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    /// Add another PDF to a request or a template of the signing company.
    pub async fn add_pdf(
        &self,
        user: i64,
        model: &str,
        owner: i64,
        name: &str,
        bytes: &[u8],
    ) -> i64 {
        let upload = stage_pdf(self.orm, self.company, user, bytes).await;
        let mut tx = self.begin(user, &[self.company]).await;
        let records = tx.env().records(model).unwrap();
        let document = records
            .browse([owner])
            .unwrap()
            .call(&mut tx, "erp_add_document", (name.to_owned(), upload))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        Uploader::flush_outcomes().await;
        document
    }

    /// Take a PDF out of a request or a template.
    pub async fn remove_pdf(
        &self,
        user: i64,
        model: &str,
        owner: i64,
        document: i64,
    ) -> Result<()> {
        let mut tx = self.begin(user, &[self.company]).await;
        let records = tx.env().records(model)?.browse([owner])?;
        let done: Result<()> = records
            .call(&mut tx, "erp_remove_document", (document,))
            .await;
        match done {
            Ok(()) => tx.commit().await,
            Err(error) => {
                tx.rollback().await?;
                Err(error)
            }
        }
    }

    /// Duplicate a record as `user`.
    pub async fn duplicate(&self, user: i64, model: &str, id: i64) -> Result<i64> {
        let mut tx = self.begin(user, &[self.company]).await;
        let record = tx.env().records(model)?.browse([id])?;
        match record.copy(&mut tx, None).await {
            Ok(copy) => {
                tx.commit().await?;
                copy.int()
            }
            Err(error) => {
                tx.rollback().await?;
                Err(error)
            }
        }
    }

    /// Press a button of the request form.
    pub async fn press(
        &self,
        user: i64,
        companies: &[i64],
        request: i64,
        button: &'static str,
    ) -> Result<()> {
        let mut tx = self.begin(user, companies).await;
        let done: Result<()> = Self::request(&tx, request).call(&mut tx, button, ()).await;
        match done {
            Ok(()) => tx.commit().await,
            Err(error) => {
                tx.rollback().await?;
                Err(error)
            }
        }
    }

    /// Run every job that is due, and those that these jobs queue.
    pub async fn run_jobs(&self) {
        while self.runner.tick().await.unwrap().claimed > 0 {}
    }

    /// The time until the waiting job of `kind` runs, in seconds. It runs now instead.
    pub async fn skip_wait(&self, kind: &str) -> f64 {
        let row = row!(
            self,
            "UPDATE erp_job j SET run_after=clock_timestamp() FROM (
                SELECT id,extract(epoch FROM run_after-clock_timestamp())::float8 AS wait
                FROM erp_job WHERE kind=$1 AND state='ready') w
             WHERE j.id=w.id RETURNING w.wait",
            kind
        );
        self.run_jobs().await;
        row.get(0)
    }

    /// Send a prepared draft and let its only recipient sign it.
    pub async fn send_and_sign(&self, request: i64, address: &str) {
        self.press(self.sender, &[self.company], request, "action_send")
            .await
            .unwrap();
        self.run_jobs().await;
        let session = self.open(address).await;
        assert_eq!(self.submit(&session, 0, "Agreed").await, "signed");
        self.run_jobs().await;
    }

    /// The public page: it runs as the person the request belongs to, as the served one does.
    pub async fn portal(&self, token: &str, action: PublicAction) -> Result<PublicReply> {
        let mut lookup = self.orm.begin(SUPERUSER_ID).await?;
        let owner = Box::pin(issuer(&mut lookup, token, &action)).await;
        lookup.rollback().await?;
        drop(lookup);
        let (sender, company) = owner?;
        let mut tx = self.orm.begin_opts(caller(sender, company)).await?;
        let reply = Box::pin(execute(&mut tx, token, action)).await;
        match reply {
            Ok(reply) => tx.commit().await.map(|()| reply),
            Err(error) => {
                tx.rollback().await?;
                Err(error)
            }
        }
    }

    /// The secret of the newest link that was mailed to `address`.
    pub fn link(&self, address: &str) -> String {
        let mails = self.outside.mailbox.lock().unwrap();
        mails
            .iter()
            .rev()
            .filter(|mail| mail.recipient == address)
            .find_map(|mail| mail.body.rsplit_once('#'))
            .unwrap_or_else(|| panic!("no invitation for {address}"))
            .1
            .trim()
            .to_owned()
    }

    /// What was mailed to `address`, oldest first.
    pub fn subjects(&self, address: &str) -> Vec<String> {
        let mails = self.outside.mailbox.lock().unwrap();
        mails
            .iter()
            .filter(|mail| mail.recipient == address)
            .map(|mail| mail.subject.clone())
            .collect()
    }

    /// Open the newest link that was mailed to `address` and verify it with the mailed code.
    pub async fn open(&self, address: &str) -> String {
        let link = self.link(address);
        let asked = json(self.portal(&link, PublicAction::RequestCode).await.unwrap());
        assert_eq!(asked["status"], "code_requested");
        self.run_jobs().await;
        let code = self
            .outside
            .mailbox
            .lock()
            .unwrap()
            .iter()
            .rfind(|mail| mail.recipient == address)
            .unwrap()
            .body
            .split_ascii_whitespace()
            .map(|word| word.trim_end_matches('.'))
            .find(|word| word.len() == 6 && word.bytes().all(|byte| byte.is_ascii_digit()))
            .unwrap()
            .to_owned();
        let verified = json(
            self.portal(&link, PublicAction::VerifyCode { code })
                .await
                .unwrap(),
        );
        verified["session"].as_str().unwrap().to_owned()
    }

    /// Submit the signature and the text of the recipient at `index`.
    pub async fn submit(&self, session: &str, index: usize, text: &str) -> Value {
        let values = BTreeMap::from([
            (format!("signature{index}"), image()),
            (format!("text{index}"), text.to_owned()),
        ]);
        let submit = PublicAction::Submit {
            consent: true,
            values,
        };
        json(self.portal(session, submit).await.unwrap())["status"].clone()
    }

    pub async fn state(&self, request: i64) -> (String, Option<String>) {
        let row = row!(
            self,
            "SELECT state,seal_error FROM sign_request WHERE id=$1",
            request
        );
        (row.get(0), row.get(1))
    }

    /// The states of the recipients in signing order.
    pub async fn recipients(&self, request: i64) -> Vec<String> {
        row!(
            self,
            "SELECT array_agg(state::text ORDER BY sequence) FROM sign_recipient WHERE request_id=$1",
            request
        )
        .get(0)
    }
}

/// A request of the second selected company is mailed for that company.
pub(super) async fn mail_leaves_for_the_second_company(office: &Office<'_>) {
    let address = "siti@example.invalid";
    let request = office.draft("Second company", &[address]).await;
    for button in ["action_send", "action_remind"] {
        office
            .press(
                office.sender,
                &[office.home, office.company],
                request,
                button,
            )
            .await
            .unwrap();
        office.run_jobs().await;
    }
    assert_eq!(
        office.subjects(address),
        [
            "Document awaiting your signature",
            "Document awaiting your signature"
        ]
    );
    let row = row!(
        office,
        "SELECT (SELECT count(*) FROM sign_evidence WHERE request_id=$1 AND name='email_accepted'),
                (SELECT count(*) FROM erp_job WHERE state='dead')",
        request
    );
    assert_eq!((row.get::<_, i64>(0), row.get::<_, i64>(1)), (2, 0));
    // The expiry waits for the same company, whichever one the sender uses first later on.
    let expiry = row!(
        office,
        "SELECT run_as_company FROM erp_job
         WHERE kind='sign.expire' AND (payload->>'request')::bigint=$1",
        request
    );
    assert_eq!(expiry.get::<_, i64>(0), office.company);

    row!(
        office,
        "UPDATE sign_request SET expires_epoch=1 WHERE id=$1 RETURNING id",
        request
    );
    row!(
        office,
        "UPDATE erp_job SET run_after=clock_timestamp()
         WHERE kind='sign.expire' AND (payload->>'request')::bigint=$1 RETURNING id",
        request
    );
    office.run_jobs().await;
    assert_eq!(office.state(request).await.0, "expired");
    assert_eq!(
        office.subjects(SENDER).last().unwrap(),
        "Your signing request has expired"
    );
}

/// What the signing worker refuses is refused while somebody can still correct it.
pub(super) async fn refusals_come_before_the_last_signature(office: &Office<'_>) {
    for (bytes, reason) in [
        (REFUSED_PDF, "This PDF has comments."),
        (ARCHIVE_PDF, "This PDF is an archive file."),
    ] {
        let upload = stage_pdf(office.orm, office.company, office.sender, bytes).await;
        let mut tx = office.begin(office.sender, &[office.company]).await;
        let before = upload_counts(&mut tx).await;
        let requests = tx.env().records("sign.request").unwrap();
        let error = requests
            .call::<(String, String), Cellular>(
                &mut tx,
                "erp_create_from_upload",
                ("Price list.pdf".to_owned(), upload),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Validation);
        assert_eq!(error.to_string(), format!("Price list.pdf: {reason}"));
        assert_eq!(upload_counts(&mut tx).await, before);
        tx.rollback().await.unwrap();
    }

    let request = office
        .draft("Delivery terms", &["budi@example.invalid"])
        .await;
    let document: i64 = row!(
        office,
        "SELECT id::bigint FROM sign_document WHERE request_id=$1",
        request
    )
    .get(0);
    let mut placed = fields(1);
    let long = "a".repeat(80);
    let options = vec!["Yes".to_owned(), long.clone()];
    placed.push(place(
        "choice".into(),
        "signer0",
        FieldKind::Selection,
        options,
    ));
    let mut tx = office.begin(office.sender, &[office.company]).await;
    let _: () = Office::request(&tx, request)
        .call(&mut tx, "erp_set_fields", (document, placed))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let refused = office
        .press(office.sender, &[office.company], request, "action_send")
        .await
        .unwrap_err();
    assert_eq!(
        refused.to_string(),
        "Delivery terms.pdf: The text of a field does not fit."
    );
    assert_eq!(office.state(request).await.0, "draft");
    assert_eq!(office.recipients(request).await, ["pending"]);

    office.prepare(request, &["budi@example.invalid"]).await;
    office
        .press(office.sender, &[office.company], request, "action_send")
        .await
        .unwrap();
    office.run_jobs().await;
    let session = office.open("budi@example.invalid").await;
    assert_eq!(office.submit(&session, 0, &long).await, "value_refused");
    assert_eq!(office.state(request).await.0, "sent");
    assert_eq!(office.recipients(request).await, ["invited"]);
    assert_eq!(office.submit(&session, 0, "Jl. Merdeka 1").await, "signed");
    office.run_jobs().await;
    assert_eq!(office.state(request).await, ("completed".into(), None));
}

/// A refused PDF ends the sealing with its reason, and the request can be cancelled. A signing
/// service that does not answer is asked again, and anybody who may write the request goes on.
pub(super) async fn sealing_ends_or_goes_on(office: &Office<'_>) {
    let company = [office.company];
    let fail = |failure: Option<fn() -> Error>| {
        *office.outside.seal_failure.lock().unwrap() = failure;
    };
    let address = "dewi@example.invalid";
    let refused = office.draft("Refused", &[address]).await;
    fail(Some(|| Error::validation("The PDF is damaged.")));
    office.send_and_sign(refused, address).await;
    let reason = "Refused.pdf: The PDF is damaged. Cancel this request and send a corrected one.";
    assert_eq!(
        office.state(refused).await,
        ("sealing".into(), Some(reason.into()))
    );
    let live = row!(
        office,
        "SELECT count(*) FROM erp_job WHERE kind='sign.finalize' AND state<>'dead'"
    );
    assert_eq!(live.get::<_, i64>(0), 0);
    office
        .press(office.sender, &company, refused, "action_cancel")
        .await
        .unwrap();
    assert_eq!(office.state(refused).await.0, "cancelled");

    let address = "eko@example.invalid";
    let request = office.draft("Outage", &[address]).await;
    let before = office.outside.seals.load(Ordering::Relaxed);
    fail(Some(|| {
        Error::user("The timestamp service is unavailable.")
    }));
    office.send_and_sign(request, address).await;
    for wait in [30.0, 60.0, 120.0, 240.0, 480.0, 480.0, 480.0] {
        let (state, error) = office.state(request).await;
        assert_eq!(state, "sealing");
        assert!(error.unwrap().contains("is tried again by itself"));
        let waited = office.skip_wait("sign.finalize").await;
        assert!((wait - 10.0..=wait).contains(&waited), "{waited} of {wait}");
    }
    assert_eq!(office.outside.seals.load(Ordering::Relaxed), before + 8);
    let row = row!(
        office,
        "SELECT count(*) FROM erp_job WHERE kind='sign.finalize' AND state<>'dead'"
    );
    assert_eq!(row.get::<_, i64>(0), 0);

    fail(None);
    office
        .press(office.admin, &company, request, "action_retry_seal")
        .await
        .unwrap();
    office.run_jobs().await;
    assert_eq!(office.state(request).await, ("completed".into(), None));
    assert_eq!(
        office.subjects(address).last().unwrap(),
        "Your signed documents are ready"
    );
    for button in ["action_retry_seal", "action_cancel"] {
        let error = office
            .press(office.sender, &company, request, button)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Validation, "{button}");
    }
}

/// Signed copies that cannot be filed keep the request in Sealing with the reason, and Retry Seal
/// files them once the cause is gone.
pub(super) async fn filing_waits_for_its_folder(office: &Office<'_>) {
    let company = [office.company];
    let address = "wati@example.invalid";
    let upload = stage_pdf(office.orm, office.company, office.sender, ORIGINAL_PDF).await;
    let mut tx = office.begin(office.sender, &company).await;
    let (request, _, source) = prepare_bridge_request(
        &mut tx,
        &upload,
        "Contracts 2026",
        office.company,
        office.home,
    )
    .await;
    let source = source.unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    Uploader::flush_outcomes().await;
    office.prepare(request, &[address]).await;
    // Its signed copy is filed as that of the document, so the document's own PDF has to stay.
    let own: i64 = row!(
        office,
        "SELECT id::bigint FROM sign_document WHERE request_id=$1",
        request
    )
    .get(0);
    let twin = office
        .add_pdf(
            office.sender,
            "sign.request",
            request,
            "Twin.pdf",
            ORIGINAL_PDF,
        )
        .await;
    let other = office
        .add_pdf(
            office.sender,
            "sign.request",
            request,
            "Other contract.pdf",
            ARCHIVE_PDF,
        )
        .await;
    office
        .remove_pdf(office.sender, "sign.request", request, twin)
        .await
        .unwrap();
    let error = office
        .remove_pdf(office.clerk, "sign.request", request, own)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Access);
    let error = office
        .remove_pdf(office.sender, "sign.request", request, own)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Validation);
    assert!(error.to_string().contains("delete this draft"), "{error}");
    office
        .remove_pdf(office.sender, "sign.request", request, other)
        .await
        .unwrap();
    // The sender could not file the signed copies in a confidential folder.
    let mut tx = office.begin(office.admin, &company).await;
    let payroll = RawVals::new()
        .set_cell("name", Cell::Str("Payroll".into()))
        .set_cell("company_id", Cell::Id(office.company))
        .set_cell("confidential", Cell::Bool(true));
    let folders = tx.env().records("documents.folder").unwrap();
    let payroll = folders.create(&mut tx, vec![payroll]).await.unwrap();
    let payroll = payroll.int().unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let hide = async |uid| {
        let mut tx = office.begin(uid, &company).await;
        let documents = tx.env().records("documents.document").unwrap();
        let moved = documents
            .browse([source.document])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("folder_id", Cell::Id(payroll)),
            )
            .await;
        tx.rollback().await.unwrap();
        moved
    };
    assert_eq!(
        hide(office.sender).await.unwrap_err().kind(),
        ErrorKind::Access
    );
    let open = "A signing request of this file is not finished";
    let error = hide(office.admin).await.unwrap_err().to_string();
    assert!(error.contains(open), "{error}");
    let set_active = async |active: bool| {
        let mut tx = office.begin(office.sender, &company).await;
        let folders = tx.env().records("documents.folder").unwrap();
        folders
            .browse([source.folder])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("active", Cell::Bool(active)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
    };
    set_active(false).await;
    office.send_and_sign(request, address).await;
    let (state, error) = office.state(request).await;
    assert_eq!(state, "sealing");
    assert_eq!(error.unwrap(), "Choose an active folder.");
    let error = hide(office.admin).await.unwrap_err().to_string();
    assert!(error.contains(open), "{error}");

    set_active(true).await;
    office
        .press(office.sender, &company, request, "action_retry_seal")
        .await
        .unwrap();
    office.run_jobs().await;
    assert_eq!(office.state(request).await, ("completed".into(), None));
    let filed = row!(
        office,
        "SELECT count(*) FROM documents_document WHERE source_version_id=$1 AND folder_id=$2",
        source.version,
        source.folder
    );
    assert_eq!(filed.get::<_, i64>(0), 2);

    // A duplicate signs the same version again, and its copies are filed at the same place.
    let copy = office
        .duplicate(office.sender, "sign.request", request)
        .await
        .unwrap();
    office.send_and_sign(copy, address).await;
    assert_eq!(office.state(copy).await, ("completed".into(), None));
    let filed = row!(
        office,
        "SELECT (SELECT count(*) FROM documents_document WHERE source_version_id=$1 AND folder_id=$2),
                (SELECT count(*) FROM documents_sign_link WHERE version_id=$1 AND document_id=$3)",
        source.version,
        source.folder,
        source.document
    );
    assert_eq!((filed.get::<_, i64>(0), filed.get::<_, i64>(1)), (4, 2));
    hide(office.admin)
        .await
        .expect("both requests are finished");
}

/// A mail server that is busy gets five attempts with growing waits, then the request says that
/// the mail failed. A reminder starts again.
pub(super) async fn a_busy_mail_server_is_asked_less_often(office: &Office<'_>) {
    let company = [office.company];
    let address = "fitri@example.invalid";
    let request = office.draft("Busy server", &[address]).await;
    let before = office.outside.mails.load(Ordering::Relaxed);
    office.outside.busy.store(true, Ordering::Relaxed);
    office
        .press(office.sender, &company, request, "action_send")
        .await
        .unwrap();
    office.run_jobs().await;
    for wait in [30.0, 60.0, 120.0, 240.0] {
        let waited = office.skip_wait("sign.deliver").await;
        assert!((wait - 10.0..=wait).contains(&waited), "{waited} of {wait}");
    }
    assert_eq!(office.outside.mails.load(Ordering::Relaxed), before + 5);
    let row = row!(
        office,
        "SELECT (SELECT array_agg(name::text ORDER BY id) FROM sign_evidence WHERE request_id=$1),
                (SELECT count(*) FROM erp_job WHERE kind='sign.deliver')",
        request
    );
    assert_eq!(
        row.get::<_, Vec<String>>(0),
        ["sent", "invited", "email_failed"]
    );
    assert_eq!(row.get::<_, i64>(1), 0);

    office.outside.busy.store(false, Ordering::Relaxed);
    office
        .press(office.sender, &company, request, "action_remind")
        .await
        .unwrap();
    office.run_jobs().await;
    assert_eq!(
        office.subjects(address),
        ["Document awaiting your signature"]
    );

    // The mail that everybody has signed fails the same way, and the sender can send it again.
    let session = office.open(address).await;
    office.outside.busy.store(true, Ordering::Relaxed);
    assert_eq!(office.submit(&session, 0, "Agreed").await, "signed");
    office.run_jobs().await;
    for _ in 1..5 {
        let client = office.db.client().await.unwrap();
        let waiting = client
            .execute(
                "UPDATE erp_job SET run_after=clock_timestamp()
                 WHERE kind='sign.deliver' AND state='ready'",
                &[],
            )
            .await
            .unwrap();
        // One mail to the recipient and one to the sender.
        assert_eq!(waiting, 2);
        drop(client);
        office.run_jobs().await;
    }
    assert_eq!(office.state(request).await, ("completed".into(), None));
    let failed = row!(
        office,
        "SELECT count(*) FROM sign_evidence WHERE request_id=$1 AND name='email_failed'",
        request
    );
    assert_eq!(failed.get::<_, i64>(0), 2);
    let ready = || {
        let subjects = office.subjects(address);
        let ready = |subject: &&String| *subject == "Your signed documents are ready";
        subjects.iter().filter(ready).count()
    };
    assert_eq!(ready(), 0);
    office.outside.busy.store(false, Ordering::Relaxed);
    office
        .press(office.sender, &company, request, "action_remind")
        .await
        .unwrap();
    office.run_jobs().await;
    assert_eq!(ready(), 1);
    // The mailed link opens the signed copies, until 90 days after the request expired.
    office
        .portal(&office.link(address), PublicAction::Preview)
        .await
        .unwrap();
    row!(
        office,
        "UPDATE sign_request SET expires_epoch=expires_epoch-105*86400 WHERE id=$1 RETURNING id",
        request
    );
    let error = office
        .press(office.sender, &company, request, "action_remind")
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Validation);
    office.run_jobs().await;
    assert_eq!(ready(), 1);
}

/// A PDF that was added by mistake can be taken out again, with its file and its fields.
pub(super) async fn a_wrong_pdf_leaves_a_draft_and_a_template(office: &Office<'_>) {
    let address = "gani@example.invalid";
    let request = office.draft("Wrong attachment", &[address]).await;
    let other = office.draft("Other request", &[address]).await;
    let kept: i64 = row!(
        office,
        "SELECT id::bigint FROM sign_document WHERE request_id=$1",
        request
    )
    .get(0);
    let wrong = office
        .add_pdf(
            office.sender,
            "sign.request",
            request,
            "Internal margin.pdf",
            ORIGINAL_PDF,
        )
        .await;
    let file: i64 = row!(
        office,
        "SELECT source_attachment_id::bigint FROM sign_document WHERE id=$1",
        wrong
    )
    .get(0);
    for (user, owner, kind) in [
        (office.sender, other, ErrorKind::Access),
        (office.clerk, request, ErrorKind::Access),
    ] {
        let error = office
            .remove_pdf(user, "sign.request", owner, wrong)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), kind);
    }
    office
        .remove_pdf(office.sender, "sign.request", request, wrong)
        .await
        .unwrap();
    let left = row!(
        office,
        "SELECT (SELECT array_agg(id::bigint) FROM sign_document WHERE request_id=$1),
                (SELECT count(*) FROM ir_attachment WHERE id=$2)",
        request,
        file
    );
    assert_eq!(left.get::<_, Vec<i64>>(0), [kept]);
    assert_eq!(left.get::<_, i64>(1), 0);
    let error = office
        .remove_pdf(office.sender, "sign.request", request, kept)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Add the right one first"));
    let second = office
        .add_pdf(
            office.sender,
            "sign.request",
            request,
            "Appendix.pdf",
            ORIGINAL_PDF,
        )
        .await;
    office
        .press(office.sender, &[office.company], request, "action_send")
        .await
        .unwrap();
    let error = office
        .remove_pdf(office.sender, "sign.request", request, second)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Validation);

    // A template changes for the requests that are made from it later.
    let mut tx = office.begin(office.admin, &[office.company]).await;
    let template = tx
        .env()
        .records("sign.template")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Standard contract".into()))
                    .set_cell("company_id", Cell::Id(office.company)),
            ],
        )
        .await
        .unwrap()
        .int()
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let contract = office
        .add_pdf(
            office.admin,
            "sign.template",
            template,
            "Contract.pdf",
            ORIGINAL_PDF,
        )
        .await;
    let old = office
        .add_pdf(
            office.admin,
            "sign.template",
            template,
            "Terms 2025.pdf",
            ORIGINAL_PDF,
        )
        .await;
    let mut tx = office.begin(office.admin, &[office.company]).await;
    let records = tx.env().records("sign.template").unwrap();
    let records = records.browse([template]).unwrap();
    let _: () = records
        .call(&mut tx, "erp_set_fields", (contract, fields(1)))
        .await
        .unwrap();
    let prepared: Cellular = records.call(&mut tx, "action_prepare", ()).await.unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let Cellular::Json(prepared) = prepared else {
        panic!("expected the request form")
    };
    office
        .remove_pdf(office.admin, "sign.template", template, old)
        .await
        .unwrap();
    let copy = office
        .duplicate(office.admin, "sign.template", template)
        .await
        .unwrap();
    let files = row!(
        office,
        "SELECT (SELECT count(*) FROM sign_document WHERE template_id=$1),
                (SELECT count(*) FROM sign_document WHERE request_id=$2),
                (SELECT array_agg(name::text) FROM sign_document
                 WHERE template_id=$3 AND jsonb_array_length(fields::jsonb)=2)",
        template,
        prepared["res_id"].as_i64().unwrap(),
        copy
    );
    assert_eq!((files.get::<_, i64>(0), files.get::<_, i64>(1)), (1, 2));
    assert_eq!(files.get::<_, Vec<String>>(2), ["Contract.pdf"]);
}

/// Duplicate gives a draft with the same files, fields and recipients, new secrets and no history.
pub(super) async fn a_request_starts_again_as_a_copy(office: &Office<'_>) {
    let company = [office.company];
    let people = ["hana@example.invalid", "indra@example.invalid"];
    let request = office.draft("Supply contract", &people).await;
    // An archive file cannot take a field, but it may go along to be read.
    office
        .add_pdf(
            office.sender,
            "sign.request",
            request,
            "Price list.pdf",
            ARCHIVE_PDF,
        )
        .await;
    office
        .press(office.sender, &company, request, "action_send")
        .await
        .unwrap();
    office.run_jobs().await;
    let session = office.open(people[0]).await;
    let decline = PublicAction::Decline {
        reason: "Wrong price on page 2".into(),
    };
    assert_eq!(
        json(office.portal(&session, decline).await.unwrap())["status"],
        "declined"
    );
    office.run_jobs().await;
    assert_eq!(
        office.subjects(SENDER).last().unwrap(),
        "Your signing request was declined"
    );
    // The sender reads the reason and the times, also for a decline from before the upgrade.
    let reason = "SELECT decline_reason FROM sign_request WHERE id=$1";
    assert_eq!(
        row!(office, reason, request).get::<_, String>(0),
        "Wrong price on page 2"
    );
    let client = office.db.client().await.unwrap();
    client
        .execute(
            "UPDATE sign_request SET decline_reason=NULL WHERE id=$1",
            &[&request],
        )
        .await
        .unwrap();
    let migration = include_str!("../../../../addons/sign/migrations/1.1/post-decline-reason.sql");
    assert_eq!(client.execute(migration, &[]).await.unwrap(), 1);
    drop(client);
    assert_eq!(
        row!(office, reason, request).get::<_, String>(0),
        "Wrong price on page 2"
    );
    let mut tx = office.begin(office.sender, &company).await;
    let declined = Office::request(&tx, request);
    let expires: i64 = row!(
        office,
        "SELECT expires_epoch FROM sign_request WHERE id=$1",
        request
    )
    .get(0);
    assert_eq!(
        declined.cell(&mut tx, "expires_at").await.unwrap(),
        Cell::DateTime(erp_sdk::DateTime::from_micros(expires * 1_000_000))
    );
    tx.rollback().await.unwrap();
    drop(tx);

    let error = office
        .duplicate(office.clerk, "sign.request", request)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Access);
    let copy = office
        .duplicate(office.sender, "sign.request", request)
        .await
        .unwrap();
    let held = row!(
        office,
        "SELECT r.state::text,
                (SELECT count(*) FROM sign_document WHERE request_id=r.id),
                (SELECT sum(jsonb_array_length(fields::jsonb))::bigint FROM sign_document
                 WHERE request_id=r.id),
                (SELECT count(*) FROM sign_recipient WHERE request_id=r.id AND state='pending'
                 AND invitation_nonce NOT IN (SELECT invitation_nonce FROM sign_recipient
                                              WHERE request_id=$2)),
                (SELECT count(*) FROM sign_evidence WHERE request_id=r.id),
                r.name::text, r.validity_days, coalesce(r.expires_epoch,0), r.company_id::bigint
         FROM sign_request r WHERE r.id=$1",
        copy,
        request
    );
    assert_eq!(contents(&held), ("draft".into(), 2, 4, 2, 0));
    assert_eq!(held.get::<_, String>(5), "Supply contract (copy)");
    assert_eq!(held.get::<_, i32>(6), 14);
    assert_eq!(held.get::<_, i64>(7), 0);
    assert_eq!(held.get::<_, i64>(8), office.company);
    assert!(
        row!(office, reason, copy)
            .get::<_, Option<String>>(0)
            .is_none()
    );

    office
        .press(office.sender, &company, copy, "action_send")
        .await
        .unwrap();
    office.run_jobs().await;
    for (index, address) in people.iter().enumerate() {
        let session = office.open(address).await;
        assert_eq!(office.submit(&session, index, "Agreed").await, "signed");
        office.run_jobs().await;
    }
    assert_eq!(office.state(copy).await, ("completed".into(), None));
    assert_eq!(office.state(request).await.0, "declined");
    office
        .duplicate(office.sender, "sign.request", copy)
        .await
        .unwrap();
}

/// When a sender leaves, an administrator hands their request to a colleague. The links that the
/// signers already have then work again.
pub(super) async fn a_colleague_takes_a_request_over(office: &Office<'_>) {
    let company = [office.company];
    let people = ["joko@example.invalid", "kiki@example.invalid"];
    let request = office.draft("Lease", &people).await;
    let draft = office.draft("Lease annex", &people).await;
    office
        .press(office.sender, &company, request, "action_send")
        .await
        .unwrap();
    office.run_jobs().await;
    let session = office.open(people[0]).await;
    assert_eq!(office.submit(&session, 0, "Agreed").await, "signed");
    office.run_jobs().await;
    let link = office.link(people[1]);

    let change = async |user: i64, request: i64, sender: i64| -> Result<()> {
        let mut tx = office.begin(user, &company).await;
        let wizards = tx.env().records("sign.sender.change")?;
        let values = RawVals::new()
            .set_cell("request_id", Cell::Id(request))
            .set_cell("sender_id", Cell::Id(sender));
        let wizard = match wizards.create(&mut tx, vec![values]).await {
            Ok(wizard) => wizard,
            Err(error) => {
                tx.rollback().await?;
                return Err(error);
            }
        };
        let done: Result<Cellular> = wizard.call(&mut tx, "action_apply", ()).await;
        match done {
            Ok(_) => tx.commit().await,
            Err(error) => {
                tx.rollback().await?;
                Err(error)
            }
        }
    };
    let employ = async |active: bool| {
        let mut tx = erp_testkit::begin_audited_fixture(office.orm, SUPERUSER_ID)
            .await
            .unwrap();
        let users = tx.env().records("res.users").unwrap();
        users
            .browse([office.sender])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("active", Cell::Bool(active)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
    };
    let error = change(office.sender, request, office.admin)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Access);
    // The administrator has the button on the request, and its dialog opens.
    let mut tx = office.begin(office.admin, &company).await;
    let record = Office::request(&tx, request);
    let shows = |form: &Value, kind: &str, name: &str| {
        let nodes = form["views"][0]["nodes"].as_array().unwrap();
        nodes.iter().any(|node| {
            node["kind"] == kind && (node["name"] == name || node["field"]["name"] == name)
        })
    };
    let form = views(&mut tx, &record, &["form"]).await;
    assert!(shows(&form, "button", "action_change_sender"));
    let action: Cellular = record
        .call(&mut tx, "action_change_sender", ())
        .await
        .unwrap();
    let Cellular::Json(action) = action else {
        panic!("expected the dialog")
    };
    let wizards = tx
        .env()
        .records(action["res_model"].as_str().unwrap())
        .unwrap();
    let dialog = views(&mut tx, &wizards, &["form"]).await;
    assert!(shows(&dialog, "field", "sender_id"));
    assert!(shows(&dialog, "button", "action_apply"));
    tx.rollback().await.unwrap();
    drop(tx);
    employ(false).await;
    assert!(
        office
            .portal(&link, PublicAction::RequestCode)
            .await
            .is_err()
    );
    let error = office
        .press(office.admin, &company, draft, "action_send")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Select Change Sender first"));
    // An archived user, and an employee whose companies do not include that of the request.
    for (refused, kind) in [
        (office.sender, ErrorKind::Validation),
        (office.outsider, ErrorKind::UserError),
    ] {
        let error = change(office.admin, request, refused).await.unwrap_err();
        assert_eq!(error.kind(), kind, "{error}");
    }
    change(office.admin, request, office.clerk).await.unwrap();

    let expiry = row!(
        office,
        "SELECT run_as_user, extract(epoch FROM run_after-clock_timestamp())::float8/86400
         FROM erp_job WHERE kind='sign.expire' AND (payload->>'request')::bigint=$1
           AND run_as_user<>$2",
        request,
        office.sender
    );
    assert_eq!(expiry.get::<_, i64>(0), office.admin);
    assert!((13.9..=14.1).contains(&expiry.get::<_, f64>(1)));
    let session = office.open(people[1]).await;
    assert_eq!(office.link(people[1]), link);
    assert_eq!(office.submit(&session, 1, "Agreed").await, "signed");
    office.run_jobs().await;
    assert_eq!(office.state(request).await, ("completed".into(), None));
    let row = row!(
        office,
        "SELECT r.sender_id::bigint,e.details::jsonb->>'actor',e.details::jsonb->>'from',e.details::jsonb->>'to'
         FROM sign_request r JOIN sign_evidence e ON e.request_id=r.id AND e.name='sender_changed'
         WHERE r.id=$1",
        request
    );
    assert_eq!(row.get::<_, i64>(0), office.clerk);
    assert_eq!(
        office.subjects("signing.clerk@example.invalid"),
        ["Your signing request is completed"]
    );
    assert_eq!(
        [1, 2, 3].map(|column| row.get::<_, String>(column)),
        [office.admin, office.sender, office.clerk].map(|id| id.to_string())
    );
    employ(true).await;
}
