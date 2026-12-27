-- Preserve the original treatment for orders that straddle the opt-in date.
SELECT 1 FROM stock_posting_book b
WHERE b.company_id=$1 AND b.id=$2 AND (
    EXISTS (
        SELECT 1 FROM stock_move m
        JOIN stock_cost_distribution d ON d.move_id=m.id AND d.company_id=m.company_id
        JOIN stock_posting_book prior ON prior.id=d.book_id AND prior.purpose='primary'
        WHERE m.company_id=$1 AND COALESCE(m.backorder_root_move_id,m.id)=$3
          AND d.event='delivery' AND d.delivered_cogs_id IS NULL
          -- Goods that replaced a return were expensed when they left, whatever the order did.
          AND NOT EXISTS (SELECT 1 FROM stock_picking p WHERE p.id=m.picking_id AND p.return_id IS NOT NULL)
    ) OR EXISTS (
        SELECT 1 FROM sale_invoice_item s
        JOIN account_move_line l ON l.id=s.invoice_item_id
        JOIN account_move a ON a.id=l.move_id AND a.company_id=$1
        JOIN sale_stock_delivery_move_link k ON k.move_id=$3 AND k.company_id=$1
        WHERE s.sale_line_id=$4 AND s.bundle_slot IS NOT DISTINCT FROM k.bundle_slot
          AND a.state='posted' AND a.move_type='out_invoice'
          AND a.date<b.delivered_interim_from
    )
)
