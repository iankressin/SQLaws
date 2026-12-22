\set ON_ERROR_STOP on
\set QUIET on
\pset tuples_only on
\pset format unaligned
\if :{?schemas}
\else
  \set schemas ''
\endif
\if :{?tables}
\else
  \set tables ''
\endif
\if :{?include}
\else
  \set include ''
\endif
\set control_chars '[\\u0001-\\u001f\\u007f]'

BEGIN TRANSACTION READ ONLY;
SET LOCAL standard_conforming_strings = on;

WITH want AS (
  SELECT
    CASE
      -- Unqualified table names in a query resolve through search_path, first match wins.
      WHEN :'schemas' = '' THEN current_schemas(false)::text[]
      ELSE (SELECT array_agg(btrim(s) ORDER BY u.ord) FROM unnest(string_to_array(:'schemas', ',')) WITH ORDINALITY AS u (s, ord))
    END AS schemas
),
requested AS (
  SELECT
    r.raw,
    r.replaces_default,
    CASE WHEN position('.' IN r.raw) > 0 THEN split_part(r.raw, '.', 1) END AS nsp,
    CASE WHEN position('.' IN r.raw) > 0 THEN substring(r.raw FROM position('.' IN r.raw) + 1) ELSE r.raw END AS rel
  FROM (
    SELECT btrim(t) AS raw, true AS replaces_default
    FROM unnest(string_to_array(nullif(:'tables', ''), ',')) AS t
    UNION ALL
    SELECT btrim(t), false
    FROM unnest(string_to_array(nullif(:'include', ''), ',')) AS t
  ) r
),
uses_default AS (
  SELECT NOT EXISTS (SELECT 1 FROM requested WHERE replaces_default) AS yes
),
candidate AS (
  SELECT
    c.oid,
    n.nspname::text AS nsp,
    c.relname::text AS rel,
    array_position(w.schemas, n.nspname::text) AS path_rank,
    CASE
      WHEN c.relispartition THEN 'partition'
      WHEN c.relkind = 'v' THEN 'view'
      WHEN c.relkind = 'm' THEN 'materialized view'
      WHEN c.relkind = 'f' THEN 'foreign table'
      WHEN EXISTS (
        SELECT 1 FROM pg_depend d
        WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid AND d.deptype = 'e'
      ) THEN 'extension table'
      ELSE 'table'
    END AS kind
  FROM pg_class c
  JOIN pg_namespace n ON n.oid = c.relnamespace
  CROSS JOIN want w
  WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f')
),
resolved AS (
  SELECT r.raw, m.oid, m.nsp, m.rel
  FROM requested r
  LEFT JOIN LATERAL (
    SELECT c.oid, c.nsp, c.rel
    FROM candidate c
    WHERE c.rel = r.rel
      AND CASE WHEN r.nsp IS NULL THEN c.path_rank IS NOT NULL ELSE c.nsp = r.nsp END
    ORDER BY c.path_rank
    LIMIT 1
  ) m ON true
),
by_default AS (
  SELECT c.oid, c.nsp, c.rel
  FROM candidate c
  WHERE c.path_rank IS NOT NULL AND c.kind = 'table'
),
picked AS (
  SELECT oid, nsp, rel FROM resolved WHERE oid IS NOT NULL
  UNION
  SELECT oid, nsp, rel FROM by_default WHERE (SELECT yes FROM uses_default)
),
problem AS (
  SELECT 'empty schema name in -v schemas.' AS text
  WHERE EXISTS (SELECT 1 FROM want w, unnest(w.schemas) AS s WHERE s = '')
  UNION ALL
  SELECT 'search_path contains "$user", which sqlws does not support; pass concrete schema names with -v schemas.'
  WHERE EXISTS (SELECT 1 FROM want w, unnest(w.schemas) AS s WHERE s = '$user')
  UNION ALL
  SELECT 'not found: ' || string_agg(raw, ', ' ORDER BY raw)
    || '. Names are case-sensitive and must match the catalog (see \dt).'
  FROM resolved WHERE oid IS NULL HAVING count(*) > 0
  UNION ALL
  SELECT CASE
    WHEN cardinality((SELECT schemas FROM want)) = 0
      THEN 'no tables found; search_path is empty. Pass -v schemas or -v tables.'
    ELSE 'no tables found in schemas: ' || array_to_string((SELECT schemas FROM want), ', ')
  END
  WHERE NOT EXISTS (SELECT 1 FROM picked)
),
unlisted AS (
  SELECT
    CASE
      WHEN u.kind = 'partition' THEN format('#   %s partition%s not listed. The parent table holds their rows.',
        count(*), CASE WHEN count(*) = 1 THEN ' is' ELSE 's are' END)
      ELSE format('#   Not listed (%s): %s%s. Add one with -v include=''schema.name''.',
        u.kind,
        string_agg(u.nsp || '.' || u.rel, ', ' ORDER BY u.nsp COLLATE "C", u.rel COLLATE "C") FILTER (WHERE u.nth <= 10),
        CASE WHEN count(*) > 10 THEN format(' and %s more', count(*) - 10) ELSE '' END)
    END AS line
  FROM (
    SELECT c.kind, c.nsp, c.rel, row_number() OVER (PARTITION BY c.kind ORDER BY c.nsp COLLATE "C", c.rel COLLATE "C") AS nth
    FROM candidate c
    WHERE c.path_rank IS NOT NULL
      AND c.kind <> 'table'
      AND c.oid NOT IN (SELECT oid FROM picked)
      AND (SELECT yes FROM uses_default)
  ) u
  GROUP BY u.kind
)
SELECT
  set_config('sqlws.relids', coalesce((SELECT string_agg(oid::text, ',') FROM picked), ''), true) AS relids,
  set_config('sqlws.problem', coalesce((SELECT string_agg(text, ' ') FROM problem), ''), true) AS problem,
  set_config('sqlws.selection_notes', coalesce((
    -- A PostgreSQL identifier may hold any character but NUL. A line break inside a name
    -- would end the comment line the name is written in.
    SELECT string_agg(regexp_replace(line, :'control_chars', '?', 'g'), E'\n' ORDER BY line COLLATE "C")
    FROM unlisted), ''), true) AS selection_notes
