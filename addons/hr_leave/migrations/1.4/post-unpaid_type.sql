-- SPDX-License-Identifier: MIT OR Apache-2.0
-- The shipped leave types are noupdate. Mark the unpaid one; the types that a company added
-- itself are for HR to mark.
UPDATE public.hr_leave_type SET unpaid = true
 WHERE id = (SELECT res_id FROM public.ir_model_data
              WHERE module = 'hr_leave' AND name = 'type_unpaid' AND model = 'hr.leave.type');
