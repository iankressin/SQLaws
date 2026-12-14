# sqlws

Static SQL invariant verifier powered by Z3. Annotate a query with `-- @law` comments, pass your schema in TOML, and `sqlws` either proves the law holds for every valid database up to `N` rows per table or prints a concrete counterexample table that breaks it.

No database server or hand-written seed data required.

[See It in Action](#see-it-in-action) · [Get Started](#get-started) · [Reference](#reference) · [How Verification Works](#how-verification-works)

---

## See It in Action

A `LEFT JOIN` from `orders` to `payments` looks harmless in tests where every order has one payment. Add a law stating that the query must preserve the sum of `orders.amount`:

```sql
-- @law preserves_sum(orders.amount -> total_amount)
SELECT o.order_id, o.amount AS total_amount
FROM orders o
LEFT JOIN payments p ON o.order_id = p.order_id
```

Run `sqlws`:

```sh
sqlws check --schema schema.toml order_revenue.sql
```

```text
==> order_revenue.sql (bound: 3)
FAIL  preserves_sum(public.orders.amount -> total_amount)  [counterexample found: 4 input rows]
  Violation: SUM(total_amount) = -2, SUM(public.orders.amount) = -1
  Input table: public.orders (2 rows)
  ┌──────────┬────────┐
  │ order_id ┆ amount │
  ╞══════════╪════════╡
  │ -1       ┆ -1     │
  ├╌╌╌╌╌╌╌╌╌╌┼╌╌╌╌╌╌╌╌┤
  │ 0        ┆ 0      │
  └──────────┴────────┘
  Input table: public.payments (2 rows)
  ┌────────────┬──────────┐
  │ payment_id ┆ order_id │
  ╞════════════╪══════════╡
  │ 1          ┆ -1       │
  ├╌╌╌╌╌╌╌╌╌╌╌╌┼╌╌╌╌╌╌╌╌╌╌┤
  │ 0          ┆ -1       │
  └────────────┴──────────┘
  Query output (3 rows)
  ┌──────────┬──────────────┐
  │ order_id ┆ total_amount │
  ╞══════════╪══════════════╡
  │ -1       ┆ -1           │
  ├╌╌╌╌╌╌╌╌╌╌┼╌╌╌╌╌╌╌╌╌╌╌╌╌╌┤
  │ -1       ┆ -1           │
  ├╌╌╌╌╌╌╌╌╌╌┼╌╌╌╌╌╌╌╌╌╌╌╌╌╌┤
  │ 0        ┆ 0            │
  └──────────┴──────────────┘
```

Two payments matching `order_id = -1` duplicate the order row and turn `SUM(orders.amount) = -1` into `-2`.

```mermaid
flowchart LR
    S["schema.toml<br/>Tables + Axioms"] --> F["Frontend<br/>sqlparser + TOML"]
    Q["query.sql<br/>-- @law + SELECT"] --> F
    F --> IR["Relational IR<br/>Typed & Validated"]
    IR --> Z3["Z3 Solver<br/>k = 1..N rows/table"]
    Z3 -->|"UNSAT up to N"| P["PASS (exit 0)<br/>Proven up to N rows/table"]
    Z3 -->|"SAT at bound k"| C["FAIL (exit 1)<br/>Counterexample tables"]
```

It also catches subtle SQL edge cases like empty-table aggregates and `LEFT JOIN` null padding. For example, even when `orders.amount` is declared `NOT NULL`, SQL `SUM` over zero rows evaluates to `NULL`:

```sql
-- @law not_null(total_amount)
SELECT SUM(o.amount) AS total_amount
FROM orders o
```

```text
==> empty_sum.sql (bound: 3)
FAIL  not_null(total_amount)  [counterexample found: 0 input rows]
  Violation: total_amount is NULL
  Input table: public.orders (0 rows)
  Input table: public.payments (0 rows)
  Query output (1 row)
  ┌──────────────┐
  │ total_amount │
  ╞══════════════╡
  │ <NULL>       │
  └──────────────┘
```

---

## Get Started

### 1. Install

Requires Rust 1.93+.

```sh
cargo install sqlws
```

Or build from source (`rustup` picks up `rust-toolchain.toml` automatically):

```sh
git clone https://github.com/iankressin/sqlws.git
cd sqlws
cargo build --release --bin sqlws
export PATH="$PWD/target/release:$PATH"
```

The binary is written to `target/release/sqlws`.

> **Z3 build note:** The default `prebuilt-z3` feature downloads a prebuilt static `libz3` on macOS (arm64/x64) and glibc Linux (glibc 2.38+, x64/arm64), so no system Z3 install is required. If you hit GitHub's 60 req/hr unauthenticated rate limit on a cold build, set `READ_ONLY_GITHUB_TOKEN`. For building `sqlws-solver` offline from source with `cmake` and a C++ compiler, see [`CONTRIBUTING.md`](https://github.com/iankressin/sql-verifier/blob/main/CONTRIBUTING.md) (`cargo build -p sqlws-solver --no-default-features --features vendored-z3`; never pass `--all-features`).

From the repository root, try all three stages of the walkthrough in one run.

```sh
cargo run --bin sqlws -- check \
  --schema crates/cli/tests/fixtures/schema.toml \
  crates/cli/tests/fixtures/failing_left_join_fanout.sql \
  crates/cli/tests/fixtures/failing_grouped_order_totals.sql \
  crates/cli/tests/fixtures/passing_order_totals.sql
```

Expect exit code `1` for this batch. The first two queries double-count revenue. The last query passes all three checks and exits `0` when run alone.

### 2. Define your schema (`schema.toml`)

List your tables, column types, nullability, and the constraints your database enforces:

```toml
[[tables]]
name = "orders"
columns = [
  { name = "order_id", type = "int", nullable = false },
  { name = "amount", type = "int", nullable = false },
]

[[tables]]
name = "payments"
columns = [
  { name = "payment_id", type = "int", nullable = false },
  { name = "order_id", type = "int", nullable = false },
]

[[axioms]]
kind = "unique"
table = "orders"
columns = ["order_id"]
```

To build this file from a live PostgreSQL database instead of by hand, run the catalog script in [`skills/sqlws-schema`](https://github.com/iankressin/sql-verifier/tree/main/skills/sqlws-schema). It writes only what the database enforces, and it ends the file with a `# Notes` block that lists what it left out:

```sh
psql "$DATABASE_URL" -X -f skills/sqlws-schema/introspect.sql -o schema.toml
psql "$DATABASE_URL" -X -v tables='orders,payments' -f skills/sqlws-schema/introspect.sql -o schema.toml
```

That folder is also an agent skill. Copy it into `.claude/skills/` in your project, or into `~/.claude/skills/`, and ask your agent for a `schema.toml`.

### 3. Check for duplicate orders and incorrect revenue

Check that order IDs are unique in the output and total revenue matches the sum of `orders.amount`. An order can have several payments, so keep the schema unchanged throughout. Save this query as `order_revenue.sql`.

```sql
-- @law unique(order_id)
-- @law preserves_sum(orders.amount -> total_amount)
SELECT o.order_id, o.amount AS total_amount
FROM orders o
LEFT JOIN payments p ON o.order_id = p.order_id
```

Run this command after each edit.

```sh
sqlws check --schema schema.toml order_revenue.sql
```

Both laws fail (exit `1`). For an order worth 50 with two payments, the join produces two rows worth 50 each. The order ID repeats and revenue rises to 100.

### 4. See what grouping fixes

Replace the file with this grouped query. Keep both laws and add a check that every output row has an order ID.

```sql
-- @law unique(order_id)
-- @law not_null(order_id)
-- @law preserves_sum(orders.amount -> total_amount)
SELECT o.order_id, SUM(o.amount) AS total_amount
FROM orders o
LEFT JOIN payments p ON o.order_id = p.order_id
GROUP BY o.order_id
```

Run the check again. `unique` and `not_null` pass, but **`preserves_sum` still fails** (exit `1`). The join duplicates the amount before `SUM` runs. Grouping gives us one row for the order with a total of 100.

### 5. Count each order once

The report only needs columns from `orders`, which already has one row per order. Remove the join and keep all three laws.

```sql
-- @law unique(order_id)
-- @law not_null(order_id)
-- @law preserves_sum(orders.amount -> total_amount)
SELECT order_id, amount AS total_amount
FROM orders
```

Run the same check. It now exits `0` and proves all three laws up to the default bound of three rows per table.

```text
==> order_revenue.sql (bound: 3)
PASS  unique(order_id)  [proven up to 3 rows/table]
PASS  not_null(order_id)  [proven up to 3 rows/table]
PASS  preserves_sum(public.orders.amount -> total_amount)  [proven up to 3 rows/table]
```

`preserves_sum` here checks the grand total. Two orders could swap amounts and still pass. For per-order checks, the source build also supports `preserves_count(orders, by = order_id)` for row counts and `preserves_sum(orders.amount -> total_amount, by = order_id)` for amounts.

---

## Reference

### CLI Usage & Exit Codes

```sh
sqlws check --schema <PATH> [--bound <N>] [--format text|json] <QUERIES>...
```

Flags and query paths can appear in any order. All queries are validated before verification runs; any parse or validation error exits without emitting partial output.

| Flag | Default | Purpose |
| :--- | :--- | :--- |
| `--schema <PATH>` | required | Path to `schema.toml`. |
| `--bound <N>` | `3` | Max rows per base table (`N >= 1`). Precedence: `--bound` > `-- @bound` > `schema.toml` `max_bound` > `3`. |
| `--format <FMT>` | `text` | `text` for human-readable tables, `json` for CI and tooling. |

| Exit Code | Meaning |
| :--- | :--- |
| `0` | Every declared law was proven up to the active bound. |
| `1` | At least one law was violated (counterexample printed). |
| `2` | Invalid schema/directives, unsupported SQL construct, IO error, or solver error. |

### JSON Output

`--format json` prints one object, `{"schema": <path>, "files": [...]}`. Each file has `query`,
`bound` and `results`. Each result has three keys:

| Key | Value |
| :--- | :--- |
| `label` | `{"law": "preserves_sum", "text": "preserves_sum(public.orders.amount -> total_amount)", "part_of": null, "on": null}`. `text` is the label the text output prints. |
| `outcome` | `{"Proven": {"bound": 3, "uses": []}}` or `{"Violated": {"counterexample": {"inputs": {...}, "output": {...}}, "witness": {"probe": 0, "row": {"cells": [...]}}}}`. `inputs` maps each table to `{"columns", "rows"}`; `witness.row` is the row of probe `probe` that breaks the law. |
| `violation` | The line the text output prints after `Violation:`, or `null` when the law holds. |

### Query Directives (`-- @law`, `-- @bound`)

Directives must use `--` line comments and appear before the SQL statement (`/* ... */` block comments and trailing directives are rejected). Every query file must declare at least one `-- @law`. A `-- @law` declaration whose argument list opens `(` on the `@law` line may span contiguous `--` comment lines until its matching `)`.

<!-- laws:begin -->
| Directive | Semantics |
| :--- | :--- |
| `-- @law unique(columns[, nulls_distinct = true])` | No two output rows collide on `columns`. Defaults to `nulls_distinct = false`, meaning `NULL`s collide (`IS NOT DISTINCT FROM`), the opposite of PostgreSQL's default `UNIQUE`. |
| `-- @law not_null(column)` | Output column `column` is never `NULL`. |
| `-- @law preserves_sum([input_schema.]input_table.input_column -> output_column[, by = (a -> b)][, filtered = true])` | `COALESCE(SUM(input_table.input_column), 0) = COALESCE(SUM(output_column), 0)` where the input side sums the raw base table. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the equality holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone are summed; a condition that reads another table excuses nothing, and the query must read `input_table` once. Unqualified `input_table.input_column` resolves through `[session].search_path`; `input_schema.input_table.input_column` binds directly (double-quoted identifiers supported; 4-part catalog-qualified names exit `2`). Each summed column must be `int` or `numeric`, in any combination; an `int` total is compared as `numeric` against a `numeric` one. |
| `-- @law preserves_count([input_schema.]input_table[ -> output_column][, by = (a -> b)][, filtered = true])` | The output has as many rows as `input_table`. With `-> output_column`, `COALESCE(SUM(output_column), 0)` equals that row count instead; the column must be `int` or `numeric`. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the count holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone count; a condition that reads another table excuses nothing, and the query must read `input_table` once. `input_table` resolves like `preserves_sum`'s. |
| `-- @law no_overlap(start, end[, by = (a, b)])` | No two output rows share overlapping half-open `[start, end)` ranges. With `by = (k1, k2)` (or `by = key`), ranges are checked within each key group, and `NULL` keys form one group (`IS NOT DISTINCT FROM`). An empty range `[x, x)`, an inverted range (`start > end`), and a range with a `NULL` bound overlap nothing. `start` and `end` must have compatible orderable types (`int`/`numeric`, `date`, `timestamp`, or `timestamptz`). |
| `-- @law at_most_once([input_schema.]input_table[ -> output_column][, by = (a -> b)][, filtered = true])` | The output has at most as many rows as `input_table`. With `-> output_column`, `COALESCE(SUM(output_column), 0)` is at most that row count instead; the column must be `int` or `numeric`. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the bound holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone count; a condition that reads another table excuses nothing, and the query must read `input_table` once. `input_table` resolves like `preserves_sum`'s. |
| `-- @law at_least_once([input_schema.]input_table[ -> output_column][, by = (a -> b)][, filtered = true])` | The output has at least as many rows as `input_table`. With `-> output_column`, `COALESCE(SUM(output_column), 0)` is at least that row count instead; the column must be `int` or `numeric`. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the bound holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone count; a condition that reads another table excuses nothing, and the query must read `input_table` once. `input_table` resolves like `preserves_sum`'s. |
| `-- @law finite(column)` | `numeric` output column `column` is never `NULL`, `NaN`, `Infinity` or `-Infinity`. |
<!-- laws:end -->

`-- @bound N` overrides `max_bound` from `schema.toml` for this file (`N >= 1`).

### Schema & Axioms (`schema.toml`)

Unknown keys are rejected (`deny_unknown_fields`). Top-level keys are `tables` (required, non-empty), `axioms` (optional), `max_bound` (optional, default `3`), and `session` (optional: `time_zone`, `date_order`, and `search_path`; see [Dates & Times](#dates--times)). Every `[[tables]]` entry accepts an optional `schema` field defaulting to `"public"` (so tables sharing a bare name in different schemas, such as `billing.orders` and `public.orders`, can coexist). Columns support `int`, `bool`, `text`, `numeric`, `numeric(p)`, `numeric(p,s)` (precision `1..=1000`, scale `-1000..=1000`, see [Exact Numerics](#exact-numerics-numeric)), `date`, `timestamp`, `timestamptz`, and `opaque` (a PostgreSQL type sqlws does not model, see [Opaque Columns](#opaque-columns-opaque)), with `nullable = true` by default; express a primary key as `nullable = false` plus a `unique` axiom. Schema, table, and column names keep their exact case from `schema.toml`, while unquoted SQL identifiers are lowercased, so quote mixed-case or dotted names in SQL.

| Axiom `kind` | Required fields | Optional fields & behavior |
| :--- | :--- | :--- |
| `unique` | `table`, `columns` | `schema` (default `"public"`), `nulls_distinct` (default `false`). Forbids duplicate keys across rows of the table. |
| `not_null` | `table`, `column` | `schema` (default `"public"`). Forbids `NULL` in the column (equivalent to `nullable = false`). |
| `foreign_key` | `child_table`, `child_column`, `parent_table`, `parent_column` | `child_schema`, `parent_schema` (both default `"public"`). Non-null child values must match a non-null parent value of the same type. `NULL` child values satisfy the key; parent uniqueness is not implied. |
| `preserves_sum` | `input_table`, `input_column`, `output_table`, `output_column` | `input_schema`, `output_schema` (both default `"public"`), `by` (array of `[input_col, output_col]` pairs, e.g. `by = [["customer_id", "cust"]]`). `COALESCE(SUM(output_column), 0)` over `output_table` equals `COALESCE(SUM(input_column), 0)` over `input_table`, whole-table or per `by` key group. `filtered = true` is rejected. |
| `preserves_count` | `input_table`, `output_table` | `input_schema`, `output_schema` (both default `"public"`), `output_column`, `by` (array of `[input_col, output_col]` pairs, e.g. `by = [["block_hash", "hash"]]`). `output_table` has as many rows as `input_table`; with `output_column`, `COALESCE(SUM(output_column), 0)` equals that row count, whole-table or per `by` key group. `filtered = true` is rejected. |
| `no_overlap` | `table`, `start`, `end` | `schema` (default `"public"`), `by` (array of column names, e.g. `by = ["token", "interval"]`). No two rows in the same `by` key group (`NULL` keys form one group) have overlapping half-open `[start, end)` ranges. Empty `[x, x)`, inverted (`start > end`), and `NULL`-bounded ranges overlap nothing. |
| `at_most_once` | `input_table`, `output_table` | `input_schema`, `output_schema` (both default `"public"`), `output_column`, `by` (array of `[input_col, output_col]` pairs, e.g. `by = [["symbol", "token"]]`). `output_table` has at most as many rows as `input_table`; with `output_column`, `COALESCE(SUM(output_column), 0)` is at most that row count, whole-table or per `by` key group. `filtered = true` is rejected. |
| `at_least_once` | `input_table`, `output_table` | `input_schema`, `output_schema` (both default `"public"`), `output_column`, `by` (array of `[input_col, output_col]` pairs, e.g. `by = [["symbol", "token"]]`). `output_table` has at least as many rows as `input_table`; with `output_column`, `COALESCE(SUM(output_column), 0)` is at least that row count, whole-table or per `by` key group. `filtered = true` is rejected. |
| `finite` | `table`, `column` | `schema` (default `"public"`). The `numeric` column never holds `NULL`, `NaN`, `Infinity` or `-Infinity`. |

### Supported SQL Subset

Queries are parsed with PostgreSQL syntax (`sqlparser`'s `PostgreSqlDialect`) and lowered through an explicit allow-list. Anything outside the subset fails cleanly with exit code `2` and a source-spanned diagnostic.

| Supported | Explicitly Rejected (Exit 2) |
| :--- | :--- |
| Single `SELECT` statement with `FROM`, including 2-part `schema.table`, 3-part `schema.table.column`, and `schema.table.*` | `UNION`/`INTERSECT`/`EXCEPT`, `VALUES`, non-`SELECT`, 3-part catalog-qualified table names (`database.schema.table`, `database.schema.table.col`, `database.schema.table.*`), qualified functions/types (`pg_catalog.sum`), `$user` in `[session].search_path` |
| `WITH` CTEs, including chained, nested, and self-joined CTEs; unqualified `FROM t` matches a visible CTE before `[session].search_path`, while schema-qualified `FROM s.t` bypasses CTEs and `search_path` to read the base table; `[NOT] MATERIALIZED` is accepted and ignored | `WITH RECURSIVE`, CTE column lists `name(a, b)`, a CTE name declared twice in one `WITH` |
| `INNER JOIN` and `LEFT [OUTER] JOIN` with `ON`, `USING (...)`, or `USING (...) AS alias` (including chained joins, self-joins with aliases, and cross-schema joins on shared bare table names such as `billing.orders JOIN public.orders`, where unqualified `orders.col` is rejected as ambiguous) | `RIGHT`/`FULL`/`CROSS` joins, comma joins, `NATURAL JOIN`, subqueries in `FROM` |
| `WHERE`, `SELECT [DISTINCT]`, `*` / `t.*` / `s.t.*`, expressions with `AS alias` | `ORDER BY`, `LIMIT`/`OFFSET`, `FETCH`, `HAVING`, `WINDOW`/`OVER`, `QUALIFY`, `DISTINCT ON` |
| `GROUP BY` on plain column references; `COUNT(*)`, `COUNT(col)`, `SUM(col)` on `int` or `numeric` | `GROUP BY` expressions, `FILTER`, `DISTINCT` inside aggregates, nested aggregates, other aggregates (`AVG`, `MIN`, `MAX`), non-aggregate functions, qualified function names (`pg_catalog.sum`) |
| `=`, `!=`/`<>`, `+`, `-`, unary `-`, `AND`, `OR`, `NOT`, `IS [NOT] NULL`; `<`, `<=`, `>`, `>=` on `int`, `numeric`, `date`, `timestamp`, `timestamptz` | `*`, `/`, `%`, `IN`, `LIKE`, `CASE`, `COALESCE`, scalar subqueries, `real`/`double precision` values, ordering on `text`, `bool` or `opaque`, string literals compared with `opaque` columns |
| `x [NOT] BETWEEN a AND b` | |
| Date/time literals: `DATE '…'`, `TIMESTAMP[(p)] '…'`, `TIMESTAMPTZ '…'`, `TIMESTAMP WITH[OUT] TIME ZONE '…'`, `'…'::type`, `CAST('…' AS type)`, typed `NULL` (`NULL::date`, `CAST(NULL AS int)`) | Other literal casts (`'5'::int`, `1.5::text`), casts of a column to another type, qualified type names (`pg_catalog.date`), `INTERVAL` and date/time arithmetic, `now()`, `CURRENT_DATE`/`CURRENT_TIMESTAMP`, `date_trunc`, `EXTRACT`, `time`/`timetz` |
| Numeric literals: `1.5`, `.5`, `5.`, `1e3`, `1_000.5`, integers beyond `bigint`, `'…'::numeric[(p[,s])]`, `CAST('…' AS numeric)`, `NUMERIC '…'`/`DECIMAL '…'`/`DEC '…'`, `int` ↔ `numeric` literal casts (`5::numeric`, `1.5::int`), typed `NULL` (`NULL::numeric(10,2)`) | Casts between `numeric` and `bool` or date/time types |
| `elem <@ range` and `range @> elem` over a constant `daterange`/`tsrange`/`tstzrange` | Range-typed columns, range bounds that reference columns, range-to-range operators, `numrange` |

### Dates & Times

`date`, `timestamp`, and `timestamptz` columns follow PostgreSQL 16 semantics. A typical time-window query verifies directly:

```sql
-- @law unique(open_time)
-- @law not_null(open_time)
SELECT token, open_time, close_time, open, high, low, close
FROM analytics.int_binance_token_prices
WHERE token = 'BTC'
  AND open_time <@ tstzrange('2026-11-01+00', '2026-11-08+00')
```

With a `unique` axiom on `(token, open_time)` both laws pass. Without it, `unique(open_time)` fails with two `BTC` rows that both open at `2026-11-01 00:00:00+00`.

**Value domain.** Values use PostgreSQL's storage representation, so every input cell ranges over exactly the values PostgreSQL can store:

| Type | Stored as | Finite range | Special values |
| :--- | :--- | :--- | :--- |
| `date` | Days since 2000-01-01 | `4714-11-24 BC` to `5874897-12-31` | `-infinity`, `infinity` |
| `timestamp` | Microseconds since 2000-01-01 00:00:00, wall clock | `4714-11-24 00:00:00 BC` to `294276-12-31 23:59:59.999999` | `-infinity`, `infinity` |
| `timestamptz` | Microseconds since 2000-01-01 00:00:00 UTC, an instant | Same as `timestamp`, read in UTC | `-infinity`, `infinity` |

Calendar math is proleptic Gregorian, as in PostgreSQL. Column precision is not modelled: declare a `timestamp(3)` column as `timestamp`, and it ranges over every microsecond, which only widens the set of databases a proof covers.

**Session settings (`[session]`).** PostgreSQL resolves some literals and unqualified table names through the session's `TimeZone`, `DateStyle`, and `search_path`. sqlws reads them through an optional `[session]` table in `schema.toml`:

```toml
[session]
time_zone = "UTC"          # default
date_order = "MDY"         # default
search_path = ["public"]   # default
```

| Key | Default | Accepted values | Affects |
| :--- | :--- | :--- | :--- |
| `time_zone` | `"UTC"` | `UTC` and its aliases (`GMT`, `Z`, `Zulu`, `Etc/UTC`, `Universal`, ...), an ISO 8601 offset such as `"+05:30"` or `"-08"` (positive is east of UTC), a bare number of hours east (`"5.5"`), an IANA zone name (`"America/Sao_Paulo"`), or a POSIX zone spec (`"UTC+05"`, `"EST5EDT"`; positive is *west* of UTC, as in PostgreSQL) | `timestamptz` literals without an explicit zone, and implicit conversions between `timestamptz` and `date`/`timestamp` |
| `date_order` | `"MDY"` | `"MDY"`, `"DMY"`, `"YMD"` | Field order of ambiguous numeric dates such as `03/02/2026` |
| `search_path` | `["public"]` | List of concrete schema names; `[]` is allowed (requiring every base table reference to be schema-qualified); `"$user"`, empty strings, and NUL bytes are rejected (exit `2`) | Unqualified table lookups in `FROM`/`JOIN` (after in-scope CTEs) and the input table of `-- @law preserves_sum`, `preserves_count`, `at_most_once` and `at_least_once`; never changes which schema a `[[tables]]` or `[[axioms]]` entry belongs to |

Offsets with a leading sign use the ISO 8601 sign. PostgreSQL reads `SET TimeZone = '+05:30'` as a POSIX zone 5:30 *west* of UTC; write that session as `time_zone = "-05:30"`. Session-dependent literals and unqualified table names are resolved statically, so a proof holds for the configured session only.

**Named time zones.** Zone names resolve through the IANA time zone database, release 2026f, which is bundled into sqlws: the host's `zoneinfo` is never read, so a verdict does not depend on the machine. An unknown `time_zone` exits `2` when the schema loads. Daylight-saving changes follow PostgreSQL:

* A wall-clock time skipped by a spring-forward change or repeated by a fall-back change denotes the *later* of its two instants (`TIMESTAMPTZ '2026-03-08 02:30'` under `America/New_York` is `07:30+00`).
* A `date` or `timestamp` column compared with a `timestamptz` value is converted per row through the zone, as PostgreSQL does. sqlws lowers that to the exact set of wall-clock values whose instant satisfies the comparison, which around a spring-forward gap can be two windows: under `America/New_York`, `logged_at >= TIMESTAMPTZ '2026-03-08 07:00+00' AND logged_at < TIMESTAMPTZ '2026-03-08 07:30+00'` holds for `02:00 <= logged_at < 02:30` and for `03:00 <= logged_at < 03:30`.
* Past a zone's last scheduled change its rules repeat every 400 years, and before its first change its local mean time applies, as in PostgreSQL.

A PostgreSQL server uses its own copy of the database, which can be older or newer than 2026f. Where the two disagree, sqlws follows 2026f: for example, the `postgres:16` image ships 2026c, which still has Cuba changing clocks in November 2026.

**Literals and casts.** Every PostgreSQL date/time input form for the three types is accepted, with the result PostgreSQL 16 gives under the configured session: ISO 8601 (`2026-11-01`, `2026-11-01T10:00:00.5Z`, `20261101T100000`), a date with a zone and no time (`2026-11-01+00`), month names (`November 1, 2026`, `1-Nov-2026`), `date_order`-dependent numeric dates (`11/01/2026`), day of year (`2026.305`), Julian days (`J2461346`), `AM`/`PM`, `BC`/`AD`, `24:00:00`, numeric offsets (`-8`, `-08:00`, `+05:30:15`), `Z`/`UTC`/`GMT`, the abbreviations of PostgreSQL's `Default` set (`EST`, `PDT`, `CET`, and date-dependent ones such as `MSK`, which take the offset the zone used them with at that date), IANA zone names (`'2026-11-01 00:00 America/Sao_Paulo'`), POSIX zone specs (`'2026-11-01 00:00 UTC+05'`), and `epoch`, `infinity`, `-infinity`. Clock-dependent inputs (`now`, `today`, `tomorrow`, `yesterday`) exit `2`.

Write literals as typed literals (`DATE '…'`, `TIMESTAMP '…'`, `TIMESTAMP(3) '…'`, `TIMESTAMPTZ '…'`, `TIMESTAMP WITH TIME ZONE '…'`, `TIMESTAMP WITHOUT TIME ZONE '…'`) or as casts of string literals (`'…'::date`, `CAST('…' AS timestamptz)`). A literal can also be cast from one temporal type to another (`DATE '2026-11-01'::timestamp`), and a precision `p` rounds the literal as PostgreSQL does. Casting a column to its own type is a no-op; casting it to any other type exits `2`.

**Typed `NULL`.** `NULL::type` and `CAST(NULL AS type)` keep their type, as in PostgreSQL, for `int` (`smallint`, `integer`, `bigint`, `int2`/`int4`/`int8`), `bool`, `text`, `varchar[(n)]`, `numeric[(p[,s])]` (also `decimal`, `dec`), `date`, `timestamp[(p)]` and `timestamptz`. `SELECT NULL::date AS d` projects a nullable `date` column, `NULL::date = '2026-11-01'` reads the string as a `date`, and a typed `NULL` range bound is unbounded but must have a type the range accepts. Casts of a typed `NULL` follow PostgreSQL's explicit casts (`NULL::text::date` is a `date`); a pair PostgreSQL cannot cast, such as `NULL::int::date`, exits `2` with `cannot cast type INT to DATE`. `int` to `bool` exits `2` as well: PostgreSQL casts only a 4-byte integer to `boolean`, and sqlws `int` does not keep the width. Other types (`real`, `char`, `json`, ...) are rejected.

**Comparisons and coercion.** Both operands of a comparison must have the same type (except `int` with `numeric`, see [Exact Numerics](#exact-numerics-numeric)), with PostgreSQL's literal resolution on top:

* An untyped string literal takes the type of the temporal operand it is compared with, so `seen_at >= '2026-11-01'` reads the literal as `timestamptz`.
* A literal of another temporal type compared with a column follows PostgreSQL's implicit casts `date` → `timestamp` → `timestamptz`, through the session `time_zone`. sqlws folds the conversion into the literal, or rewrites the comparison when PostgreSQL would convert the column (`date_col < TIMESTAMP '2026-11-01 12:00'` becomes `date_col <= DATE '2026-11-01'`).
* Two columns of different types, such as a `timestamp` and a `timestamptz`, are a type error.

**`BETWEEN` and ranges.** `x [NOT] BETWEEN a AND b` lowers to `x >= a AND x <= b`, wrapped in `NOT` when negated. `elem <@ range` and `range @> elem` lower to comparisons when the range is a constant: a `daterange`/`tsrange`/`tstzrange(lo, hi[, '[)' | '[]' | '(]' | '()'])` call or a range literal with an explicit cast (`'[2026-11-01,2026-11-08)'::tstzrange`, `'empty'::daterange`):

```text
open_time <@ tstzrange('2026-11-01+00', '2026-11-08+00')
  →  open_time >= TIMESTAMPTZ '2026-11-01 00:00:00+00' AND open_time < TIMESTAMPTZ '2026-11-08 00:00:00+00'
```

A `NULL` or omitted bound is unbounded on that side, an empty range matches no row, and a `NULL` element never matches. A lower bound above the upper bound exits `2`, because PostgreSQL raises an error for it. Range bounds that reference columns are rejected.

**Counterexample rendering.** Cells print in PostgreSQL's ISO output style: `2026-11-01` (`date`), `2026-11-01 08:00:00` (`timestamp`), `2026-11-01 00:00:00.5+00` (`timestamptz`, always in UTC whatever the session `time_zone`), `0001-12-31 BC`, `infinity`, `-infinity`. JSON output tags each cell with its type: `{"Date": "2026-11-01"}`, `{"Timestamp": "2026-11-01 08:00:00"}`, `{"TimestampTz": "2026-11-01 00:00:00+00"}`, and `{"Numeric": "12.5"}` for `numeric`.

**Not supported.** Intervals and date/time arithmetic (`event_day + 1`, `INTERVAL '1 day'`), `now()`, `CURRENT_DATE`/`CURRENT_TIMESTAMP` and other clock-dependent input, `date_trunc`/`EXTRACT`, `time`/`timetz`, casts of columns to other types, range-typed columns and range-to-range operators, POSIX zone specs with explicit transition rules (`EST5EDT,M3.2.0,M11.1.0`) or a daylight-saving offset beyond 24:59:59, 3-part catalog-qualified names (`database.schema.table`), qualified functions/types (`pg_catalog.sum`), `$user` in `[session].search_path`, and `timestamp(p)` column precision.

### Exact Numerics (`numeric`)

`numeric` columns follow PostgreSQL 16 semantics. In `schema.toml` the type is spelled `numeric`, `numeric(p)` or `numeric(p,s)`; in SQL, `DECIMAL` and `DEC` are aliases. Money and quantity columns support comparisons, `+`, `-`, `SUM` and `preserves_sum` like `int` columns, and their counterexamples include values an `int` never holds:

```sql
-- @law preserves_sum(stock.quantity -> quantity)
SELECT item_id, quantity
FROM stock
WHERE quantity + 1 > quantity
```

With `quantity` declared `int`, the law passes. Declared `numeric(5,0)`, it fails with one row whose `quantity` is `NaN`: `NaN + 1` is `NaN`, and `NaN > NaN` is false. If your data never holds one, add a `finite` axiom on `quantity`, and the law passes.

**Value domain.** A value is an exact decimal or one of `NaN`, `Infinity` and `-Infinity`:

| Type | Finite values | Special values |
| :--- | :--- | :--- |
| `numeric(p,s)` | `u * 10^-s` for an integer `u` of at most `p` digits; `p` is `1..=1000`, `s` is `-1000..=1000` | `NaN` |
| `numeric(p)` | Same as `numeric(p,0)` | `NaN` |
| `numeric` | Up to 131072 digits before the decimal point and 16383 after | `NaN`, `Infinity`, `-Infinity` |

The scale may be negative or exceed the precision: `numeric(2,-3)` holds `12000`, and `numeric(3,5)` holds `0.0012`. Equality and ordering compare values, so `1.0 = 1.00`. `NaN = NaN` is true and `NaN` sorts above `Infinity` (so `NaN > 100000`); `GROUP BY`, `DISTINCT`, `unique` and join keys use the same equality.

**Literals and casts.**

* Numeric constants `1.5`, `.5`, `5.`, `1e3`, `1.5E-3` and `1_000.5` are `numeric`, and so is an integer constant outside the `bigint` range (`99999999999999999999`), as in PostgreSQL. Underscores also work in integer constants (`1_000`).
* String input through `'…'::numeric[(p[,s])]`, `CAST('…' AS numeric(10,2))`, `NUMERIC '…'`, `DECIMAL '…'` and `DEC '…'` follows PostgreSQL's `numeric_in`: surrounding whitespace, a sign, underscores between digits, an exponent, `0x`/`0o`/`0b` prefixes (`'0x1F'::numeric` is `31`), and `'NaN'`, `'Infinity'`, `'-Infinity'` or `'inf'`, case-insensitive. Invalid input exits `2` with PostgreSQL's message, such as `invalid input syntax for type numeric: "abc"`.
* A typmod rounds half away from zero to `s` fractional digits, then checks the precision: `'1.005'::numeric(10,2)` is `1.01`, `'12500'::numeric(2,-3)` is `13000`, and `'123.45'::numeric(4,2)` or `'Infinity'::numeric(5,0)` exits `2` with `numeric field overflow`.
* `int` to `numeric` is exact (`5::numeric`). `numeric` to `smallint`, `int` or `bigint` rounds half away from zero (`2.5::int` is `3`) and exits `2` on `NaN`, infinities and values out of range. Casts between `numeric` and `bool` or a date/time type do not exist in PostgreSQL and exit `2` (`cannot cast type NUMERIC to BOOL`).
* `NULL::numeric[(p[,s])]` and `CAST(NULL AS numeric)` are typed `NULL`s.

**Typing and coercion.**

* `+`, `-` and unary `-` on `numeric` yield `numeric`. `NaN` absorbs every operand, `Infinity + -Infinity` is `NaN`, and an infinity absorbs finite values.
* An `int` operand combined with a `numeric` one is promoted to `numeric`, PostgreSQL's implicit cast: `order_id + amount` and `quantity >= order_id` are valid.
* An untyped string literal compared with, added to or subtracted from a `numeric` operand is read as `numeric`: `amount > '1.5'`, and `1.5 + '2.5'` is `4.0`.
* `SUM(numeric)` is `numeric` and is `NULL` over zero non-`NULL` rows, even when the column is `nullable = false`.

**Counterexample rendering.** Cells print in PostgreSQL's canonical form, without trailing zeros: `12.5`, `-0.001`, `NaN`, `Infinity`, `-Infinity`. Display scale is not modelled: PostgreSQL prints a `numeric(10,2)` value as `12.50`, which is the same value. JSON output carries the exact text, `{"Numeric": "12.5"}`, so no precision is lost.

**Not supported.** `*`, `/`, `%`, `AVG`, `round`, `trunc`, `abs` and other numeric functions; `real`, `double precision` and `money`; display scale; casts of columns to other types (a bare `::numeric` on a `numeric` column is a no-op, a cast with a typmod exits `2`); `numrange`; and foreign keys between `int` and `numeric` columns. PostgreSQL accepts an `int` column referencing a `numeric` one; leave that axiom out of `schema.toml`, which only widens the set of databases a proof covers.

### Opaque Columns (`opaque`)

`opaque` stands for a PostgreSQL type (or a `text`/`varchar` column with a nondeterministic collation) sqlws does not model: `uuid`, `json`, `jsonb`, `inet`, `char(n)`, `citext`, `interval`, `time`, arrays, enums and the like. The [`sqlws-schema`](https://github.com/iankressin/sql-verifier/tree/main/skills/sqlws-schema) script writes each such column as `type = "opaque"` with a `# uuid` comment naming its real type; `text` and `varchar` columns with deterministic collations stay `text`.

sqlws knows only whether two opaque values are equal, so it supports what needs nothing more:

| Supported | Rejected (Exit 2) |
| :--- | :--- |
| `=` and `<>` between `opaque` columns, `IS [NOT] NULL`, comparison with `NULL` | Comparing an `opaque` column with a string literal: `id = '…'`, `'…' <> id`, `id BETWEEN '…' AND '…'` |
| Join keys, `GROUP BY`, `DISTINCT`, `COUNT(col)` | `<`, `<=`, `>`, `>=`, `+`, `-`, `SUM`, `preserves_sum` |
| `unique`, `not_null` and `foreign_key` axioms; a foreign key joins two `opaque` columns; row-count and `opaque`-keyed `by` forms of `preserves_count`, `at_most_once` and `at_least_once` (and `opaque`-keyed `by` on `preserves_sum`), because keys compare by equality and `IS [NOT] NULL` only | Comparing with a column of another type, `text` included; casts such as `id::text`, `NULL::opaque` or `'…'::uuid` |

**Why string literals are rejected.** PostgreSQL reads a literal through the input function of the column's type, and many types give several spellings one value: a `uuid` in upper and lower case, `jsonb` key order and whitespace, `inet` `'10.0.0.1'` and `'10.0.0.1/32'`, `char(n)` trailing spaces, `citext` letter case, `interval` `'1 day'` and `'24 hours'`. Modelled as `text`, the two literals below are different strings, so the law passes, while PostgreSQL returns the row for that `uuid` even when its `v` is `NULL`:

```sql
-- @law not_null(v)
SELECT v FROM t
WHERE id = 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'
  AND id = 'A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11'
```

With `id` declared `opaque`, sqlws exits `2` and points at the first literal. Declaring the column `text` to get such a query through brings the false proof back.

**Counterexample rendering.** Opaque cells print as labels `v0`, `v1`, … without quotes, one label per distinct value, so equal labels mean equal values; distinct values of the real type reproduce the counterexample when the real type has at least that many values. JSON output tags them `{"Opaque": "v0"}`.

---

## How Verification Works

### Architecture

The workspace is split into five crates with a strict one-way dependency DAG:

| Crate | Role | External Boundary |
| :--- | :--- | :--- |
| `crates/ir` | Pure domain types (`Catalog`, `RelationalExpression`, `ScalarExpression`, `Claim`, `Probe`, `ClaimResult`, `Counterexample`) and type/nullability validation. | Zero parser or solver dependencies. |
| `crates/laws` | Each law as violation queries (probes) and as a plain check over rows; the registry the frontend binds through. | Depends on `ir` only. |
| `crates/frontend` | Parses `schema.toml`, `-- @law` directives, and PostgreSQL SQL; binds laws and axioms through `laws`; lowers them into validated `ir` plans and claims. | Owns `sqlparser` and `toml`. |
| `crates/solver` | Encodes `ir` plans and claims into Z3 constraints and extracts concrete counterexamples and witness rows. | Owns `z3`. |
| `crates/cli` | CLI parsing, text/JSON rendering, exit codes, and `miette` diagnostics. | Owns `clap`, `comfy-table`, `miette`. |

All collections across IR and solver use deterministic ordered maps (`BTreeMap`/`BTreeSet`) and stable Z3 symbol names (`t{i}_{table}__r{r}__present`, `t{i}_{table}__r{r}__c{j}_{col}__null`, `t{i}_{table}__r{r}__c{j}_{col}__val`), keeping SMT output reproducible across runs.

### Bounded Model Checking with Iterative Deepening

Each law in a query file is checked independently. For a bound limit `max_bound`, the solver loops `k = 1..=max_bound`, creating a fresh Z3 context at each step:

```mermaid
flowchart TD
    Start["Claims + Validated Plan + Schema"] --> Loop["k = 1"]
    Loop --> Encode["Fresh Z3 Solver<br/>Assert: Schema ∧ Plan(k) ∧ no axiom probe row ∧ some law probe row"]
    Encode --> Check{"Z3 check()"}
    Check -->|"SAT"| Extract["Extract Concrete Model<br/>(active slots only)"]
    Extract --> Fail["Violated(Counterexample, Witness)"]
    Check -->|"UNSAT"| Done{"k == max_bound?"}
    Done -->|"No"| Inc["k = k + 1"] --> Encode
    Done -->|"Yes"| Pass["Proven(max_bound)"]
    Check -->|"UNKNOWN"| Err["SolverError::SolverUnknown"]
```

Every base table gets `k` symbolic row slots, and each slot has a boolean `present` flag, so bound `k` already covers every database with `0` to `k` rows per table (including empty tables). Iterating `1, 2, ..., max_bound` does not expand coverage beyond `max_bound`; it guarantees that whenever a counterexample exists, `sqlws` stops at the smallest per-table row bound that can trigger it.

### Symbolic Encoding of SQL Semantics

**Nullable values (`SymVal`).** Every scalar value is a pair `(is_null: Bool, val)`:

* `INT` maps to an unbounded mathematical Z3 `Int` (linear integer arithmetic).
* `BOOL` maps to a Z3 `Bool`.
* `DATE`, `TIMESTAMP`, and `TIMESTAMPTZ` map to Z3 `Int`s counting days or microseconds since 2000-01-01. Each input cell is constrained to PostgreSQL's finite range or one of the two infinity sentinels, so every counterexample value can be stored in PostgreSQL.
* `NUMERIC` maps to a pair (`kind`, `finite`): `kind` is a Z3 `Int` in `0..=3` for `-Infinity`, finite, `Infinity` and `NaN`, and `finite` is a Z3 `Real`, fixed to `0` unless the value is finite. Equality compares both parts, ordering compares `kind` first and `finite` second, and `+`/`-` follow PostgreSQL's `NaN` and infinity rules. A `numeric(p,s)` input cell is finite or `NaN`, and its `finite` part is exactly `u * 10^-s` for a Z3 `Int` `u` of at most `p` digits. An unconstrained `numeric` cell is solved over the reals; when a model gives a cell a value with no finite decimal expansion, such as `1/3`, the solver solves again with every unconstrained `numeric` input cell restricted to multiples of `10^-16383`, PostgreSQL's largest scale (and, if a value still exceeds PostgreSQL's digit limit, once more with input and output numeric values bounded below `10^131072`), so the verdict stays exact. An `int` operand meeting a `numeric` one is converted to a `Real`; queries without numeric operands keep pure integer arithmetic.
* `TEXT` maps to an integer ID backed by a `TextDomain`. Distinct text literals in the query receive fixed IDs `0..n-1`; any other integer ID represents an unknown string distinct from all literals and decodes to fresh names (`s0`, `s1`, ...) during counterexample extraction. This models text equality without invoking Z3's string theory.
* `OPAQUE` maps to an unconstrained Z3 `Int` ID, like `TEXT` with no literals: two cells hold equal values exactly when their IDs are equal. No literal fixes an ID, and no ordering or arithmetic applies to one. Counterexample extraction names the distinct IDs `v0`, `v1`, and so on.

**Tables and bag semantics.** Each base table allocates `k` symbolic row slots `SymRow { present, cols }` with prefix-packing symmetry breaking (`present[i+1] => present[i]`) to prune redundant permutations of empty slots. Two active slots can hold identical column values, preserving SQL multiset (bag) semantics until an explicit `DISTINCT` runs.

**Three-valued (Kleene) logic.** Boolean operators and comparisons propagate `UNKNOWN` (`is_null = true`):

* `is_true(b) = ¬b.is_null ∧ b.val`, `is_false(b) = ¬b.is_null ∧ ¬b.val`.
* `AND` yields `FALSE` if either side is definitely false, `TRUE` if both are definitely true, and `UNKNOWN` otherwise (`OR` is its dual; `NOT` preserves `is_null` and negates `val`).
* Comparisons (`=`, `!=`, `<`, `<=`, `>`, `>=`) and arithmetic (`+`, `-`, unary `-`) yield `NULL` when either operand is `NULL`. `IS NULL` and `IS NOT NULL` always return a non-null boolean.
* `WHERE` and `ON` predicates evaluate to `is_true(pred)`, so `UNKNOWN` filters rows out.
* `GROUP BY`, `DISTINCT`, and `unique(..., nulls_distinct = false)` compare values using `IS NOT DISTINCT FROM`: `(a.is_null ∧ b.is_null) ∨ (¬a.is_null ∧ ¬b.is_null ∧ a.val = b.val)`.

**Purely structural relational operators.** Operators do not assert global side constraints into the solver; each transforms input slot vectors into output slot vectors with updated `present` guards:

| IR Operator | Output Slots | Encoding |
| :--- | :--- | :--- |
| `Scan` | `k` | Reuses base table slots, qualifying columns under the table alias when aliased or `schema.table` otherwise. |
| `Filter` | `n` | `present' = present ∧ is_true(pred)`. |
| `Project` | `n` | Same `present` flags; evaluates each projection expression per slot (no deduplication). |
| `Inner Join` | `n × m` | Cross product with `present = l.present ∧ r.present ∧ is_true(on)`. |
| `Left Join` | `n × (m + 1)` | For each left row: `m` match slots (`l.present ∧ r.present ∧ is_true(on)`) plus 1 fallback slot (`l.present ∧ ¬⋁ matches`) with right columns set to typed `NULL`s. |
| `Distinct` | `n` | Slot `i` stays active iff `present_i ∧ ∀ j < i: ¬(present_j ∧ row_j ≡ row_i)` under `IS NOT DISTINCT FROM`. |
| `Aggregate` (grouped) | `n` | Each slot `i` is a candidate group representative active iff no earlier active slot `j < i` shares its group key (`IS NOT DISTINCT FROM`). Aggregates fold over the member mask for `rows[i..]`. |
| `Aggregate` (ungrouped) | `1` | Single row with `present = true`, even when all input slots are absent. |

Aggregate functions over a member mask `m_i`:

* `COUNT(*)`: `Σ ite(m_i, 1, 0)` (never `NULL`).
* `COUNT(c)`: `Σ ite(m_i ∧ ¬c_i.is_null, 1, 0)` (never `NULL`).
* `SUM(c)`: `val = Σ ite(m_i ∧ ¬c_i.is_null, c_i.val, 0)` and `is_null = ¬⋁(m_i ∧ ¬c_i.is_null)`, so summing zero non-null rows yields `NULL`.
* `SUM(c)` on `numeric`: `kind` is `NaN` if a summed row is `NaN` or the summed rows hold both infinities, otherwise the infinity a summed row holds, otherwise finite; `finite = ite(kind = finite, Σ ite(m_i ∧ ¬c_i.is_null, c_i.finite, 0), 0)`; `is_null` is the same as for `int`.

**Axioms and laws as probes.** Each law and each axiom is a list of probes: relational plans
whose rows are violations. `not_null(col)` filters to `col IS NULL`; `finite(col)` filters to
the rows where `col` is `NULL`, `NaN`, `Infinity` or `-Infinity`; `unique(cols)` groups by
`cols` and keeps groups with `COUNT(*) > 1`; `foreign_key` keeps child keys with no parent row;
`preserves_sum`, `preserves_count`, `at_most_once` and `at_least_once` compare the two totals over
one joined row and keep it when the comparison breaks; with `by`, they use
two grouped `LEFT JOIN` probes instead, one for keys on the input side and one for keys only on the
output side. `no_overlap` uses one grouped probe for duplicate non-empty ranges and one self-join
probe for distinct overlapping ranges. The solver encodes an axiom's probes
over the base table slots and asserts that none of their rows is present. It encodes a law's
probes over the query and asserts that some row is present. A model is a counterexample, and the
first present probe row is its witness.

### Guarantees, Limitations & Oracle Testing

Every `FAIL` is a concrete witness extracted from a Z3 model that satisfies your schema and axioms while violating the law. Within the smallest failing bound, Z3 returns the first satisfying model without further minimizing integer magnitudes or total row count.

A `PASS [proven up to N rows/table]` result rules out every valid database with `0..=N` rows per base table (including empty tables, `NULL`s, duplicate rows, negative integers, numeric `NaN` and infinities, and infinite dates and timestamps). It does not prove properties that only fail once a table exceeds `N` rows.

Two modeling boundaries apply to the SMT encoding: `INT` values are unbounded mathematical integers (64-bit integer overflow is not modeled), and `TEXT` models equality only (no collation, ordering, or string length). `OPAQUE` models equality only as well, and assumes the real type has an `=` that is an equivalence; sqlws does not check that it has one at all (`json` has none), so a query PostgreSQL refuses can still be verified.

Temporal values are exact within PostgreSQL's range, with three boundaries: literals that depend on the session are resolved against `[session]`, so a proof holds for that `time_zone` and `date_order` only; `timestamp(p)` column precision is not modelled; and the unsupported constructs listed under [Dates & Times](#dates--times) exit `2` instead of being approximated.

Numeric values are exact: `numeric(p,s)` cells range over exactly the values PostgreSQL stores, and unconstrained `numeric` cells over every decimal PostgreSQL stores plus `NaN` and both infinities. Display scale is not modelled, and the unsupported constructs listed under [Exact Numerics](#exact-numerics-numeric) exit `2`.

To verify that the Z3 encoding matches real SQL execution, `crates/solver/tests/integration/fuzz_oracle.rs` runs a bidirectional `proptest` fuzzer against DuckDB (a prebuilt, test-only dependency never linked into `sqlws`), mapping `date`, `timestamp`, and `timestamptz` columns to DuckDB's own types, `numeric(p,s)` to `DECIMAL(38, max(s, 0))` (when `s <= 38` and `min(p, 18) - s <= 38`; wider typmods are not replayed), unconstrained `numeric` to `DECIMAL(38, 6)`, and `opaque` to `VARCHAR` holding the labels `v0`, `v1`, …. DuckDB's latest finite timestamp is `294247-01-10 04:00:54.775806`, before PostgreSQL's `294276-12-31 23:59:59.999999`, and its `DECIMAL` has no `NaN` or infinities and at most 38 digits, so oracle runs verify with `sqlws_solver::verify_in_domain` under an `InputDomain` that stays within DuckDB's timestamp range and keeps numeric cells finite and within 18 digits, which leaves room for `SUM`, `+` and `-` during replay. `sqlws` itself always proves over PostgreSQL's full range; `NaN` and infinity semantics are covered by solver tests whose expectations were recorded from PostgreSQL 16. DuckDB cannot judge `finite` for the same reason, so the fuzzer leaves it out, and a test compares the solver with `finite`'s own check over rows instead. Every Z3 counterexample is replayed in DuckDB to confirm the violation reproduces, and every proven law is cross-checked against 25 sampled valid datasets within the bound. For auditing generated constraints directly in Rust tests, `sqlws_solver::dump_smt2` emits deterministic SMT-LIB2 assertions.

---

## Development

Read [`CONTRIBUTING.md`](https://github.com/iankressin/sql-verifier/blob/main/CONTRIBUTING.md) and [`AGENTS.md`](https://github.com/iankressin/sql-verifier/blob/main/AGENTS.md) before opening a change. The full local gate (formatting, Clippy, rustdoc, tests, snapshot checks, and dependency policy) runs with:

```sh
just check
```

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/iankressin/sql-verifier/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/iankressin/sql-verifier/blob/main/LICENSE-MIT) at your option.
