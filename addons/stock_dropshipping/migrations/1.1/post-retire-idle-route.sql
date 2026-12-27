-- SPDX-License-Identifier: MIT OR Apache-2.0
-- The Dropship route has no rule: it never bought or delivered anything. A route that got its own rules stays.
WITH idle AS (
    UPDATE stock_route r SET active = FALSE, product_selectable = FALSE
    FROM ir_model_data d
    WHERE d.module = 'stock_dropshipping' AND d.name = 'route_drop_shipping' AND d.res_id = r.id
      AND NOT EXISTS (SELECT 1 FROM stock_rule s WHERE s.route_id = r.id)
    RETURNING r.id
), products AS (
    DELETE FROM stock_route_product p USING idle WHERE p.route_id = idle.id
)
DELETE FROM stock_route_categ c USING idle WHERE c.route_id = idle.id;
