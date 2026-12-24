-- Bindings are book, product variant, site, accounting date, event, loss location. Rank account rules by
-- scope, then location and operation. Journal overrides can only live at company scope.
WITH dated_book AS (
  SELECT (jsonb_populate_record(b,coalesce(history.before_values::jsonb,'{}'::jsonb))).*
    FROM stock_posting_book b
    LEFT JOIN LATERAL (
      SELECT (SELECT jsonb_object_agg(key,value) FROM jsonb_each(before_values::jsonb)
                WHERE key=ANY(ARRAY['journal_id','asset_id','grni_id','cogs_id','adjustment_id',
                    'variance_id','nrv_expense_id','nrv_allowance_id','opening_id','wip_id',
                    'landed_cost_id','analytic_account_id','delivered_interim_id','delivered_interim_from'])) AS before_values
      FROM stock_posting_revision
       WHERE book_id=b.id AND rule_id IS NULL AND account_change AND effective_from>$4
       ORDER BY effective_from,id LIMIT 1
    ) history ON true
   WHERE b.id=$1
), dated_rules AS (
  SELECT (jsonb_populate_record(r,coalesce(history.before_values::jsonb,'{}'::jsonb))).*
    FROM stock_posting_rule r
    LEFT JOIN LATERAL (
      SELECT (SELECT jsonb_object_agg(key,value) FROM jsonb_each(before_values::jsonb)
                WHERE key=ANY(ARRAY['journal_id','asset_id','grni_id','cogs_id','adjustment_id',
                    'variance_id','nrv_expense_id','nrv_allowance_id','opening_id','wip_id',
                    'landed_cost_id','analytic_account_id','delivered_interim_id','delivered_interim_from'])) AS before_values
      FROM stock_posting_revision
       WHERE rule_id=r.id AND account_change AND effective_from>$4
       ORDER BY effective_from,id LIMIT 1
    ) history ON true
   WHERE r.book_id=$1 AND r.published AND NOT COALESCE(r.retired_vendor_bill,false)
), item AS (
  SELECT p.id, t.id AS template_id, c.parent_path
    FROM product_product p JOIN product_template t ON t.id = p.product_tmpl_id
    LEFT JOIN product_category c ON c.id = t.categ_id
   WHERE p.id = $2
), candidates AS (
  SELECT r.*, CASE
     WHEN r.variant_id IS NOT NULL THEN 4
     WHEN r.template_id IS NOT NULL THEN 3
     WHEN r.category_id IS NOT NULL THEN 2
     WHEN r.class_id IS NOT NULL THEN 1
     ELSE 0 END AS rank,
     length(cat.parent_path) AS specificity
    FROM dated_rules r CROSS JOIN item
    LEFT JOIN product_category cat ON cat.id=r.category_id
   WHERE r.book_id=$1 AND r.published
     AND r.effective_from <= $4 AND (r.effective_to IS NULL OR r.effective_to >= $4)
     AND (r.loss_location_id IS NULL OR r.loss_location_id=$6)
     AND (r.site_id IS NULL OR r.site_id=$3)
     AND (r.event IS NULL OR r.event=$5)
     AND (r.variant_id IS NULL OR r.variant_id=item.id)
     AND (r.template_id IS NULL OR r.template_id=item.template_id)
     AND (r.category_id IS NULL OR starts_with(item.parent_path,cat.parent_path))
), assigned AS (
  SELECT assign_class_id FROM candidates WHERE assign_class_id IS NOT NULL
   ORDER BY rank DESC, specificity DESC NULLS LAST LIMIT 1
)
SELECT id, journal_id,asset_id,grni_id,cogs_id,adjustment_id,variance_id,
       nrv_expense_id,nrv_allowance_id,opening_id,wip_id,landed_cost_id,method,analytic_account_id,delivered_interim_id
  FROM (
    SELECT id, journal_id,asset_id,grni_id,cogs_id,adjustment_id,variance_id,
           nrv_expense_id,nrv_allowance_id,opening_id,wip_id,landed_cost_id,method,analytic_account_id,delivered_interim_id,
           rank,specificity,loss_location_id IS NOT NULL AS at_loss,site_id IS NOT NULL AS at_site,event IS NOT NULL AS at_event
      FROM candidates WHERE class_id IS NULL OR class_id=(SELECT assign_class_id FROM assigned)
    UNION ALL
    SELECT NULL,journal_id,asset_id,grni_id,cogs_id,adjustment_id,variance_id,
           nrv_expense_id,nrv_allowance_id,opening_id,wip_id,landed_cost_id,method,analytic_account_id,delivered_interim_id,
           -1,NULL,false,false,false FROM dated_book WHERE id=$1
  ) effective
ORDER BY rank DESC,specificity DESC NULLS LAST,at_loss DESC,at_site DESC,at_event DESC,id
