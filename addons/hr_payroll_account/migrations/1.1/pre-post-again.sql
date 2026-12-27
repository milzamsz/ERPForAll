-- SPDX-License-Identifier: MIT OR Apache-2.0
-- A batch whose posting was reversed can be posted again. An index keeps one posting that counts.
ALTER TABLE hr_payroll_posting DROP CONSTRAINT IF EXISTS hr_payroll_posting_run;
