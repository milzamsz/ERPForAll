-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Advances posted before 1.49 lack the mark that keeps them out of the revaluation, and a rate
-- difference of their deductions sits in entries that a credit note does not reverse. They are not
-- converted. The upgrade stops before any change, and a credit note does not help: such a database
-- stays on its release until both kinds of advances are supported. A database without order advances
-- has no such table or no such row, and a second run finds the same.
DO $$
BEGIN
    IF to_regclass('public.account_advance_request') IS NOT NULL THEN
        IF EXISTS (SELECT FROM public.account_advance_request r
                     JOIN public.account_move m ON m.id = r.move_id
                    WHERE m.state = 'posted') THEN
            RAISE EXCEPTION 'This database has posted order advances from before Accounting 1.49. They cannot be upgraded yet.';
        END IF;
    END IF;
END
$$;
