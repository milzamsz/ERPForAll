-- Never select a job payload, traceback or free-text error into the read model.
-- Only a matching marker written by the item handler identifies a blocker.
SELECT p.id, p.state, j.state, j.attempts, j.max_attempts, j.last_error_code,
       j.last_error_at AT TIME ZONE 'UTC',
       CASE WHEN j.item_error THEN j.blocker = p.id END
  FROM stock_cost_publication p
  LEFT JOIN LATERAL (
    SELECT j.state, j.attempts, j.max_attempts, j.last_error_code, j.last_error_at,
           head.id AS blocker, j.last_error = concat($3::text,head.id) AS item_error
      FROM erp_job j
      LEFT JOIN LATERAL (
        SELECT id FROM stock_cost_publication
         WHERE j.last_error_code IS NOT NULL AND company_id=p.company_id
           AND batch_key=p.batch_key AND state='pending'
         ORDER BY id LIMIT 1
      ) head ON TRUE
     WHERE p.state='pending' AND j.kind=$2 AND j.run_as_company=p.company_id
       AND j.dedup_key=concat('inventory-',p.company_id,'-',p.batch_key)
     ORDER BY (j.state <> 'dead') DESC, j.id DESC LIMIT 1
  ) j ON TRUE
 WHERE p.id=ANY($1)
