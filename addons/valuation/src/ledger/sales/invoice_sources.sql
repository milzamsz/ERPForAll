-- Only direct Sales deliveries use this clearing. The original demand retains its unit
-- conversion even after the delivered quantities have been moved onto backorders.
SELECT a.id,l.id,a.company_id,l.product_id,k.sale_line_id,k.move_id,b.id,src.warehouse_id,
       round(l.quantity*m.uom_factor/m.product_uom_factor,m.product_unit_digits::integer),
       a.move_type='out_refund',l.analytic_reversal_line_id,l.delivery_lot_choice,l.delivery_return_id
FROM account_move a
JOIN account_move_line l ON l.move_id=a.id AND l.display_type='product'
JOIN sale_invoice_item i ON i.invoice_item_id=l.id
JOIN sale_order_line s ON s.id=i.sale_line_id AND s.company_id=a.company_id
JOIN sale_stock_delivery_move_link k ON k.sale_line_id=s.id AND k.company_id=a.company_id
                                   AND k.bundle_slot IS NOT DISTINCT FROM i.bundle_slot
JOIN stock_move m ON m.id=k.move_id AND m.company_id=a.company_id AND m.product_id=l.product_id
JOIN stock_location src ON src.id=m.location_id
JOIN stock_location dst ON dst.id=m.location_dest_id AND dst.usage='customer'
JOIN product_product p ON p.id=l.product_id
JOIN product_template t ON t.id=p.product_tmpl_id AND t.is_storable
LEFT JOIN stock_posting_book b ON b.company_id=a.company_id AND b.purpose='primary' AND b.published
                          AND $2::date <@ daterange(b.effective_from,b.effective_to,'[]')
                          AND b.delivered_interim_from <= $2
WHERE a.id=ANY($1) AND a.state='draft' AND a.move_type IN ('out_invoice','out_refund') AND NOT COALESCE(a.price_only_credit,false)
  AND NOT COALESCE(s.is_downpayment,false) AND src.usage IN ('internal','transit')
  -- A backdated invoice must not silently strand an existing interim posting.
  AND (b.id IS NOT NULL OR EXISTS (
      SELECT 1 FROM stock_cost_distribution d
      WHERE d.sale_line_id=s.id AND d.sale_root_move_id=k.move_id
        AND d.company_id=a.company_id AND d.delivered_cogs_id IS NOT NULL
  ) OR EXISTS (
      SELECT 1 FROM stock_cost_sale_clearing c
      WHERE c.company_id=a.company_id AND c.root_move_id=k.move_id AND NOT c.retired
  ))
ORDER BY a.company_id,l.product_id,k.move_id,a.id,l.id
