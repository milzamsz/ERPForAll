-- A fiscal close can cover branches, and a fiscal-year lock can advance several periods.
WITH periods AS (
    SELECT name,company_id,date_from,date_to FROM account_fiscal_period
     WHERE id=ANY($1) AND kind='regular'
)
SELECT p.name,blocker.reason
  FROM periods p
 CROSS JOIN LATERAL (
    SELECT 'publish the outstanding inventory journals in Inventory Journal Queue' AS reason
     WHERE EXISTS (
        SELECT 1 FROM stock_cost_publication j
         WHERE j.company_id=p.company_id AND j.state='pending' AND j.recognition_date<=p.date_to
     )
    UNION ALL
    SELECT 'approve or withdraw the submitted inventory cost adjustments'
     WHERE EXISTS (
        SELECT 1 FROM stock_cost_adjustment a
         WHERE a.company_id=p.company_id AND a.state='submitted' AND a.date<=p.date_to
     )
    UNION ALL
    SELECT 'settle the periodic weighted average for every primary-book pool with movements'
     WHERE EXISTS (
        SELECT 1 FROM stock_cost_distribution d JOIN stock_posting_book b ON b.id=d.book_id
         WHERE d.company_id=p.company_id AND b.purpose='primary' AND d.method='periodic_average'
           AND d.recognition_date BETWEEN p.date_from AND p.date_to
           AND NOT EXISTS (
                SELECT 1 FROM stock_cost_adjustment c
                 WHERE c.company_id=d.company_id AND c.book_id=d.book_id AND c.product_id=d.product_id
                   AND c.cost_site_id IS NOT DISTINCT FROM d.cost_site_id
                   AND c.kind='period_close' AND c.state='posted' AND c.date>=p.date_to
                   AND NOT EXISTS (
                       SELECT 1 FROM stock_cost_adjustment r WHERE r.reverses_id=c.id AND r.state='posted'
                   )
           )
     )
 ) blocker
 ORDER BY p.date_to,p.company_id
 LIMIT 1
