-- Preserve gross debits and credits, including separate lots of the same sale line.
WITH ledger AS (
  SELECT d.sale_line_id AS sale, d.product_id AS product,d.counterpart_account_id AS account,
         d.id AS delivery,NULL::bigint AS estimated_line,
         -d.value + coalesce((SELECT sum(s.amount) FROM stock_cost_issue_restatement s
                            WHERE s.distribution_id=d.id),0)
                  - coalesce((SELECT sum(a.value) FROM stock_cost_allocation a
                            WHERE a.kind='return' AND a.source_id=d.id),0) AS balance
    FROM stock_cost_distribution d
   WHERE d.book_id=$1 AND d.delivered_cogs_id IS NOT NULL AND d.event='delivery'
  UNION ALL
  SELECT c.sale_line_id,c.product_id,c.interim_id,c.distribution_id,
         CASE WHEN c.distribution_id IS NULL THEN coalesce(c.original_line_id,c.invoice_line_id) END,
         -c.value
    FROM stock_cost_sale_clearing c WHERE c.book_id=$1 AND NOT c.retired
), amounts AS (
  SELECT sale,product,account,delivery,estimated_line,sum(balance) AS net
    FROM ledger GROUP BY sale,product,account,delivery,estimated_line HAVING sum(balance)<>0
)
SELECT sale, product, account, coalesce(sum(greatest(net,0)),0), coalesce(sum(greatest(-net,0)),0)
  FROM amounts GROUP BY GROUPING SETS ((sale,product,account),())
 ORDER BY sale NULLS LAST,product,account
