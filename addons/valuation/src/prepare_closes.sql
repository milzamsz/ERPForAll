-- The same primary-book movements and posted coverage as the fiscal close.
-- A preparer may already have made some drafts by hand.
SELECT DISTINCT d.company_id,d.book_id,d.product_id,d.cost_site_id,p.date_to
FROM account_fiscal_period p
JOIN stock_cost_distribution d ON d.company_id=p.company_id
    AND d.recognition_date BETWEEN p.date_from AND p.date_to
JOIN stock_posting_book b ON b.id=d.book_id AND b.purpose='primary'
WHERE p.id=ANY($1) AND d.method='periodic_average'
  AND NOT EXISTS (
      SELECT 1 FROM stock_cost_adjustment c
      WHERE c.company_id=d.company_id AND c.product_id=d.product_id
        AND c.kind='period_close' AND (
            (c.state='posted' AND c.book_id=d.book_id AND c.date>=p.date_to
              AND c.cost_site_id IS NOT DISTINCT FROM d.cost_site_id
              AND NOT EXISTS (
                  SELECT 1 FROM stock_cost_adjustment r WHERE r.reverses_id=c.id AND r.state='posted'
              ))
            OR (c.state IN ('draft','submitted') AND c.date=p.date_to
              AND (c.target_book_id IS NULL OR c.target_book_id=d.book_id)
              AND (d.cost_site_id IS NULL OR c.site_id=d.cost_site_id))
        )
  )
ORDER BY d.company_id,p.date_to,d.book_id,d.product_id,d.cost_site_id
