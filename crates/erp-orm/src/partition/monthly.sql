-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Install manually as owner during an offline migration. The original relation
-- keeps its OID, incoming FKs and global keys. See docs/monthly-transactions.md.
CREATE SCHEMA IF NOT EXISTS erp_keys;
CREATE SCHEMA IF NOT EXISTS erp_month;
REVOKE ALL ON SCHEMA erp_keys, erp_month FROM PUBLIC;

-- Online upkeep creates empty ranges only. The owner can move transactions
-- offline, without firing document delete/insert hooks or cascading into children.
CREATE OR REPLACE FUNCTION erp_keys.prepare_months(src text, first_month date, last_month date, promote boolean)
RETURNS text[] LANGUAGE plpgsql SET search_path = pg_catalog AS $body$
DECLARE
    parent regclass := format('public.%I',src)::regclass;
    pending text := src || '_pending';
    key_name name;
    d date;
    until_day date;
    leaf text;
    occupied boolean;
    cols text;
    deferred_months text[] := '{}';
BEGIN
    IF NOT EXISTS (SELECT FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
                   WHERE n.nspname='erp_keys' AND c.relname=src AND c.relkind='r') THEN
        RAISE EXCEPTION 'No key table for %', src;
    END IF;
    SELECT a.attname INTO STRICT key_name
        FROM pg_partitioned_table p JOIN pg_attribute a
          ON a.attrelid=p.partrelid AND a.attnum=p.partattrs[0]
        WHERE p.partrelid=parent AND p.partstrat='r' AND p.partnatts=1;
    FOR d IN SELECT generate_series(date_trunc('month',first_month::timestamp),
                        date_trunc('month',last_month::timestamp),interval '1 month')::date
    LOOP
        leaf := src || '_' || to_char(d,'YYYYMM');
        IF to_regclass(format('erp_month.%I',leaf)) IS NOT NULL THEN
            CONTINUE;
        END IF;
        -- Keep the overlap check and attach atomic with respect to normal writes.
        EXECUTE format('LOCK TABLE public.%I IN ACCESS EXCLUSIVE MODE',src);
        until_day := (d+interval '1 month')::date;
        occupied := false;
        IF to_regclass(format('erp_month.%I',pending)) IS NOT NULL THEN
            EXECUTE format('SELECT EXISTS (SELECT FROM erp_month.%I WHERE %I >= $1 AND %I < $2)',
                pending,key_name,key_name) INTO occupied USING d,until_day;
        END IF;
        IF NOT occupied THEN
            EXECUTE format('CREATE TABLE erp_month.%I PARTITION OF public.%I FOR VALUES FROM (%L) TO (%L)',
                           leaf,src,d,until_day);
        ELSIF promote IS TRUE THEN
            SELECT string_agg(quote_ident(attname),',' ORDER BY attnum) INTO cols
                FROM pg_attribute WHERE attrelid=parent AND attnum>0 AND NOT attisdropped AND attgenerated='';
            -- Detach removes the parent's cloned triggers. Both tables are plain
            -- storage during the move. Reattach validates bounds and restores hooks.
            EXECUTE format('ALTER TABLE public.%I DETACH PARTITION erp_month.%I',src,pending);
            IF EXISTS (SELECT FROM pg_trigger WHERE tgrelid=format('erp_month.%I',pending)::regclass
                       AND NOT tgisinternal) THEN
                RAISE EXCEPTION 'Unexpected local trigger on %', pending;
            END IF;
            EXECUTE format('CREATE TABLE erp_month.%I (LIKE public.%I INCLUDING DEFAULTS
                            INCLUDING GENERATED INCLUDING CONSTRAINTS)',leaf,src);
            EXECUTE format('WITH moved AS (DELETE FROM erp_month.%1$I WHERE %2$I >= $1 AND %2$I < $2
                            RETURNING %3$s) INSERT INTO erp_month.%4$I (%3$s) SELECT %3$s FROM moved',
                           pending,key_name,cols,leaf) USING d,until_day;
            EXECUTE format('ALTER TABLE public.%I ATTACH PARTITION erp_month.%I FOR VALUES FROM (%L) TO (%L)',
                           src,leaf,d,until_day);
            EXECUTE format('ALTER TABLE public.%I ATTACH PARTITION erp_month.%I DEFAULT',src,pending);
        ELSE
            deferred_months := array_append(deferred_months,to_char(d,'YYYY-MM'));
        END IF;
    END LOOP;
    RETURN deferred_months;
