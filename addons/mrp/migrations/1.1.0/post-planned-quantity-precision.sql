-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Release stored planned quantities with more decimals than a posting may have. Open orders could
-- not take their last component or output. They get the quantities that a release stores now.
UPDATE mrp_material m
   SET planned_qty = p.quantity
  FROM (SELECT l.id,
               GREATEST(round(l.planned_qty, unit.digits),
                        round(power(10::numeric, -unit.digits), unit.digits)) AS quantity
          FROM mrp_material l
          JOIN mrp_production o ON o.id = l.production_id
           AND o.state IN ('released', 'progress', 'produced')
         CROSS JOIN (SELECT COALESCE((SELECT digits FROM decimal_precision
                                       WHERE name = 'Product Unit'), 2) AS digits) unit
         WHERE l.planned_qty > 0) p
 WHERE p.id = m.id AND m.planned_qty <> p.quantity;
