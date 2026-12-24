-- Both publication and actual posting use the same role, currency and ownership checks.
WITH configuration AS ({source})
SELECT 1
  FROM configuration v JOIN res_company c ON c.id=v.company_id
  LEFT JOIN account_journal j ON j.id=v.journal_id
 WHERE (
       (v.journal_id IS NOT NULL AND
        (NOT j.active OR j.type<>'general' OR j.company_id<>c.id
         OR (j.currency_id IS NOT NULL AND j.currency_id<>c.currency_id)))
    OR (v.analytic_account_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM account_analytic_account ac JOIN account_analytic_plan plan ON plan.id=ac.plan_id
         WHERE ac.id=v.analytic_account_id AND ac.company_id=c.id AND ac.active AND NOT ac.lock_primary_costs
           AND (ac.valid_from IS NULL OR v.effective_from >= ac.valid_from)
           AND (ac.valid_to IS NULL OR v.effective_from <= ac.valid_to)
           AND (plan.company_id IS NULL OR plan.company_id=c.id) AND plan.default_applicability<>'unavailable'))
    OR EXISTS (
       SELECT 1 FROM (VALUES
             (v.delivered_interim_id,'asset'),(v.asset_id,'asset'),(v.grni_id,'grni'),(v.cogs_id,'expense'),
             (v.adjustment_id,'expense'),(v.variance_id,'expense'),(v.nrv_expense_id,'expense'),
             (v.nrv_allowance_id,'asset'),(v.opening_id,'opening'),(v.wip_id,'asset'),(v.landed_cost_id,'clearing')
       ) role(id,kind) JOIN account_account a ON a.id=role.id
       WHERE NOT a.active OR (a.currency_id IS NOT NULL AND a.currency_id<>c.currency_id)
          OR NOT EXISTS (SELECT 1 FROM account_account_res_company_rel rel
                          JOIN res_company co ON co.id=rel.res_company_id
                          WHERE rel.account_account_id=a.id AND
                            (c.id=co.id OR starts_with(c.parent_path,co.parent_path)))
          OR CASE role.kind
               WHEN 'asset' THEN a.account_type<>'asset_current'
               WHEN 'grni' THEN a.account_type NOT IN ('liability_current','asset_current')
               WHEN 'expense' THEN a.account_type NOT IN ('expense','expense_direct_cost','expense_other')
               WHEN 'opening' THEN a.account_type NOT IN ('equity','equity_unaffected','asset_current','liability_current')
               WHEN 'clearing' THEN a.account_type NOT IN ('asset_current','liability_current')
               ELSE true
             END))
