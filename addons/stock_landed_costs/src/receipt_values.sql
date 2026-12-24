-- Ledger source values are already in book currency, including FX at recognition.
SELECT d.move_id, d.product_id, SUM(d.quantity),
       SUM(d.source_value + COALESCE((
           SELECT SUM(a.amount) FROM stock_cost_adjustment a
           WHERE a.receipt_id=d.id AND a.company_id=d.company_id AND a.state='posted'
             AND a.date<=lc.date AND a.kind IN ('landed_cost','downstream_cost','conversion_cost','production_settlement')
       ),0)), BOOL_AND(d.currency_id=lc.currency_id)
FROM stock_landed_cost lc
JOIN stock_cost_distribution d ON d.company_id=lc.company_id AND d.recognition_date<=lc.date
JOIN stock_posting_book b ON b.id=d.book_id AND b.company_id=lc.company_id
WHERE lc.id=$1 AND d.move_id=ANY($2) AND d.event='receipt'
  AND b.published AND b.purpose='primary' AND b.effective_from<=lc.date
  AND (b.effective_to IS NULL OR b.effective_to>=lc.date)
GROUP BY d.move_id,d.product_id
