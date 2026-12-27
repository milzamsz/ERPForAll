-- SPDX-License-Identifier: MIT OR Apache-2.0
-- A control point applied only to the revision that it was made for. Link the operations of later
-- revisions to it, where the product, the sequence and the name are the same. An operation that
-- got a control point of its own in the meantime keeps only that one, so nothing is inspected twice.
WITH operation AS (
    SELECT op.id, b.company_id, b.product_id, op.sequence, op.name,
           EXISTS (SELECT 1 FROM quality_point q WHERE q.mrp_operation_id = op.id
                      AND q.inspection_scope = 'production' AND q.active) AS controlled
      FROM mrp_routing_operation op JOIN mrp_bom b ON b.id = op.bom_id
), linked AS (
    SELECT id, coalesce(max(id) FILTER (WHERE controlled) OVER earlier, min(id) OVER earlier) AS origin
      FROM operation
    WINDOW earlier AS (PARTITION BY company_id, product_id, sequence, name ORDER BY id)
)
UPDATE mrp_routing_operation op
   SET origin_id = linked.origin
  FROM linked
 WHERE linked.id = op.id AND linked.origin <> op.id AND op.origin_id IS NULL;
