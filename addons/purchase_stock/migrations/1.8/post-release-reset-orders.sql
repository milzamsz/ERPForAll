-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Orders that were set back to draft after their receipt was cancelled can be confirmed again.
WITH released AS (
    DELETE FROM purchase_stock_receipt_move_link link USING purchase_order_line l, purchase_order o
    WHERE l.id = link.purchase_line_id AND o.id = l.order_id AND o.state IN ('draft', 'sent', 'to approve')
      AND NOT EXISTS (
          SELECT 1 FROM stock_move m
          WHERE (m.id = link.move_id OR m.backorder_root_move_id = link.move_id) AND m.state <> 'cancel'
      )
    RETURNING link.purchase_line_id
)
UPDATE purchase_order_line l SET qty_received = 0, product_qty_received = 0, qty_received_method = 'manual',
    awaiting_receipt = FALSE
FROM released WHERE l.id = released.purchase_line_id;
