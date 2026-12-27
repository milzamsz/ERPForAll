-- Only the first activation of a primary book creates an opening. A change in policy
-- later on must not turn an already valued receipt into an opening a second time.
WITH activation AS (
    SELECT min(b.effective_from) AS day
    FROM stock_posting_book b
    WHERE b.company_id=$1 AND b.purpose='primary' AND b.published
), receipts AS (
    SELECT m.id, m.company_id, m.product_id
    FROM purchase_stock_receipt_move_link k
    JOIN stock_move m ON (m.id=k.move_id OR m.backorder_root_move_id=k.move_id)
         AND m.company_id=k.company_id
    WHERE k.company_id=$1 AND k.purchase_line_id=$2 AND m.product_id=$3
      AND m.state='done' AND m.is_scrap IS NOT TRUE
), movements AS (
    SELECT id, 1 AS direction FROM receipts
    UNION ALL
    SELECT m.id, -1 FROM receipts r JOIN stock_move m ON m.origin_returned_move_id=r.id
      AND m.company_id=r.company_id AND m.product_id=r.product_id
    WHERE m.state='done' AND m.is_scrap IS NOT TRUE
), units AS (
    SELECT m.direction * CASE WHEN s.id IS NULL THEN l.quantity_product_uom ELSE 1 END AS quantity,
           CASE WHEN m.direction=1 THEN dst.warehouse_id ELSE src.warehouse_id END AS site
    FROM movements m
    JOIN stock_move_line l ON l.move_id=m.id AND l.company_id=$1 AND l.product_id=$3
    JOIN res_company c ON c.id=l.company_id
    LEFT JOIN stock_move_line_serial s ON s.line_id=l.id AND s.active
    JOIN stock_location src ON src.id=coalesce(s.location_id,l.location_id)
    JOIN stock_location dst ON dst.id=coalesce(s.location_dest_id,l.location_dest_id)
    CROSS JOIN activation
    WHERE l.active AND l.membership='done' AND l.quantity_product_uom>0
      AND ((l.done_at AT TIME ZONE 'UTC') AT TIME ZONE coalesce(nullif(c.tz,''),'UTC'))::date < activation.day
      AND (coalesce(s.owner_id,l.owner_id) IS NULL OR coalesce(s.owner_id,l.owner_id)=c.partner_id)
      AND ((m.direction=1 AND src.usage='supplier' AND dst.usage IN ('internal','transit')
              AND (dst.company_id IS NULL OR dst.company_id=c.id))
        OR (m.direction=-1 AND dst.usage='supplier' AND src.usage IN ('internal','transit')
              AND (src.company_id IS NULL OR src.company_id=c.id)))
      AND NOT EXISTS (SELECT 1 FROM stock_cost_distribution d JOIN stock_posting_book b ON b.id=d.book_id
                      WHERE d.move_line_id=l.id AND b.purpose='primary')
), prior AS (
    -- Bills before activation remain expense postings. After activation only the
    -- opening share of a bill or credit consumes this quantity.
    SELECT sum(CASE WHEN h.opening_quantity IS NULL THEN
        (CASE WHEN a.move_type='in_refund' THEN -1 ELSE 1 END)*l.quantity*p.product_uom_qty/nullif(p.product_qty,0)
        ELSE h.opening_quantity END) AS quantity
    FROM purchase_direct_bill_line k JOIN purchase_order_line p ON p.id=k.purchase_line_id
    JOIN account_move_line l ON l.id=k.bill_line_id
    JOIN account_move a ON a.id=l.move_id AND a.company_id=$1
    LEFT JOIN stock_cost_bill_clearing h ON h.bill_line_id=l.id
    CROSS JOIN activation
    WHERE k.company_id=$1 AND k.purchase_line_id=$2
      AND (h.id IS NOT NULL OR (a.state='posted' AND a.date<activation.day))
)
SELECT sum(quantity)-coalesce((SELECT quantity FROM prior),0), min(site), count(DISTINCT site)
FROM units HAVING sum(quantity)>0
