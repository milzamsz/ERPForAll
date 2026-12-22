-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Only the schema owner provisions storage. Readers get SELECT on the parents only.
CREATE SCHEMA IF NOT EXISTS erp_htap;
REVOKE ALL ON SCHEMA erp_htap FROM PUBLIC;

CREATE OR REPLACE FUNCTION erp_htap.provision(src text) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog AS $body$
DECLARE
    dst text;
    pending text;
    part text;
    first_day date;
    next_day date;
    fresh boolean;
    mismatch boolean;
    readers name[];
    reader name;
BEGIN
    IF src NOT IN ('account_move','account_move_line') OR src IS NULL THEN
        RAISE EXCEPTION 'Invalid accounting projection';
    END IF;
    dst := format('erp_htap.%I', src);
    pending := dst || '_pending';
    EXECUTE format('LOCK TABLE public.%I IN SHARE ROW EXCLUSIVE MODE', src);
    IF EXISTS (SELECT FROM pg_class WHERE oid=format('public.%I',src)::regclass AND relrowsecurity) THEN
        RAISE EXCEPTION 'Reporting projections require a source without row-level security';
    END IF;
    fresh := to_regclass(dst) IS NULL;
    IF NOT fresh THEN
        -- Stored extension fields can change on any model upgrade. Rebuild atomically.
        SELECT (SELECT array_agg(ROW(attname,atttypid,atttypmod,attcollation) ORDER BY attnum)
                  FROM pg_attribute WHERE attrelid = ('public.'||src)::regclass
                   AND attnum > 0 AND NOT attisdropped)
            IS DISTINCT FROM
               (SELECT array_agg(ROW(attname,atttypid,atttypmod,attcollation) ORDER BY attnum)
                  FROM pg_attribute WHERE attrelid = dst::regclass
                   AND attnum > 0 AND NOT attisdropped) INTO mismatch;
        -- A previous projection grant is valid only while its source is readable.
        FOR reader IN SELECT r.rolname FROM pg_class c
            CROSS JOIN LATERAL aclexplode(c.relacl) a JOIN pg_roles r ON r.oid=a.grantee
            WHERE c.oid=dst::regclass AND a.privilege_type='SELECT'
              AND a.grantee<>c.relowner
              AND NOT has_table_privilege(r.oid,format('public.%I',src)::regclass,'SELECT')
        LOOP
            EXECUTE format('REVOKE SELECT ON %s FROM %I',dst,reader);
        END LOOP;
        IF mismatch THEN
            SELECT array_agg(r.rolname) INTO readers
              FROM pg_class c CROSS JOIN LATERAL aclexplode(c.relacl) a
              JOIN pg_roles r ON r.oid = a.grantee
             WHERE c.oid = dst::regclass AND a.privilege_type = 'SELECT'
               AND a.grantee <> c.relowner;
            EXECUTE 'DROP TABLE ' || dst;
            fresh := true;
        END IF;
    END IF;
    IF fresh THEN
        EXECUTE format('CREATE TABLE %s (LIKE public.%I) PARTITION BY RANGE (date)',dst,src);
        EXECUTE format('CREATE TABLE %s PARTITION OF %s DEFAULT',pending,dst);
    END IF;

    -- Never take partition DDL locks in the posting path. Drain late/outlying dates
    -- under the source lock during maintenance. NULL related dates stay in DEFAULT.
    FOR first_day IN EXECUTE format(
        'SELECT DISTINCT date_trunc(''month'', date::timestamp)::date FROM %s
          WHERE date IS NOT NULL
         UNION SELECT (date_trunc(''month'',current_date::timestamp)
                       + make_interval(months => n))::date FROM generate_series(-1,12) n
         ORDER BY 1', CASE WHEN fresh THEN 'public.'||src ELSE pending END)
    LOOP
        next_day := (first_day + interval '1 month')::date;
        part := dst || '_' || to_char(first_day,'YYYYMM');
        IF to_regclass(part) IS NULL THEN
            EXECUTE format('CREATE TABLE %s (LIKE %s)',part,dst);
            EXECUTE format('WITH moved AS (DELETE FROM %s WHERE date >= $1 AND date < $2 RETURNING *)
                            INSERT INTO %s SELECT * FROM moved',pending,part)
                USING first_day,next_day;
            EXECUTE format('ALTER TABLE %s ATTACH PARTITION %s FOR VALUES FROM (%L) TO (%L)',
                           dst,part,first_day,next_day);
        END IF;
    END LOOP;
    IF fresh THEN
        EXECUTE format('INSERT INTO %s SELECT * FROM public.%I',dst,src);
        -- id first also serves ORM lookups without a date filter.
        EXECUTE format('CREATE UNIQUE INDEX ON %s (id,date) NULLS NOT DISTINCT',dst);
        IF src = 'account_move' THEN
            CREATE INDEX ON erp_htap.account_move (company_id,state,date,id) INCLUDE (journal_id);
        ELSE
            CREATE INDEX ON erp_htap.account_move_line (move_id,id);
            CREATE INDEX ON erp_htap.account_move_line (company_id,parent_state,date,account_id)
                INCLUDE (journal_id,debit,credit,balance);
            CREATE INDEX ON erp_htap.account_move_line (company_id,account_id,date,id);
            CREATE INDEX ON erp_htap.account_move_line (company_id,partner_id,date,id)
                WHERE partner_id IS NOT NULL;
        END IF;
        FOREACH reader IN ARRAY coalesce(readers, ARRAY[]::name[]) LOOP
            EXECUTE format('GRANT SELECT ON %s TO %I',dst,reader);
        END LOOP;
        EXECUTE 'ANALYZE ' || dst;
    END IF;

    -- The invoice pivot has no date predicate. Cover its grouping and all four
    -- measures, and keep the tax report index proportional to the number of tax lines.
    IF src = 'account_move' THEN
        CREATE INDEX IF NOT EXISTS htap_invoice_groups ON erp_htap.account_move
            (company_id,move_type,partner_id) INCLUDE (amount_untaxed,amount_tax,amount_total,amount_residual)
            WHERE state='posted' AND move_type IN
                ('out_invoice','out_refund','in_invoice','in_refund','out_receipt','in_receipt');
    ELSE
        -- Account-led filters (cash movements, opening balances, aging) can
        -- seek into each month and read amounts without revisiting wide rows.
        CREATE INDEX IF NOT EXISTS htap_posted_accounts ON erp_htap.account_move_line
            (account_id,company_id,date,id)
            INCLUDE (journal_id,move_id,balance,debit,credit,bill_commercial_only)
            WHERE parent_state='posted';
        CREATE INDEX IF NOT EXISTS htap_tax_lines ON erp_htap.account_move_line
            (company_id,date,tax_line_id) INCLUDE (journal_id,debit,credit,balance)
            WHERE parent_state='posted' AND tax_line_id IS NOT NULL;
    END IF;

    -- Generate static statements so PostgreSQL can reuse plans on bulk postings.
    EXECUTE format($ddl$
        CREATE OR REPLACE FUNCTION erp_htap.sync_%1$s() RETURNS trigger
        LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $sync$
        BEGIN
            IF TG_RELID <> 'public.%1$s'::regclass AND
               pg_partition_root(TG_RELID) IS DISTINCT FROM 'public.%1$s'::regclass THEN
                RAISE EXCEPTION 'Unexpected projection source';
            END IF;
            IF TG_OP = 'TRUNCATE' THEN
                TRUNCATE erp_htap.%1$s;
                RETURN NULL;
            END IF;
            IF TG_OP <> 'INSERT' THEN
                IF OLD.date IS NULL THEN
                    DELETE FROM erp_htap.%1$s WHERE date IS NULL AND id = OLD.id;
                ELSE
                    DELETE FROM erp_htap.%1$s WHERE date = OLD.date AND id = OLD.id;
                END IF;
                IF NOT FOUND THEN
                    RAISE EXCEPTION 'Missing %1$s projection for id %%', OLD.id;
                END IF;
            END IF;
            IF TG_OP <> 'DELETE' THEN
                -- PostgreSQL 18 leaves virtual generated attributes (including debit
                -- and credit) empty in NEW. A primary-key read evaluates them exactly
                -- as the initial backfill does, including storno and extension fields.
                IF NEW.date IS NULL THEN
                    INSERT INTO erp_htap.%1$s SELECT * FROM public.%1$s WHERE id=NEW.id AND date IS NULL;
                ELSE
                    INSERT INTO erp_htap.%1$s SELECT * FROM public.%1$s WHERE id=NEW.id AND date=NEW.date;
                END IF;
                IF NOT FOUND THEN
                    RAISE EXCEPTION 'Missing %1$s source for id %%', NEW.id;
                END IF;
            END IF;
            RETURN NULL;
        END $sync$;
        REVOKE ALL ON FUNCTION erp_htap.sync_%1$s() FROM PUBLIC;
        CREATE OR REPLACE TRIGGER erp_htap_row AFTER INSERT OR UPDATE OR DELETE ON public.%1$s
            FOR EACH ROW EXECUTE FUNCTION erp_htap.sync_%1$s();
        CREATE OR REPLACE TRIGGER erp_htap_truncate AFTER TRUNCATE ON public.%1$s
            FOR EACH STATEMENT EXECUTE FUNCTION erp_htap.sync_%1$s();
    $ddl$,src);
END $body$;
REVOKE ALL ON FUNCTION erp_htap.provision(text) FROM PUBLIC;
