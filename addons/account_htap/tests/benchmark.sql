-- Optional benchmark. Use a disposable database without accounting tables.
\if :{?large}
    -- VACUUM needs committed data. This mode leaves the disposable database populated.
    \set rows 2000000
\else
    \set rows 500000
    BEGIN;
\endif
CREATE TABLE account_move_line(id bigint PRIMARY KEY, move_id bigint, company_id bigint,
    parent_state text, date date, account_id bigint, journal_id bigint, partner_id bigint,
    debit numeric, credit numeric, balance numeric);
INSERT INTO account_move_line
SELECT i,i/2,i%10,'posted',date '2023-01-01'+(i%1096),i%211,i%7,i%103,10,3,7
FROM generate_series(1,:rows) i;
-- Existing source indexes used by posted-company and posted-account filters.
CREATE INDEX ON account_move_line(company_id,date) WHERE parent_state='posted';
CREATE INDEX ON account_move_line(account_id,date) WHERE parent_state='posted';
ANALYZE account_move_line;
ALTER TABLE account_move_line ADD COLUMN tax_line_id bigint, ADD COLUMN bill_commercial_only boolean;
\ir ../src/schema.sql
SELECT erp_htap.provision('account_move_line');
\if :{?large}
    VACUUM ANALYZE public.account_move_line;
    VACUUM ANALYZE erp_htap.account_move_line;
    -- Warm up once, then collect three samples.
    \ir month.sql
    \ir month.sql
    \ir month.sql
    \ir month.sql
\else
    \ir month.sql
    ROLLBACK;
\endif
