WITH images AS (
  SELECT $1::text::jsonb AS old, $2::text::jsonb AS new
), entry AS (
  SELECT old,new,coalesce(new,old) AS v,
    CASE WHEN new IS NULL THEN 'Delete draft'
         WHEN old IS NULL AND (new->>'published')::boolean THEN 'Create and publish'
         WHEN old IS NULL THEN 'Create'
         WHEN old->>'published' IS DISTINCT FROM new->>'published'
           THEN CASE WHEN (new->>'published')::boolean THEN 'Publish' ELSE 'Unpublish' END
         WHEN old->>'effective_to' IS DISTINCT FROM new->>'effective_to' THEN 'End date'
         WHEN $6 THEN 'Account revision' ELSE 'Edit' END AS action
  FROM images WHERE old IS DISTINCT FROM new
)
INSERT INTO stock_posting_revision(company_id,book_id,rule_id,action,actor_id,actor_name,changed_at,effective_from,account_change,reason,before_values,after_values,changes)
SELECT (v->>'company_id')::bigint, coalesce(v->>'book_id',v->>'id')::bigint,
       CASE WHEN v ? 'book_id' THEN (v->>'id')::bigint END,action,$4,
       (SELECT coalesce(to_jsonb(u)->>'name',p.name,u.login) FROM res_users u LEFT JOIN res_partner p ON p.id=u.partner_id WHERE u.id=$4),
       now() AT TIME ZONE 'UTC', coalesce($3::date, CASE WHEN action='End date' THEN (v->>'effective_to')::date ELSE (v->>'effective_from')::date END),
       $6, $5,old::text,new::text,
       (SELECT string_agg(k || ' · ' || coalesce(old->>k,'—') || ' → ' || coalesce(new->>k,'—'),chr(10) ORDER BY k)
          FROM jsonb_object_keys(v) AS fields(k) WHERE old->k IS DISTINCT FROM new->k)
FROM entry
