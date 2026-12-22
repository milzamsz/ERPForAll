-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Matches made before exchange differences were posted took the foreign amounts in proportion to
-- the company amounts. When the two rates differed, the two foreign amounts of the match differ,
-- or rounding used up the foreign amount of an item that still has a company amount open.
UPDATE account_partial_reconcile p
   SET unposted_difference = true
  FROM res_company c
 WHERE c.id = p.company_id
   AND p.debit_currency_id = p.credit_currency_id
   AND p.debit_currency_id <> c.currency_id
   AND (p.debit_amount_currency <> p.credit_amount_currency
        OR EXISTS (SELECT 1 FROM account_open_item o
                    WHERE o.line_id IN (p.debit_move_id, p.credit_move_id)
                      AND o.amount_residual <> 0 AND o.amount_residual_currency = 0))
   AND p.exchange_move_id IS NULL
   AND NOT COALESCE(p.unposted_difference, false);
