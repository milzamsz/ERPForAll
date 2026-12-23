-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Every run executed so far translated historical balances at one rate of the period end. Locked
-- runs keep that; an executed one is executed again before it can be locked.
UPDATE account_consolidation_run
   SET historical_method = 'period_end'
 WHERE state <> 'draft'
   AND historical_method IS DISTINCT FROM 'period_end'
   AND compared_run_id IS NULL
   AND NOT EXISTS (SELECT 1 FROM account_consolidation_line l
                    WHERE l.run_id = account_consolidation_run.id AND l.rate_detail IS NOT NULL);
