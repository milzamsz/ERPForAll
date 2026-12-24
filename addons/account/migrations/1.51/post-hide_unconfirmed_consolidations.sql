-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Runs did not store their companies. A company without a balance that has left the group cannot
-- be found again, so a run with figures needs every company until an accounting administrator
-- confirms the list.
WITH marked AS (
    UPDATE account_consolidation_run r
       SET members_to_confirm = true
     WHERE NOT EXISTS (SELECT 1 FROM account_consolidation_run_company_rel m WHERE m.run_id = r.id)
       AND (r.state <> 'draft'
            OR EXISTS (SELECT 1 FROM account_consolidation_line l WHERE l.run_id = r.id)
            OR EXISTS (SELECT 1 FROM account_consolidation_adjustment a WHERE a.run_id = r.id))
    RETURNING r.id
)
INSERT INTO account_consolidation_run_company_rel (run_id, company_id)
SELECT marked.id, c.id FROM marked CROSS JOIN res_company c;
