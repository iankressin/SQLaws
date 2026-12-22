---
name: sqlws-schema
description: Use when someone needs a schema.toml for sqlws built or refreshed from a live PostgreSQL database, for the whole database or for named tables, or when a hand-written sqlws schema has drifted from the database it is meant to mirror.
---

# sqlws schema from a live PostgreSQL database

sqlws proves a law for every database that fits `schema.toml`. An axiom the database does not enforce makes sqlws prove things that are false of the real data. A constraint left out only makes sqlws more cautious. So the file must say what the database enforces and nothing more.

`introspect.sql`, next to this file, applies that rule to the PostgreSQL catalogs and prints the finished file. Run it. Do not write catalog queries by hand, and do not build the file from `\d` output.

## Steps

1. **Find the connection.** Use the one the user gives, or `DATABASE_URL` or `PG*` variables already set. Ask if there is none. Never print it. Never write the host, port, database name or credentials into `schema.toml` or into anything that gets committed. The script only reads catalogs, inside a read-only transaction.

2. **Run the script into a new file**, never over an existing `schema.toml`. `$SKILL_DIR` stands for the folder that holds this file:

   ```bash
   psql "$DATABASE_URL" -X -f "$SKILL_DIR/introspect.sql" -o schema.toml.new
   ```

   With no options it lists every ordinary table on the connection's `search_path` and writes that `search_path` into `[session]`.

   - `-v tables='orders,payments'` lists exactly these. Use `schema.table` to pick from multiple schemas, including tables that share a bare name (`-v tables='public.orders,billing.orders'`).
   - `-v include='paid_orders'` lists the default tables plus these.
   - `-v schemas='app,billing'` lists every ordinary table across those schemas and sets `[session].search_path = ["app", "billing"]`. Order decides how unqualified table names resolve in queries; tables with the same name in different schemas coexist, and cross-schema foreign keys between listed tables are kept.

   Spell names as the catalog does (`\dt`). `schema.table` picks a schema. Views, materialized views, partitions and foreign tables enter only by name, through `tables` or `include`.

   If psql exits non-zero, the line starting `sqlws-schema:` says why. Fix the options and run it again.

3. **Reconcile with an existing `schema.toml`.** Skip this step when there is none.

   - Copy `max_bound` to the top of the new file, above `[session]`. Below a table header, TOML reads it as a key of that table.
   - Keep the new file’s `opaque_nulls` setting exactly as generated. If it is absent, remove any old value. It describes the selected columns, so adding or removing a composite column can change it.
   - Preserve other session settings that were customized for the application. Tell the user where those settings differ from the database's.
   - Find each axiom in the old file that the new file lacks or states more weakly, such as a `unique` without the new file's `nulls_distinct = true`. The database does not enforce it. Leave it out, list it for the user, and ask whether they want it kept as an assumption (see the last section).
   - The new file replaces everything else.

4. **Check that sqlws loads the new file.** `sqlws check` needs a query, so write a probe for any table and column in the file, then delete it:

   ```bash
   printf -- '-- @law not_null(order_id)\nSELECT order_id FROM public.orders;\n' > probe.sql
   sqlws check --schema schema.toml.new probe.sql
   ```

   Exit 0 or 1 means the schema loaded. Exit 2 with a schema diagnostic means it did not: report the diagnostic. If `sqlws` is missing, `cargo install sqlws`. If the diagnostic names `session`, `search_path`, `schema`, `date`, `timestamp`, `timestamptz`, a `numeric` type, `opaque` or `opaque_nulls` as unknown, the installed sqlws predates them: `cargo install sqlws` updates it.

5. **Put it in place.** With no existing `schema.toml`, rename the new file. With one, show the diff and ask before replacing it.

6. **Tell the user what the file leaves out.** The `# Notes` block at the end lists each constraint the database has that the file does not state, and each view or partition it did not list, with the reason. Relay every line in plain words. Those are the places where sqlws will report a counterexample the user believes impossible. The `[session]` lines say where the time zone, date order and `search_path` came from: ask whether the application's sessions use the same.

## Reading the output

