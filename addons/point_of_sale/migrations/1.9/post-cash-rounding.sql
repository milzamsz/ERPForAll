-- SPDX-License-Identifier: MIT OR Apache-2.0
-- The register's new rule is optional. Existing receipts were settled at face value.
UPDATE public.pos_order SET cash_rounding = 0 WHERE cash_rounding IS NULL;
