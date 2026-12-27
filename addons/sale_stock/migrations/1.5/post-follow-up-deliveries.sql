-- SPDX-License-Identifier: MIT OR Apache-2.0
-- An order gets a further transfer for goods that no open transfer covers.
ALTER TABLE sale_stock_delivery_link DROP CONSTRAINT IF EXISTS sale_stock_delivery_link_order;

-- Orders that went back to a quotation after their transfer was cancelled can be confirmed again.
WITH released AS (
    DELETE FROM sale_stock_delivery_move_link link USING sale_order_line l, sale_order o
    WHERE l.id = link.sale_line_id AND o.id = l.order_id AND o.state IN ('draft', 'sent')
      AND NOT EXISTS (
          SELECT 1 FROM stock_move m
          WHERE (m.id = link.move_id OR m.backorder_root_move_id = link.move_id) AND m.state <> 'cancel'
      )
    RETURNING link.sale_line_id
)
UPDATE sale_order_line l SET qty_delivered = 0, qty_delivered_method = 'manual'
FROM released WHERE l.id = released.sale_line_id;
