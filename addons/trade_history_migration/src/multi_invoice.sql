-- Each item must be one product line of an original invoice of this order, with the same product,
-- unit, price, discount and quantity as its sales line. One row is returned per verified item.
SELECT i.id
FROM unnest($2::bigint[], $3::bigint[], $4::text[], $5::bigint[]) e(item, line, qty, invoice)
JOIN sale_order o ON o.id=$1
JOIN sale_order_line s ON s.id=e.line AND s.order_id=o.id AND s.company_id=o.company_id
-- Validate unshipped lines too. They never enter the delivery query.
JOIN product_product v ON v.id=s.product_id
JOIN product_template t ON t.id=v.product_tmpl_id AND t.type='consu' AND t.tracking='none' AND NOT t.is_prepacked_bundle
JOIN account_move_line i ON i.id=e.item AND i.move_id=e.invoice AND i.company_id=o.company_id AND i.display_type='product'
JOIN account_move m ON m.id=i.move_id AND m.company_id=o.company_id
WHERE m.move_type='out_invoice' AND m.state='posted' AND m.partner_id IS NOT DISTINCT FROM o.partner_invoice_id
  AND m.currency_id IS NOT DISTINCT FROM o.currency_id
  AND s.display_type IS NULL AND NOT COALESCE(s.is_downpayment,false) AND s.bundle_snapshot IS NULL
  AND s.product_id IS NOT NULL AND s.product_id=i.product_id
  AND s.product_uom_id IS NOT DISTINCT FROM i.product_uom_id
  AND i.quantity=e.qty::numeric
  AND s.price_unit IS NOT DISTINCT FROM i.price_unit
  AND COALESCE(s.discount,0)=COALESCE(i.discount,0)
