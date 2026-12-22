-- Run with psql -X -v ON_ERROR_STOP=1 in a disposable PostgreSQL 18 database.
BEGIN;
CREATE TABLE account_move(id bigint PRIMARY KEY, company_id bigint, state text, date date, journal_id bigint);
CREATE TABLE account_move_line(id bigint PRIMARY KEY, move_id bigint REFERENCES account_move ON DELETE CASCADE,
    company_id bigint, parent_state text, date date, account_id bigint, journal_id bigint,
    partner_id bigint, debit numeric GENERATED ALWAYS AS (greatest(balance,0)) VIRTUAL,
    credit numeric GENERATED ALWAYS AS (-least(balance,0)) VIRTUAL, balance numeric);
INSERT INTO account_move VALUES (1,1,'posted','2024-02-29',1);
INSERT INTO account_move_line VALUES (1,1,1,'posted','2024-02-29',5,1,1,DEFAULT,DEFAULT,1.23);
ALTER TABLE account_move_line ADD COLUMN tax_line_id bigint, ADD COLUMN bill_commercial_only boolean;
ALTER TABLE account_move ADD COLUMN move_type text, ADD COLUMN partner_id bigint,
    ADD COLUMN amount_untaxed numeric, ADD COLUMN amount_tax numeric,
    ADD COLUMN amount_total numeric, ADD COLUMN amount_residual numeric;
\ir ../src/schema.sql
SELECT erp_htap.provision('account_move');
SELECT erp_htap.provision('account_move_line');
SELECT erp_htap.provision('account_move_line');
DO $$
BEGIN
    ASSERT (SELECT tableoid::regclass::text = 'erp_htap.account_move_line_202402'
              FROM erp_htap.account_move_line WHERE id=1);
    INSERT INTO account_move_line(id,move_id) VALUES (2,1);
    UPDATE account_move_line SET date = '2024-02-29' WHERE id=2;
    UPDATE account_move SET date = '2024-03-01' WHERE id=1;
    UPDATE account_move_line SET date = '2024-03-01', balance = -9.87 WHERE move_id=1;
    ASSERT (SELECT sum(credit)=19.74 AND sum(debit)=0 FROM erp_htap.account_move_line);
    PERFORM erp_htap.provision('account_move');
    PERFORM erp_htap.provision('account_move_line');
    ASSERT (SELECT count(*)=2 FROM erp_htap.account_move_line_202403);
    ASSERT (SELECT count(*)=1 FROM erp_htap.account_move_202403);
END $$;
SAVEPOINT posting;
DELETE FROM account_move;
DO $$ BEGIN ASSERT NOT EXISTS (SELECT FROM erp_htap.account_move_line); END $$;
ROLLBACK TO posting;
CREATE ROLE projection_reader NOLOGIN;
CREATE ROLE former_reader NOLOGIN;
GRANT SELECT ON public.account_move, public.account_move_line TO projection_reader;
GRANT USAGE ON SCHEMA erp_htap TO former_reader;
GRANT SELECT ON erp_htap.account_move, erp_htap.account_move_line TO former_reader;
GRANT USAGE ON SCHEMA erp_htap TO projection_reader;
GRANT SELECT ON erp_htap.account_move, erp_htap.account_move_line TO projection_reader;
ALTER TABLE account_move_line ADD COLUMN extension_field integer DEFAULT 7;
SELECT erp_htap.provision('account_move_line');
SELECT erp_htap.provision('account_move');
DO $$ BEGIN
    ASSERT NOT has_table_privilege('former_reader','erp_htap.account_move','SELECT');
    ASSERT NOT has_table_privilege('former_reader','erp_htap.account_move_line','SELECT');
END $$;
SET LOCAL ROLE projection_reader;
SET LOCAL search_path = pg_catalog, erp_htap, public, pg_temp;
DO $$
BEGIN
    ASSERT 'account_move'::regclass = 'erp_htap.account_move'::regclass;
    ASSERT 'account_move_line'::regclass = 'erp_htap.account_move_line'::regclass;
    ASSERT (SELECT sum(balance) = -19.74 AND sum(extension_field)=14 FROM account_move_line);
    ASSERT NOT has_table_privilege('erp_htap.account_move_line','INSERT');
    ASSERT NOT has_function_privilege('erp_htap.provision(text)','EXECUTE');
END $$;
RESET search_path;
RESET ROLE;
DO $$ BEGIN
    ASSERT NOT EXISTS (TABLE erp_htap.account_move_line EXCEPT ALL TABLE public.account_move_line);
    ASSERT NOT EXISTS (TABLE public.account_move_line EXCEPT ALL TABLE erp_htap.account_move_line);
END $$;
TRUNCATE account_move CASCADE;
DO $$ BEGIN ASSERT NOT EXISTS (SELECT FROM erp_htap.account_move_line); END $$;
ROLLBACK;
