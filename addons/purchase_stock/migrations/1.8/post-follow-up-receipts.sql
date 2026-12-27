-- SPDX-License-Identifier: MIT OR Apache-2.0
-- An order gets a further receipt for goods that no open receipt covers.
ALTER TABLE purchase_stock_receipt_link DROP CONSTRAINT IF EXISTS purchase_stock_receipt_link_order;
