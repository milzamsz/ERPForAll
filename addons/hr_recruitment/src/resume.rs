// SPDX-License-Identifier: MIT OR Apache-2.0
//! Application intake accepts a bounded PDF for the newly created candidate only.
use super::{applicant::Applicant, *};

#[erp_sdk::__private::linkme::distributed_slice(erp_sdk::attachments::PRIVATE_FIELDS)]
#[linkme(crate = erp_sdk::__private::linkme)]
static PRIVATE_CV: (&str, &str) = ("hr.applicant", "cv_attachment_id");

// Interviewers read the applications assigned to them. What HR writes, plans and attaches there
// is for the people who may change the application.
#[erp_sdk::__private::linkme::distributed_slice(erp_sdk::attachments::PRIVATE_FILES)]
#[linkme(crate = erp_sdk::__private::linkme)]
static PRIVATE_APPLICATION_FILES: &str = "hr.applicant";

erp_sdk::rule_operator!(
    /// The message is on an application that the user may change.
    APPLICANT_MESSAGE_ACCESS = "applicant_message_access" {
        addon: "hr_recruitment",
        model: "mail.message",
        field: "res_id",
        inherits: "hr.applicant",
        operations: [Write],
    }
);
erp_sdk::rule_operator!(
    /// The activity is on an application that the user may change.
    APPLICANT_ACTIVITY_ACCESS = "applicant_activity_access" {
        addon: "hr_recruitment",
        model: "mail.activity",
        field: "res_id",
        inherits: "hr.applicant",
        operations: [Write],
    }
);

const MAX_CV_BYTES: usize = 1024 * 1024;

pub(super) fn take_upload(vals: &mut RawVals) -> Result<Option<Blob>> {
    match vals.remove("cv") {
        None | Some(Cell::Null) => Ok(None),
        Some(Cell::Bytes(blob)) => {
            let bytes = blob.as_bytes();
            if bytes.len() > MAX_CV_BYTES
                || !bytes.starts_with(b"%PDF-")
                || !bytes.trim_ascii_end().ends_with(b"%%EOF")
            {
                return Err(Error::validation("Submit a PDF CV of at most 1 MiB."));
            }
            Ok(Some(blob))
        }
        _ => Err(Error::validation("Submit the CV as a binary PDF.")),
    }
}

pub(super) async fn attach(
    tx: &mut Transaction,
    created: &Records,
    uploads: Vec<(usize, Blob)>,
) -> Result<()> {
    for (index, bytes) in uploads {
        let id = created
            .rec_ids()
            .get(index)
            .ok_or_else(|| Error::invariant("The new application is missing."))?;
        // The original caller already created this exact row under its company and job policy.
        // Only the server-selected parent, field and file name reach the attachment service.
        let parent = created.browse([id.get()])?.sudo(true);
        let attachment = erp_sdk::attachments::store_field(
            tx,
            &parent,
            "cv_attachment_id",
            "CV.pdf",
            bytes.as_bytes().to_vec(),
        )
        .await?;
        parent
            .write_base(
                tx,
                RawVals::new().set_cell("cv_attachment_id", Cell::Id(attachment)),
            )
            .await?;
    }
    Ok(())
}

#[methods(Applicant, addon = "hr_recruitment")]
impl Applicant {
    #[method]
    #[rpc(effect=read)]
    async fn action_download_cv(
        this: &RecordSet<Applicant>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        require_hr(tx, this.env()).await?;
        let applicant = this.ensure_one()?.as_records();
        applicant.check_access(tx, Operation::Read).await?;
        let Cell::Id(id) = applicant.cell(tx, "cv_attachment_id").await? else {
            return Err(Error::user("This application has no submitted CV."));
        };
        Ok(Value::Map(Arc::new(
            [
                ("type".to_owned(), Value::str("ir.actions.act_url")),
                (
                    "url".to_owned(),
                    Value::str(format!("/erp/content/{id}?download=true")),
                ),
                ("target".to_owned(), Value::str("download")),
            ]
            .into_iter()
            .collect(),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_input_accepts_one_bounded_pdf_without_retaining_the_bytes() {
        let mut vals = RawVals::new().set_cell(
            "cv",
            Cell::Bytes(Blob::from(b"%PDF-1.7\nfixture\n%%EOF\r\n".to_vec())),
        );
        assert!(matches!(take_upload(&mut vals), Ok(Some(_))));
        assert!(!vals.contains("cv"));
        for bytes in [
            b"<html>not a PDF</html>".to_vec(),
            b"%PDF-1.7\nunfinished".to_vec(),
            vec![0; MAX_CV_BYTES + 1],
        ] {
            assert!(
                take_upload(&mut RawVals::new().set_cell("cv", Cell::Bytes(Blob::from(bytes))))
                    .is_err()
            );
        }
    }
}
