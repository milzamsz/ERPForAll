-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Benchmark only. Keep the same ORM, access rules, options and routing overhead.
-- PostgreSQL inlines these simple views into scans of the original public tables.
BEGIN;
ALTER TABLE erp_htap.account_move RENAME TO bench_htap_move;
ALTER TABLE erp_htap.account_move_line RENAME TO bench_htap_line;
CREATE VIEW erp_htap.account_move WITH (security_invoker=true) AS SELECT * FROM public.account_move;
CREATE VIEW erp_htap.account_move_line WITH (security_invoker=true) AS SELECT * FROM public.account_move_line;
COMMIT;
