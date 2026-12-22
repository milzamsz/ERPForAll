-- SPDX-License-Identifier: MIT OR Apache-2.0
BEGIN;
DROP VIEW erp_htap.account_move, erp_htap.account_move_line;
ALTER TABLE erp_htap.bench_htap_move RENAME TO account_move;
ALTER TABLE erp_htap.bench_htap_line RENAME TO account_move_line;
COMMIT;
