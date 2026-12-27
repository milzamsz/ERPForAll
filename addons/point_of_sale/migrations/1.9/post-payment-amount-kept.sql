-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Payments now say what the register kept, so that Tender Analysis leaves out the change given back.
-- Take the change of each stored receipt from its cash payments, the last one first.
WITH tender AS (
    SELECT p.id, m.kind = 'cash' AS cash, r.change,
        COALESCE(sum(p.amount) FILTER (WHERE m.kind = 'cash') OVER (
            PARTITION BY p.order_id ORDER BY p.id DESC
            ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING), 0) AS later_cash
    FROM public.pos_payment p
    JOIN public.pos_order r ON r.id = p.order_id
    JOIN public.pos_payment_method m ON m.id = p.method_id
)
UPDATE public.pos_payment AS payment
SET net_amount = payment.amount - CASE
    WHEN tender.cash THEN GREATEST(LEAST(payment.amount, tender.change - tender.later_cash), 0)
    ELSE 0 END
FROM tender
WHERE tender.id = payment.id;
