-- Never select costs here. The caller has read access to every requested invoice item.
WITH draft AS (
    SELECT l.id,k.move_id AS root,l.company_id,l.delivery_lot_choice,l.delivery_return_id,
           round(l.quantity*m.uom_factor/m.product_uom_factor,m.product_unit_digits::integer) AS qty,
           l.analytic_reversal_line_id AS original,a.move_type='out_refund' AS refund
    FROM account_move_line l
    JOIN account_move a ON a.id=l.move_id AND a.company_id=l.company_id
    JOIN sale_invoice_item i ON i.invoice_item_id=l.id
    JOIN sale_stock_delivery_move_link k ON k.sale_line_id=i.sale_line_id AND k.company_id=l.company_id
                                       AND k.bundle_slot IS NOT DISTINCT FROM i.bundle_slot
    JOIN stock_move m ON m.id=k.move_id AND m.product_id=l.product_id AND m.company_id=k.company_id
    WHERE l.id=ANY($1) AND l.display_type='product' AND a.state='draft'
      AND a.move_type IN ('out_invoice','out_refund') AND NOT COALESCE(a.price_only_credit,false)
      AND EXISTS (SELECT 1 FROM stock_posting_book b WHERE b.company_id=l.company_id
                   AND b.purpose='primary' AND b.published AND b.delivered_interim_from<=a.date
                   AND a.date <@ daterange(b.effective_from,b.effective_to,'[]'))
), pieces AS (
    -- An actual dispatch supersedes the estimated quantity on the same invoice line.
    SELECT c.invoice_line_id AS line,c.lot_id,d.move_id,
           abs(sum(c.quantity)) AS qty,NULL::numeric AS demand,NULL::text AS choice,
           0 AS priority,min(c.recognition_date) AS day,min(c.id) AS ordering
    FROM stock_cost_sale_clearing c
    LEFT JOIN stock_cost_distribution d ON d.id=c.distribution_id
    WHERE c.invoice_line_id=ANY($1) AND NOT c.retired AND c.lot_id IS NOT NULL
    GROUP BY c.invoice_line_id,c.lot_id,d.move_id HAVING sum(c.quantity)<>0
    UNION ALL
    SELECT x.id,d.lot_id,d.move_id,
           CASE WHEN x.refund THEN least(COALESCE(c.billed,0),COALESCE(r.qty,0)+COALESCE(c.credits,0))
                ELSE -d.quantity-COALESCE(c.qty,0)-COALESCE(r.qty,0) END,
           x.qty,x.delivery_lot_choice,1,d.recognition_date,d.id
    FROM draft x
    JOIN stock_cost_distribution d ON d.sale_root_move_id=x.root AND d.company_id=x.company_id
    LEFT JOIN LATERAL (
        SELECT sum(quantity) FILTER (WHERE original_line_id IS NULL) qty,
               sum(quantity) FILTER (WHERE COALESCE(original_line_id,invoice_line_id)=x.original) billed,
               sum(quantity) FILTER (WHERE original_line_id IS NOT NULL AND return_id=x.delivery_return_id) credits
        FROM stock_cost_sale_clearing
        WHERE distribution_id=d.id AND NOT retired
    ) c ON true
    LEFT JOIN LATERAL (
        SELECT sum(CASE WHEN x.refund THEN a.billed_quantity ELSE a.quantity-COALESCE(a.billed_quantity,0) END) qty
        FROM stock_cost_allocation a JOIN stock_cost_distribution z ON z.id=a.distribution_id
        JOIN stock_move m ON m.id=z.move_id
        WHERE a.source_id=d.id AND a.kind='return' AND (NOT x.refund OR m.picking_id=x.delivery_return_id)
    ) r ON true
    WHERE d.lot_id IS NOT NULL AND d.delivered_cogs_id IS NOT NULL
    UNION ALL
    SELECT x.id,COALESCE(s.lot_id,l.lot_id),NULL,
           sum(CASE WHEN s.id IS NULL THEN l.quantity_product_uom ELSE 1::numeric END)
             - COALESCE((SELECT sum(c.quantity) FROM stock_cost_sale_clearing c
                         WHERE c.root_move_id=x.root AND c.distribution_id IS NULL
                           AND c.lot_id=COALESCE(s.lot_id,l.lot_id) AND NOT c.retired),0),
           x.qty,x.delivery_lot_choice,2,NULL,min(l.id)
    FROM draft x
    JOIN stock_move m ON m.company_id=x.company_id AND COALESCE(m.backorder_root_move_id,m.id)=x.root
    JOIN stock_move_line l ON l.move_id=m.id AND l.active AND l.membership='open'
    LEFT JOIN stock_move_line_serial s ON s.line_id=l.id AND s.active
    WHERE NOT x.refund AND m.state NOT IN ('done','cancel')
    GROUP BY x.id,x.root,x.qty,x.delivery_lot_choice,s.lot_id,l.lot_id
)
SELECT p.line,l.name,left(to_jsonb(l)->>'expiration_date',10),p.move_id,p.qty,p.demand,p.choice
FROM pieces p JOIN stock_lot l ON l.id=p.lot_id
WHERE p.qty>0
ORDER BY p.line,p.priority,p.day,p.ordering,p.lot_id
