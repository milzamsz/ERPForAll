# Documents and Sign

Install `documents` for the file workspace and `sign` for electronic signature requests. Both have client code: build the web client with `--addons all`, which includes it with that of every other addon.

```sh
erp module install -d example documents sign --addons-path /srv/erp/addons
ERP_UI_COMPILER=/srv/erp/bin/erp-ui-compile node web/scripts/build-human-ui.mjs --addons all
erp db publish-grants --config /srv/erp/private/server.toml
```

## Documents

Open **Documents → Workspace**. Create or open a folder and upload files. Selecting a filename opens its versions. Preview, download, replace, restore and share act on the selected file or version. Restoring an older version appends it to the history. Share links from the workspace last 24 hours. **Revoke links** ends every open link of that version, also those of colleagues, for a user who may change the file; a reader ends only their own. On a file request, its creator and Documents managers end every link. For a private folder, open **Manage readers** and enter the login of a Documents user in the same company to grant or revoke access. To collect a file, select **File requests → Request a file** in the destination folder. The request starts with its creator. **Assign request** routes it to another Documents user who can submit there. With messaging installed, that user gets a to-do due on the deadline, or on the same day when the request has none. It moves with the deadline and disappears when the file arrives or the request is cancelled. An external upload link accepts one submission. A private or confidential folder cannot issue an external download or intake link.

Search by filename immediately after upload. For search within scans, select **Extract text** on the version and then search **Extracted text** after the job completes. **Extract layout** uses the structured OCR model. The worker checks for an existing PDF text layer before invoking OCR. Merge multiple selected PDFs, split into individual pages, or rotate a page selection. Derived files record their source.

When a file is in the wrong shared folder, open its record and choose a confidential folder of the same company. This needs access to that folder, and the file cannot go back to a shared folder. Finish, cancel or delete an open signing request of the file first, because its sender files the signed copies beside it. Copies made from the file before, such as merged, split or signed PDFs, stay where they are; move them too. A Documents manager can also remove a file for good with **Actions → Delete** on its record. The versions, stored files, extracted texts and links go with it. Delete the copies made from it first. A merged PDF counts as a copy of its first file only, so look for it yourself when you delete one of the others. A file that is linked to a business record can be deleted only by a manager who may change that record. A file with a released version or a signing request is evidence and can only be archived. While the release of a file is under review, no file of that company can be deleted, because the review does not name its file. Such a review ends within a day; after a denial the file can be deleted.

A Documents manager can tag the files uploaded to a folder, or move them to another folder, under **Upload Rules**. The destination must be active, not private, and have the same confidentiality as the folder of the rule. A folder that a rule still fills cannot be archived. Switch a rule off to stop it; the filter **Switched off** finds it again.

Documents installs optional Sales, Purchase, Accounting, Project and HR extensions alongside the associated business addons. A linked document uses its folder permissions and the source record's visibility. Employee files require confidential folders. The optional `documents_approvals` addon supplies a manager review policy for the release of an exact version. Install it explicitly to enable reviewed releases. With `documents_sign`, open **Version details → Request signatures** on a PDF to start a request that retains that exact version. You can add other PDFs to the request, but this one stays in it. To sign another document instead, delete the draft and start from the right document. The request belongs to the company of the document. Completion archives signed copies and the evidence file.

## Sign

Create and save a signing request, then open **Prepare PDF and Recipients**. Add PDFs, add the recipients and assign a role and order to each. Roles match a recipient to their fields. Click the PDF to place a field. Use the arrow keys to adjust its position and Shift with an arrow to resize. **Remove PDF** takes a wrong file and its fields out of a draft or a template; add the right file first when it is the only one. The template editor also supports pasting spreadsheet rows for up to 25 independent requests.

A PDF must stay the same after it is signed. Adding a PDF is therefore refused, with the reason, when the file is password protected, has fillable form fields or a signature, contains scripts, actions, other files, layers, comments or notes. Links to web pages and to other pages are fine. A file in an archive format (PDF/A) cannot take fields: it may only go along, without fields, after the PDF that people sign. For any other file, print it to a new PDF and add that one. Text is written over several lines when it is longer than its field; a text that still does not fit is refused before the recipient's signature is stored, so place long answers in a larger field.

