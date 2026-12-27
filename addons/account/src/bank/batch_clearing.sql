-- SPDX-License-Identifier: MIT OR Apache-2.0
SELECT p.id, l.id, l.account_id, l.partner_id, l.amount_currency
FROM account_payment p
JOIN account_bank_statement_line b ON b.id=$2 AND b.company_id=p.company_id AND b.journal_id=p.journal_id
LEFT JOIN res_partner payer ON payer.id=p.partner_id
LEFT JOIN res_partner depositor ON depositor.id=b.partner_id
JOIN account_journal j ON j.id=b.journal_id
JOIN res_company c ON c.id=j.company_id
JOIN account_move m ON m.id=p.move_id AND m.origin_payment_id=p.id AND m.state='posted' AND m.company_id=p.company_id
JOIN account_move_line l ON l.move_id=m.id AND l.account_id=p.outstanding_account_id
JOIN account_account a ON a.id=l.account_id AND a.reconcile AND a.id<>$3
LEFT JOIN account_open_item o ON o.line_id=l.id
WHERE p.id=ANY($1::int8[]) AND p.payment_type=$4 AND p.amount>0 AND p.state IN ('paid','reconciled')
  AND p.currency_id=coalesce(j.currency_id,c.currency_id) AND l.currency_id=p.currency_id AND l.company_id=p.company_id
  AND l.amount_currency=CASE p.payment_type WHEN 'inbound' THEN p.amount ELSE -p.amount END
  AND sign(l.balance)=sign(l.amount_currency) AND l.partner_id IS NOT DISTINCT FROM coalesce(payer.commercial_partner_id,p.partner_id)
  AND (b.partner_id IS NULL OR coalesce(depositor.commercial_partner_id,b.partner_id)=l.partner_id)
  AND l.full_reconcile_id IS NULL AND coalesce(o.amount_residual,l.balance)=l.balance
  AND coalesce(o.amount_residual_currency,l.amount_currency)=l.amount_currency
  AND NOT EXISTS(SELECT FROM account_partial_reconcile pr WHERE pr.debit_move_id=l.id OR pr.credit_move_id=l.id)
  AND NOT EXISTS(SELECT FROM account_bank_batch_item orig WHERE orig.payment_id=p.id)
ORDER BY p.id,l.id FOR UPDATE OF m,l
