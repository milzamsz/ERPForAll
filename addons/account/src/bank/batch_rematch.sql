-- SPDX-License-Identifier: MIT OR Apache-2.0
SELECT b.payment_id,d.id,c.id,
    EXISTS(SELECT FROM account_partial_reconcile r WHERE r.debit_move_id IN (d.id,c.id) AND r.credit_move_id IN (d.id,c.id)
           AND r.debit_amount_currency=p.amount AND r.credit_amount_currency=p.amount),
    NOT EXISTS(SELECT FROM account_partial_reconcile r WHERE r.debit_move_id IN (d.id,c.id) OR r.credit_move_id IN (d.id,c.id))
    AND coalesce(od.amount_residual,d.balance)=d.balance AND coalesce(oc.amount_residual,c.balance)=c.balance
    AND coalesce(od.amount_residual_currency,d.amount_currency)=d.amount_currency
    AND coalesce(oc.amount_residual_currency,c.amount_currency)=c.amount_currency
FROM account_bank_batch_item b
JOIN account_bank_statement_line bank ON bank.id=b.statement_line_id AND bank.move_id=$3
JOIN account_payment p ON p.id=b.payment_id AND p.id=ANY($2::int8[]) AND p.company_id=bank.company_id AND p.journal_id=bank.journal_id
    AND p.currency_id=bank.currency_id AND p.payment_type=$4 AND p.state IN ('paid','reconciled')
JOIN account_move_line d ON d.id=b.payment_item_id AND d.move_id=p.move_id AND d.account_id=p.outstanding_account_id
JOIN account_move_line c ON c.id=b.deposit_item_id AND c.move_id=$3 AND c.account_id=d.account_id
JOIN account_move posted ON posted.id=c.move_id AND posted.state='posted'
JOIN account_move original ON original.id=d.move_id AND original.state='posted' AND original.origin_payment_id=p.id
LEFT JOIN account_open_item od ON od.line_id=d.id LEFT JOIN account_open_item oc ON oc.line_id=c.id
WHERE b.statement_line_id=$1 AND d.company_id=c.company_id AND d.company_id=p.company_id
  AND d.currency_id=c.currency_id AND d.currency_id=p.currency_id
  AND d.amount_currency=CASE p.payment_type WHEN 'inbound' THEN p.amount ELSE -p.amount END
  AND d.amount_currency=-c.amount_currency
ORDER BY p.id FOR UPDATE OF d,c
