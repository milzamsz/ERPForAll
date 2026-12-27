-- SPDX-License-Identifier: MIT OR Apache-2.0
-- A quantity entered by hand is ordered once. A rule used to keep it after its quotation, so the
-- hourly run would order it again. It was ordered when the rule did not change since the quotation,
-- or when the order asks for exactly that quantity.
UPDATE stock_warehouse_orderpoint p SET qty_to_order_manual = 0
FROM purchase_stock_replenishment_link link JOIN purchase_order o ON o.id = link.order_id
WHERE link.orderpoint_id = p.id AND p.qty_to_order_manual > 0
  AND (p.write_date <= o.create_date OR EXISTS (
      SELECT 1 FROM purchase_order_line l
      WHERE l.order_id = o.id AND l.product_id = p.product_id AND l.product_qty = p.qty_to_order_manual
  ));
