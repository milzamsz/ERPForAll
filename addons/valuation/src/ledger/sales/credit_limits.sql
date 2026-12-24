-- $1 is the posted invoice, $2 a validated return, $3 the proposed credit date.
-- A missing return allows only undelivered units. A missing invoice lists eligible invoices
-- for the transfer's Create Credit Note button.
WITH items AS (
    SELECT DISTINCT c.invoice_id,c.invoice_line_id,c.root_move_id
    FROM stock_cost_sale_clearing c
    JOIN account_move v ON v.id=c.invoice_id AND v.company_id=c.company_id
    WHERE NOT c.retired AND c.original_line_id IS NULL AND v.state='posted'
      AND (c.invoice_id=$1 OR ($1::bigint IS NULL AND EXISTS (
          SELECT 1 FROM stock_cost_allocation a
          JOIN stock_cost_distribution r ON r.id=a.distribution_id
          JOIN stock_move m ON m.id=r.move_id
          WHERE a.source_id=c.distribution_id AND a.kind='return'
            AND m.picking_id=$2 AND a.billed_quantity>0
      )))
), portions AS (
    SELECT i.invoice_id,i.invoice_line_id,i.root_move_id,c.distribution_id,sum(c.quantity) AS qty
    FROM items i JOIN stock_cost_sale_clearing c
         ON COALESCE(c.original_line_id,c.invoice_line_id)=i.invoice_line_id AND NOT c.retired
    GROUP BY i.invoice_id,i.invoice_line_id,i.root_move_id,c.distribution_id
), eligible AS (
    SELECT p.invoice_id,p.invoice_line_id,p.root_move_id,
        CASE WHEN p.distribution_id IS NULL AND $2::bigint IS NULL THEN p.qty
             WHEN p.distribution_id IS NOT NULL AND $2 IS NOT NULL
             THEN greatest(0,least(p.qty,COALESCE(r.qty,0)+COALESCE(used.qty,0)))
             ELSE 0 END AS qty
    FROM portions p
    LEFT JOIN LATERAL (
        SELECT sum(a.billed_quantity) AS qty FROM stock_cost_allocation a
        JOIN stock_cost_distribution d ON d.id=a.distribution_id AND d.event='customer_return'
        JOIN stock_move m ON m.id=d.move_id AND m.picking_id=$2
        JOIN stock_picking pick ON pick.id=m.picking_id AND pick.state='done'
        WHERE a.source_id=p.distribution_id AND a.kind='return'
          AND ($3::date IS NULL OR d.recognition_date<=$3)
    ) r ON true
    LEFT JOIN LATERAL (
        SELECT sum(c.quantity) AS qty FROM stock_cost_sale_clearing c
        WHERE c.distribution_id=p.distribution_id AND c.return_id=$2
          AND c.original_line_id IS NOT NULL AND NOT c.retired
    ) used ON true
)
SELECT e.invoice_id,e.invoice_line_id,
       round(sum(e.qty)*m.product_uom_factor/m.uom_factor,m.product_unit_digits::integer),
       e.root_move_id
FROM eligible e JOIN stock_move m ON m.id=e.root_move_id
GROUP BY e.invoice_id,e.invoice_line_id,e.root_move_id,m.id
ORDER BY e.invoice_id,e.invoice_line_id
