---
schema: 1
id: user/stock-receipt-admission
title: "Validate a company-owned receipt"
description: "Receive storable stock when Stock Valuation Admission is installed."
audience: functional
kind: task
module: stock
version: next
lang: en
models: []
rpc: []
spec_ids: ["SPEC-STOCKVALENGINE-001", "SPEC-STOCKVALENGINE-015"]
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->
# Validate a company-owned receipt

In Inventory, open the supplier receipt and check the company, destination and
received quantities. When Stock Valuation Admission is installed, a stock
manager validates receipts of company-owned storable products into an internal
or transit location of the same company. Select the receipt's company among
your active companies. Validation records the physical receipt and reserves its
company/product control for the transaction. The control carries no price.

<a id="resolve-refusal"></a>
## If validation is refused

For an access refusal, ask a stock manager with access to the company and the
transfer to validate it. If a valuation seal or a competing operation prevents
completion, refresh the transfer and check its state before retrying. A seal
that continues to block receipts needs administrator attention. If an
integration submits several pickings in one transaction, send the full batch in
one validation so the system can reserve every affected product before moving
stock.

If validation reports too many receipt sources, split the receipt batch into
smaller operations. Repeated lines for the same product also count toward this
limit. An administrator can adjust the bounded source-row limit in Technical
System Parameters.
