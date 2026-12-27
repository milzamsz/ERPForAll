-- SPDX-License-Identifier: MIT OR Apache-2.0
-- One person can be hired from more than one application over time.
ALTER TABLE hr_applicant DROP CONSTRAINT IF EXISTS hr_applicant_hired_employee;
