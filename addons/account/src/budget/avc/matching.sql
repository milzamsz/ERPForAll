-- Every chosen budget dimension must match a value on the same allocation slice.
-- Membership tests never multiply amounts for the additional dimensions.
WITH slices AS (
    SELECT ordinality::int4 AS n, value AS members
    FROM jsonb_array_elements($4::jsonb) WITH ORDINALITY
), ancestors AS (
    SELECT DISTINCT s.n, a.id
    FROM slices s
    CROSS JOIN LATERAL jsonb_array_elements_text(s.members) AS m(value)
    JOIN account_analytic_account leaf ON leaf.id=m.value::bigint AND leaf.company_id=$1
    JOIN account_analytic_account a ON a.company_id=leaf.company_id AND a.plan_id=leaf.plan_id
        AND (a.id=leaf.id OR (a.parent_path IS NOT NULL AND starts_with(leaf.parent_path,a.parent_path)))
)
SELECT l.id::int8, COALESCE(p.check_commitments,true), matched.slices, cur.rounding
FROM account_budget_line l
JOIN account_budget b ON b.id=l.budget_id
JOIN res_currency cur ON cur.id=l.currency_id
LEFT JOIN account_budget_profile p ON p.id=b.profile_id
CROSS JOIN LATERAL (
    SELECT ARRAY(
        SELECT s.n FROM slices s WHERE
        (l.analytic_account_id IS NULL OR EXISTS (
            SELECT 1 FROM ancestors a WHERE a.n=s.n AND a.id=l.analytic_account_id))
        AND NOT EXISTS (
            SELECT 1 FROM account_budget_line_dimension d WHERE d.budget_line_id=l.id
            AND NOT EXISTS (SELECT 1 FROM ancestors a WHERE a.n=s.n AND a.id=d.account_id)
        ) ORDER BY s.n
    ) AS slices
) matched
WHERE b.company_id=$1 AND (b.state='validate' OR l.id=ANY($6::int8[]))
  AND COALESCE(b.budget_type,'opex') IN ('opex','capex') AND $2 BETWEEN l.date_from AND l.date_to
  AND (l.account_id IS NOT NULL OR l.account_group_id IS NOT NULL OR l.asset_id IS NOT NULL OR l.analytic_account_id IS NOT NULL
       OR EXISTS (SELECT 1 FROM account_budget_line_dimension d WHERE d.budget_line_id=l.id))
  AND (l.account_id IS NULL OR l.account_id=$3)
  AND (l.account_group_id IS NULL OR EXISTS (SELECT 1 FROM account_budget_group_member gm
       WHERE gm.group_id=l.account_group_id AND gm.account_id=$3)) AND (l.asset_id IS NULL OR l.asset_id=$5)
  -- A line without account, group or asset counts what its Actual counts (fact_practical.sql).
  -- A source whose account is not known yet still reserves.
  AND (l.account_id IS NOT NULL OR l.account_group_id IS NOT NULL OR l.asset_id IS NOT NULL
       OR ($3::int8 IS NULL AND $5::int8 IS NULL) OR (b.budget_type='capex' AND $5::int8 IS NOT NULL)
       OR EXISTS (SELECT 1 FROM account_account a WHERE a.id=$3
                  AND (a.internal_group='expense' OR (b.budget_type='capex' AND a.internal_group='asset'))))
  AND cardinality(matched.slices)>0
ORDER BY l.id FOR UPDATE OF l
