-- Validate movement edges independently before summing the original received quantity.
WITH delivered AS (
    SELECT item.line, SUM(m.quantity) AS quantity,
        BOOL_AND((m.product_id, m.uom_id, m.company_id) IS NOT DISTINCT FROM
                 (l.product_id, l.uom_id, l.company_id)) AS matches
    FROM unnest($2::bigint[], $3::bigint[]) AS item(move, line)
    JOIN stock_move m ON m.id=item.move
    JOIN purchase_order_line l ON l.id=item.line
    GROUP BY item.line
)
SELECT l.id, CASE
    WHEN l.display_type IN ('line_note','line_section') AND l.product_qty=0 AND l.product_id IS NULL THEN 'layout'
    WHEN l.display_type IS NULL AND pt.type='service' AND l.qty_received_method='manual' THEN 'service'
    WHEN l.display_type IS NULL AND pt.type='consu' AND d.matches IS NOT FALSE THEN 'goods'
    ELSE 'unsupported'
END, d.quantity
FROM purchase_order_line l
LEFT JOIN product_product p ON p.id=l.product_id
LEFT JOIN product_template pt ON pt.id=p.product_tmpl_id
LEFT JOIN delivered d ON d.line=l.id
WHERE l.order_id=$1 ORDER BY l.id
