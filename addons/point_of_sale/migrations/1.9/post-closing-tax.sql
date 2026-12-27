-- SPDX-License-Identifier: MIT OR Apache-2.0
-- A closing entry booked the tax of receipts without an invoice on the tax account and did not say
-- which tax it was, so the tax report left it out. Name the tax on the items that hold exactly one.
-- An item that mixes taxes or income stays as it is, and so do a period whose taxes are locked,
-- because it may have been filed, and an entry that was reversed.
WITH part AS (
    SELECT s.move_id,
        COALESCE((e.value->>'account_id')::int8, (l.value->>'income_account_id')::int8) AS account_id,
        (e.value->>'tax_id')::int8 AS tax_id,
        CASE WHEN o.state = 'refund' THEN 1 ELSE -1 END * (e.value->>'amount')::numeric AS amount
    FROM public.pos_session s
    JOIN public.pos_order o ON o.settlement_session_id = s.id AND o.invoice_id IS NULL
    CROSS JOIN LATERAL jsonb_array_elements(o.pricing::jsonb->'lines') AS l
    CROSS JOIN LATERAL jsonb_array_elements(l.value->'entries') AS e
    WHERE s.move_id IS NOT NULL
), booked AS (
    SELECT move_id, account_id, min(tax_id) AS tax_id, sum(amount) AS amount
    FROM part
    WHERE amount <> 0
    GROUP BY move_id, account_id
    HAVING count(DISTINCT tax_id) = 1 AND sum(amount) <> 0
), reversal AS MATERIALIZED (
    -- Only a full reversal has a link to its entry; the other ones name it in their reference.
    SELECT company_id, full_reversal_of_id, ref
    FROM public.account_move
    WHERE state <> 'cancel'
      AND (full_reversal_of_id IS NOT NULL OR starts_with(ref, 'Reversal of '))
)
UPDATE public.account_move_line AS item
SET tax_repartition_line_id = share.id, tax_line_id = share.tax_id
FROM booked
CROSS JOIN LATERAL (
    SELECT r.id, r.tax_id
    FROM public.account_tax_repartition_line r
    WHERE r.tax_id = booked.tax_id AND r.document_type = 'invoice' AND r.repartition_type = 'tax'
    ORDER BY r.account_id IS NOT DISTINCT FROM booked.account_id DESC, r.sequence, r.id
    LIMIT 1
) AS share
WHERE item.move_id = booked.move_id
  AND item.account_id = booked.account_id
  AND item.partner_id IS NULL
  AND item.tax_repartition_line_id IS NULL
  AND item.balance = booked.amount
  AND NOT EXISTS (
    SELECT 1
    FROM public.account_move closing
    JOIN reversal ON reversal.company_id = closing.company_id
      AND (reversal.full_reversal_of_id = closing.id
        OR starts_with(reversal.ref, 'Reversal of ' || closing.name))
    WHERE closing.id = item.move_id
  )
  AND NOT EXISTS (
    SELECT 1
    FROM public.res_company own
    JOIN public.res_company locking
      ON locking.id = ANY (string_to_array(rtrim(own.parent_path, '/'), '/')::int8[])
    WHERE own.id = item.company_id
      AND item.date <= GREATEST(
        locking.tax_lock_date, locking.fiscalyear_lock_date, locking.hard_lock_date)
  );