END $body$;
REVOKE ALL ON FUNCTION erp_keys.prepare_months(text,date,date,boolean) FROM PUBLIC;

CREATE OR REPLACE FUNCTION erp_keys.ensure_months(src text, first_month date, last_month date)
RETURNS void LANGUAGE plpgsql SET search_path = pg_catalog AS $body$
BEGIN
    PERFORM erp_keys.prepare_months(src,first_month,last_month,true);
END $body$;
REVOKE ALL ON FUNCTION erp_keys.ensure_months(text,date,date) FROM PUBLIC;

CREATE OR REPLACE FUNCTION erp_keys.convert(src text, k text, extra text[], globals text[])
RETURNS void LANGUAGE plpgsql SET search_path = pg_catalog AS $body$
DECLARE
    original regclass := format('public.%I',src)::regclass;
    cols text;
    kept text[] := ARRAY['id',k] || extra;
    first_day date;
    last_day date;
    seq_last bigint;
    seq_called boolean;
    r record;
    item text;
    indexes text[];
    triggers text[];
    grants text[];
    active_key text;
    pairs text;
    new_values text;
    changed text;
    expected bigint;
    copied bigint;
BEGIN
    IF current_user <> (SELECT pg_get_userbyid(relowner) FROM pg_class WHERE oid=original)
       OR NOT EXISTS (SELECT FROM pg_attribute WHERE attrelid=original AND attname=k
                     AND atttypid IN ('date'::regtype,'timestamp'::regtype) AND attgenerated='') THEN
        RAISE EXCEPTION 'Invalid owner or partition key for %.%',src,k;
    END IF;
    IF (SELECT relkind='p' FROM pg_class WHERE oid=original) THEN
        IF pg_get_partkeydef(original) <> format('RANGE (%I)',k)
           OR NOT EXISTS (SELECT FROM pg_trigger WHERE tgrelid=original AND tgname='erp_global_key' AND tgenabled='O')
           OR to_regclass(format('erp_keys.%I',src)) IS NULL THEN
            RAISE EXCEPTION 'Unexpected partition layout for %',src;
        END IF;
        PERFORM erp_keys.ensure_months(src,current_date,(current_date+interval '12 months')::date);
        RETURN;
    END IF;
    EXECUTE format('LOCK TABLE public.%I IN ACCESS EXCLUSIVE MODE',src);
    IF EXISTS (SELECT FROM pg_class WHERE oid=original AND
         (relkind<>'r' OR relrowsecurity OR relispartition OR relpersistence<>'p'))
       OR EXISTS (SELECT FROM pg_depend WHERE refclassid='pg_class'::regclass
                  AND refobjid=original AND classid='pg_rewrite'::regclass)
       OR EXISTS (SELECT FROM pg_inherits WHERE inhparent=original OR inhrelid=original)
       OR NOT EXISTS (SELECT FROM pg_constraint WHERE conrelid=original AND contype='p'
                     AND pg_get_constraintdef(oid)='PRIMARY KEY (id)')
       -- Incoming references stay on the original relation. A different
       -- referenced key could lose its columns during the conversion.
       OR EXISTS (SELECT FROM pg_constraint c WHERE c.confrelid=original AND c.contype='f'
                  AND c.confkey IS DISTINCT FROM ARRAY[(SELECT attnum FROM pg_attribute
                      WHERE attrelid=original AND attname='id')])
       OR EXISTS (SELECT FROM pg_trigger WHERE tgrelid=original AND NOT tgisinternal AND tgenabled NOT IN ('O','A'))
       OR EXISTS (SELECT FROM pg_index i JOIN pg_class c ON c.oid=i.indexrelid WHERE indrelid=original
                  AND (NOT indisvalid OR ((indisunique OR indisexclusion) AND NOT indisprimary
                       AND NOT c.relname=ANY(globals)))) THEN
        RAISE EXCEPTION 'Unsupported dependencies, policies or global indexes on %',src;
    END IF;
    EXECUTE format('SELECT last_value,is_called FROM %s',pg_get_serial_sequence(original::text,'id'))
        INTO STRICT seq_last,seq_called;
    SELECT string_agg(quote_ident(attname),',' ORDER BY attnum) INTO cols
        FROM pg_attribute WHERE attrelid=original AND attnum>0 AND NOT attisdropped AND attgenerated='';
    SELECT array_agg(pg_get_triggerdef(oid) || CASE WHEN tgenabled='A'
        THEN format('; ALTER TABLE public.%I ENABLE ALWAYS TRIGGER %I',src,tgname) ELSE '' END) INTO triggers FROM pg_trigger
        WHERE tgrelid=original AND NOT tgisinternal;
    SELECT array_agg(format('GRANT %s ON public.%I TO %I',a.privilege_type,src,pg_get_userbyid(a.grantee)))
      INTO grants FROM pg_class c CROSS JOIN LATERAL aclexplode(c.relacl) a
      WHERE c.oid=original AND a.grantee<>c.relowner;
    SELECT array_agg(pg_get_indexdef(i.indexrelid) || ';' ||
        coalesce(format('COMMENT ON INDEX public.%I IS %L',c.relname,obj_description(c.oid,'pg_class')),''))
        INTO indexes FROM pg_index i JOIN pg_class c ON c.oid=i.indexrelid
        WHERE indrelid=original AND NOT indisunique AND NOT indisexclusion;
    FOR r IN SELECT tgname FROM pg_trigger WHERE tgrelid=original AND NOT tgisinternal LOOP
        EXECUTE format('DROP TRIGGER %I ON public.%I',r.tgname,src);
    END LOOP;
    EXECUTE format('ALTER TABLE public.%I SET SCHEMA erp_keys',src);
    EXECUTE format('CREATE TABLE public.%I (LIKE erp_keys.%I INCLUDING DEFAULTS INCLUDING CONSTRAINTS
                       INCLUDING GENERATED INCLUDING IDENTITY INCLUDING COMMENTS) PARTITION BY RANGE (%I)',src,src,k);
    EXECUTE format('SELECT min(%1$I)::date,max(%1$I)::date,count(*) FROM erp_keys.%2$I',k,src)
        INTO first_day,last_day,expected;
    PERFORM erp_keys.ensure_months(src,(current_date-interval '1 month')::date,
                                    (current_date+interval '12 months')::date);
    IF first_day IS NOT NULL THEN
        FOR first_day IN EXECUTE format('SELECT DISTINCT date_trunc(''month'',%1$I::timestamp)::date
            FROM erp_keys.%2$I WHERE %1$I IS NOT NULL ORDER BY 1',k,src)
        LOOP
            PERFORM erp_keys.ensure_months(src,first_day,first_day);
        END LOOP;
    END IF;
    EXECUTE format('CREATE TABLE erp_month.%I PARTITION OF public.%I DEFAULT',src||'_pending',src);
    EXECUTE format('INSERT INTO public.%1$I (%2$s) OVERRIDING SYSTEM VALUE SELECT %2$s FROM erp_keys.%1$I',src,cols);
    GET DIAGNOSTICS copied=ROW_COUNT;
    IF copied<>expected THEN RAISE EXCEPTION 'Row count changed on %',src; END IF;
    EXECUTE format('CREATE UNIQUE INDEX %I ON public.%I (id,%I) NULLS NOT DISTINCT',src||'_month_id',src,k);
    FOREACH item IN ARRAY coalesce(indexes,'{}') LOOP EXECUTE item; END LOOP;
    FOR r IN SELECT conname,pg_get_constraintdef(oid) AS def FROM pg_constraint
              WHERE conrelid=original AND contype='f' AND conparentid=0 LOOP
        EXECUTE format('ALTER TABLE public.%I ADD CONSTRAINT %I %s',src,r.conname,r.def);
        EXECUTE format('ALTER TABLE erp_keys.%I DROP CONSTRAINT %I',src,r.conname);
    END LOOP;
    PERFORM setval(pg_get_serial_sequence(format('public.%I',src),'id'),seq_last,seq_called);
    FOR r IN SELECT DISTINCT a.grantee FROM pg_class c CROSS JOIN LATERAL aclexplode(c.relacl) a
             WHERE c.oid=original AND a.grantee<>c.relowner LOOP
        EXECUTE format('REVOKE ALL ON erp_keys.%I FROM %I',src,pg_get_userbyid(r.grantee));
    END LOOP;
    FOREACH item IN ARRAY coalesce(grants,'{}') LOOP EXECUTE item; END LOOP;
    FOR r IN SELECT a.privilege_type,a.grantee FROM pg_class c CROSS JOIN LATERAL aclexplode(c.relacl) a
        WHERE c.oid=pg_get_serial_sequence(original::text,'id')::regclass AND a.grantee<>c.relowner LOOP
        EXECUTE format('GRANT %s ON SEQUENCE %s TO %I',r.privilege_type,
              pg_get_serial_sequence(format('public.%I',src),'id'),pg_get_userbyid(r.grantee));
    END LOOP;
    EXECUTE format('ALTER TABLE erp_keys.%I ALTER COLUMN id DROP IDENTITY',src);
    FOR r IN SELECT attname FROM pg_attribute WHERE attrelid=original AND attnum>0
            AND NOT attisdropped AND NOT attname=ANY(kept) ORDER BY attgenerated DESC LOOP
        EXECUTE format('ALTER TABLE erp_keys.%I DROP COLUMN IF EXISTS %I',src,r.attname);
    END LOOP;
    FOR r IN SELECT c.relname FROM pg_index i JOIN pg_class c ON c.oid=i.indexrelid
            WHERE indrelid=original AND NOT indisprimary AND NOT c.relname=ANY(globals) LOOP
        EXECUTE format('DROP INDEX erp_keys.%I',r.relname);
    END LOOP;
    FOREACH item IN ARRAY globals LOOP
        IF NOT EXISTS (SELECT FROM pg_index WHERE indrelid=original
                       AND indexrelid=to_regclass(format('erp_keys.%I',item))
                       AND indisvalid AND (indisunique OR indisexclusion)) THEN
            RAISE EXCEPTION 'Missing global key % on %',item,src;
        END IF;
    END LOOP;
    SELECT string_agg(format('%I',x),','),string_agg(format('NEW.%I',x),','),
           string_agg(format('%I=NEW.%I',x,x),',') FILTER (WHERE x<>'id'),
           string_agg(format('OLD.%I IS DISTINCT FROM NEW.%I',x,x),' OR ') FILTER (WHERE x<>'id')
        INTO active_key,new_values,pairs,changed FROM unnest(kept) x;
    -- A cross-month UPDATE fires BEFORE UPDATE then DELETE and INSERT on the two leaves.
    -- Move the global key first so the DELETE cannot cascade into referencing documents.
    EXECUTE format($sql$
      CREATE FUNCTION erp_keys.%1$I() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER
      SET search_path=pg_catalog AS $sync$
      BEGIN
        IF pg_partition_root(TG_RELID) IS DISTINCT FROM 'public.%1$I'::regclass THEN
            RAISE EXCEPTION 'Unexpected partition trigger source';
        END IF;
        IF TG_OP='UPDATE' THEN
            IF NEW.id<>OLD.id THEN RAISE EXCEPTION 'Document IDs are immutable'; END IF;
            IF %6$s THEN
                UPDATE erp_keys.%1$I SET %5$s WHERE id=OLD.id;
                IF NOT FOUND THEN RAISE EXCEPTION 'Missing global document key'; END IF;
            END IF;
            RETURN NEW;
        ELSIF TG_OP='INSERT' THEN
            INSERT INTO erp_keys.%1$I AS existing (%3$s) VALUES (%4$s)
            ON CONFLICT (id) DO UPDATE SET id=excluded.id
                WHERE existing.%2$I IS NOT DISTINCT FROM excluded.%2$I;
            IF NOT FOUND THEN RAISE unique_violation USING MESSAGE='Duplicate global document ID'; END IF;
        ELSIF TG_OP='DELETE' THEN
            DELETE FROM erp_keys.%1$I WHERE id=OLD.id AND %2$I IS NOT DISTINCT FROM OLD.%2$I;
        ELSE
            DELETE FROM erp_keys.%1$I;
        END IF;
        RETURN NULL;
      END $sync$;
      REVOKE ALL ON FUNCTION erp_keys.%1$I() FROM PUBLIC;
      CREATE TRIGGER erp_global_key BEFORE UPDATE ON public.%1$I FOR EACH ROW EXECUTE FUNCTION erp_keys.%1$I();
      CREATE TRIGGER "00_global_key" AFTER INSERT OR DELETE ON public.%1$I FOR EACH ROW EXECUTE FUNCTION erp_keys.%1$I();
      CREATE TRIGGER erp_clear_keys AFTER TRUNCATE ON public.%1$I FOR EACH STATEMENT EXECUTE FUNCTION erp_keys.%1$I();
    $sql$,src,k,active_key,new_values,pairs,changed);
    FOREACH item IN ARRAY coalesce(triggers,'{}') LOOP EXECUTE item; END LOOP;
    EXECUTE format('ANALYZE public.%I',src);
END $body$;
REVOKE ALL ON FUNCTION erp_keys.convert(text,text,text[],text[]) FROM PUBLIC;
