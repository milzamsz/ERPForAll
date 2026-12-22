-- Compare the same posted monthly activity on both paths.
EXPLAIN (ANALYZE, BUFFERS, COSTS OFF, TIMING OFF)
SELECT account_id,sum(debit),sum(credit) FROM public.account_move_line
WHERE company_id=1 AND parent_state='posted' AND date >= '2024-02-01' AND date < '2024-03-01'
GROUP BY account_id;
EXPLAIN (ANALYZE, BUFFERS, COSTS OFF, TIMING OFF)
SELECT account_id,sum(debit),sum(credit) FROM erp_htap.account_move_line
WHERE company_id=1 AND parent_state='posted' AND date >= '2024-02-01' AND date < '2024-03-01'
GROUP BY account_id;
