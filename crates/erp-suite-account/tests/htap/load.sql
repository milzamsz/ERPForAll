-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Called only on the freshly installed TestDb. Use the same initial backfill as an
-- upgrade of an existing ledger. Keep primary keys, checks and foreign keys active.
DO $$
BEGIN
    IF current_database() NOT LIKE 'erpforall_test_%'
       OR (SELECT count(*) FROM public.account_move) <> 4
       OR (SELECT count(*) FROM public.account_move_line) <> 8 THEN
        RAISE EXCEPTION 'Expected a disposable database with four balanced templates';
    END IF;
END $$;
CREATE TEMP TABLE bench_moves AS SELECT * FROM public.account_move;
CREATE TEMP TABLE bench_lines AS SELECT * FROM public.account_move_line;
CREATE TEMP TABLE bench_config(n int, ordinary bigint, cash bigint, sale bigint, purchase bigint);
CREATE TEMP TABLE bench_keys(id bigint PRIMARY KEY, template bigint, posted date);
CREATE FUNCTION pg_temp.populate_ledger() RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    src text;
    cols text;
    vals text;
    cfg bench_config%ROWTYPE;
    base bigint;
    offset_id int;
BEGIN
    SELECT * INTO STRICT cfg FROM bench_config;
    SELECT max(id) INTO base FROM bench_moves;
    INSERT INTO bench_keys
    SELECT base+i,
           CASE i%400 WHEN 0 THEN cfg.sale WHEN 1 THEN cfg.purchase
                      WHEN 2 THEN cfg.cash WHEN 3 THEN cfg.cash ELSE cfg.ordinary END,
           current_date - ((i * 37) % 1095)
    FROM generate_series(1,cfg.n-4) i;
    ANALYZE bench_keys;
    FOREACH src IN ARRAY ARRAY['account_move','account_move_line'] LOOP
        SELECT string_agg(quote_ident(attname),',' ORDER BY attnum),
               string_agg(CASE
                   WHEN attname='id' AND src='account_move' THEN 'k.id'
                   WHEN attname='id' THEN 'k.id*2 + t.side + 100'
                   WHEN attname='move_id' THEN 'k.id'
                   WHEN attname='date' THEN 'k.posted'
                   WHEN attname IN ('invoice_date','invoice_date_due','date_maturity')
                       THEN format('CASE WHEN t.%I IS NOT NULL THEN k.posted END',attname)
                   WHEN attname='name' AND src='account_move' THEN '''BENCH/'' || k.id'
                   ELSE format('t.%I',attname)
               END,',' ORDER BY attnum)
          INTO cols, vals FROM pg_attribute
         WHERE attrelid=('public.'||src)::regclass AND attnum>0 AND NOT attisdropped AND attgenerated='';
        -- Bound the number of foreign-key events pending in a single statement.
        FOR offset_id IN 0..(cfg.n-5)/25000 LOOP
        EXECUTE format('INSERT INTO public.%I (%s) OVERRIDING SYSTEM VALUE SELECT %s
                          FROM bench_keys k JOIN %s ON %s WHERE k.id > $1 AND k.id <= $1+25000',src,cols,vals,
                CASE WHEN src='account_move' THEN 'bench_moves t' ELSE
                  '(SELECT *, row_number() OVER(PARTITION BY move_id ORDER BY id) AS side FROM bench_lines) t' END,
                CASE WHEN src='account_move' THEN 't.id=k.template' ELSE 't.move_id=k.template' END) USING base+offset_id*25000;
        END LOOP;
        EXECUTE format('SELECT setval(pg_get_serial_sequence(%L,''id''),max(id)) FROM public.%I',src,src);
        RAISE NOTICE 'Loaded %',src;
    END LOOP;
END $$;
