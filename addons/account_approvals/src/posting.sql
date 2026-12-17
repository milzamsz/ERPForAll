-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Header locked by Accounting. Lock lines in ID order before producing a stable digest.
WITH lines AS MATERIALIZED (
    SELECT l.* FROM account_move_line l WHERE l.move_id=$1 ORDER BY l.id FOR UPDATE
)
SELECT m.move_type, m.currency_id, c.currency_id, abs(m.amount_total),
       m.partner_id, m.journal_id, cur.name,
       encode(sha256(convert_to(jsonb_build_array(
           to_jsonb(m) - ARRAY['write_date','write_uid'],
           (SELECT jsonb_agg(to_jsonb(l) - ARRAY['write_date','write_uid'] ORDER BY l.id) FROM lines l),
           (SELECT jsonb_agg(jsonb_build_array(l.id,t.account_tax_id) ORDER BY l.id,t.account_tax_id)
            FROM lines l JOIN account_move_line_account_tax_rel t ON t.account_move_line_id=l.id)
       )::text,'UTF8')), 'hex')
FROM account_move m
JOIN res_company c ON c.id=m.company_id
JOIN res_currency cur ON cur.id=m.currency_id
WHERE m.id=$1 AND m.company_id=$2 AND m.state='draft'
