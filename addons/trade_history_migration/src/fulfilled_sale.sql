-- Every claimed item must belong to this sale and its exact stock or accounting document.
WITH original_moves AS (
    SELECT * FROM unnest($3::bigint[], $4::bigint[], $5::text[]) AS x(id,line,qty)
), original_items AS (
    SELECT * FROM unnest($6::bigint[], $7::bigint[], $8::text[], $9::bigint[]) AS x(id,line,qty,invoice)
), shipment AS (
    SELECT p.* FROM sale_order o
    JOIN stock_warehouse w ON w.id=o.warehouse_id AND w.company_id=o.company_id AND w.delivery_steps='ship_only'
    JOIN stock_picking p ON p.id=$2 AND p.company_id=o.company_id AND p.picking_type_id=w.out_type_id
    JOIN stock_picking_type t ON t.id=p.picking_type_id AND t.warehouse_id=w.id
        AND t.company_id=o.company_id AND t.code='outgoing'
    JOIN stock_location dst ON dst.id=p.location_dest_id AND dst.usage='customer'
    WHERE o.id=$1 AND p.state='done' AND p.location_id=w.lot_stock_id
        AND p.origin=o.name AND p.partner_id=o.partner_shipping_id AND p.date_done>=o.date_order
        AND p.owner_id IS NULL AND p.backorder_id IS NULL AND p.return_id IS NULL
        AND NOT EXISTS (SELECT FROM stock_picking child WHERE child.backorder_id=p.id OR child.return_id=p.id)
        AND NOT EXISTS (SELECT FROM stock_warehouse_transfer_stage stage WHERE stage.root_id=p.id OR stage.picking_id=p.id)
), goods AS (
    SELECT l.* FROM sale_order_line l
    JOIN product_product v ON v.id=l.product_id
    JOIN product_template t ON t.id=v.product_tmpl_id AND t.type='consu' AND t.is_prepacked_bundle IS NOT TRUE
    WHERE l.order_id=$1 AND l.display_type IS NULL AND NOT l.is_downpayment AND l.bundle_snapshot IS NULL
), shipped AS (
    SELECT x.line, m.quantity AS amount
    FROM original_moves x JOIN goods l ON l.id=x.line
    JOIN shipment p ON p.company_id=l.company_id
    JOIN stock_move m ON m.id=x.id AND m.picking_id=p.id AND m.company_id=p.company_id
    WHERE m.product_id=l.product_id AND m.uom_id=l.product_uom_id
        AND m.state='done' AND m.picked AND m.done_at=p.date_done
        AND m.location_id=p.location_id AND m.location_dest_id=p.location_dest_id
        AND m.quantity=x.qty::numeric AND m.quantity=m.product_uom_qty
        AND m.origin_returned_move_id IS NULL AND m.backorder_root_move_id IS NULL
        AND m.is_scrap IS NOT TRUE AND m.is_inventory IS NOT TRUE
        AND NOT EXISTS (SELECT FROM stock_move_move_rel dep WHERE dep.move_dest_id=m.id OR dep.move_orig_id=m.id)
), billed AS (
    SELECT x.line, i.quantity AS amount
    FROM original_items x JOIN goods l ON l.id=x.line
    JOIN account_move_line i ON i.id=x.id AND i.move_id=x.invoice AND i.company_id=l.company_id
    WHERE i.display_type='product' AND i.product_id=l.product_id AND i.product_uom_id=l.product_uom_id
        AND i.quantity=x.qty::numeric AND i.price_unit=l.price_unit AND COALESCE(i.discount,0)=COALESCE(l.discount,0)
)
SELECT l.id, l.product_uom_qty,
    COALESCE((SELECT sum(amount) FROM shipped WHERE line=l.id),0),
    COALESCE((SELECT sum(amount) FROM billed WHERE line=l.id),0)
FROM goods l
WHERE (SELECT count(*) FROM shipped)=(SELECT count(*) FROM original_moves)
  AND (SELECT count(*) FROM billed)=(SELECT count(*) FROM original_items)
ORDER BY l.id
