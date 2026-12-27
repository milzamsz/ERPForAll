-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Changing the cash account of a register left its cash payment methods on the old account, so one
-- drawer was booked on two accounts. The methods follow their register from the next closing on.
-- Entries that are already posted stay as they are.
UPDATE public.pos_payment_method AS method
SET account_id = register.cash_account_id
FROM public.pos_config register
WHERE register.id = method.config_id
  AND method.kind = 'cash'
  AND method.account_id <> register.cash_account_id;
