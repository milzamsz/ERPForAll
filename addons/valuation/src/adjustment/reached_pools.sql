-- The cost pools that a correction of this receipt can reach: its own, and through transfers and
-- production those of the goods that came out of it. An average pool passes it to every later issue,
-- so such a pool is followed once and not receipt by receipt.
WITH RECURSIVE reached(issue, receipt, book_id, product_id, cost_site_id) AS (
    SELECT NULL::bigint, CASE WHEN d.method NOT IN ('average', 'periodic_average') THEN d.id END,
        d.book_id, d.product_id, d.cost_site_id
    FROM stock_cost_distribution d WHERE d.id = $1 AND d.company_id = $2
  UNION
    SELECT n.* FROM reached r CROSS JOIN LATERAL (
        SELECT a.distribution_id, NULL::bigint, NULL::bigint, NULL::bigint, NULL::bigint
        FROM stock_cost_allocation a WHERE a.source_id = r.receipt
      UNION ALL
        SELECT i.id, NULL, NULL, NULL, NULL FROM stock_cost_distribution i
        WHERE r.issue IS NULL AND r.receipt IS NULL
          AND i.company_id = $2 AND i.book_id = r.book_id AND i.product_id = r.product_id
          AND i.cost_site_id IS NOT DISTINCT FROM r.cost_site_id
          AND i.id > $1 AND i.event IN ('transfer_out', 'production_issue')
      UNION ALL
        SELECT NULL, CASE WHEN o.method NOT IN ('average', 'periodic_average') THEN o.id END,
            o.book_id, o.product_id, o.cost_site_id
        FROM (
            SELECT a.distribution_id FROM stock_cost_allocation a WHERE a.source_id = r.issue
          UNION ALL
            SELECT o.id FROM stock_cost_distribution s JOIN stock_move i ON i.id = s.move_id
            JOIN stock_move m ON m.picking_id = i.picking_id
            JOIN stock_cost_distribution o ON o.move_id = m.id
            WHERE s.id = r.issue AND s.event = 'production_issue'
              AND o.book_id = s.book_id AND o.event = 'production_receipt'
        ) x(id) JOIN stock_cost_distribution o ON o.id = x.id
    ) n
)
SELECT DISTINCT p.book_id, p.product_id, p.cost_site_id, p.last_date
FROM reached r JOIN stock_cost_pool p ON p.company_id = $2 AND p.book_id = r.book_id
  AND p.product_id = r.product_id AND p.cost_site_id IS NOT DISTINCT FROM r.cost_site_id