| In the file | Meaning |
| :--- | :--- |
| `text_collation = "builtin_c_utf8"` | PostgreSQL orders text by Unicode code point. This also enables literal LIKE patterns and ASCII ILIKE patterns. The script writes this setting only for a UTF8 database with the builtin C.UTF-8 locale and the database default collation on every modeled text column. Leave it out for other locales and mixed collations. |
| `as unrestricted text` in the notes | sqlws drops the length limit of `varchar(n)`. Proofs cover every permitted length. Check counterexample values against the column widths listed in the notes. |
| `type = "opaque"` followed by `# uuid` or another type name | sqlws has no such type (or the column uses a nondeterministic collation). It treats the values as opaque: `=` and `<>` between columns, `GROUP BY`, `DISTINCT`, `COUNT`, `unique` and foreign keys match the database, except that types without an equality operator (`json`, `point`, `xml`) are not detected and PostgreSQL rejects such queries. Comparing the column with a string literal (`id = 'a0eebc99-…'`), ordering and arithmetic exit 2: PostgreSQL reads the literal through the column's type or collation, which can give two spellings one value, such as a `uuid` in upper and lower case or case-insensitive text. Do not change the type to `text` to get such a query through: the proof could then be false. `text` and `varchar` columns with deterministic collations stay `type = "text"`. |
| `opaque_nulls = "scalar"` in `[session]` | All opaque columns in this file have scalar NULL tests. Regenerate the schema after adding columns. A composite with some NULL fields can make both `IS NULL` and `IS NOT NULL` false. Keep this setting absent for composites and domains over them. If a check needs it, restrict introspection to the tables the query uses. Arrays have scalar NULL tests even when they hold composites. |
| `type = "date"`, `"timestamp"` or `"timestamptz"` | The column's PostgreSQL type, directly or through a domain. Precision such as `timestamp(3)` is dropped: sqlws allows any microsecond, so a counterexample may show finer fractions than the column stores. Arrays of these, `time` and `interval` stay `opaque`. |
| `type = "numeric"` or `"numeric(p,s)"` | The column's PostgreSQL type, directly or through a domain, with its precision and scale. Every numeric column can also hold `NaN`, `numeric(p,0)` included, and an unconstrained one `Infinity` and `-Infinity`: sqlws allows them, as PostgreSQL does. Arrays of numeric, `real`, `double precision` and `money` stay `opaque`. |
| `[session]` | `time_zone` and `date_order` decide how sqlws reads literals such as `'2026-11-01 10:00'` and `'01/02/2026'`, as `TimeZone` and `DateStyle` do in PostgreSQL. `search_path` lists the schemas searched in order for unqualified table names (empty `[]` requires `schema.table`). The script copies this connection's settings (or `-v schemas`). An application may run with others: ask the user, and change `[session]` to match. |
| `schema` on `[[tables]]` and `[[axioms]]` (`child_schema` / `parent_schema` on `foreign_key`) | Each table and axiom carries its PostgreSQL schema explicitly. Tables sharing a bare name in different schemas coexist in one file, and cross-schema foreign keys are kept whenever both tables are included. |
| `time_zone` holds a name such as `"America/Sao_Paulo"` | The zone's offset may change, so the script kept the name. It writes `"UTC"` or an offset such as `"-03:00"` only for a zone that never changes. sqlws reads the zone's rules from the IANA time zone database it bundles, so a recent or future change can differ from the server's copy. If `sqlws check` exits 2 calling the name unknown, ask the user which offset or zone to write instead. |
| `nulls_distinct = true` on a `unique` axiom | A plain PostgreSQL `UNIQUE` lets many `NULL`s coexist. sqlws assumes the opposite unless told. |
| A key you expected is absent | Read `# Notes` for the name of each omitted `EXCLUDE` constraint and the reason it could not become a `no_overlap` axiom. The script also skips partial and expression-based unique indexes, multi-column foreign keys, `NOT VALID` and `NOT ENFORCED` constraints, and keys on a table with inheritance children. It omits foreign keys between different sqlws types (such as `date` to `timestamp` or `int` to `numeric`) and between different `opaque` PostgreSQL types (such as `cidr` to `inet`). Foreign keys may differ in numeric precision and scale, as in `numeric(10,2)` to `numeric(12,4)`. |
| Mixed-case names | Kept exactly. Queries and laws must quote them: `FROM public."AuditLog"`, `unique("Id")`. |

## Keep the file as weak as the database

Leave out any `unique`, `foreign_key`, `no_overlap`, `not_null` or `nullable = false` the script did not write, however plainly today's rows satisfy it. Keep every column the script wrote. A missing column makes sqlws mis-model `SELECT *` and `DISTINCT`.

Suppose `public.bookings` declares `room_id`, `starts_at` and `ends_at` as `NOT NULL`. The script translates `EXCLUDE USING gist (room_id WITH =, tstzrange(starts_at, ends_at) WITH &&)` into the following axiom.

```toml
[[axioms]]
kind = "no_overlap"
schema = "public"
table = "bookings"
start = "starts_at"
end = "ends_at"
by = ["room_id"]
```

Bookings can touch at an endpoint and different rooms can be booked at the same time. Read `# Notes` before adding a missing axiom. PostgreSQL allows overlapping bookings when the room comparison returns `NULL`, while sqlws groups `NULL` room IDs together. PostgreSQL also treats a `NULL` endpoint as unbounded, while `no_overlap` ignores intervals with a `NULL` endpoint.

If the user knows an invariant the database does not enforce and wants sqlws to assume it, add the axiom under a comment that says it is assumed, not enforced, and tell them proofs now depend on it.

## Limits

PostgreSQL only, tested on 14, 16 and 18. `CHECK` constraints have no sqlws axiom. A table or schema name containing a comma cannot be passed in `schemas`, `tables` or `include`, nor can a dotted schema name in `schema.table` (or an unqualified dotted table name) in `tables` or `include`.

The script writes `no_overlap` only for a validated, enforced, nondeferrable `EXCLUDE` constraint on an ordinary table with a valid index covering every row. A `WHERE` clause can leave overlaps outside the index. A parent’s constraint does not cover rows from inheritance children.

Exactly one element must use the built-in `&&` operator on a built-in `int4range`, `int8range`, `numrange`, `daterange`, `tsrange` or `tstzrange` constructor. The two endpoints must be distinct, plain columns proven non-null, with the same exported type, including numeric precision and scale. The bounds must default to `[)` or use the literal `'[)'`, including the start and excluding the end. Stored ranges, casts, computed endpoints and other bounds get a note, as do expressions the script cannot identify from the catalog.

Each remaining element must compare a plain, proven non-null column with built-in `=` and the column’s own collation. A repeated key causes the entire exclusion to be omitted. The equality columns form `by` in constraint order. With no equality keys the axiom applies to the whole table. `INCLUDE` columns never enter `by`.

After changing `introspect.sql`, run `bash tests/run.sh` (needs Docker): it loads a database of traps and checks sqlws verdicts against real rows. While the installed sqlws predates `numeric`, `SQLWS_NUMERIC=0 bash tests/run.sh` skips the `numeric-*` cases and rewrites numeric columns as `text`. While it predates `opaque`, `SQLWS_OPAQUE=0` skips the `opaque-*` cases and writes opaque columns as `text`.
