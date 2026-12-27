# Email marketing

Install Email Marketing and configure the company's outbound SMTP relay and the server's public HTTPS origin. Let the relay sign outgoing email with DKIM for the sender's domain, including the `List-Unsubscribe` and `List-Unsubscribe-Post` headers. Large mailbox providers require this from senders of many messages. Give campaign operators the **Email Marketing** role. **Read Campaign Performance** lets a reporting user read daily campaign totals in their allowed companies. Contacts, email addresses and individual delivery events require the campaign operator role.

## Prepare and send a campaign

1. Create a mailing list in the sender's company. Add contacts who have consented to receive the mailing, or enable **Accept website subscriptions** to collect opt-ins. An address can subscribe to multiple lists. **Blocked Addresses** suppresses that address across the entire company.
2. In **Templates**, give the template a unique code beginning with `mailing.`. Use `{name}` for the recipient name. Add `{link}` where the campaign's tracked link should appear. Enter the destination once in **Link Tracker**. A short URL resolves to the saved HTTP or HTTPS address. Parameters that other services append to a short URL are ignored. UTM labels typed in the destination address or set under **Attribution** on the link take precedence over the campaign's labels. A label on the link replaces the one in the address.
3. In **Campaigns**, select the list, template and optional audience tag. A tag matches contacts on that list exactly. A template with `{link}` needs an active tracked link. Set the date and time to send later, or leave it empty to queue the campaign immediately. **Queue Campaign** freezes the template and the audience criteria. The campaign stays in draft while the company has no working mail relay, or when an immediate campaign would reach no subscribed contact. A campaign for a later date reads its audience when it starts. If nobody matches at that moment, it ends as **Queued** with an empty **Recipients** page. Duplicate it to correct the audience. The job checks consent and the company blacklist while selecting recipients and again before reserving each delivery for SMTP. Once the relay has accepted a message it cannot be recalled.

## Stop, correct or repeat a campaign

- **Cancel Campaign** stops a scheduled campaign, also one that a colleague queued. It returns to draft if no recipient was queued yet, so you can correct it and queue it again. Otherwise it ends as **Cancelled** and emails that still wait are not sent.
- **Sending stopped** means that the job ended before it reached every recipient. Select **Resume Sending** to continue with the remaining recipients. Nobody receives a campaign twice. If it stops again, ask an administrator to check the background job.
- **Failed deliveries** counts the emails that were not sent. **Recipients** shows the delivery status and the problem for each contact. Correct the cause, then select **Retry Failed**. Ask an administrator about a delivery with an uncertain outcome.
- **Duplicate** creates a new draft with the same list, template and link, without the date. A queued or cancelled campaign cannot be queued again.

## Compare campaigns by day

Open **Email Marketing → Performance**. Use List for the source records, Pivot for totals, or Graph to compare trends. With `web_grid` installed, `mass_mailing_grid` adds **Period Grid**. Filter to one company and campaign, then compare the four read-only metrics across days. The [workspace guide](workspace.md#compare-periods) covers setup and permissions.

**Performance** counts each recipient's first send, tracked open, click and unsubscribe for that campaign on the company's calendar day of the event. Sent means the relay accepted the email. An open records a request for the image in the HTML version. Image blocking, mail proxies and link scanners affect open and click counts. Individual recipient records also retain cumulative open and click counts. Every delivery includes a recipient-specific opt-out link. The recipient confirms the withdrawal for that list. The email also names this link in its unsubscribe headers, so many mail programs show their own unsubscribe button, which records the withdrawal at once. The link of an older email also withdraws a consent that was renewed later. Merely opening the confirmation page leaves consent intact.

## Subscribe through a website

Bind the website backend to `mailing.list/subscribe` using a dedicated integration account in the **Website Mailing List Intake** role and the list's company. Accept a visitor's affirmative consent on the website and forward only the selected list, name, address and consent decision. For an opted-in list with ID 42, the signed JSON-2 request body can be:

```json
{"ids":[42],"name":"Contoh","email_address":"reader@erpforall.example.id","consent":true}
```

Post this body to `/erp/callback/<binding>` from the website backend using the configured signing secret, unique event ID and timestamp. Keep credentials on the backend. Repeated opt-ins are idempotent. An address that is already on the list but was never asked becomes subscribed. A prior withdrawal stays in effect when the same public form is submitted again. An operator can record fresh consent from the contact. The [signed callback setup](deployment.md#signed-provider-callbacks) describes the headers and configuration.
