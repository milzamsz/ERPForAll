UPDATE account_move m SET advance_paid_date=v.paid
FROM (SELECT a.id, (
          SELECT MIN(cm.date) FROM account_move_line l
          JOIN account_partial_reconcile p ON l.id IN (p.debit_move_id, p.credit_move_id)
          JOIN account_move_line cl ON cl.id=CASE WHEN l.id=p.debit_move_id
               THEN p.credit_move_id ELSE p.debit_move_id END
          JOIN account_move cm ON cm.id=cl.move_id
          JOIN account_journal j ON j.id=cm.journal_id AND j.type IN ('bank','cash','credit')
          WHERE l.move_id=a.id AND l.display_type='payment_term'
            AND cm.move_type='entry' AND cm.date<>a.date) AS paid
      FROM account_advance_request r JOIN account_move a ON a.id=r.move_id
      JOIN res_company c ON c.id=a.company_id
      WHERE a.id=ANY($1::bigint[]) AND a.currency_id<>c.currency_id
        AND a.payment_request_id IS NULL) v
WHERE m.id=v.id AND m.advance_paid_date IS DISTINCT FROM v.paid
