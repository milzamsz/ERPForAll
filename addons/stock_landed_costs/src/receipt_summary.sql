-- The quantity and initial basis occur once per charge, count them once per move.
WITH moves AS (
    SELECT move_id,product_id,MAX(quantity) AS qty, MAX(former_cost) AS basis,
           SUM(additional_landed_cost) AS charge
    FROM stock_valuation_adjustment_lines WHERE cost_id=$1 GROUP BY move_id,product_id
), receipts AS (
    SELECT m.picking_id,a.product_id,pt.uom_id,SUM(qty) AS q,SUM(basis) AS v,SUM(charge) AS extra
    FROM moves a JOIN stock_move m ON m.id=a.move_id
    JOIN product_product pp ON pp.id=a.product_id JOIN product_template pt ON pt.id=pp.product_tmpl_id
    WHERE m.company_id=$2 GROUP BY m.picking_id,a.product_id,pt.uom_id
)
INSERT INTO stock_landed_receipt(cost_id,company_id,picking_id,product_id,uom_id,quantity,
    before_cost,landed,after_cost,before_unit,after_unit,change_pct)
SELECT $1,$2,picking_id,product_id,uom_id,q,v,extra,v+extra,round(v/q,8),round((v+extra)/q,8),
       CASE WHEN v=0 THEN '—' ELSE round(100*extra/v,2)::text || '%' END
FROM receipts
