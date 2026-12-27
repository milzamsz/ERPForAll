-- Stock on hand that meets another control account or cost method on the present day or on a day
-- when a posting rule starts or ends. $1 limits the products, $2 the books to those of rules.
WITH book AS (
    SELECT b.id,b.effective_to,(CURRENT_TIMESTAMP AT TIME ZONE COALESCE(NULLIF(c.tz,''),'UTC'))::date AS today
      FROM stock_posting_book b JOIN res_company c ON c.id=b.company_id
     WHERE b.published AND b.purpose<>'simulation'
       AND ($2::bigint[] IS NULL OR b.id IN (
            SELECT book_id FROM stock_posting_rule
             WHERE id=ANY($2) AND (asset_id IS NOT NULL OR method IS NOT NULL OR assign_class_id IS NOT NULL)))
), boundary AS (
    SELECT DISTINCT b.id,greatest(b.today,change.day) AS day
      FROM book b JOIN stock_posting_rule r ON r.book_id=b.id AND r.published
     CROSS JOIN LATERAL (VALUES (r.effective_from),(r.effective_to+1)) change(day)
     WHERE (r.asset_id IS NOT NULL OR r.method IS NOT NULL OR r.assign_class_id IS NOT NULL)
       AND change.day IS NOT NULL
       AND (b.effective_to IS NULL OR b.effective_to>=greatest(b.today,change.day))
)
SELECT DISTINCT held.book_id,held.product_id,held.cost_site_id,held.method,held.asset_account_id,
       selected.method,selected.asset_id::bigint,template.name->>'en_US'
  FROM stock_cost_pool held
  JOIN boundary ON boundary.id=held.book_id
  JOIN product_product variant ON variant.id=held.product_id
  JOIN product_template template ON template.id=variant.product_tmpl_id
 CROSS JOIN LATERAL (
    SELECT (array_agg(ranked.method) FILTER (WHERE ranked.method IS NOT NULL))[1] AS method,
           (array_agg(ranked.asset_id) FILTER (WHERE ranked.asset_id IS NOT NULL))[1] AS asset_id
      FROM ({effective}) ranked
 ) selected
 WHERE (held.quantity<>0 OR held.value<>0)
   AND ($1::bigint[] IS NULL OR template.id=ANY($1))
   AND (selected.method<>held.method OR selected.asset_id<>held.asset_account_id)
