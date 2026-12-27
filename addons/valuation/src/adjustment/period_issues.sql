-- For current-period issues reversed by a customer return, net only the returned
-- quantity and original cost. A return of a prior-period issue is a new receipt.
-- Corrections and returns after the closing date belong to the next period. `kept` leaves out
-- the units that came back since.
-- An issue that came back to another warehouse in full has nothing left to average here. A later
-- correction of its cost stays with it.
WITH bounds AS (
    SELECT MAX(date) AS prior_close FROM stock_cost_adjustment c
     WHERE company_id=$1 AND book_id=$2 AND product_id=$3
       AND cost_site_id IS NOT DISTINCT FROM $4 AND kind='period_close' AND state='posted'
       AND NOT EXISTS(SELECT 1 FROM stock_cost_adjustment r WHERE r.reverses_id=c.id AND r.state='posted')
), conversion AS (
    SELECT MAX(date) AS effective FROM stock_posting_transition
     WHERE company_id=$1 AND book_id=$2 AND product_id=$3 AND site_id IS NOT DISTINCT FROM $4
       AND state='approved' AND new_method='periodic_average' AND date<=$5
), issued AS (
    SELECT d.id,d.counterpart_account_id,-d.quantity AS qty,-d.value + coalesce((SELECT SUM(s.amount) FROM stock_cost_issue_restatement s
             JOIN stock_cost_adjustment c ON c.id=s.adjustment_id WHERE s.distribution_id=d.id AND c.date<=$5),0) AS cost
      FROM stock_cost_distribution d CROSS JOIN bounds b CROSS JOIN conversion t
     WHERE d.company_id=$1 AND d.book_id=$2 AND d.product_id=$3
       AND d.cost_site_id IS NOT DISTINCT FROM $4 AND d.recognition_date<=$5
       AND (t.effective IS NULL OR d.recognition_date>=t.effective)
       AND (b.prior_close IS NULL OR d.recognition_date>b.prior_close)
       AND d.event IN ('delivery','inventory_loss','transfer_out','production_issue')
), net AS (
    SELECT i.id,i.counterpart_account_id,i.qty-COALESCE(SUM(a.quantity) FILTER (WHERE r.recognition_date<=$5),0) AS qty,
           i.cost-COALESCE(SUM(a.value) FILTER (WHERE r.recognition_date<=$5),0) AS cost,
           i.qty-COALESCE(SUM(a.quantity),0) AS kept
      FROM issued i
      LEFT JOIN stock_cost_allocation a ON a.source_id=i.id AND a.kind='return'
      LEFT JOIN stock_cost_distribution r ON r.id=a.distribution_id
     GROUP BY i.id,i.counterpart_account_id,i.qty,i.cost
    HAVING i.qty<>COALESCE(SUM(a.quantity) FILTER (WHERE r.recognition_date<=$5),0)
        OR COALESCE(bool_and(r.cost_site_id IS NOT DISTINCT FROM $4),true)
)
SELECT id,counterpart_account_id::bigint,qty,cost,kept FROM net ORDER BY id
