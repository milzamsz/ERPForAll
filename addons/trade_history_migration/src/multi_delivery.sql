-- Each pair must be one original done outgoing move of the order's single done transfer, in the
-- line's own unit and with the quantity the evidence records. Only the order's warehouse route and
-- a customer destination qualify. One row is returned per verified pair.
SELECT l.id
FROM unnest($4::bigint[], $5::bigint[], $6::text[]) e(line, movement, qty)
JOIN sale_order_line l ON l.id=e.line AND l.order_id=$1 AND l.company_id=$3
JOIN sale_order o ON o.id=l.order_id
JOIN stock_picking p ON p.id=$2 AND p.company_id=$3
JOIN stock_warehouse w ON w.id=o.warehouse_id AND w.company_id=$3 AND w.delivery_steps='ship_only'
JOIN stock_picking_type t ON t.id=p.picking_type_id AND t.id=w.out_type_id
    AND t.company_id=$3 AND t.warehouse_id=w.id AND t.code='outgoing'
JOIN stock_location dest ON dest.id=p.location_dest_id AND dest.usage='customer'
JOIN stock_move m ON m.id=e.movement AND m.picking_id=p.id AND m.company_id=$3
JOIN product_product v ON v.id=l.product_id AND v.id=m.product_id
JOIN product_template template ON template.id=v.product_tmpl_id
WHERE p.state='done' AND p.date_done IS NOT NULL AND p.origin=o.name AND p.partner_id=o.partner_shipping_id
  AND p.location_id=w.lot_stock_id AND p.owner_id IS NULL AND p.backorder_id IS NULL AND p.return_id IS NULL
  AND NOT EXISTS (SELECT 1 FROM stock_picking child WHERE child.backorder_id=p.id OR child.return_id=p.id)
  AND NOT EXISTS (SELECT 1 FROM stock_warehouse_transfer_stage stage WHERE stage.root_id=p.id OR stage.picking_id=p.id)
  AND m.state='done' AND m.uom_id=l.product_uom_id AND m.quantity=e.qty::numeric
  AND m.location_id=p.location_id AND m.location_dest_id=p.location_dest_id
  AND m.done_at IS NOT NULL AND m.backorder_root_move_id IS NULL AND m.origin_returned_move_id IS NULL
  AND m.is_scrap IS NOT TRUE AND m.is_inventory IS NOT TRUE
  AND NOT EXISTS (SELECT 1 FROM stock_move_move_rel chain WHERE chain.move_orig_id=m.id OR chain.move_dest_id=m.id)
  AND NOT template.is_prepacked_bundle AND template.tracking='none'
  AND l.bundle_snapshot IS NULL AND l.display_type IS NULL AND NOT l.is_downpayment
