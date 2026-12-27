-- SPDX-License-Identifier: MIT OR Apache-2.0
-- A single statutory journal, with no bank, receivable or other balance sheet item except equity.
WITH lines AS (
    SELECT l.account_id, a.internal_group, l.balance, l.analytic_reversal_line_id AS original,
           o.move_id AS source, COALESCE(m.is_closing_entry AND m.state='posted'
               AND m.company_id=$2 AND o.account_id=l.account_id AND o.balance=-l.balance,false) AS exact
      FROM account_move_line l JOIN account_account a ON a.id=l.account_id
      JOIN account_journal j ON j.id=l.journal_id AND j.journal_group_id IS NULL
      LEFT JOIN account_move_line o ON o.id=l.analytic_reversal_line_id
      LEFT JOIN account_move m ON m.id=o.move_id
     WHERE l.move_id=$1
), transfers AS (
    SELECT account_id, SUM(balance) AS amount FROM lines
     WHERE internal_group IN ('income','expense') GROUP BY account_id
), balances AS (
    SELECT l.account_id, SUM(l.balance) AS amount
      FROM account_move_line l JOIN transfers t ON t.account_id=l.account_id
      JOIN account_journal j ON j.id=l.journal_id AND j.journal_group_id IS NULL
     WHERE l.company_id=$2 AND l.parent_state='posted' AND l.date BETWEEN $3 AND $4
     GROUP BY l.account_id
)
SELECT bool_and(exact) AND count(DISTINCT source)=1 AND count(DISTINCT original)=count(*)
       AND count(*)=(SELECT count(*) FROM account_move_line o WHERE o.move_id=(SELECT min(source) FROM lines) AND o.account_id IS NOT NULL),
       bool_and(internal_group IN ('income','expense','equity')) AND bool_or(internal_group='equity')
       AND bool_or(internal_group IN ('income','expense')) AND bool_and(original IS NULL)
       AND NOT EXISTS (SELECT FROM transfers t LEFT JOIN balances b USING (account_id)
                        WHERE t.amount=0 OR b.amount IS DISTINCT FROM -t.amount)
  FROM lines HAVING count(*)>0