When a request is completed, declined or expired, its sender gets an email at the address of their user. A declined request shows the reason that the recipient wrote, and a sent one shows when it expires. The **Evidence** tab of a request shows for every mail whether the mail server accepted it. A mail server that is busy gets five attempts within about eight minutes. After **email_failed**, check the address and the outgoing mail server and select **Send Reminders**. On a completed request it mails every signer the link to the signed copies again; these links work until 90 days after the request would have expired.

The links and downloads of a request work with the rights of its sender. They stop when that user is archived, for example after a departure. An administrator opens the request, selects **Change Sender** and chooses an active colleague who may work in the same company. The same links then work again, and the change is kept as evidence. When an invitation was still waiting, select **Send Reminders** too. A new sender who also needs the signed copies in Documents must be able to edit the source document.

A recipient opens their invitation, requests an email verification code, reviews their documents and submits consent. The organization seal applies after the required recipients have signed. When sealing or filing the signed copies fails, the request stays in **Sealing** and shows the reason. A signing service that does not answer is asked again for about half an hour. Correct the cause and select **Retry Seal**; the sender or an administrator can do this without new signatures. When the PDF itself is the cause, select **Cancel Request** and send a corrected request. **Duplicate** makes a new draft with the same files, fields and recipients from any request, for example to correct an address after a cancelled, declined or expired one. Evidence records identify the recipients, source file, sealed file and certificate. The email verification and organization certificate establish different identities.

## Deployment

The service needs its normal attachment store and a functioning job runner. Sign additionally needs an outgoing mail server configured for the sending company, an organization certificate with its key, and an HTTPS RFC 3161 timestamp authority. Each serving node must use the same protected invitation key and have access to the active certificate profiles. Retain old profiles and credentials while requests referencing them are outstanding.

Add these entries to `server.toml` and restart the service. The document worker is optional for ordinary file operations. Build instructions, model directories and hardware settings are in the [document worker guide](../integrations/documents-worker/README.md).

```toml
documents_worker = "/srv/erp/bin/erp-documents-worker"
documents_worker_timeout_secs = 180

[sign]
worker = "/srv/erp/bin/erp"
profiles = "sign-profiles.json"
invitation_key_file = "sign-invitation-key"
```

Generate a distinct invitation key as 32 cryptographically random bytes encoded as unpadded base64url. Store the file with mode 0600. Configure a signer and trust roots for each participating company. Profile paths resolve relative to the profile file. This PKCS#12 profile keeps the bundle and password in separate files.

```json
{
  "profiles": [{
    "company": 1, "id": "office-2026", "active": true,
    "certificate": "organization.pem", "signer_roots": "signer-roots.pem",
    "credential": {"kind": "pkcs12", "bundle": "organization.p12", "password_file": "bundle-password"},
    "tsa_url": "https://tsa.example.org/timestamp", "tsa_roots": "tsa-roots.pem"
  }]
}
```

For a token or HSM, set the credential's `kind` to `pkcs11` and supply `module` (the provider library), `token_serial`, `key_id` (hexadecimal CKA_ID) and `pin_file`. Keep PIN and PKCS#12 password files mode 0600. Mount private credentials only on authorized signing nodes. Configure the actual timestamp provider and its trust chain before sending requests.

Enable the document and signature job kinds on the hosting runner. For installations using application nodes for jobs, set the top-level `jobs_run_in_app = true` and include `documents.process`, `sign.deliver`, `sign.expire` and `sign.finalize` in an existing allowlist. The document adapter runs one model process at a time per node with a default process deadline of 180 seconds. For larger scans or the structured model, set `documents_worker_timeout_secs` between 1 and 3600 according to the available hardware. Set the database job parameters `jobs.run_budget_secs` and `jobs.job_deadline_secs` high enough for the worker and for saving the result.

Public URLs use `/erp/shared-file` and `/erp/sign`. Their link secrets travel in the URL fragment and are submitted through an authorization header from the recipient page. The public endpoints accept GET for the page and its script, and POST for messages or a bounded upload.
