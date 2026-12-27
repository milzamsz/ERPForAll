-- SPDX-License-Identifier: MIT OR Apache-2.0
-- The matches $1 with the two items and companies of each. A match with an exchange difference and
-- the match of its exchange entry go together, whichever of the two was asked for.
WITH chosen AS (
    SELECT p.exchange_move_id, dl.move_id AS debit_entry, cl.move_id AS credit_entry
      FROM account_partial_reconcile p
      JOIN account_move_line dl ON dl.id = p.debit_move_id
      JOIN account_move_line cl ON cl.id = p.credit_move_id
     WHERE p.id = ANY($1::int8[])
), entries AS (
    SELECT exchange_move_id AS id FROM chosen WHERE exchange_move_id IS NOT NULL
    UNION
    SELECT p.exchange_move_id FROM chosen c
      JOIN account_partial_reconcile p ON p.exchange_move_id IN (c.debit_entry, c.credit_entry)
), removed AS (
    SELECT unnest($1::int8[]) AS id
    UNION
    SELECT p.id FROM entries e JOIN account_partial_reconcile p ON p.exchange_move_id = e.id
    UNION
    SELECT p.id FROM entries e JOIN account_move_line l ON l.move_id = e.id
      JOIN account_partial_reconcile p ON p.debit_move_id = l.id
    UNION
    SELECT p.id FROM entries e JOIN account_move_line l ON l.move_id = e.id
      JOIN account_partial_reconcile p ON p.credit_move_id = l.id
)
SELECT p.id::int8, p.debit_move_id::int8, p.credit_move_id::int8,
       dl.company_id::int8, cl.company_id::int8, p.exchange_move_id::int8
  FROM removed r
  JOIN account_partial_reconcile p ON p.id = r.id
  JOIN account_move_line dl ON dl.id = p.debit_move_id
  JOIN account_move_line cl ON cl.id = p.credit_move_id
