-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Header locked by Accounting. Lock lines in ID order before producing a stable digest.
-- The header holds only the id of the recipient bank account. Where the company pays, the reviewer
-- also approves the account behind it; without one the digest keeps its three parts.
WITH lines AS MATERIALIZED (
    SELECT l.* FROM account_move_line l WHERE l.move_id=$1 ORDER BY l.id FOR UPDATE
)
SELECT m.move_type, m.currency_id, c.currency_id, abs(m.amount_total),
       m.partner_id, m.journal_id, cur.name,
       encode(sha256(convert_to((jsonb_build_array(
           to_jsonb(m) - ARRAY['write_date','write_uid'],
           (SELECT jsonb_agg(to_jsonb(l) - ARRAY['write_date','write_uid'] ORDER BY l.id) FROM lines l),
           (SELECT jsonb_agg(jsonb_build_array(l.id,t.account_tax_id) ORDER BY l.id,t.account_tax_id)
            FROM lines l JOIN account_move_line_account_tax_rel t ON t.account_move_line_id=l.id)
       ) || COALESCE(
           (SELECT jsonb_build_array(jsonb_build_array(b.account_number,b.holder_name,b.bank_name,b.bank_bic))
            FROM res_partner_bank b WHERE b.id=m.partner_bank_id
              AND m.move_type IN ('in_invoice','in_receipt','out_refund')), '[]'::jsonb)
       )::text,'UTF8')), 'hex'),
       CASE WHEN m.move_type='entry'
            THEN (SELECT COALESCE(SUM(l.balance) FILTER (WHERE l.balance>0),0) FROM lines l) END,
       m.date
FROM account_move m
JOIN res_company c ON c.id=m.company_id
JOIN res_currency cur ON cur.id=m.currency_id
WHERE m.id=$1 AND m.company_id=$2 AND m.state='draft'
