-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Down payments posted before they were held as a liability are on revenue. Their orders finish
-- that way; what is not deducted yet is listed for a reclassification at the period end. A draft
-- is not posted yet and takes the new rule when it is.
UPDATE account_move_line l
   SET revenue_advance = true
  FROM (SELECT k.sale_line_id, min(p.id) AS item
          FROM sale_invoice_item k
          JOIN sale_order_line s ON s.id = k.sale_line_id AND s.is_downpayment
          JOIN account_move_line p ON p.id = k.invoice_item_id
          JOIN account_move m ON m.id = p.move_id
         WHERE m.move_type = 'out_invoice' AND m.state = 'posted' AND p.quantity > 0
         GROUP BY k.sale_line_id) first
 WHERE l.id = first.item
   AND l.is_advance IS NOT TRUE
   AND l.revenue_advance IS NOT TRUE
   AND EXISTS (SELECT 1 FROM account_account a
                WHERE a.id = l.account_id AND a.internal_group = 'income');

-- Their deductions and credit notes, so the rest can be counted.
UPDATE account_move_line l
   SET advance_item_id = p.id
  FROM sale_invoice_item used
  JOIN sale_invoice_item paid ON paid.sale_line_id = used.sale_line_id
  JOIN account_move_line p ON p.id = paid.invoice_item_id AND p.revenue_advance
 WHERE l.id = used.invoice_item_id
   AND l.id <> p.id
   AND l.advance_item_id IS NULL
   AND l.is_advance IS NOT TRUE
   AND l.revenue_advance IS NOT TRUE;

UPDATE account_move_line l
   SET revenue_advance_left = abs(l.amount_currency + COALESCE((
           SELECT SUM(r.amount_currency) FROM account_move_line r
            WHERE r.advance_item_id = l.id AND r.parent_state = 'posted'), 0))
 WHERE l.revenue_advance
   AND l.parent_state = 'posted';
