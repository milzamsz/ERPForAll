# Surveys

[ERPForAll](https://erfora.org/) · [Sales and marketing addons](../README.md#sales-and-marketing)

Collect responses through a link, review answers by company and optionally grade a questionnaire.
Respondents need a browser with JavaScript enabled. They can answer without an ERPForAll account.

## Set up access

1. Install **Surveys** from Apps. It depends on `base`, `web` and `mail`. Set `server.public_origin`
   to the public HTTPS origin. Local development also accepts HTTP on loopback. Configure outgoing
   mail if you plan to send invitations by email.
2. In **Settings → Users**, assign **Survey Manager** to staff who may edit questionnaires, issue
   invitations and read responses, including uploaded files. System administrators already have
   this role. Switch to the survey's company before issuing links.

## Create and share a survey

1. In **Surveys → Surveys**, enter a title and choose the company. Choose **Reusable public link**
   for repeated submissions or **One response per invitation** for a link that closes after the
   first successful submission. Save the survey. Its company is fixed after creation.
2. Use **Manage questions** to add questions in sequence and mark required ones. For single
   and multiple choice, add the available options. For a matrix, mark each row label as
   **Matrix row** and leave that box clear for the columns. Respondents select one column
   per answered row. A required matrix needs an answer in every row.
3. Keep the survey active. **Create link** shows a new link once. Copy it before closing the
   dialog. **Invite by email** queues a new link for one address. Both actions use the survey's
   access mode. For individual invitations, issue a separate link for each person.
4. Open **Surveys → Invitations** and choose **Revoke link** to disable a link. Before the
   first response, revoke all outstanding links to edit the questionnaire. Once a response
   exists, archive the survey to stop collection and duplicate it for revisions. The copy has the
   questions, options and correct answers, without the links and responses.

Anyone with a valid link can submit a response. Managers can trace an emailed invitation to its
recipient from the response. The respondent could be someone else if the recipient forwarded
the link. The invitation stores a token digest. The outgoing email contains the link, and the
chatter shows only a queue receipt.

## Answers, scores and certificates

- Submit at least one answer. Text answers allow up to 8,192 UTF-8 bytes. Number questions
  accept decimals. Each file question accepts one PDF, PNG or JPEG. All files together may
  total **512 KiB** before base64 encoding. Filenames need a nonblank stem and a matching
  extension, at most 255 UTF-8 bytes, with no path separators or control characters.
- Enable **Score answers** and mark **Correct answer** on at least one single or multiple
  choice question. Each question with an answer key is worth one point. Multiple choice requires
  the exact set of correct options. Skipping an optional scored question earns zero. The exact
  percentage must meet or exceed the **Pass mark (%)** from 0 to 100. Display rounding does
  not affect the result.
- **Issue a certificate on passing** gives each passing response a unique reference code.
  The respondent sees it on completion. Managers can look up the code in **Responses**.
- On the survey, **Responses** lists completed submissions and **Answers** shows one line per
  answered question. **Option counts** shows how many responses selected each option. Selecting the
  same matrix column in several rows counts once for that response.

## Extend completion

The browser removes the token from the URL fragment and uses a bearer header for `preview`
and `submit` at `POST /erp/survey/action`. The JSON body limit is 1 MiB. The server rechecks the
link and the issuer's access in the survey's company. The public page exposes no answer keys.

Declare a dependency on `survey` and extend `erp_addon_survey::Input` (`survey.input`). Override
`_survey_completed`, call `sup.call(tx, this.as_records(), ()).await?` and read `line_ids` to
create records in your addon. The hook runs as the issuer with ordinary access rights, after
the service saves the response and its lines and consumes a single-use invitation. Propagate
errors so the transaction rolls back those changes and your writes together. Keep external
side effects out of the hook.

See the [test consumer](../../crates/erp-suite-survey/tests/responses.rs) for a working override.
With the [development prerequisites](../../docs/development.md) installed, run the focused
checks from the repository root.

```sh
cargo test -p erp-suite-survey --test responses
cargo test -p erp-server --lib survey_action_accepts_encoded_files_with_a_bounded_json_body
eval "$(scripts/web-toolchain.sh env)"
node web/scripts/browser-public-document-portals.mjs
```

Set `CHROME_BIN` to a local Chrome executable if Playwright's Chromium is unavailable.
