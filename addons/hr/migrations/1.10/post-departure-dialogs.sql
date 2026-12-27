-- SPDX-License-Identifier: MIT OR Apache-2.0
-- 1.10 lets the departure dialog archive the linked user. The schema update computes the new option as on
-- for dialogs saved before it, whose authors never saw it: it is off there.
UPDATE public.hr_departure_wizard SET archive_user = false WHERE archive_user;