\gset sqlws_

DO $sqlws$
BEGIN
  IF current_setting('sqlws.problem') <> '' THEN
    RAISE EXCEPTION 'sqlws-schema: %', current_setting('sqlws.problem');
  END IF;
END
$sqlws$;

WITH RECURSIVE want AS (
  SELECT
    CASE
      WHEN :'schemas' = '' THEN current_schemas(false)::text[]
      ELSE (SELECT array_agg(btrim(s) ORDER BY u.ord) FROM unnest(string_to_array(:'schemas', ',')) WITH ORDINALITY AS u (s, ord))
    END AS schemas
),
sel AS (
  SELECT
    c.oid,
    n.nspname::text AS nsp,
    c.relname::text AS rel,
    c.relkind,
    -- Plain inheritance: a scan of the parent returns child rows, which the parent's
    -- unique indexes and foreign keys never checked.
    c.relkind = 'r' AND EXISTS (SELECT 1 FROM pg_inherits h WHERE h.inhparent = c.oid) AS has_children
  FROM pg_class c
  JOIN pg_namespace n ON n.oid = c.relnamespace
  WHERE c.oid = ANY (string_to_array(current_setting('sqlws.relids'), ',')::oid[])
),
domain_chain AS (
  SELECT t.oid AS typid, t.typbasetype AS base, t.typtypmod AS typmod
  FROM pg_type t WHERE t.typtype = 'd'
  UNION ALL
  SELECT d.typid, t.typbasetype, t.typtypmod
  FROM domain_chain d JOIN pg_type t ON t.oid = d.base
  WHERE t.typtype = 'd'
),
domain_base AS (
  SELECT d.typid, d.base, d.typmod
  FROM domain_chain d JOIN pg_type b ON b.oid = d.base
  WHERE b.typtype <> 'd'
),
col AS (
  SELECT
    s.oid AS relid,
    s.nsp,
    s.rel,
    s.relkind,
    a.attnum,
    a.attname::text AS name,
    format_type(a.atttypid, a.atttypmod) AS declared,
    coalesce(db.base, a.atttypid) AS base,
    CASE WHEN db.typid IS NULL THEN a.atttypmod ELSE db.typmod END AS base_typmod,
    a.attcollation,
    -- Nondeterministic collations (e.g. case-insensitive ICU) can treat distinct spellings as
    -- equal, so text/varchar columns using one must be opaque rather than text.
    coalesce((SELECT collisdeterministic FROM pg_collation WHERE oid = a.attcollation), true) AS deterministic_collation,
    -- PostgreSQL 18 sets attnotnull for a NOT NULL constraint added NOT VALID, though
    -- rows that predate it may still hold NULL.
    EXISTS (
      SELECT 1 FROM pg_constraint nn
      WHERE nn.conrelid = s.oid AND nn.contype = 'n' AND NOT nn.convalidated AND nn.conkey[1] = a.attnum
    ) AS not_null_unproven,
    -- NOT NULL on a foreign table is a planner hint. The remote side may return NULL.
    a.attnotnull AND s.relkind <> 'f' AS declared_not_null
  FROM sel s
  JOIN pg_attribute a ON a.attrelid = s.oid AND a.attnum > 0 AND NOT a.attisdropped
  LEFT JOIN domain_base db ON db.typid = a.atttypid
),
typed AS (
  SELECT
    c.*,
    c.declared_not_null AND NOT c.not_null_unproven AS not_null,
    CASE
      WHEN c.base IN ('int2'::regtype, 'int4'::regtype, 'int8'::regtype) THEN 'int'
      -- Precision/scale on a foreign table is not enforced by every FDW, so drop typmod.
      WHEN c.base = 'numeric'::regtype THEN format_type(c.base, CASE WHEN c.relkind = 'f' THEN -1 ELSE c.base_typmod END)
      WHEN c.base = 'bool'::regtype THEN 'bool'
      WHEN c.base = 'date'::regtype THEN 'date'
      WHEN c.base = 'timestamp'::regtype THEN 'timestamp'
      WHEN c.base = 'timestamptz'::regtype THEN 'timestamptz'
      WHEN c.base IN ('text'::regtype, 'varchar'::regtype) AND c.deterministic_collation THEN 'text'
      -- PostgreSQL reads a literal through the column type's input function (or compares via a
      -- nondeterministic collation), which can give two spellings one value (uuid case, jsonb key
      -- order, char(n) trailing spaces, case-insensitive collations). sqlws rejects literals on an
      -- opaque column, where it would treat them as distinct text.
      ELSE 'opaque'
    END AS ty,
    (
      c.base NOT IN (
        'int2'::regtype, 'int4'::regtype, 'int8'::regtype, 'numeric'::regtype,
        'bool'::regtype, 'text'::regtype, 'varchar'::regtype,
        'date'::regtype, 'timestamp'::regtype, 'timestamptz'::regtype
      )
      OR (c.base IN ('text'::regtype, 'varchar'::regtype) AND NOT c.deterministic_collation)
    ) AS opaque
  FROM col c
),
session_zone AS (
  SELECT
    s.name,
    CASE
      -- The tzdata Etc zones and their aliases never change offset. A POSIX spec such as
      -- UTC+3 or <+05:30>-05:30 never does either when no daylight-saving zone follows the
      -- offset, and PostgreSQL reads a name as a POSIX spec only when no tzdata file has it.
      WHEN NOT (
        s.name ~ '^(Etc/)?(UTC|UCT|Universal|Zulu|Greenwich|GMT([+-]?0)?)$'
        OR s.name ~ '^Etc/GMT[+-]\d{1,2}$'
        OR (s.name ~ '^(<[^<>]+>|[A-Za-z]{3,})[+-]?\d{1,3}(:\d{1,2}){0,2}$'
          AND s.name NOT IN (SELECT name FROM pg_timezone_names))
      ) THEN NULL
      WHEN s.offset_seconds = 0 THEN 'UTC'
      -- PostgreSQL rejects a numeric offset of 16 hours or more in a date/time literal.
      -- PostgreSQL refuses a zone name whose offset has seconds, but a numeric TimeZone such
      -- as 5.504166666666667 (hours east) keeps them and reads back as <+05:30:15>-05:30:15.
      WHEN abs(s.offset_seconds) < 16 * 3600 THEN format('%s%s:%s%s',
        CASE WHEN s.offset_seconds < 0 THEN '-' ELSE '+' END,
        lpad((abs(s.offset_seconds) / 3600)::text, 2, '0'),
        lpad((abs(s.offset_seconds) % 3600 / 60)::text, 2, '0'),
        CASE WHEN s.offset_seconds % 60 <> 0
          THEN ':' || lpad((abs(s.offset_seconds) % 60)::text, 2, '0') ELSE '' END)
    END AS fixed_zone
  FROM (
    SELECT
      current_setting('TimeZone') AS name,
      -- Seconds east of UTC, the ISO 8601 sign. A POSIX spec counts west as positive:
      -- Etc/GMT+3 and UTC+3 are both UTC-03:00.
      extract(timezone FROM timestamptz '2000-01-01 00:00:00+00')::int AS offset_seconds
  ) s
),
session_value AS (
  SELECT
    coalesce(z.fixed_zone, z.name) AS time_zone,
    z.fixed_zone IS NULL AS zone_is_named,
    -- DateStyle reads as "output style, field order", for example "ISO, MDY".
    upper(btrim(split_part(current_setting('DateStyle'), ',', 2))) AS date_order
  FROM session_zone z
),
toml_string AS (
  SELECT
    n.raw,
    '"' || coalesce((
      SELECT string_agg(
        CASE
          WHEN ch.c = '\' THEN '\\'
          WHEN ch.c = '"' THEN '\"'
          WHEN ch.c ~ :'control_chars' THEN '\u' || lpad(to_hex(ascii(ch.c)), 4, '0')
          ELSE ch.c
        END, '' ORDER BY ch.ord)
      FROM regexp_split_to_table(n.raw, '') WITH ORDINALITY AS ch (c, ord)
    ), '') || '"' AS quoted
  FROM (
    SELECT nsp AS raw FROM typed
    UNION SELECT rel FROM typed
    UNION SELECT name FROM typed
    UNION SELECT name FROM exclusion
    UNION SELECT time_zone FROM session_value
    UNION SELECT date_order FROM session_value
    UNION SELECT s FROM want, unnest(want.schemas) AS s
  ) n
),
quoted AS (
  SELECT t.*, ns.quoted AS nsp_q, r.quoted AS rel_q, c.quoted AS name_q
  FROM typed t
  JOIN toml_string ns ON ns.raw = t.nsp
  JOIN toml_string r ON r.raw = t.rel
  JOIN toml_string c ON c.raw = t.name
),
unique_index AS (
  SELECT
    i.indrelid AS relid,
    ic.relname::text AS index_name,
    i.indpred IS NOT NULL AS is_partial,
    NOT i.indisvalid AS is_invalid,
    -- NULLS NOT DISTINCT exists from PostgreSQL 15. Reading it through to_jsonb keeps
    -- the query valid on servers that lack the column.
    coalesce((to_jsonb(i) ->> 'indnullsnotdistinct')::boolean, false) AS nulls_not_distinct,
    k.attnums
  FROM pg_index i
  JOIN pg_class ic ON ic.oid = i.indexrelid
  CROSS JOIN LATERAL (
    -- INCLUDE columns sit after the key columns in indkey and are not part of the key.
    SELECT array_agg(u.attnum ORDER BY u.ord) AS attnums
    FROM unnest(i.indkey::int2[]) WITH ORDINALITY AS u (attnum, ord)
    WHERE u.ord <= coalesce((to_jsonb(i) ->> 'indnkeyatts')::int, i.indnatts)
  ) k
  WHERE i.indisunique AND i.indrelid IN (SELECT oid FROM sel)
),
unique_axiom AS (
  SELECT
    u.relid,
    u.attnums,
    bool_or(u.nulls_not_distinct) AS nulls_not_distinct
  FROM unique_index u
  JOIN sel s ON s.oid = u.relid
  -- An attnum of 0 marks an expression key, which says nothing about a plain column.
  WHERE NOT u.is_partial AND NOT u.is_invalid AND 0 <> ALL (u.attnums) AND NOT s.has_children
  GROUP BY u.relid, u.attnums
),
unique_block AS (
  SELECT
    min(q.nsp) AS nsp,
    min(q.rel) AS rel,
    string_agg(q.name_q, ',' ORDER BY k.ord) AS sort_key,
    format(E'[[axioms]]\nkind = "unique"\nschema = %s\ntable = %s\ncolumns = [%s]%s',
      min(q.nsp_q),
      min(q.rel_q),
      string_agg(q.name_q, ', ' ORDER BY k.ord),
      -- A PostgreSQL unique index lets any number of NULL keys coexist unless it is
      -- NULLS NOT DISTINCT. sqlws assumes the opposite unless told nulls_distinct = true.
      CASE WHEN NOT ua.nulls_not_distinct AND bool_or(NOT q.not_null)
        THEN E'\nnulls_distinct = true' ELSE '' END) AS block
  FROM unique_axiom ua
  CROSS JOIN LATERAL unnest(ua.attnums) WITH ORDINALITY AS k (attnum, ord)
  JOIN quoted q ON q.relid = ua.relid AND q.attnum = k.attnum
  GROUP BY ua.relid, ua.attnums, ua.nulls_not_distinct
),
foreign_key AS (
  SELECT
    con.conname::text AS name,
    con.conrelid AS child,
    con.confrelid AS parent,
    con.conkey,
    con.confkey,
    con.convalidated AS validated,
    -- NOT ENFORCED exists from PostgreSQL 18.
    coalesce((to_jsonb(con) ->> 'conenforced')::boolean, true) AS enforced
  FROM pg_constraint con
  WHERE con.contype = 'f'
    AND con.conrelid IN (SELECT oid FROM sel)
    -- Partitions carry clones of the parent's foreign keys. The parent row is the constraint.
    AND coalesce((to_jsonb(con) ->> 'conparentid')::oid, 0) = 0
),
fk_judged AS (
  SELECT
    f.name,
    cs.nsp AS child_nsp,
    cs.rel AS child_rel,
    cq.nsp_q AS child_nsp_q, cq.rel_q AS child_rel_q, cq.name_q AS child_col_q, cq.name AS child_col,
    pq.nsp_q AS parent_nsp_q, pq.rel_q AS parent_rel_q, pq.name_q AS parent_col_q,
    pq.nsp AS parent_nsp, pq.rel AS parent_rel, pq.name AS parent_col,
    cq.declared AS child_declared, pq.declared AS parent_declared,
    (SELECT n.nspname || '.' || c.relname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
      WHERE c.oid = f.parent) AS parent_full,
    CASE
      -- With the default MATCH SIMPLE, one NULL column switches the whole key off, so a
      -- multi-column key does not imply a single-column key on any of its columns.
      WHEN cardinality(f.conkey) > 1 THEN 'composite'
      WHEN NOT f.enforced THEN 'not_enforced'
      WHEN NOT f.validated THEN 'not_valid'
      WHEN cs.has_children THEN 'inherited'
      WHEN pq.relid IS NULL THEN 'parent_missing'
      WHEN split_part(cq.ty, '(', 1) <> split_part(pq.ty, '(', 1) THEN 'type_mismatch'
      -- Every type sqlws cannot model is written as opaque. A key between two such types,
      -- such as cidr to inet, compares through a cross-type operator sqlws cannot check.
      WHEN cq.ty = 'opaque' AND (cq.base <> pq.base OR cq.attcollation <> pq.attcollation) THEN 'opaque_mismatch'
      ELSE 'ok'
    END AS verdict
  FROM foreign_key f
  JOIN sel cs ON cs.oid = f.child
  JOIN quoted cq ON cq.relid = f.child AND cq.attnum = f.conkey[1]
  LEFT JOIN quoted pq ON pq.relid = f.parent AND pq.attnum = f.confkey[1]
),
fk_block AS (
  SELECT DISTINCT
    child_nsp AS nsp,
    child_rel AS rel,
    child_col_q || '>' || parent_nsp_q || '.' || parent_rel_q || '.' || parent_col_q AS sort_key,
    format(E'[[axioms]]\nkind = "foreign_key"\nchild_schema = %s\nchild_table = %s\nchild_column = %s\nparent_schema = %s\nparent_table = %s\nparent_column = %s',
      child_nsp_q, child_rel_q, child_col_q, parent_nsp_q, parent_rel_q, parent_col_q) AS block
  FROM fk_judged
  WHERE verdict = 'ok'
),
exclusion AS (
  SELECT
    con.oid, con.conname::text AS name, s.oid AS relid, s.nsp, s.rel,
    con.conkey, con.conexclop, i.indkey, i.indcollation, i.indexprs,
    CASE
      WHEN NOT coalesce((pg_catalog.to_jsonb(con) ->> 'conenforced')::boolean, true) THEN 'is NOT ENFORCED'
      WHEN con.convalidated IS NOT TRUE THEN 'is NOT VALID'
      WHEN con.condeferrable IS NOT FALSE THEN 'is DEFERRABLE'
      WHEN s.has_children THEN 'does not cover inherited child rows'
      WHEN s.relkind <> 'r' THEN 'is not on an ordinary table'
      WHEN i.indpred IS NOT NULL THEN 'covers only the rows its WHERE clause selects'
      WHEN (i.indisexclusion AND i.indisvalid AND i.indisready AND i.indislive AND i.indimmediate) IS NOT TRUE
        THEN 'has no valid immediate exclusion index'
      WHEN (i.indnkeyatts > 0 AND i.indnkeyatts = cardinality(con.conkey)
            AND i.indnkeyatts = cardinality(con.conexclop)
            AND i.indnkeyatts = cardinality(i.indcollation)
            AND i.indnatts = cardinality(i.indkey)) IS NOT TRUE
        THEN 'has incomplete exclusion key metadata'
    END AS reason
  FROM pg_catalog.pg_constraint con
  JOIN sel s ON s.oid = con.conrelid
  LEFT JOIN pg_catalog.pg_index i ON i.indexrelid = con.conindid AND i.indrelid = s.oid
  WHERE con.contype = 'x'
),
exclusion_element AS (
  SELECT x.oid, k.ord, k.attnum, q.name_q, q.not_null,
    k.attnum = x.indkey[k.ord - 1] AND op.oid IS NOT NULL AS aligned,
    op.oid = 'pg_catalog.&&(pg_catalog.anyrange,pg_catalog.anyrange)'::regoperator AS is_overlap,
    op.oprnamespace = 'pg_catalog'::regnamespace AND op.oprname = '='
      AND op.oprleft = op.oprright
      AND (op.oprleft = q.base
        OR (op.oprleft = 'pg_catalog.text'::regtype AND q.base = 'pg_catalog.varchar'::regtype)
        OR (op.oprleft = 'pg_catalog.anyenum'::regtype AND EXISTS (
          SELECT 1 FROM pg_catalog.pg_type t WHERE t.oid = q.base AND t.typtype = 'e'
        )))
      AND x.indcollation[k.ord - 1] = q.attcollation AS is_equality
  FROM exclusion x
  -- conkey and conexclop contain only the key positions. indkey is zero-based and can
  -- also have trailing INCLUDE columns, which do not participate in the exclusion.
  CROSS JOIN LATERAL unnest(x.conkey, x.conexclop) WITH ORDINALITY AS k (attnum, opid, ord)
  LEFT JOIN pg_catalog.pg_operator op ON op.oid = k.opid
  LEFT JOIN quoted q ON q.relid = x.relid AND q.attnum = k.attnum
),
exclusion_keys AS (
  SELECT oid,
    string_agg(name_q, ', ' ORDER BY ord) FILTER (WHERE NOT is_overlap) AS keys,
    CASE
      WHEN bool_or(aligned IS NOT TRUE) THEN 'has inconsistent exclusion key metadata'
      WHEN count(*) FILTER (WHERE is_overlap) <> 1 THEN 'needs exactly one built-in range && operator'
      WHEN bool_or(is_overlap AND attnum <> 0) THEN 'uses a stored range column instead of two bounds'
      WHEN bool_or(NOT is_overlap AND attnum = 0) THEN 'has an expression where a plain equality key is required'
      WHEN bool_or(NOT is_overlap AND is_equality IS NOT TRUE) THEN 'has an unsupported equality operator or collation'
      WHEN bool_or(NOT is_overlap AND not_null IS NOT TRUE) THEN 'has a nullable equality key. NULL keys can overlap'
      WHEN count(DISTINCT attnum) <> count(*) THEN 'repeats an equality key'
    END AS reason
  FROM exclusion_element
  GROUP BY oid
),
exclusion_range AS (
  SELECT x.*, k.keys, k.reason AS key_reason,
    -- The only expression must be the && key. Match its function OID and two Var
    -- attribute numbers so quoted names and shadowed functions are unambiguous.
    -- A cast, nested expression or unfamiliar node layout must fail this whole match.
    pg_catalog.regexp_match(x.indexprs::text,
      '^\(\{FUNCEXPR :funcid ([0-9]+) [^{}]*:args \('
      '\{VAR :varno 1 :varattno ([0-9]+) [^{}]*\} '
      '\{VAR :varno 1 :varattno ([0-9]+) [^{}]*\}'
      '( \{CONST [^{}]*\})?\) [^{}]*\}\)$') AS args
  FROM exclusion x
  LEFT JOIN exclusion_keys k ON k.oid = x.oid
),
exclusion_judged AS (
  SELECT x.nsp, x.rel, x.name, lo.nsp_q, lo.rel_q, lo.name_q AS start_q, hi.name_q AS end_q, x.keys,
    CASE
      WHEN x.reason IS NOT NULL THEN x.reason
      WHEN x.key_reason IS NOT NULL THEN x.key_reason
      WHEN x.args IS NULL THEN 'requires two plain columns and optional literal [) bounds'
      WHEN p.oid IS NULL THEN 'does not use a supported built-in range constructor'
      -- With a single constructor and a Const third argument, only the literal's
      -- spelling is needed from the deparser. Its binary representation can vary.
      WHEN (p.pronargs = 2 AND x.args[4] IS NULL
            OR p.pronargs = 3 AND x.args[4] IS NOT NULL
              AND pg_catalog.pg_get_expr(x.indexprs, x.relid)
                LIKE pg_catalog.format('%%, %L::%s)', '[)', 'pg_catalog.text'::regtype)) IS NOT TRUE
        THEN 'does not use default or literal [) bounds'
      WHEN lo.attnum = hi.attnum THEN 'uses the same column for both bounds'
      WHEN (lo.base = p.proargtypes[0] AND hi.base = p.proargtypes[1] AND lo.ty = hi.ty AND NOT lo.opaque) IS NOT TRUE
        THEN 'requires bounds of the same sqlws type matching the range constructor'
      WHEN (lo.not_null AND hi.not_null) IS NOT TRUE THEN 'has a nullable bound. PostgreSQL treats NULL as unbounded'
    END AS reason
  FROM exclusion_range x
  LEFT JOIN pg_catalog.pg_proc p ON p.oid = x.args[1]::oid AND p.oid IN (
    'pg_catalog.int4range(pg_catalog.int4,pg_catalog.int4)'::regprocedure,
    'pg_catalog.int4range(pg_catalog.int4,pg_catalog.int4,pg_catalog.text)'::regprocedure,
    'pg_catalog.int8range(pg_catalog.int8,pg_catalog.int8)'::regprocedure,
    'pg_catalog.int8range(pg_catalog.int8,pg_catalog.int8,pg_catalog.text)'::regprocedure,
    'pg_catalog.numrange(pg_catalog.numeric,pg_catalog.numeric)'::regprocedure,
    'pg_catalog.numrange(pg_catalog.numeric,pg_catalog.numeric,pg_catalog.text)'::regprocedure,
    'pg_catalog.daterange(pg_catalog.date,pg_catalog.date)'::regprocedure,
    'pg_catalog.daterange(pg_catalog.date,pg_catalog.date,pg_catalog.text)'::regprocedure,
    'pg_catalog.tsrange(pg_catalog.timestamp,pg_catalog.timestamp)'::regprocedure,
    'pg_catalog.tsrange(pg_catalog.timestamp,pg_catalog.timestamp,pg_catalog.text)'::regprocedure,
    'pg_catalog.tstzrange(pg_catalog.timestamptz,pg_catalog.timestamptz)'::regprocedure,
    'pg_catalog.tstzrange(pg_catalog.timestamptz,pg_catalog.timestamptz,pg_catalog.text)'::regprocedure)
  LEFT JOIN quoted lo ON lo.relid = x.relid AND lo.attnum = x.args[2]::int
  LEFT JOIN quoted hi ON hi.relid = x.relid AND hi.attnum = x.args[3]::int
),
exclusion_block AS (
  SELECT nsp, rel, name AS sort_key,
    format(E'[[axioms]]\nkind = "no_overlap"\nschema = %s\ntable = %s\nstart = %s\nend = %s%s',
      nsp_q, rel_q, start_q, end_q,
      CASE WHEN keys IS NULL THEN '' ELSE E'\nby = [' || keys || ']' END) AS block
  FROM exclusion_judged WHERE reason IS NULL
),
session_search_path AS (
  SELECT coalesce(
    (SELECT string_agg(ts.quoted, ', ' ORDER BY u.ord)
     FROM want w
     CROSS JOIN LATERAL unnest(w.schemas) WITH ORDINALITY AS u (nsp, ord)
     JOIN toml_string ts ON ts.raw = u.nsp),
    ''
  ) AS items
),
text_collation AS (
  SELECT EXISTS (
    SELECT 1 FROM pg_catalog.pg_database db
    WHERE db.datname = current_database()
      AND pg_encoding_to_char(db.encoding) = 'UTF8'
      AND to_jsonb(db)->>'datlocprovider' = 'b'
      AND to_jsonb(db)->>'datlocale' = 'C.UTF-8'
      AND NOT EXISTS (
        SELECT 1 FROM typed t
        WHERE t.ty = 'text' AND t.attcollation <> 'pg_catalog."default"'::regcollation
      )
  ) AS builtin_c_utf8
),
opaque_nulls AS (
  SELECT bool_and(b.typtype IN ('b', 'e', 'r', 'm')) AS all_scalar
  FROM typed t JOIN pg_type b ON b.oid = t.base
  WHERE t.opaque
),
session_block AS (
  SELECT format(E'[session]\ntime_zone = %s\ndate_order = %s\nsearch_path = [%s]',
    tz.quoted, d.quoted, sp.items)
    || CASE WHEN tc.builtin_c_utf8 THEN E'\ntext_collation = "builtin_c_utf8"' ELSE '' END
    || CASE WHEN o.all_scalar THEN E'\nopaque_nulls = "scalar"' ELSE '' END AS block
  FROM session_value s
  JOIN toml_string tz ON tz.raw = s.time_zone
  JOIN toml_string d ON d.raw = s.date_order
  CROSS JOIN session_search_path sp
  CROSS JOIN text_collation tc
  CROSS JOIN opaque_nulls o
),
table_block AS (
  SELECT
    q.nsp,
    q.rel,
    format(E'[[tables]]\nschema = %s\nname = %s\ncolumns = [\n%s\n]',
      min(q.nsp_q),
      min(q.rel_q),
      string_agg(
        format('  { name = %s, type = "%s", nullable = %s },%s',
          q.name_q, q.ty, CASE WHEN q.not_null THEN 'false' ELSE 'true' END,
          CASE WHEN q.opaque THEN ' # ' || regexp_replace(q.declared, :'control_chars', '?', 'g')
            || CASE WHEN q.base IN ('text'::regtype, 'varchar'::regtype) AND NOT q.deterministic_collation THEN ' (nondeterministic collation)' ELSE '' END
            ELSE '' END),
        E'\n' ORDER BY q.attnum)) AS block
  FROM quoted q
  GROUP BY q.relid, q.nsp, q.rel
),
note AS (
  SELECT s.nsp, s.rel, 1 AS ord, CASE s.relkind
      WHEN 'v' THEN 'is a view. sqlws models it as a table of its own, unrelated to the tables it reads. The database enforces nothing on a view, so every column is nullable and it has no axioms.'
      WHEN 'm' THEN 'is a materialized view. sqlws models it as a table of its own, unrelated to the tables it reads. Its columns carry no NOT NULL, so every column is nullable.'
      ELSE 'is a foreign table. The database does not enforce its constraints or numeric precision/scale, so every column is nullable, numeric columns drop precision/scale, and it has no axioms.'
    END AS text
  FROM sel s WHERE s.relkind IN ('v', 'm', 'f')
  UNION ALL
  SELECT s.nsp, s.rel, 2, 'has child tables (inheritance). Its unique indexes and foreign keys do not cover child rows, so none are written.'
  FROM sel s WHERE s.has_children
  UNION ALL
  SELECT q.nsp, q.rel, 3, format('NOT NULL on "%s" is NOT VALID, so older rows may hold NULL. Written as nullable.', q.name)
  FROM quoted q WHERE q.declared_not_null AND q.not_null_unproven
  UNION ALL
  SELECT s.nsp, s.rel, 4, format('unique index "%s" %s. Not written.', u.index_name,
    CASE
      WHEN u.is_partial THEN 'covers only the rows its WHERE clause selects'
      WHEN u.is_invalid THEN 'is marked invalid'
      ELSE 'is on an expression, not on plain columns'
    END)
  FROM unique_index u JOIN sel s ON s.oid = u.relid
  WHERE NOT s.has_children AND (u.is_partial OR u.is_invalid OR 0 = ANY (u.attnums))
  UNION ALL
  SELECT f.child_nsp, f.child_rel, 5, format('foreign key "%s" %s', f.name,
    CASE f.verdict
      WHEN 'composite' THEN 'spans several columns. A sqlws foreign key takes one column. Not written.'
      WHEN 'not_enforced' THEN 'is NOT ENFORCED. Not written.'
      WHEN 'not_valid' THEN 'is NOT VALID, so older rows may break it. Not written.'
      WHEN 'parent_missing' THEN format('points at %s, which is not in this file. Add that table to keep the key.', f.parent_full)
      WHEN 'opaque_mismatch' THEN format('joins %s to %s. sqlws writes both as opaque and cannot check how PostgreSQL compares two different types. Not written.', f.child_declared, f.parent_declared)
      ELSE 'joins columns that map to different sqlws types. Not written.'
    END)
  FROM fk_judged f WHERE f.verdict NOT IN ('ok', 'inherited')
  UNION ALL
  SELECT s.nsp, s.rel, 6, format('%s CHECK constraint%s not written. sqlws has no CHECK axiom.',
    count(*), CASE WHEN count(*) = 1 THEN ' is' ELSE 's are' END)
  FROM pg_constraint con JOIN sel s ON s.oid = con.conrelid
  WHERE con.contype = 'c'
  GROUP BY s.nsp, s.rel
  UNION ALL
  SELECT t.nsp, t.rel, 7,
    format('sqlws models %s as unrestricted text. Counterexamples can exceed the column length.',
      string_agg(format('%I %s', t.name, format_type(t.base, t.base_typmod)), ', ' ORDER BY t.attnum))
  FROM typed t
  WHERE t.ty = 'text' AND t.base = 'varchar'::regtype AND t.base_typmod >= 0
  GROUP BY t.nsp, t.rel
  UNION ALL
  SELECT x.nsp, x.rel, 8, format('EXCLUDE constraint %s %s. Not written.', n.quoted, x.reason)
  FROM exclusion_judged x JOIN toml_string n ON n.raw = x.name
  WHERE x.reason IS NOT NULL
),
session_note AS (
  SELECT 1 AS ord, 'TimeZone, DateStyle and search_path as this connection started (or from -v schemas): the server, database or role defaults, or PGTZ, PGDATESTYLE or PGOPTIONS where psql ran. A client may set others. Change [session] to the settings the queries run under.' AS text
  UNION ALL
  SELECT 2, format('time_zone "%s" is a named zone. sqlws reads its rules from the IANA time zone database it bundles, which can differ from this server''s copy for recent or future changes. If sqlws reports the name as unknown, write the zone''s offset or a name sqlws knows.', s.time_zone)
  FROM session_value s WHERE s.zone_is_named
),
notes_block AS (
  SELECT concat_ws(E'\n',
    '# Notes. The database enforces more than this file says, and sqlws assumes only what the file says.',
    (SELECT '#   Columns with a "# type" comment hold a type (or nondeterministic collation) sqlws cannot model.'
      || E'\n#   They are written as type = "opaque". Equality, grouping and counts use opaque values.'
      || E'\n#   Types without equality such as json, point or xml are not detected. String literals,'
      || E'\n#   ordering and arithmetic on opaque columns are rejected.'
      || CASE WHEN o.all_scalar
         THEN E'\n#   All opaque columns have scalar NULL tests. Recheck opaque_nulls if you add columns.'
         ELSE E'\n#   A composite can satisfy neither IS NULL nor IS NOT NULL. Leave opaque_nulls unset.'
         END
      FROM opaque_nulls o WHERE o.all_scalar IS NOT NULL),
    (SELECT string_agg(regexp_replace(format('#   [session]: %s', n.text), :'control_chars', '?', 'g'), E'\n' ORDER BY n.ord) FROM session_note n),
    (SELECT string_agg(regexp_replace(format('#   %s.%s: %s', n.nsp, n.rel, n.text), :'control_chars', '?', 'g'), E'\n' ORDER BY n.nsp COLLATE "C", n.rel COLLATE "C", n.ord, n.text COLLATE "C") FROM note n),
    nullif(current_setting('sqlws.selection_notes'), '')) AS block
),
block AS (
  SELECT 0 AS section, '' AS nsp, '' AS rel, '' AS sort_key,
    format('# schema.toml for sqlws. Tables, types and constraints read from PostgreSQL %s.',
      regexp_replace(split_part(current_setting('server_version'), ' ', 1), :'control_chars', '?', 'g')) AS block
  UNION ALL SELECT 1, '', '', '', block FROM session_block
  UNION ALL SELECT 2, nsp, rel, '', block FROM table_block
  UNION ALL SELECT 3, nsp, rel, sort_key, block FROM unique_block
  UNION ALL SELECT 4, nsp, rel, sort_key, block FROM fk_block
  UNION ALL SELECT 5, nsp, rel, sort_key, block FROM exclusion_block
  UNION ALL SELECT 6, '', '', '', block FROM notes_block
)
SELECT string_agg(block, E'\n\n' ORDER BY section, nsp COLLATE "C", rel COLLATE "C", sort_key COLLATE "C", block COLLATE "C") FROM block;

ROLLBACK;
