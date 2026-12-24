-- Each invoice can reverse only its own remaining, uncredited units. Actual deliveries
-- additionally require an unused return of the same distribution on or before this date.
WITH billed AS (
    SELECT distribution_id,lot_id,interim_id,cogs_id,analytic_account_id,
           sum(quantity) AS qty,sum(value) AS value,max(recognition_date) AS last_cost
    FROM stock_cost_sale_clearing
    WHERE company_id=$1 AND root_move_id=$2 AND NOT retired
      AND COALESCE(original_line_id,invoice_line_id)=$3
    GROUP BY distribution_id,lot_id,interim_id,cogs_id,analytic_account_id
    HAVING sum(quantity)>0
)
SELECT b.distribution_id,b.lot_id,l.name,b.qty,b.value,b.interim_id,b.cogs_id,b.analytic_account_id,
       COALESCE((
           SELECT sum(a.billed_quantity) FROM stock_cost_allocation a
           JOIN stock_cost_distribution r ON r.id=a.distribution_id
           JOIN stock_move m ON m.id=r.move_id AND m.picking_id=$5
           WHERE a.source_id=b.distribution_id AND a.kind='return' AND r.recognition_date <= $4
       ),0) + COALESCE((
           SELECT sum(c.quantity) FROM stock_cost_sale_clearing c
           WHERE c.distribution_id=b.distribution_id AND c.return_id=$5 AND c.original_line_id IS NOT NULL AND NOT c.retired
       ),0) AS returned,b.last_cost
FROM billed b LEFT JOIN stock_lot l ON l.id=b.lot_id
WHERE (b.distribution_id IS NULL) = ($5::bigint IS NULL)
ORDER BY b.distribution_id NULLS LAST,b.lot_id
