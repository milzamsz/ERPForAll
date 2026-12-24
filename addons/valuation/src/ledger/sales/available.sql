-- Billed returns stay assigned to their original invoice. Only unbilled returns consume free units.
-- Never offer the same outstanding delivered quantity on a second invoice.
SELECT d.id,d.lot_id,lot.name,d.counterpart_account_id,d.delivered_cogs_id,d.analytic_account_id,
       -d.quantity - COALESCE(r.qty,0) - COALESCE(c.qty,0) AS qty,
       -d.value + COALESCE(a.value,0) - COALESCE(r.value,0) - COALESCE(c.value,0) AS value,
       greatest(d.recognition_date,a.last_change,r.last_return) AS earliest_date
FROM stock_cost_distribution d
LEFT JOIN stock_lot lot ON lot.id=d.lot_id
LEFT JOIN LATERAL (
    SELECT sum(x.quantity-COALESCE(x.billed_quantity,0)) qty,
           sum(x.value-COALESCE(x.billed_value,0)) value, max(z.recognition_date) last_return
    FROM stock_cost_allocation x JOIN stock_cost_distribution z ON z.id=x.distribution_id
    WHERE x.source_id=d.id AND x.kind='return'
) r ON true
LEFT JOIN LATERAL (
    SELECT sum(s.amount) value,max(t.date) last_change
    FROM stock_cost_issue_restatement s JOIN stock_cost_adjustment t ON t.id=s.adjustment_id
    WHERE s.distribution_id=d.id
) a ON true
LEFT JOIN LATERAL (
    SELECT sum(quantity) qty,sum(value) value FROM stock_cost_sale_clearing
    WHERE distribution_id=d.id AND original_line_id IS NULL AND NOT retired
) c ON true
WHERE d.company_id=$1 AND d.book_id=$2 AND d.sale_root_move_id=$3
  AND d.event='delivery' AND d.delivered_cogs_id IS NOT NULL
ORDER BY d.recognition_date,d.id
