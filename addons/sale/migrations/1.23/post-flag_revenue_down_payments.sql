-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Down payments invoiced before they were held as a liability are on revenue. Their orders finish
-- that way; the ones not deducted yet are listed for a reclassification at the period end.
UPDATE account_move_line l
   SET revenue_advance = true
  FROM sale_invoice_item k
  JOIN sale_order_line s ON s.id = k.sale_line_id
  JOIN sale_order o ON o.id = s.order_id
 WHERE k.invoice_item_id = l.id
   AND s.is_downpayment
   AND o.state = 'sale'
   AND l.quantity > 0
   AND l.is_advance IS NOT TRUE
   AND EXISTS (SELECT 1 FROM account_move m
                WHERE m.id = l.move_id AND m.move_type = 'out_invoice' AND m.state <> 'cancel')
   AND EXISTS (SELECT 1 FROM account_account a
                WHERE a.id = l.account_id AND a.internal_group = 'income')
   AND s.qty_to_invoice < 0;
