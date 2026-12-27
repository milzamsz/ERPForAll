# Point of Sale

[ERPForAll](https://erfora.org/) · [Retail addons](../README.md#retail-and-customer-service)

Choose **Retail** in [Guided setup](../../docs/install.md#choose-your-starting-applications) or install `point_of_sale` for register operations, Promotion Manager and Membership. Choose **Food & beverage** or add `pos_restaurant` for table service. Configure the register, payment methods and shifts before taking payments.

**Point of Sale → Dashboard** shows active registers in the selected company. Each card shows the shift and cashier visible to the current user, sales and refunds for the business day by currency, and the last closing variance. Select a figure to see its receipts or closing shift. An idle register shows its next scheduled shift or its last closed shift when available.

Use **Terminal** to open or resume a shift and take payments. The cart highlights the last scan. Use the quantity controls to adjust the order and expand **Customer** or **Promo code** when needed. On a phone, **POS menu** opens register actions. In both the retail and restaurant terminals, **Switch register** selects another register in the current company. **Back to dashboard** returns to the register cards. Managers maintain register settings under **Configuration → Registers**.

## Run a tablet register

Open **Terminal** or **Restaurant** over HTTPS. Select **Install POS App** when the browser offers installation. Open that shortcut and choose the company, register and shift. The shortcut stores the action address only. The terminal hides the office navigation during service. **Fullscreen** requests the rest of the screen. On supported devices the terminal requests a screen wake lock while a dedicated or fullscreen window is visible. Battery settings can suspend it.

Search the full catalogue by name or barcode. The grid prices and renders up to 48 matches at a time. Use the arrows above the tiles to page through results. A new search returns to the first page. A quantity badge identifies items already in the basket.

### Set up thermal printing

Use the optional [Report Designer](../report_designer/README.md#design-a-pos-receipt) to publish company-specific headers and footers for 58 mm and 80 mm browser receipts. Reopen the terminal after publication.

1. Enable the printer in the tablet's system print settings. For an iMin device check the [manufacturer's printing guide](https://oss-sg.imin.sg/docs/en/Printer.html) for the model and Android version. Install the compatible print service if required.
2. In the retail terminal open **Devices**. Choose **58 mm** or **80 mm** and select **Test Print**. Match the manufacturer's paper setting in the print dialog, disable headers and footers, and check the last line on paper. The width preference is local to this browser, company and register.
3. In **Restaurant**, use the width control on the floor plan before sending the first kitchen ticket. Browser printing uses the system dialog for tickets and receipts. A configured device bridge can route kitchen jobs by station.
4. Check the paper before using **Reprint**. The system dialog can be cancelled after handoff. A reprint is marked as a duplicate and leaves the drawer closed. A failure before handoff allows retrying the original.

Installation does not make a shared restaurant check available offline. Check the queue and complete pending sales before clearing browser storage. The queue, refused receipts with the reason they were closed, and refunds without an answer live only on that device.

## Set up a register

1. Select the company, assortment, company-currency pricelist, outgoing and incoming stock operations. Set a common store code for terminals that share promotions. The register sells from the source location of its outgoing operation and from the bins below it: what lies in the location itself first, then the oldest stock in the bins. Goods that no bin holds are taken from the location itself, or refused when it does not allow negative stock.
2. Select a sales journal for customer invoices, a general journal for closing, revenue, cash, transfer and variance accounts. Set the cash variance tolerance. Add named payment methods and their posting accounts. Cash methods use the register's cash account and follow it when you change it. Voucher tenders use the membership finance profile's clearing account.
3. Configure promotion campaigns and their offers. Use **Promotions → Simulate a Basket** to inspect discounts, gifts and exclusions for a particular basket, store, date and combination of tenders.
4. To accept members, select a program, its operating company, participating companies and program currency. Configure each company's membership finance profile before processing settlements.
5. Schedule a shift, assign its cashier and opening float, then open it with the cash counted in the drawer. Cash movements require a reason. At close, enter the physical count. A manager must explain a discrepancy that exceeds tolerance.

When demo data is enabled, the two example IDR registers are in Jakarta and Bandung. The demo member earns 10 points on a Rp100,000 sale in Jakarta. In Bandung the member exchanges 5 points for a Rp500 voucher and spends it with Rp49,500 cash on a Rp50,000 purchase. The two closed shifts and their settlement documents can be inspected alongside two scheduled shifts for practice. The Jakarta campaign has an optional `DEMO10` promotion code. All menus use the native ERP back office.

### Optional cash rounding

Registers start with no cash rounding rule. To accept coins in fixed increments, enable **Configure Cash Rounding Rules** on the company. Under **Accounting → Configuration → Cash Roundings**, choose **Add a rounding line**, a positive multiple of the currency increment, and active profit (income) and loss (expense) accounts for that company. Choose nearest with ties up, up, or down. A manager with accounting read access can select this rule on the register while the shift is closed.

For example, a receipt of Rp13,702.95 rounded to the nearest Rp100 costs Rp13,700 in cash. The receipt shows a rounding adjustment of −Rp2.95 and change of Rp300 from Rp14,000. The shift closes with Rp13,700 in the drawer and a Rp2.95 expense. Sales, tax, membership rewards and the invoice keep the original amounts. The closing entry settles any invoice receivable in full. Cash variance remains reserved for a difference between the counted and expected cash.

- Only a fully cash payment rounds. Each tender on it must fit the step. A bank, voucher or mixed payment keeps the original total. A positive sale that would round to zero is refused.
- A restaurant rounds once on the final receipt. Guest bills show their share of the original food and tax total.
- Return a cash-rounded sale in cash. The register uses the original rule even after a change. Partial returns round the cumulative amount returned and pay the difference from earlier returns. The final return can have no cash left to refund.
- Upgrade the browser client before selecting a rule. Earlier catalogs and receipts retain their existing totals. A downloaded catalog fixes its own step, direction and posting accounts for later replay.

## Choose a shift

1. Open **Terminal** in the intended company. Use **Switch register** to change registers. Times follow the user's configured time zone.
2. If the register has several scheduled shifts, use **Choose a shift**. Check the dates, cashier, shift name and opening cash. One eligible scheduled shift is preselected.
3. Count the drawer and enter it as **Counted cash**, then select **Open Shift** while connected. **Expected in drawer** is the last count of the register, or the scheduled float when it has none yet. When your count differs, enter the reason. ERP keeps the difference and the reason on the shift and does not post them. If you already have a shift open, choose **Resume Shift**. If the register is occupied or no shift is assigned to you, ask the manager to check the schedule. A manager removes a shift scheduled by mistake with **Cancel shift** on its form.
4. At closing, enter the counted cash. A Retail Manager sees the expected cash and the variance while entering the count. A cashier counts without them and asks a manager when the difference is above the tolerance. Afterwards inspect the variance on **Dashboard**. [Example closing screen](../../docs/showcase/current/pos-close.jpg).

## Review late receipts

When a register sends an offline sale after its shift closes, the receipt stays under **Late Receipts**. It affects neither stock nor sales until a Retail Manager reconciles it to an open shift on the original register.

To use the shared inbox, enable **Late point-of-sale receipts** for the company in Settings. Assign a Retail Manager other than the submitter. New late receipts then appear in **My approvals**. Approving there uses the same open shift offered by **Accept late receipt**. If no shift is open or the original quote cannot be reproduced, the review remains pending.

Declining preserves the receipt and its evidence. The original cashier or a manager can use **Resubmit for review** after investigating. **Approval history** shows the decisions. Retrying a settled receipt returns the original result.

## JSON-2 v1

When cash rounding is configured, catalogs and quotes include `cash_rule` with decimal-string `step` and `method` (`HALF-UP`, `UP` or `DOWN`). Replace this property on every catalog delta, removing it when absent. A quote with cash tenders includes `cash_rounding`. Add it to `total` for the cash due. Submit the unchanged `expected_total` and the quoted adjustment in `expected_cash_rounding` to detect a pricing change. On a printed receipt, add the signed `cash_rounding` to `signed_total`. Absent adjustments count as zero.

Use the existing authenticated `POST /json/2/{model}/{method}` route with the caller's selected company. Record methods take `ids: [id]`. Use the framework's UUID `Idempotency-Key` header for a retried write. In addition, each register receipt has a stable business key scoped to its originating shift.

| Model | Method | Inputs |
| --- | --- | --- |
| `pos.session` | `open_v1` | Scheduled shift ID, decimal string `counted` and `reason`. The reason may be empty when the count equals the shift's `expected_opening` |
| `pos.session` | `action_open` | Scheduled shift ID. Opens with the scheduled float and is refused when the register's last count was different. Use `open_v1` then |
| `pos.session` | `catalog_v1` | Open shift ID. Returns a catalog ID, products and quantity tiers, tax definitions, available tenders and offline promotion definitions |
| `pos.session` | `catalog_changes_v1` | `previous_id` from the same shift. Replace changed products by ID, remove `removed_product_ids`, and replace `gift_products`, promotion definitions and payment methods. Gift-only products can be awarded by a promotion. The returned catalog ID identifies the new pricing basis |
| `pos.session` | `quote_v1`, `submit_v1` | `payload` containing a JSON-encoded cart. A quote accepts empty payments. Submission requires sufficient valid tender |
| `pos.order` | `receipt_v1` | Receipt ID. Reads the stored items, allocations, totals and tenders for reprinting |
| `pos.order` | `create_invoice_v1` | `partner_id`. Issues the customer invoice of a receipt that was paid without one, while its shift is open and before any item is returned. The receipt form offers it as **Create invoice** |
| `pos.order` | `refund_v1` | Customer Service Returns or Retail Manager. `payload` containing a return against this receipt |
| `pos.order` | `accept_late_v1` | Manager. `session_id` of an open shift on the original register |
| `pos.session` | `cash_movement_v1`, `close_v1` | Signed decimal string `delta` and `reason` for a movement, or decimal string `counted` and `note` for closing |

Example cart, shown before encoding it as the `payload` string. IDs are examples. Obtain product and method IDs from the register.

```json
{
  "key": "terminal-02-00087",
  "lines": [{"key": "item-1", "product_id": 14, "qty": "2"}],
  "payments": [{"method_id": 3, "amount": "100000"}],
  "expected_total": "100000"
}
```

Use decimal strings for quantities and amounts. A cart accepts up to 256 lines and 16 tenders in a 256 KiB payload. Optional fields are `partner_id`, `member_id` (card ID), `code`, `invoice` and `catalog_id`. Request an invoice with an identified customer. Store the accepted order ID, receipt number, state, total and cash change. Repeating an identical cart with the same key returns its receipt. Reusing the key with different content raises a conflict.

For an offline sale retain its catalog ID and original `expected_total`. The server replays the stored price tiers, taxes and offline offers. Shared-quota promotions and voucher spending need a live connection. A sale arriving after close returns `review`; a supervisor accepts it into another open shift before stock, member points and settlement take effect.

Customer Service can look up receipts in the selected company and process refunds through an open shift assigned to them. A Retail Manager can process a refund through another open shift in the company. The goods then enter the stock of the store that takes them back, at the cost of the original sale. A refund payload contains `key`, `session_id`, `reason`, `lines` of `{line_id, qty}`, and `payments`. Specify explicit tenders, or send an empty payments array and either `refund_method_id` (exact automatic cash/bank reimbursement) or `issue_voucher: true`. Voucher restoration references the original voucher. Receipt line IDs are available from `pos.order.line_ids`. Partial returns of a receipt without an invoice add up exactly to what the customer paid, also per tax. A return of an invoiced receipt takes the amounts of its credit note, which calculates the tax of the returned quantity again. A requested invoice or credit note must reproduce the recorded tax allocations. When the discounted price of one item needs more decimals than an invoice keeps, the invoice line has quantity 1 with the amount of the whole line, and its description names the quantity sold. An item with a tax per unit cannot be invoiced that way, so the quote refuses the invoice.

The entry that closes a shift books the tax of receipts without an invoice with one item for each tax and account. The items name their tax, so the tax report includes them. A tax lock date therefore moves the closing entry to the first open day.

A shift may run over midnight. Closing then posts one entry for each business day: receipts on their own date, cash movements on the day they were recorded and the cash difference on the day of closing. **Closing Journal Entry** is the last one, and **Entries of earlier days** lists the others. A late receipt is posted on its own date as well.

## Product bundles in the web register

Publish a configured bundle variant in the register assortment. The cashier can scan the parent barcode or choose its tile, select an option for each slot and check the price before adding the bundle. The receipt shows the package price once and lists what it contains. A prepacked SKU consumes assembled inventory. A pick-on-sale bundle consumes its selected components and records their tax, discount and returnable value separately.

Web terminals download `pos.session/catalog_v2(previous_id)`. Each option includes the price breaks, taxes and stock information issued for that shift. A cart line carries the parent variant, quantity and `bundle: {version: 1, slots: [{slot_id, product_id}]}`. Send only the selection. ERP derives all prices, postings and return rules. Clients using the version 1 catalog continue to receive ordinary merchandise.

Offline cash sales use the original catalog ID and expected total on replay. The available quantity in that catalog is a snapshot. On fulfilment ERP checks the settled stock balances while holding the affected stock rows locked and rejects a shortage. The register refuses tracked components that require lot or serial input. Refunds use the original receipt allocation and enforce its whole-package or component return policy.

## Desktop middleware and register events (1.1)

For the store service, desktop command queue, device bridge and pilot acceptance criteria, see the [store middleware plan](https://github.com/IndoERP/erpforall-pos-middleware/blob/main/docs/middleware-plan.md).

A desktop middleware can submit the same cashier commands and retrieve their results over JSON-2. Preserve the cashier identity, register, shift, original payload, receipt business key and request UUID across retries. Use separate credentials for reading events. An integration reader subscribes in two steps: give a dedicated user **Register Event Reader**, then add that user under **Registers → Middleware event readers** on each permitted register. Grant access to the relevant company and restrict the user's read-only RPC key to model `pos.config`, method `events_v1`. Store credentials on the middleware host. The role grants read access to assigned registers and their events. It has no POS command grants. A cashier using the web client can read events for their own shifts, and a Retail Manager can read them within the companies they can access.

Call `POST /json/2/pos.config/events_v1` with `Authorization: Bearer …`, `X-ERP-Database`, and JSON such as `{"ids":[7],"context":{"allowed_company_ids":[2]},"after":0,"limit":50}`. Read calls omit the idempotency header. The response shape is illustrated in the [Neon communication guide](https://github.com/IndoERP/erpforall-pos-desktop/blob/main/docs/pos-web-neon-plan.md#5-desain-komunikasi-kegagalan-jaringan-dan-pemulihan).

| Event type | Resource | When it becomes visible |
| --- | --- | --- |
| `shift.opened` / `shift.closed` | `pos.session` | Opening or closing has committed, including any closing journal. |
| `cash.moved` | `pos.cash.event` | An explicit cash-in or cash-out has committed. |
| `receipt.review_required` | `pos.order` | An offline receipt reached a closed shift and is waiting for review. |
| `receipt.paid` | `pos.order` | The sale settled, including acceptance into an open shift after review. The event's session identifies the settling shift. |
| `receipt.refunded` | `pos.order` | The refund settled. Its resource identifies the return receipt. |

The feed starts with operations committed after installation or upgrade. It keeps its journal in the ERP database. Each register serializes the allocation of positions within the business transaction. Replaying a previously accepted receipt returns the existing result. A page has 1–100 requested items, an exclusive numeric cursor (`after=0` starts the stream), `has_more`, and a `next_cursor` that equals the input on an empty page. Read access can create visible gaps. Scope each checkpoint to this database incarnation, reader, company and register. Timestamps are Unix milliseconds for display. Order by sequence. Fetch additional business details through authorized reads. Existing kitchen tickets and catalog changes have their own APIs.

### Provision the cashier credential for a branch

A signed-in system administrator with the POS Manager role can issue a user RPC key to the cashier assigned to a scheduled or open shift. Select the register company and every company assigned to that cashier. Use the cashier’s internal user account linked to the shift. System administrators and POS managers cannot act as terminal identities.

From the same HTTPS origin, send a session-authenticated `POST /erp/json/2/pos.session/provision_cashier_key_v1` with `{"ids":[SHIFT_ID],"context":{"allowed_company_ids":[COMPANY_ID]}}` (replace both IDs with numbers). Omit bearer authentication and the HTTP idempotency header. The committed response has `Cache-Control: no-store` and contains the one-time `api_key`, public `key_id`, cashier, shift and expiry. Transfer the key directly to the branch middleware’s credential store. The desktop uses its separate terminal credential. Keep keys out of command arguments and logs.

The key permits the listed POS RPC operations and supporting reads under the cashier’s live permissions. The middleware also verifies register, company and cashier at pairing. The expiry is the earliest of the shift end, twelve hours from issuance and the tenant’s credential-duration policy. A duplicate for the same cashier and shift is refused while the first key is active. If the response is lost, find the public key ID in the administrator’s audit records and revoke it before issuing a replacement.

### Deliver to RabbitMQ

The optional [relay](../../integrations/pos/rabbitmq_relay.py) runs on a Linux or macOS middleware host with Python 3.10+ and the pinned [AMQP dependency](../../integrations/pos/requirements.txt). Desktop subscribers can use any AMQP 0-9-1 client. No broker credentials are needed on a web terminal or the ERP server.

1. Create a durable topic exchange named `erpforall.pos.v1` in a dedicated vhost. Provision a durable queue per subscriber, bind `<source-uuid>.<company_id>.<register_id>.#` and give each consumer read access only to its assigned queues. Give the relay publish access to this exchange. Keep a stable source UUID for one database incarnation and rotate it after a reset or rewind.
2. Provide `POS_ERP_API_KEY` and `POS_AMQP_URL` through the service's secret store. Use HTTPS and AMQPS with trusted certificates. Plain connections are accepted for loopback development. Provide a private, persistent directory for the cursor file and a separate file per subscription. When changing reader, destination vhost or source, choose a fresh checkpoint and provision its consumer before starting. Run one active relay per subscription.
3. From a virtual environment run the following, replacing the example scope and UUID.

```sh
python -m pip install -r integrations/pos/requirements.txt
python integrations/pos/rabbitmq_relay.py --erp-url https://erp.example.com \
  --database retail --company 2 --register 7 \
  --source 5255cf8e-d145-4bd5-a27a-d1ec07ffce61 --cursor-file /var/lib/pos-relay/jakarta.json
```

Each persistent message contains `{version: 1, source, event}`. The routing key is `<source>.<company>.<register>.<event.type>` and message ID is `<source>/<event.event_id>`. The relay drains pages immediately and checks again after two seconds when caught up. It checkpoints after broker confirmation. Unroutable messages, a refused request, invalid data or a lost connection stop the worker with its last confirmed checkpoint. Run it under a supervisor with restart backoff and alert on repeated failures. Set `--once` to forward at most one page. The consumer stores the event ID and the resulting local effect atomically before acknowledging. A crash after publish can repeat a message. A broker confirmation proves acceptance by the broker. Physical printing requires its own job and outcome tracking.

## Cash receipts queued after a branch reconnects

Desktop middleware submits immutable pages through the authenticated JSON-2 endpoint for the original shift. Keep the local PostgreSQL outbox until ERP returns a terminal result for every receipt. The live browser checkout continues to use `submit_v1`.

| Method on `pos.session` | Request | Response |
| --- | --- | --- |
| `enqueue_replay_v1` (write) | `ids: [shift_id]`, `batch_key`, `payload` (a JSON **string** containing an ordered array of 1–32 normal `submit_v1` carts, up to 256 KiB in total) | `{version, batch_key, state, outcomes}` for a durable page. Reusing the key with identical carts returns its current status. Changed content is a conflict. A full queue returns `{version:1, batch_key, state:"busy", retry_after_ms:2000}` and accepts zero entries. |
| `replay_status_v1` (read) | `ids: [shift_id]`, `batch_key` | `ready`, `running`, `held`, `dead`, `interrupted`, `complete` or `missing`, with committed `outcomes` in source order. Each outcome contains `key` and either `paid`/`review` with `order_id`, `rejected` with a message, or `cancelled`. |
| `recover_replay_v1` (write) | `ids: [shift_id]`, `batch_key`, `action` | For an interrupted batch whose underlying job was removed, the original operator may `resume` at its first unfinished receipt. A POS manager may `cancel_remaining` to release capacity and return individual cancelled keys. Use the ERP job administrator actions to resume a held job or requeue a dead letter. |

1. Sign in as the operator of the originating shift. Use the operator's ERP session or a user RPC key issued to that cashier with an expiry. With a key, the batch stores its public ID and the worker rechecks its owner, expiry, revocation and rights before each receipt. Delegated identities and restricted scopes cannot be widened to an unrestricted cashier job. Keep bearer secrets in the branch credential store. The event-reader identity only reads committed register events. Job arguments carry the inbox row ID. Each chunk resolves the original user again, checks shift access and consults the approval policy on `submit_v1`.
2. Use the customer's original ordered receipts, with stable receipt keys, original `catalog_id`, `expected_total` and cash tender IDs. Keep the same business key, frozen contents and HTTP idempotency UUID when the admission response is lost. Poll by batch key if the HTTP idempotency cache replays an older response. A definitive `busy` response closed that HTTP attempt. Wait the server hint plus random jitter and retry the identical batch with a fresh HTTP UUID. Honor HTTP 429/503 and `Retry-After` when the server sends one. Apply exponential backoff on continued contention. Issue one admission request at a time per register and send the next page after the previous page completes.
3. PostgreSQL reserves one active page per register and up to 256 across the tenant database. Sites retain excess work locally. The internal job kind `point_of_sale.replay_cash` requests a four-worker concurrency budget. Each receipt, including its stock, loyalty, accounting effects where applicable, and the receipt outcome, commits in one transaction. A terminal checkout validation refusal rolls back that receipt and the next independent receipt can run. A lost connection or worker restart cannot remove the original business-key protection. Monitor queue depth, oldest receipt age and per-site drain rate.
4. A pending batch on the originating shift blocks its close. A page first admitted after the shift closed uses the normal late-receipt review process. The branch must also check its local outbox before sending a close command, because ERP can only see admitted pages. Keep a rejected/cancelled receipt for operator reconciliation. On completion ERP clears the frozen carts from the batch and retains its digest and ordered outcomes for replay acknowledgements. Polling a completed batch returns its original outcomes. Get the current receipt state through the returned order ID.

For sizing, 50 tills at two receipts per minute and a one-hour outage produce 6,000 receipts, or 188 pages of 32. Five such sites have 30,000 receipts. A 30-minute drain while the five sites continue submitting 500 new receipts per minute requires **1,500 completed receipts per minute** across ERP. These are acceptance targets. Measure commit latency, worker capacity, live checkout latency and the oldest pending item under this workload before sizing a deployment.

## Member transactions

The Membership Desk can enroll members or redeem points. Cashiers can scan a member card and reserve an existing voucher. Use `membership.voucher.reserve_v1(code, reference, amount)` online. Pass the returned `voucher_id` and the same reference as `reservation` on the voucher tender. Use `release_v1` on the voucher if the customer abandons payment. The member card offers `refresh_balance_v1`, `redeem_voucher_v1(reference, points)` and `redeem_reward_v1(reference, reward_id, quantity)`. Redemption references are stable per operation. Merchandise gifts have a separate stock delivery step. Network finance can trace participating-company settlements to the member ledger and the corresponding accounting moves.

## Restaurant

### Arrange a café floor

Upgrade `pos_restaurant` to 1.1.0 with its matching client assets. A retail manager can edit a floor before opening a shift. Select **Floor & Kitchen → Floor Plan**, pick a floor, then choose **Arrange tables**.

- Select a table and drag it or tap an empty destination. Use the arrow keys for small adjustments and hold Shift for single-pixel steps. Enable **Snap to grid** to line tables up. A conflicting move leaves both tables in place.
- Pick a round, square, rectangular or oval table. Drag the corner or enter dimensions. **Seats** changes the table's actual capacity (1–1,000). The drawing shows up to 12 chairs and the exact count in the label.
- **Undo** reverses the last edit. **Reset layout** repacks the floor. **Discard layout** drops pending edits. **Save layout** writes the geometry and capacity changes together. Table IDs, checks and current guest counts stay intact. Reopen other terminals to load the saved plan. Existing five-column layouts load automatically.

### Check operations

`pos.config.dining_shift_v1(known_session_id)` returns the open shift of a register and its catalog to every cashier of the company. Pass the shift that the device already shows to leave out the catalog. Open a check with `pos.session.open_check_v1(name, guests, table_id)`. Omit the table for takeaway, and leave the name empty to get the next takeaway number. Any cashier can serve on the open shift. The shift's cashier or a retail manager quotes bills, checks out and hands over. On `pos.restaurant.check`, use the current `expected_revision` for changes. Clients reload the check after a revision conflict.

| Operation | Arguments after the revision |
| --- | --- |
| `add_item_v1` | JSON string `item` with product, station, course, decimal quantity and optional note |
| `change_quantity_v1` | `line_id`, new decimal `qty` |
| `send_course_v1`, `update_ticket_v1` | Course number, or ticket ID and next state (`ready`, `served`) |
| `move_table_v1`, `merge_check_v1`, `cancel_check_v1` | Destination table, or source check and its revision, or no further arguments |
| `quote_bills_v1`, `checkout_v1` | JSON string `options` with retail tender/member options and optional JSON string `split` |

Split by amount with `{"amounts":["40000","60000"]}` or by item with `{"items":[{"item-41":"1"},{"item-41":"2"}]}`. The shares must cover the original check, including gifts. In a split by item, `lines` of each quoted bill holds the guest's `qty`, `total`, `tax` and `discount` per receipt line. Checkout produces one posted retail receipt and the allocated bills. A check refuses products that need a lot or serial number and bundles with choices. Sell them in the retail terminal.

Open and unserved checks block the close of their shift. `pos.session.handover_shifts_v1()` lists the scheduled shifts of the same register, and `pos.session.hand_over_checks_v1(target_session_id)` moves the checks there. Paid receipts stay in the shift that took them.
