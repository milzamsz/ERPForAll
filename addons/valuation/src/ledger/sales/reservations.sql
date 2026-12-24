WITH reservations AS (
    SELECT COALESCE(s.lot_id,l.lot_id) AS lot_id,
           sum(CASE WHEN s.id IS NULL THEN l.quantity_product_uom ELSE 1::numeric END) AS quantity,
           min(l.id) AS first_line
    FROM stock_move m
    JOIN stock_move_line l ON l.move_id=m.id AND l.company_id=m.company_id
    LEFT JOIN stock_move_line_serial s ON s.line_id=l.id AND s.active
    WHERE m.company_id=$1 AND COALESCE(m.backorder_root_move_id,m.id)=$2
      AND m.state NOT IN ('done','cancel') AND l.active AND l.membership='open'
      AND COALESCE(s.lot_id,l.lot_id) IS NOT NULL
    GROUP BY 1
), booked AS (
    SELECT lot_id,sum(quantity) AS quantity
    FROM stock_cost_sale_clearing
    WHERE company_id=$1 AND root_move_id=$2 AND distribution_id IS NULL AND NOT retired
    GROUP BY lot_id
)
SELECT r.lot_id,r.quantity-COALESCE(b.quantity,0)
FROM reservations r LEFT JOIN booked b ON b.lot_id=r.lot_id
WHERE r.quantity>COALESCE(b.quantity,0)
ORDER BY r.first_line,r.lot_id
