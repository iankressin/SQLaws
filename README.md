# SQLaws

**Find the rows that break your SQL.**

`sqlws` is a static verifier for PostgreSQL and [PrestoDB](#prestodb) queries. Write a rule in a `-- @law` comment and give it your schema. It finds a counterexample or proves the rule up to a row limit. Checks run locally without a database or test fixtures.

[Laws](#laws) · [Industry examples](#industry-examples) · [Getting started](#getting-started) · [Check your own SQL](#check-your-own-sql) · [Editor setup](#check-on-save) · [Reference](#reference)

## Why does an unpaid order show one payment?

```sql
-- @law unique(order_id)
-- @law preserves_count(payments -> payment_count, by = order_id)
SELECT o.order_id, COUNT(*) AS payment_count
FROM orders o
LEFT JOIN payments p ON p.order_id = o.order_id
GROUP BY o.order_id;
```

`GROUP BY` makes the order IDs unique, so the first law passes. The second compares the reported count with the number of payments for each order. `sqlws` finds a counterexample with **one order and no payments**.

```text
  Input table: public.payments (0 rows)
  Query output (1 row)
  ┌──────────┬───────────────┐
  │ order_id ┆ payment_count │
  ╞══════════╪═══════════════╡
  │ 0        ┆ 1             │
  └──────────┴───────────────┘
```

`COUNT(*)` counts the row that `LEFT JOIN` keeps for the unpaid order. Switch to `COUNT(p.order_id)` and SQL skips that row because its payment key is `NULL`.

```diff
-SELECT o.order_id, COUNT(*) AS payment_count
+SELECT o.order_id, COUNT(p.order_id) AS payment_count
```

This example assumes `orders.order_id` is the primary key and `payments.order_id` is a `NOT NULL` foreign key to it. An order can have any number of payments, including zero. With the fix, Z3 proves both laws for **every valid input with up to three rows per table**, including empty tables. That's the default bound. Larger inputs can still break a law.

**Star [sqlws on GitHub](https://github.com/iankressin/sqlws)** to save this example for your next SQL review.

## Laws

[PostgreSQL constraints](https://www.postgresql.org/docs/current/ddl-constraints.html) govern what a table can store. Laws check what your query can return. Put one or more `-- @law` lines above your `SELECT` and use the result column names, including aliases like `payment_count`.

Suppose your production `customers` table allows duplicate and missing email addresses, and you can't migrate it. Leave both possibilities open in `schema.toml`. You can still check that your mailing list contains no duplicates or `NULL` addresses.

```sql
-- @law unique(email)
-- @law not_null(email)
SELECT DISTINCT email
FROM customers
WHERE email IS NOT NULL;
```

`sqlws` checks both laws for every input within the bound, without scanning live rows or changing the table.

### `returns`

Choose how much of the result shape your caller relies on. sqlws expands `*`, applies aliases and checks each position even when the query returns no rows.

| Declaration | What must match |
| --- | --- |
| `returns(columns = 2)` | Exactly two columns |
| `returns(player_id, score)` | Both names in that order |
| `returns(player_id integer, score integer)` | Both names and their types in that order |

With two integer columns, the first check passes. Casting `score` to text makes the second check fail at column 2.

```sql
-- @law returns(player_id integer, score integer)
SELECT player_id, score FROM players;
```

```sql
-- @law returns(player_id integer, score integer)
SELECT player_id, score::text AS score FROM players WHERE FALSE;
```

Use double quotes for case-sensitive column names. Specify a type for every column or leave all types off. A nullable column can pass. Add `not_null(score)` to check its values.

| Type names in `returns` (case-insensitive) | Name in labels and mismatch messages |
| --- | --- |
| `integer`, `int`, `bigint`, `int8`, `smallint`, `int2`, `int4` | `integer` |
| `text`, `varchar` | `text` |
| `boolean`, `bool` | `boolean` |
| `numeric`, `decimal` | `numeric` |
| `date`, `timestamp`, `timestamptz` | Each keeps its own name |

`returns(n bigint)` matches `COUNT(*) AS n` and displays as `returns(n integer)`. It also matches an ordinary `integer` column named `n` because `returns` does not check integer width.

Use `varchar` or `text` for text of any length. `returns` rejects `varchar(n)` because the output schema does not track length limits.

Numeric precision and scale must match exactly. For example, `returns(total numeric(12, 2))` rejects an unconstrained `numeric`.

The schema stores every integer column as `int`. When a result type depends on the source width, sqlws assumes a PostgreSQL `integer` base column. For example, `SUM` of a stored `bigint` returns `numeric` in PostgreSQL. If that distinction matters, the schema alone cannot verify it. For a known `bigint` expression such as `COUNT(*)`, sqlws tracks the wider type through CTEs and reports `SUM` of that count as `numeric`.

When every law is `returns`, sqlws can also check direct column casts and repeated output labels by position. A law that reads values requires the usual supported expressions and unambiguous output names.

### `same_as`

Compare a rewrite with a trusted query before replacing it. Save the original query as `prior.sql` beside the rewrite.

```sql
SELECT team_id FROM players;
```

The first rewrite **fails** when two players share a team. The second **passes** because it only changes the label and display order.

```sql
-- @law same_as("prior.sql")
SELECT DISTINCT team_id FROM players;
```

```sql
-- @law same_as("prior.sql")
SELECT team_id AS team FROM players ORDER BY team_id DESC;
```

Each row must occur equally often in both results. sqlws matches values by position, including NULLs. The widths must agree and each pair of types must be comparable. An integer and an equivalent numeric compare equal. Use [`returns`](#returns) as well if the caller relies on names or types.

A reference is one SELECT under the same schema, axioms and bound. Only directives on the query being checked apply. Keep the files in a trusted local directory. Use a relative path to a `.sql` or `.pgsql` file up to 4 MiB inside the query directory. For stdin or `--query`, paths start in the current directory.

If the bound is too small to exercise a cutoff in **either statement**, sqlws exits with code 2 and suggests a sufficient bound. This includes cutoffs in the reference alone. Once the bound is sufficient, a tie that can change either result still makes the comparison inconclusive (exit 2). [How the comparison works](docs/adr/0018-result-comparison.md).

Save both files before checking a rewrite in the editor. The checker compares the saved inputs with the editor’s copy. If they differ, save the query again to check the latest version.

### `deterministic()`

Can ties at a cutoff change which rows a caller receives? This law compares two legal selections from the same input, including duplicate copies. It ignores the order in which the result is displayed.

```sql
-- @law deterministic()
SELECT player_id, score FROM players
ORDER BY score DESC NULLS LAST LIMIT 1;
```

**FAIL** when two players can share the best score. The report identifies a row that appears in one selection and gives its copy count in each.

```sql
-- @law deterministic()
SELECT player_id, score FROM players
ORDER BY score DESC NULLS LAST, player_id LIMIT 1;
```

**PASS** when `player_id` is unique and non-NULL. Selecting just `score` also passes without the tiebreaker because tied players show the same score. A query can pass even if it returns no rows. This law makes no promise about how many winners there should be.

For grouped reports, adding every grouping column to the sort breaks ties between groups. To test `LIMIT 3`, there must be room for a fourth row or group. When the bound is too small, sqlws exits with code 2 and tells you how to raise it.

The law also checks cutoffs within each group. This query keeps one player per team:

```sql
-- @law deterministic()
SELECT DISTINCT ON (team_id) team_id, player_id FROM players
ORDER BY team_id, score DESC NULLS LAST, player_id;
```

**PASS** when `player_id` is unique and non-NULL. Without it, the law fails when two players on one team share the best score. A `row_number()` column filtered with `rn = 1`, `rn <= n` or `rn < n` works the same way. To test `rn <= 3`, there must be room for a fourth row in one group.

Suppose `players` has a unique, non-NULL `player_id` and nullable `team_id` and `score`. All three checks below exit with code 2 at the default bound of 3. Rerun with `--bound 4` or add `-- @bound 4` to the checked file. Each check then finds a four-player counterexample and exits with code 1.

| Check | What the fourth player can reveal |
| --- | --- |
| `deterministic()` on `SELECT player_id, score FROM players ORDER BY score DESC LIMIT 3` | Two players tied for third can swap places in the result. |
| `same_as` comparing the three lowest scores (`ORDER BY score ASC, player_id LIMIT 3`) with the three highest (`ORDER BY score DESC, player_id LIMIT 3`) | The queries can return different players even though both sorts break ties. |
| `deterministic()` on `SELECT team_id, SUM(score) AS total FROM players GROUP BY team_id ORDER BY total DESC LIMIT 3` | Four teams can have a tie for third by total score. |

### `on_empty`

What should a report return before the first row arrives? This law checks the query with every source table empty. Choose `zero` for one numeric zero, `null` for one SQL NULL or `no_rows` for an empty result of any width.

```sql
-- @law on_empty(zero)
SELECT SUM(score) AS total FROM players;
```

**FAIL** because PostgreSQL returns one NULL. This query passes `on_empty(null)`. If the report promises zero, give the sum a default.

```sql
-- @law on_empty(zero)
SELECT COALESCE(SUM(score), 0) AS total FROM players;
```

**PASS** because the result is exactly one row with one zero. A global `COUNT(*)` also passes. Grouping by team produces no groups on empty input, so the following check passes too.

```sql
-- @law on_empty(no_rows)
SELECT team_id, COUNT(*) AS players FROM players GROUP BY team_id;
```

sqlws uses mathematical integers. A PASS describes the result in that model. It does not guarantee that PostgreSQL can execute the query without integer overflow or a [cast error](#exact-numerics-numeric). For example, PostgreSQL can evaluate `2147483647 + 1` before reading any rows and raise an error even when the table is empty.

This check leaves other laws in the same file free to use populated tables. To check a filter that removes every row from a populated table, use a separate rule for that scenario.

### `safe_division()`

Can a player have zero games? This check looks for inputs that would raise PostgreSQL’s division-by-zero error.

```sql
-- @law safe_division()
SELECT player_id, score::numeric / games AS rate FROM players;
```

**FAIL** for a player with a score and zero games. The report shows the input and the two operands. If an undefined rate should be NULL, guard the denominator.

```sql
-- @law safe_division()
SELECT player_id, score::numeric / NULLIF(games, 0) AS rate FROM players;
```

**PASS** because the divisor becomes NULL when `games` is zero. Checking only `games IS NOT NULL` would still allow zero.

An empty table can expose the same mistake in an aggregate.

```sql
-- @law safe_division()
SELECT COUNT(score)::numeric / COUNT(*) AS share FROM players;
```

**FAIL** on an empty table because both counts are zero.

```sql
-- @law safe_division()
SELECT COUNT(score)::numeric / NULLIF(COUNT(*), 0) AS share FROM players;
```

**PASS** because the query returns NULL when the total is zero. The law leaves the choice of a default value to you.

The check also handles percentages when a zero total means the counted subset is empty. This example **fails** on an empty table. Use `NULLIF(COUNT(*), 0)` as the divisor to make it pass.

```sql
-- @law safe_division()
SELECT 100.0 * COUNT(*) FILTER (WHERE score > 0) / COUNT(*) AS positive_pct
FROM players;
```

The numerator may use a numeric literal as a factor, a count filter, or `COUNT(CASE WHEN condition THEN column END)`. Use predicates without arithmetic in this form. The unfiltered denominator must count all rows, a non-NULL column, or the same column. For example, `COUNT(score)` can be zero even when `COUNT(games)` is positive, so the checker declines a scaled ratio of those unrelated nullable columns.

Use this law by itself on a query with division. Each `/` must be the outermost operation of a SELECT item. The checker supports integer and numeric operands, filters, joins and grouping. A statement without division can combine this law with others. See the [division rules](docs/adr/0019-division-safety.md) for evaluation order, NULLs and special numeric values.

### `unique`

A `PRIMARY KEY` or `UNIQUE` constraint can keep an order ID unique in `orders`. A `JOIN` can still repeat it. This law checks that each key appears at most once in the result.

- `-- @law unique(order_id)` catches a report that lists order 7 twice because it has two payments.
- `-- @law unique(order_id, line_number)` allows lines 1 and 2 on order 7, but catches a second copy of line 1 on that order.
- `-- @law unique(email)` catches a change to `SELECT DISTINCT email, customer_id` in the mailing list above. Two customers can share an address.
- `-- @law unique(tracking_number, nulls_distinct = true)` lets several orders have a `NULL` tracking number, like PostgreSQL's default `UNIQUE`. By default, the law treats two `NULL` values as a duplicate.

List each paid order once. If a customer pays in installments, `DISTINCT` removes the extra copies of the order ID.

```sql
-- @law unique(order_id)
SELECT DISTINCT o.order_id
FROM orders o
JOIN payments p ON p.order_id = o.order_id;
```

### `preserves_count`

The result must have as many rows as the input table. A report can have unique order IDs and still leave out an order. Use `by` to compare counts for each key. With `->`, `sqlws` sums the named column instead of counting result rows.

- `-- @law preserves_count(orders)` expects two result rows for two orders.
- `-- @law preserves_count(orders, by = order_id)` catches a join that turns order IDs `7, 8` into `7, 7`, even though the row count stays at two.
- `-- @law preserves_count(payments -> payment_count, by = order_id)` expects the reported counts to add up to `2` for an order with two payments and `0` for an unpaid order. A missing order also counts as zero, so this check alone can miss an unpaid order.
- `-- @law preserves_count(store_orders + web_orders)` expects five result rows for two store orders and three web orders. See [totals over several inputs](#totals-over-several-inputs).

Count the payments for each order. `COUNT(p.order_id)` returns zero when the join finds no payments.

```sql
-- @law preserves_count(payments -> payment_count, by = order_id)
SELECT o.order_id, COUNT(p.order_id) AS payment_count
FROM orders o
LEFT JOIN payments p ON p.order_id = o.order_id
GROUP BY o.order_id;
```

### `at_most_once`

The result must have no more rows than the input table. Use `by` when an ID can legitimately repeat and you need to catch extra copies introduced by a join.

- `-- @law at_most_once(orders)` lets a filter keep just one of two orders. A third result row would break the law.
- `-- @law at_most_once(payments, by = order_id)` allows both payments for order 7. It catches a join with two order lines that turns those two payments into four rows.

Keep payments only for orders with at least one line item. `EXISTS` checks for a match without repeating the payment for each item.

```sql
-- @law at_most_once(payments, by = order_id)
SELECT p.order_id, p.amount
FROM payments p
WHERE EXISTS (
  SELECT 1 FROM order_lines l
  WHERE l.order_id = p.order_id
);
```

### `at_least_once`

The result must have at least as many rows as the input table. A `NOT NULL` foreign key can ensure every payment belongs to an order. It still allows an order to have no payments, so an `INNER JOIN` can drop that order.

- `-- @law at_least_once(orders)` requires at least two result rows for orders 7 and 8. Two rows for order 7 alone meet that minimum.
- `-- @law at_least_once(orders, by = order_id)` catches the missing order 8. Use it to make sure unpaid orders survive a join with payments.

Show every order alongside its payments. The `LEFT JOIN` keeps an unpaid order in the report with a `NULL` payment amount.

```sql
-- @law at_least_once(orders, by = order_id)
SELECT o.order_id, p.amount AS payment_amount
FROM orders o
LEFT JOIN payments p ON p.order_id = o.order_id;
```

### `preserves_sum`

The output column after `->` must add up to the same total as the input column before it. Even if a `CHECK` constraint requires every amount to be positive, a join can count it twice. An empty sum or a sum of only `NULL` values counts as zero.

- `-- @law preserves_sum(orders.amount -> total)` expects order amounts of `10` and `20` to add up to `30` in the report.
- `-- @law preserves_sum(orders.amount -> total, by = customer_id)` checks each customer separately. If Ana spent `10` and Ben spent `20`, crediting all `30` to Ana fails.
- `-- @law preserves_sum(orders.amount -> total, filtered = true)` applies the query's `WHERE orders.amount > 0` filter to the input sum. It still catches a [join that doubles the total](https://github.com/iankressin/sqlws/blob/main/crates/cli/tests/fixtures/laws/preserves_sum/fail/filtered_fanout_join.sql).

Total each customer's positive orders. With `filtered = true`, `sqlws` applies the same cutoff when it calculates the expected total. Only `WHERE` changes that total. If `HAVING` drops a group with a nonzero total, the law fails.

```sql
-- @law preserves_sum(orders.amount -> total, by = customer_id, filtered = true)
SELECT customer_id, SUM(amount) AS total
FROM orders
WHERE amount > 0
GROUP BY customer_id;
```

#### Totals over several inputs

Join inputs with `+` when one output total adds them. Each input's total counts as zero when it is empty or `NULL`, and then the law adds them.

- `-- @law preserves_sum(store_orders.amount + web_orders.amount -> total)` expects store orders of `10` and web orders of `20` to add up to `30`. It fails if the query subtracts one total, reads one table twice or leaves one out.
- `-- @law preserves_sum(store_orders.amount + web_orders.amount -> total, by = customer_id)` checks each customer across both tables. Every input needs a column with that name.
- `-- @law preserves_sum(orders.amount + orders.tax -> total)` adds two columns of one table. An amount still counts when its tax is `NULL`. `SUM(amount + tax)` skips that row, so it fails the law unless both columns are `NOT NULL`. Add the two sums instead.

Add the store and web totals. Without `COALESCE`, the total is `NULL` when one table is empty, and the law fails.

```sql
-- @law preserves_sum(store_orders.amount + web_orders.amount -> total)
SELECT COALESCE((SELECT SUM(amount) FROM store_orders), 0)
     + COALESCE((SELECT SUM(amount) FROM web_orders), 0) AS total;
```

`preserves_count`, `at_most_once` and `at_least_once` add row counts in the same way. An input listed twice counts twice. With `filtered = true`, each input uses the `WHERE` of the one `SELECT` that reads its table, so the query must read each table once.

The law only adds. For a difference such as store sales minus refunds, compare the query with a trusted one through [`same_as`](#same_as).

### `not_null`

Every result row must have a value in the named column. Even a column declared `NOT NULL` can come back as `NULL` on the unmatched side of a [`LEFT JOIN`](https://www.postgresql.org/docs/current/queries-table-expressions.html#QUERIES-JOIN).

- `-- @law not_null(order_id)` catches a report that selects `p.order_id` instead of `o.order_id` for unpaid orders.
- `-- @law not_null(email)` catches a missing `WHERE email IS NOT NULL` in the mailing list above. `DISTINCT` alone can still return one `NULL`.
- `-- @law not_null(total)` catches `SUM(amount) AS total` returning `NULL` when there are no payments.

Report a total only for orders with a recorded payment amount. Filtering before grouping gives `SUM` at least one non-null value in every group.

```sql
-- @law not_null(total)
SELECT order_id, SUM(amount) AS total
FROM payments
WHERE amount IS NOT NULL
GROUP BY order_id;
```

### `finite`

Every integer is finite, so `finite(column)` checks only for `NULL` on an `int` output. This is equivalent to `not_null(column)`. For a `numeric` output, the law also rejects PostgreSQL's [special numeric values](https://www.postgresql.org/docs/current/datatype-numeric.html#DATATYPE-NUMERIC-DECIMAL) `NaN`, `Infinity` and `-Infinity`.

- `-- @law finite(total)` fails for `SUM(score) AS total` when every score on a team is `NULL`. Use `COALESCE(SUM(score), 0) AS total` if the team should get zero points.
- `-- @law finite(amount)` accepts a payment of `12.50` and rejects `NaN`, which would pass `not_null(amount)`.
- `-- @law finite(net)` checks `amount - refund AS net`. If both values are `Infinity`, the result is `NaN`.

Keep only payments with a finite `numeric` amount. The two comparisons exclude `NULL`, `NaN` and both infinities.

```sql
-- @law finite(amount)
SELECT order_id, amount
FROM payments
WHERE amount > '-Infinity'::numeric
  AND amount < 'Infinity'::numeric;
```

### `no_overlap`

PostgreSQL's [`EXCLUDE` constraint](https://www.postgresql.org/docs/current/rangetypes.html#RANGETYPES-CONSTRAINT) can prevent overlapping bookings in a table. A join with guests can still list the same booking twice. This law checks for overlaps in the result. One booking can start at 11:00 when another ends at 11:00.

- `-- @law no_overlap(starts_at, ends_at)` flags any two bookings that overlap, even in different rooms.
- `-- @law no_overlap(starts_at, ends_at, by = room_id)` allows simultaneous bookings in different rooms and flags two copies of the same 10:00 to 11:00 booking in room 7.

This room schedule fails the check when two guests share a booking. The join lists the same time slot once per guest.

```sql
-- @law no_overlap(starts_at, ends_at, by = room_id)
SELECT b.room_id, b.starts_at, b.ends_at, g.guest_id
FROM bookings b
JOIN guests g ON g.booking_id = b.booking_id;
```

## Industry examples

Each project has a `schema.toml`, a `queries/` directory and a walkthrough you can run without a database.

- [Healthcare](examples/healthcare/README.md) follows outpatient visits from scheduling through lab follow-up and insurance payments.
- [Finance](examples/finance/README.md) follows equity orders through partial fills, account allocations, settlement and cash forecasting.

## Getting started

Both paths install the CLI and generate `schema.toml` in your project root. This file tells `sqlws` which tables, columns and constraints your queries can rely on.

Pick an existing SQL file and use its path in place of `queries/order_report.sql` below. You'll need Cargo (Rust 1.93 or later) and `psql`. Set `DATABASE_URL` in your environment for the schema export. Only the export needs a database connection.

### With a coding agent

Paste this prompt into a coding agent working in your project.

```text
Set up sqlws in this project for queries/order_report.sql.
Install the CLI with `cargo install --locked sqlws`.

If the sqlws-schema skill is missing, install it from
https://github.com/iankressin/sqlws/tree/main/skills/sqlws-schema
Run the skill now. If it isn't available in this session, download
SKILL.md and introspect.sql from that directory and follow SKILL.md
directly.

Use DATABASE_URL without printing it. Export the tables the query reads
to schema.toml.new in the project root. Validate the file with sqlws,
summarize the session settings and any omissions in # Notes, then save
it as schema.toml. If schema.toml exists, show me the diff and ask before
replacing it.
```

Once the agent has generated `schema.toml`, [check your query](#check-your-own-sql).

### Manually

From your project root, install the CLI. Cargo downloads a prebuilt Z3 library on supported platforms.

```sh
cargo install --locked sqlws
```

<details>
<summary>Platform requirements and building from source</summary>

The default build downloads Z3 from GitHub on macOS and Linux (glibc 2.38 or later), on x86-64 and ARM64. If GitHub rate-limits the download, the build accepts a read-only token in `READ_ONLY_GITHUB_TOKEN`.

To build the CLI from a checkout, run these commands outside your project, then return to your project root in the same shell.

```sh
git clone https://github.com/iankressin/sqlws.git
cd sqlws
cargo build --locked --release --bin sqlws
export PATH="$PWD/target/release:$PATH"
```

See [build troubleshooting](https://github.com/iankressin/sqlws/blob/main/CONTRIBUTING.md#z3) for Z3 linking errors.

</details>

Download the [PostgreSQL export script](https://github.com/iankressin/sqlws/blob/main/skills/sqlws-schema/introspect.sql). Replace `orders,payments` with the tables your query reads. The script reads the PostgreSQL catalogs in a read-only transaction.

```sh
curl -fsSLO https://raw.githubusercontent.com/iankressin/sqlws/main/skills/sqlws-schema/introspect.sql
psql "$DATABASE_URL" -X -v tables='orders,payments' \
  -f introspect.sql -o schema.toml.new
```

Use schema-qualified names like `billing.payments` when needed. Omit `-v tables='orders,payments'` to export all ordinary tables on your connection's `search_path`.

Open `schema.toml.new`. Check that `[session]` matches your application and read `# Notes` for omissions. The script maps supported half-open range exclusions to `no_overlap`, explains each omitted `EXCLUDE` constraint and skips `CHECK` constraints. If you already have a `schema.toml`, review the diff before replacing it.

```sh
mv -i schema.toml.new schema.toml
```

## Check your own SQL

Choose a [law](#laws) for your query. For example, if each order should appear at most once, add `-- @law unique(order_id)` above the `SELECT`. PostgreSQL treats it as a comment, so your application can run the same file.

```sh
sqlws check --schema schema.toml queries/order_report.sql
```

`PASS` means the law holds within the bound. For a `FAIL`, compare the input rows with the query output to see what broke the law. Refresh `schema.toml` after migrations.

Use one `SELECT` per file. The [supported SQL subset](#supported-sql-subset) includes CTEs, subqueries in `FROM`, set operations, inner, left, right, full, natural and cross joins, filters, `DISTINCT`, grouping, aggregates, `HAVING` and `ORDER BY` with an optional `LIMIT`. `DISTINCT ON` and filters on `row_number()` can keep the first rows of each group. Queries with other window functions exit with code `2`.

### PrestoDB

Select `presto` in the schema. This example uses [PrestoDB 0.300](https://github.com/prestodb/presto/releases/tag/0.300) with `parse_decimal_literals_as_double = false`. PostgreSQL remains the default when `dialect` is omitted.

Save the following as `shop.toml`. The catalog and default schema are required.

```toml
[session]
dialect = "presto"
catalog = "shop"
schema = "sales"

[[tables]]
name = "orders"
columns = [
  { name = "merchant_id", type = "int", nullable = false },
  { name = "total", type = "numeric(12,2)", nullable = false },
]
```

Save this query as `top_merchant.sql`. It reports the merchant with the largest single order and counts all orders for that merchant.

```sql
-- @law unique(merchant_id)
-- @law not_null(order_count)
-- @law finite(largest_order)
-- @law deterministic()
SELECT merchant_id, COUNT(*) AS order_count, MAX(total) AS largest_order
FROM shop.sales.orders
GROUP BY merchant_id
ORDER BY largest_order DESC, merchant_id
LIMIT 1
```

```sh
sqlws check --schema shop.toml --bound 2 top_merchant.sql
```

All four laws pass at bound two. Remove `, merchant_id` from the `ORDER BY` and run it again. Two merchants can have the same largest order, so either can win the tie and `deterministic()` fails.

- SQLws `int`, `bool` and `text` model BIGINT, BOOLEAN and VARCHAR values. Use `numeric(p,s)` for finite DECIMAL with `1 ≤ p ≤ 38` and `0 ≤ s ≤ p`. Declare `nullable = false` only when the source guarantees it. `finite` also rejects NULL.
- `orders`, `sales.orders` and `shop.sales.orders` resolve to the same input here. A column or wildcard qualifier can use the parts visible in `FROM`. An alias hides the original name. Names are case-insensitive even inside double quotes. SQLws reports them in lowercase. Cross-catalog reads and names that collide after folding are rejected.
- [NULLs sort last](https://github.com/prestodb/presto/blob/0.300/presto-docs/src/main/sphinx/sql/select.rst#L614-L620) for both ascending and descending keys unless you specify otherwise. With prices NULL and 9, `ORDER BY price DESC LIMIT 1` selects 9. PostgreSQL selects NULL.
- Use explicit aliases for computed outputs. Quote reserved names with double quotes. Use LF or CRLF line endings. See the [supported subset](#supported-sql-subset) for excluded operations and the [application guide](docs/application-queries.md#prestodb-parameters) for `?` parameters.

### Check a query from Rust

Use the `sqlws-rs` library in your application's tests. Until it is published, add it as a path dependency on a checkout of this repository. Adjust the path to match your checkout.

```toml
[dev-dependencies]
sqlws-rs = { path = "../sqlws/crates/sqlws-rs" }
```

Rust code imports the package as `sqlws_rs`. The library runs the verifier in your test process, so these tests don't need the `sqlws` CLI. Pass the same SQL string your application executes and supply the laws separately. The verifier reads the schema and checks the query without opening a database connection.

```rust
use sqlws_rs::laws::{CountOptions, preserves_count, unique};
use sqlws_rs::sql::column;
use sqlws_rs::Verifier;

fn check_report(sql: &str) -> sqlws_rs::Result<()> {
    let verifier = Verifier::from_toml(include_str!("../schema.toml"))?;
    let count = CountOptions::default()
        .output(column("payment_count"))
        .by("order_id", column("order_id"));
    verifier.assert_sql(sql, &[
        unique(column("order_id")),
        preserves_count("payments", count),
    ])
}
```

`assert_sql` returns `Error::Violated` with the counterexample if a law fails. Use `verify` to inspect every result and `verify_all` to check a batch of named queries. `with_axioms` derives a verifier for one scenario and keeps the original assumptions intact. Attach `.because("…")` to an axiom to include its justification in the report.

For a query implementing [`sqlws_rs::Query`](crates/sqlws-rs/src/application.rs), `let row = sqlws_rs::fields!(&query, order_id, total => "payment_count");` checks both Rust fields at compile time. Use `verifier.assert(query, &[unique(row.order_id)])`. The verifier checks the SQL labels referenced by the laws when it reads the query. See the [Rust examples](crates/sqlws-rs/tests/application.rs) for a complete adapter and scoped assumptions.

Enable the `schema` Cargo feature to check input references at compile time too. The macro reads a file relative to the application's `Cargo.toml` and tracks it as a build input. This example requires the `orders` and `payments` tables from the [sample schema](crates/sqlws-rs/tests/fixtures/schema.toml).

```rust
use sqlws_rs::{Verifier, axioms::foreign_key};

mod db {
    sqlws_rs::schema!("schema.toml");
}

fn check_schema() -> sqlws_rs::Result<()> {
    let verifier = Verifier::from_schema(db::SCHEMA)?;
    let _scoped = verifier.with_axioms([foreign_key(
        db::payments::TABLE, db::payments::ORDER_ID,
        db::orders::TABLE, db::orders::ORDER_ID,
    )])?;
    Ok(())
}
```

Renaming `payments.order_id` in TOML invalidates `db::payments::ORDER_ID` on the next build. A column from `db::orders` cannot stand in for a payment column. Use `db::billing::payments` for tables in a non-public schema. If names collide or cannot be written as Rust identifiers, `Verifier::from_toml` keeps the string-based path available.

#### Use an existing Rust query builder

Enable the `sqlws-rs` feature for your PostgreSQL library. For example, this dev dependency adds SQLx support and the `schema!` macro.

```toml
[dev-dependencies]
sqlws-rs = { path = "../sqlws/crates/sqlws-rs", features = ["sqlx", "schema"] }
```

| Feature | Create a verifier | Specify the result fields |
| --- | --- | --- |
| [`sqlx`](crates/sqlws-rs/tests/sqlx.rs) (0.8.6) | `Verifier::from_sqlx(db::SCHEMA)?` or `Verifier::from_sqlx(include_str!("../schema.toml"))?` | Use `fields!(&query, order_id)` with `QueryAs` and `Map`. Use SQL labels for `Query`, `QueryScalar` and `QueryBuilder`. |
| [`sea-orm`](crates/sqlws-rs/tests/sea_orm.rs) (1.1.20) | `Verifier::from_sea_orm((order::Entity, payment::Entity))?` | Use `fields!(&query, order_id)` after `into_model::<OrderReport>()`. For a select without a model, pass an explicit mapping to `assert_as`. |
| [`diesel`](crates/sqlws-rs/tests/diesel.rs) (2.4) | `Verifier::from_diesel((orders::table, order_lines::table))?` | Pass every field in select order to `assert_as`. The verifier checks the width and SQL label at each position. |

For example, a Diesel test can use an existing `OrderKey` struct and a query that returns its one field.

```rust
use diesel::prelude::*;
use sqlws_rs::{Verifier, fields, laws::unique};

let verifier = Verifier::from_diesel((orders::table,))?;
let row = fields!(OrderKey { order_id });
let query = orders::table.select(orders::order_id);
verifier.assert_as(query, &row, &[unique(row.order_id)])?;
```

Use `verify_as` for a report or `query_as` to build a named case for `verify_all`. For plain SQL on the same verifier, use `verify_sql` or `query_sql`. These checks cover the rendered SQL. Keep the ORM's checks for decoding and for any changes made when executing a query.

Diesel and SeaORM read columns and primary keys from up to eight tables per tuple. SeaORM also supplies single-column unique declarations. Declare foreign keys with `with_axioms` when the database enforces them. A relation or a join alone cannot establish that guarantee.

To replace **all** inferred constraints while keeping typed keys, pass `Schema::toml(include_str!("../schema.toml")).with_names((orders::table,))` to `from_diesel`, or the equivalent entity tuple to `from_sea_orm`. This works even when metadata extraction fails, including Diesel tables wider than 32 columns. Pass just the TOML contents for SQL input names. If your library version cannot use a native adapter, pass its rendered SQL to `Verifier::from_toml(…)?.assert_sql(…)`.

### Check a query from TypeScript

Install [`@sqlws/node`](packages/node/README.md) with Node.js 20.19 or later. npm selects a native verifier for your platform and includes Z3.

```sh
npm install @sqlws/node
```

Choose the adapter explicitly. This example reads the table definitions from Drizzle and checks a selected result property.

```ts
import { sqlws } from "@sqlws/node"

const verifier = await sqlws.fromDrizzle({ tables: { orders, payments } })
const query = db.select({ orderId: orders.orderId }).from(orders)
await verifier.assert(query, law => [law.unique("orderId")])
```

For TypeORM use `sqlws.fromTypeORM({ dataSource, entities: [Order, Payment] })`. Either adapter accepts `schemaFile: "schema.toml"` as an explicit replacement for inferred schema constraints. For plain SQL, use `sqlws.fromFile("schema.toml")` and `assertSql`.

For Prisma, use `sqlws.fromPrisma({ schemaFile: "schema.toml" })` and pass a [rendered statement or captured query event](packages/node/README.md#check-a-prisma-query). The adapter reads only the SQL text. The [application query guide](docs/application-queries.md) covers typed projections, application assumptions and batches in both languages.

### Check parameterized statements

PostgreSQL statements use numbered placeholders. [PrestoDB statements](docs/application-queries.md#prestodb-parameters) use a separate `?` for each position. Each position is symbolic by default, including `NULL`. The verifier uses the same `$1` for every row and every law probe. `$2` can vary independently. The sample values an ORM binds while constructing SQL do not restrict the proof.

```rust
use sqlws_rs::{Param, Verifier, laws::unique, sql::column, with_params};

fn check_payment_ids(verifier: &Verifier) -> sqlws_rs::Result<()> {
    let sql = "SELECT payment_id FROM payments WHERE payment_id = $1 AND order_id = $2";
    let scoped = with_params(sql, [Param::symbolic(), Param::fixed(42)]);
    verifier.assert_sql(scoped, &[unique(column("payment_id"))])
}
```

The check covers every payment ID for order 42. A counterexample includes the concrete values needed to replay it. Use `Param::symbolic().typed(sqlws_rs::SqlType::Int).not_null()` to declare a narrower domain. A typed positional list starts at `$1`.

When the renderer supplies a reliable name for each position, use `Statement::new(sql).with_parameter_names(["payment", "order"])` and `with_params(statement, [("order", Param::fixed(42))])`. Positions mapped to the same name share one value. Only assign the same name when the program guarantees those binds are equal. The built-in Rust query builders expose positional placeholders.

Use a fixed value for a parameterized `LIMIT` or `LIKE` pattern. Unknown names, absent positions, incompatible types and unsupported symbolic expressions return a diagnostic. The [Rust parameter examples](crates/sqlws-rs/tests/parameters.rs) cover named inputs, fixed values and replay.

### Check on save

Install SQLWS for [VS Code](https://marketplace.visualstudio.com/items?itemName=IanGuimaraes.sqlws) or [Cursor](https://open-vsx.org/extension/IanGuimaraes/sqlws). The Apple silicon Mac package includes the language server and checker. For the portable package, install both with `cargo install --locked sqlws-lsp sqlws`. See the [editor setup guide](https://github.com/iankressin/sqlws/blob/main/docs/lsp.md#vs-code-and-cursor) for configuration.

For [Neovim 0.11+](https://github.com/iankressin/sqlws/blob/main/editors/nvim/sqlws.lua) or [another LSP editor](https://github.com/iankressin/sqlws/blob/main/docs/lsp.md), install the language server alongside the CLI and make sure your editor can find both on `PATH`.

```sh
cargo install --locked --git https://github.com/iankressin/sqlws sqlws-lsp
```

The server looks for the nearest `schema.toml` up to your workspace root.

Save your SQL file to run the checks. Hover over a law to see its result and any rows that break it.

### Check pull requests

Commit the schema alongside the SQL. After installing the CLI in CI, run the same command you use locally. List only files with laws. A file without one stops the whole batch before verification.

<details>
<summary>GitHub Actions workflow</summary>

```yaml
name: Verify SQL
on: [pull_request]
permissions:
  contents: read

jobs:
  sqlws:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1
      - run: cargo install --locked sqlws
        env:
          READ_ONLY_GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}
      - run: sqlws check --schema schema.toml queries/order_report.sql
```

</details>

<details>
<summary>Give a coding agent the failing rows</summary>

The [schema skill](https://github.com/iankressin/sqlws/tree/main/skills/sqlws-schema) helps an agent refresh `schema.toml`. For query edits, give the agent the same checks you run in review.

> Run `sqlws check --schema schema.toml --format json queries/order_report.sql` after every edit. If a law fails, explain the counterexample, fix the SQL and rerun the check. Keep the laws and schema unchanged unless we agree to change the requirements.

</details>

## Reference

### CLI usage & exit codes

```text
sqlws check --schema <PATH> [--bound <N>] [--format text|json] <QUERIES>...
sqlws check --schema <PATH> [--bound <N>] [--format text|json] --query <SQL>
```

Pass query paths in the order you want results, or use `--query` for a single annotated SQL string. The CLI validates the whole batch before solving. A parse or validation error produces no partial output.

Use `--bound N` to set the maximum rows per table for this run. The CLI flag takes precedence over the query's `-- @bound N`, then `max_bound` in the schema, then the default of `3`. The minimum is `1`.

| Exit | Meaning |
| --- | --- |
| `0` | All laws hold within the bound. |
| `1` | At least one law failed. The report shows the mismatch or a counterexample. |
| `2` | The check could not finish. Possible causes include an insufficient bound for a cutoff, an inconclusive comparison, invalid input, unsupported SQL, a file error or a solver error. |

For an insufficient bound, `sqlws check` leaves stdout empty and reports the law, the affected query or reference, the cutoff and a suggested `--bound` on stderr. If the required bound exceeds the platform maximum, the message gives that maximum. sqlws never raises the bound automatically. Remove a lower CLI override if you want the file’s `-- @bound` to take effect.

### Application commands

`sqlws verify-json` reads one versioned request from stdin and writes one JSON reply. Pass either `{"toml": "…"}` with the contents of the schema file, or a structured schema using the same table and axiom fields. A query supplies laws separately and must omit `@law` and `@bound` directives. If a cutoff needs a larger bound, set the query’s `bound` field to the suggested value.

```sh
sqlws verify-json <<'JSON'
{
  "version": 1,
  "schema": {
    "tables": [{"name": "orders", "columns": [{"name": "id", "type": "int", "nullable": false}]}]
  },
  "queries": [{
    "name": "orders",
    "sql": "SELECT id FROM orders",
    "laws": [{"kind": "unique", "columns": ["id"]}]
  }]
}
JSON
```

Exit `0` means verification finished. Inspect `reports[].results[].outcome` for `Proven` or `Violated`. A violation includes input and output rows and a witness. Integer cells use decimal strings so JavaScript can read them exactly. Exit `2` indicates an error. A failed request returns `error.message` and no partial results.

`sqlws generate --lang typescript --schema schema.toml` writes `sqlws.generated.ts` beside the schema. The module embeds the TOML and exposes typed table and column names for the `@sqlws/node` npm package. The npm command `npx @sqlws/node generate` uses the same generator. Add `--check` to compare the module without writing. Exit `1` means it is missing or stale. An invalid schema, unrelated target file or I/O error yields exit `2`.

### Check SQL without a query file

Pass `-` to read annotated SQL from standard input until EOF. A script or
coding agent can send the laws and SQL together in one string.

```sh
sqlws check --schema schema.toml --format json - <<'SQL'
-- @law unique(order_id)
SELECT order_id FROM orders
SQL
```

You can include `-` once among query paths. For example,
`sqlws check --schema schema.toml first.sql - last.sql` reports the three inputs in that order.
Use `./-` for a file named `-`.

For a short query, pass the entire string as one argument to `--query`.
Keep the newline between the law and the SQL.

```sh
sqlws check --schema schema.toml --format json --query '-- @law unique(order_id)
SELECT order_id FROM orders'
```

Text reports, diagnostics and the JSON `files[].query` field identify standard
input as `<stdin>` and the string passed to `--query` as `<query>`.

<details>
<summary>JSON output for CI and editors</summary>

### JSON output

The default format is `text`. Use `--format json` for one object with `schema` (the path) and `files`. Each file has `query`, `bound` and `results`. Each result has the following fields.

| Field | Contents |
| --- | --- |
| `label` | Law name, display text and optional context (`law`, `text`, `part_of`, `on`). |
| `outcome.Proven` | The proof bound and `uses`. |
| `outcome.Violated` | For `returns`, `schema` contains the actual output columns. For `safe_division`, `division` contains the input tables and the failing operands. Row checks include a `counterexample` with `inputs` and `output`, plus a `witness` with the failing probe index and row. |
| `violation` | The explanation from the text report, or `null` for a proof. |

Each outcome contains either `Proven` or `Violated`. A `returns` failure needs no input rows. For other laws, `inputs` maps the tables in scope to their `columns` and `rows`. Division failures report one row in `division.operands`, with `numerator`, `denominator` and, when present, the second argument of `NULLIF` in `null_if`. Treat omitted tables as empty when replaying it.

</details>

<details>
<summary>All laws, their arguments and NULL behavior</summary>

### Query directives (`-- @law`, `-- @bound`)

Put at least one `-- @law` above the statement. A law can span consecutive `--` lines if its opening parenthesis is on the first line. Directives in block comments or after the statement are invalid. See [passing and failing examples for every law](https://github.com/iankressin/sqlws/tree/main/crates/cli/tests/fixtures/laws).

<!-- laws:begin -->
| Directive | Semantics |
| :--- | :--- |
| `-- @law unique(columns[, nulls_distinct = true])` | No two output rows collide on `columns`. Defaults to `nulls_distinct = false`, meaning `NULL`s collide (`IS NOT DISTINCT FROM`), the opposite of PostgreSQL's default `UNIQUE`. |
| `-- @law not_null(column)` | Output column `column` is never `NULL`. |
| `-- @law preserves_sum([input_schema.]input_table.input_column[ + ...] -> output_column[, by = (a -> b)][, filtered = true])` | `COALESCE(SUM(input_table.input_column), 0) = COALESCE(SUM(output_column), 0)` where the input side sums the raw base table. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the equality holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone are summed; a condition that reads another table excuses nothing, and the query must read `input_table` once. Join several inputs with `+`, such as `store_orders.amount + web_orders.amount`, to add their totals: a `NULL` or empty total counts as `0` on its own, an input listed twice counts twice, and `by` needs the same `in_key` in every input. With several inputs, `filtered = true` reads each input's `WHERE` from the one `SELECT` that reads its table. An `[[axioms]]` entry takes one input. Unqualified `input_table.input_column` resolves through `[session].search_path`; `input_schema.input_table.input_column` binds directly (double-quoted identifiers supported; 4-part catalog-qualified names exit `2`). Each summed column must be `int` or `numeric`, in any combination; an `int` total is compared as `numeric` against a `numeric` one. |
| `-- @law preserves_count([input_schema.]input_table[ + ...][ -> output_column][, by = (a -> b)][, filtered = true])` | The output has as many rows as `input_table`. With `-> output_column`, `COALESCE(SUM(output_column), 0)` equals that row count instead; the column must be `int` or `numeric`. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the count holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone count; a condition that reads another table excuses nothing, and the query must read `input_table` once. Join several tables with `+` to add their row counts, under the rules `preserves_sum` gives for several inputs. `input_table` resolves like `preserves_sum`'s. |
| `-- @law no_overlap(start, end[, by = (a, b)])` | No two output rows share overlapping half-open `[start, end)` ranges. With `by = (k1, k2)` (or `by = key`), ranges are checked within each key group, and `NULL` keys form one group (`IS NOT DISTINCT FROM`). An empty range `[x, x)`, an inverted range (`start > end`), and a range with a `NULL` bound overlap nothing. `start` and `end` must have compatible orderable types (`int`/`numeric`, `date`, `timestamp`, or `timestamptz`). |
| `-- @law at_most_once([input_schema.]input_table[ + ...][ -> output_column][, by = (a -> b)][, filtered = true])` | The output has at most as many rows as `input_table`. With `-> output_column`, `COALESCE(SUM(output_column), 0)` is at most that row count instead; the column must be `int` or `numeric`. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the bound holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone count; a condition that reads another table excuses nothing, and the query must read `input_table` once. Join several tables with `+` to add their row counts, under the rules `preserves_sum` gives for several inputs. `input_table` resolves like `preserves_sum`'s. |
| `-- @law at_least_once([input_schema.]input_table[ + ...][ -> output_column][, by = (a -> b)][, filtered = true])` | The output has at least as many rows as `input_table`. With `-> output_column`, `COALESCE(SUM(output_column), 0)` is at least that row count instead; the column must be `int` or `numeric`. With `by = (in_key -> out_key)` (or `by = key`, or several pairs), the bound holds per key group; `NULL` keys form one group and a missing group reads as `0`. With `filtered = true`, only the `input_table` rows that pass the query's top-level `WHERE` conditions on `input_table` alone count; a condition that reads another table excuses nothing, and the query must read `input_table` once. Join several tables with `+` to add their row counts, under the rules `preserves_sum` gives for several inputs. `input_table` resolves like `preserves_sum`'s. |
| `-- @law finite(column)` | For `int` output, this is equivalent to `not_null(column)`. For `numeric` output, it rejects `NULL`, `NaN`, `Infinity` and `-Infinity`. |
| `-- @law returns(columns = N or name [type], ...)` | Checks the column count, ordered names, or ordered names and types, even on empty input. Type names are case-insensitive. `int`, `bigint`, `int8`, `smallint`, `int2` and `int4` all match and display as `integer` regardless of width. `varchar` matches and displays as `text`. `varchar(n)` is unsupported. Numeric precision and scale must match exactly. Use `not_null` separately. |
| `-- @law same_as("query.sql")` | Compares rows and copy counts with a reference query on the same inputs. Matches NULLs by position and ignores labels and display order. A tie that changes either result is inconclusive. |
| `-- @law deterministic()` | Checks that every legal choice at a cutoff produces the same visible rows and copy counts. Ignores display order. |
| `-- @law on_empty(zero or null or no_rows)` | Checks the result when every source table is empty. `zero` and `null` require one row and one column. `no_rows` accepts any width. Uses mathematical integers and does not check overflow. |
| `-- @law safe_division()` | Checks that evaluated integer and numeric divisions cannot raise a division-by-zero error. A NULL operand skips the division. Does not check overflow or the value of a quotient. |
<!-- laws:end -->

</details>

<details>
<summary>Schema format, keys and axioms</summary>

### Schema & axioms (`schema.toml`)

An **axiom** describes a constraint you assume about the inputs. A **law** describes what you want to prove about the output. For a primary key, combine `nullable = false` with a `unique` axiom. For a nullable PostgreSQL `UNIQUE` constraint with the default treatment of nulls, set `nulls_distinct = true`.

The schema requires a nonempty `tables` array. Optional top-level keys are `axioms`, `max_bound` and `session`. Put `max_bound` before the first table header. Unknown keys cause an error. Use `[session].dialect` to select `postgres` (the default) or [`presto`](#prestodb). See [dates and times](#dates--times) for PostgreSQL session settings.

Each table has a `name`, `columns` and an optional `schema`. Columns have a `name`, `type` and optional `nullable` (default `true`). For PostgreSQL, schema names default to `"public"` and catalog names keep their exact case. Quote mixed-case identifiers and names containing dots in SQL. For PrestoDB, tables and axioms use `[session].schema` wherever the table below lists `"public"` as the default.

PostgreSQL column types are `int`, `bool`, `text`, [`numeric`, `numeric(p)`, `numeric(p,s)`](#exact-numerics-numeric), `date`, `timestamp`, `timestamptz` and [`opaque`](#opaque-columns-opaque).

| Axiom `kind` | Required fields | Optional fields & behavior |
| :--- | :--- | :--- |
| `unique` | `table`, `columns` | `schema` (default `"public"`), `nulls_distinct` (default `false`). Forbids duplicate keys across rows of the table. |
| `not_null` | `table`, `column` | `schema` (default `"public"`). Forbids `NULL` in the column (equivalent to `nullable = false`). |
| `foreign_key` | `child_table`, `child_column`, `parent_table`, `parent_column` | `child_schema`, `parent_schema` (both default `"public"`). Non-null child values must match a non-null parent value of the same type. `NULL` child values satisfy the key; parent uniqueness is not implied. |
| `preserves_sum` | `input_table`, `input_column`, `output_table`, `output_column` | `input_schema`, `output_schema` (both default `"public"`), `by` (array of `[input_col, output_col]` pairs, e.g. `by = [["customer_id", "cust"]]`). `COALESCE(SUM(output_column), 0)` over `output_table` equals `COALESCE(SUM(input_column), 0)` over `input_table`, whole-table or per `by` key group. Takes one input. `filtered = true` is rejected. |
| `preserves_count` | `input_table`, `output_table` | `input_schema`, `output_schema` (both default `"public"`), `output_column`, `by` (array of `[input_col, output_col]` pairs, e.g. `by = [["block_hash", "hash"]]`). `output_table` has as many rows as `input_table`; with `output_column`, `COALESCE(SUM(output_column), 0)` equals that row count, whole-table or per `by` key group. Takes one input. `filtered = true` is rejected. |
| `no_overlap` | `table`, `start`, `end` | `schema` (default `"public"`), `by` (array of column names, e.g. `by = ["token", "interval"]`). No two rows in the same `by` key group (`NULL` keys form one group) have overlapping half-open `[start, end)` ranges. Empty `[x, x)`, inverted (`start > end`), and `NULL`-bounded ranges overlap nothing. |
| `at_most_once` | `input_table`, `output_table` | `input_schema`, `output_schema` (both default `"public"`), `output_column`, `by` (array of `[input_col, output_col]` pairs, e.g. `by = [["symbol", "token"]]`). `output_table` has at most as many rows as `input_table`; with `output_column`, `COALESCE(SUM(output_column), 0)` is at most that row count, whole-table or per `by` key group. Takes one input. `filtered = true` is rejected. |
| `at_least_once` | `input_table`, `output_table` | `input_schema`, `output_schema` (both default `"public"`), `output_column`, `by` (array of `[input_col, output_col]` pairs, e.g. `by = [["symbol", "token"]]`). `output_table` has at least as many rows as `input_table`; with `output_column`, `COALESCE(SUM(output_column), 0)` is at least that row count, whole-table or per `by` key group. Takes one input. `filtered = true` is rejected. |
| `finite` | `table`, `column` | `schema` (default `"public"`). For `int`, this is equivalent to the `not_null` axiom. For `numeric`, it forbids `NULL`, `NaN`, `Infinity` and `-Infinity`. |

</details>

### Supported SQL subset

PostgreSQL queries may omit `FROM`; Presto queries need it. If you use an unsupported expression such as `CASE`, the CLI reports an error before verification.

<details>
<summary>Supported statements, joins, operators, aggregates and casts</summary>

<!-- sql:begin -->
| Supported | Explicitly Rejected (Exit 2) |
| :--- | :--- |
| **PostgreSQL** (default) · `[session]` `dialect = "postgres"` | Other dialects require explicit selection. |
| Single `SELECT` statement with or [without `FROM`](#subquery-predicates), including 2-part `schema.table`, 3-part `schema.table.column`, and `schema.table.*` | `VALUES`, non-`SELECT`, 3-part catalog-qualified table names (`database.schema.table`, `database.schema.table.col`, `database.schema.table.*`), qualified functions/types (`pg_catalog.sum`), `$user` in `[session].search_path` |
| `WITH` CTEs, including chained, nested, and self-joined CTEs; unqualified `FROM t` matches a visible CTE before `[session].search_path`, while schema-qualified `FROM s.t` bypasses CTEs and `search_path` to read the base table; `[NOT] MATERIALIZED` is accepted except when a `NOT MATERIALIZED` CTE depends on a limit, `DISTINCT ON` or `row_number()` | `WITH RECURSIVE`, a CTE name declared twice in one `WITH` |
| `UNION ALL`, `UNION`, `INTERSECT` and `EXCEPT` at the top level, in CTEs and in `FROM` and scalar subqueries. The first branch names the columns, `int` widens to `numeric`, and a trailing `ORDER BY` or `LIMIT` applies to the whole result and sorts by output names or positions. Paired opaque columns must share one PostgreSQL type. | `INTERSECT ALL`, `EXCEPT ALL`, parenthesized operands, other type mixes (write `NULL::type` for a bare `NULL`), `ORDER BY` expressions, set operations inside `EXISTS` or `IN` |
| `INNER`, `LEFT [OUTER]`, `RIGHT [OUTER]` and `FULL [OUTER]` joins with `ON`, `USING (...)`, or `USING (...) AS alias` (including chained joins, self-joins with aliases, and cross-schema joins on shared bare table names such as `billing.orders JOIN public.orders`, where unqualified `orders.col` is rejected as ambiguous); their `NATURAL` forms; `CROSS JOIN` and comma-separated `FROM` items | `FULL` joins on a non-constant condition without an equality between the two sides |
| `FROM (SELECT ...) t` and `JOIN (SELECT ...) t`, with an optional alias. Column lists such as `t (id, n)` rename the first columns of a table, `FROM` subquery or CTE in order. A list may be shorter than the relation. | `LATERAL`, references to other `FROM` items inside a `FROM` subquery, lists longer than the relation |
| `WHERE`, `SELECT [DISTINCT]`, `*` / `t.*` / `s.t.*`, expressions with `AS alias`, `OFFSET 0` or an offset parameter fixed at zero | Other offsets, `FETCH`, `WINDOW`, `QUALIFY` |
| `ORDER BY` on columns, aliases, output positions and supported aggregates, with `ASC`/`DESC` and `NULLS FIRST`/`LAST`. Laws check the rows and their multiplicities, independent of display order. | Opaque sort keys, custom ordering operators, hidden sort keys with `SELECT DISTINCT` |
| `ORDER BY ... LIMIT n` with an integer literal from 0 through 9223372036854775807 and integer, numeric, boolean, date, timestamp (including `timestamptz`) or [collated text](#text-ordering) keys | Unordered limits, text keys without a known collation, opaque keys with limits, `NOT MATERIALIZED` CTEs that depend on `LIMIT` |
| `SELECT DISTINCT ON (keys) ... ORDER BY keys, ...` with columns, aliases, output positions or supported aggregates as keys. `row_number() OVER (PARTITION BY columns ORDER BY columns) AS rn` in a CTE or a `FROM` subquery, read by a `SELECT` with one top-level `rn = 1`, `rn <= n` or `rn < n` filter. Both keep the first rows of each group, and NULL keys form one group. | `DISTINCT ON` without `ORDER BY`, returning `rn` or using it anywhere else, joining the numbered query before the filter, a column list on the numbered query, reading it in `EXISTS`, `IN` or a correlated subquery, `rank()`, `SUM(...) OVER` and all other window functions, window frames, named windows |
| `GROUP BY` on columns and supported expressions, `COUNT(*)`, `COUNT(x)`, `COUNT(ALL x)`, `COUNT(DISTINCT x)` on non-opaque values, `SUM(x)` on `int` or `numeric`, `AVG([ALL] x)` on `int` or `numeric(p,s)`, `MIN(x)` and `MAX(x)` on ordered numeric, temporal or [text](#text-ordering) values, each with an optional `FILTER (WHERE ...)`. The argument `x` can be a column or a supported expression such as `a + b` or `COALESCE(a, 0)`. `HAVING` over grouping columns, grouping expressions and these aggregates, with or without `GROUP BY`. | `GROUP BY` positions, output aliases and constants, output aliases and subqueries in `HAVING`, distinct counts on opaque columns, `SUM(DISTINCT x)`, `AVG(DISTINCT x)`, `AVG` over a `numeric` expression without a fixed scale such as `amount + 0.5`, nested aggregates, `MIN` and `MAX` on booleans, opaque types or text without a known collation, other non-aggregate functions, qualified function names (`pg_catalog.sum`) |
| `=`, `!=`/`<>`, `+`, `-`, unary `-`, `AND`, `OR`, `NOT`, `IS [NOT] NULL`; `<`, `<=`, `>`, `>=` on `int`, `numeric`, `date`, `timestamp`, `timestamptz` and [collated text](#text-ordering). Binary `COALESCE` with compatible arguments, including aggregate defaults. `*` on `int` and `numeric` | Division in value expressions, `%`, `CASE`, `COALESCE` with more than two arguments, `real`/`double precision` values, ordering comparisons on `bool`, `opaque` or text without a known collation, string literals compared with `opaque` columns |
| Zero-divisor checks on top-level SELECT divisions, with optional `NULLIF` guards | Quotient values, divisions in predicates or nested expressions, and division with `WITH`, `FROM` subqueries, `DISTINCT`, `ORDER BY` or `LIMIT` |
| `[NOT] LIKE` and `[NOT] ILIKE` with [literal patterns](#text-patterns) and the builtin C.UTF-8 setting | Non-ASCII ILIKE patterns, pattern expressions, explicit `ESCAPE`, `ANY` |
| `x [NOT] BETWEEN a AND b`, `x [NOT] IN (a, b, ...)` for scalar columns and literals with supported coercions | Row-valued lists and opaque operands in `IN` |
| `[NOT] EXISTS (SELECT ...)` and `col [NOT] IN (SELECT [DISTINCT] col ...)` as top-level `WHERE` conditions joined by `AND`. Inner filters and selected columns may refer to the outer query. | Subqueries under `OR`, correlations in an inner `ON`, nested predicates, aggregates, grouping, `HAVING`, ordering and limits inside these subqueries |
| [Scalar subqueries](#subquery-predicates) in `SELECT` items and top-level `WHERE` conditions, including `OR`, `NOT`, `+`, `-`, `*`, comparisons and `COALESCE`. A subquery that selects one aggregate expression without `GROUP BY` may read outer columns in `inner column = outer column` conditions of its `WHERE`. | Scalar subqueries in `ON`, `ORDER BY`, `GROUP BY`, `IN` operands, aggregate arguments and `FILTER` conditions, casts, and inside `EXISTS` or `IN` subqueries; in the select list of an ungrouped aggregate query with `WHERE`; other correlations (`<`, `OR`, outer columns outside those conditions, inner `ON`, `WITH`); correlated subqueries without an aggregate or with `GROUP BY`, `HAVING`, `DISTINCT`, `ORDER BY` or `LIMIT`; multiple columns, possibly multiple rows, mixed temporal types and `opaque` operands |
| Date/time literals: `DATE '…'`, `TIMESTAMP[(p)] '…'`, `TIMESTAMPTZ '…'`, `TIMESTAMP WITH[OUT] TIME ZONE '…'`, `'…'::type`, `CAST('…' AS type)`, typed `NULL` (`NULL::date`, `CAST(NULL AS int)`) | Other literal casts (`'5'::int`, `1.5::text`), other casts of a date/time column to another type, qualified type names (`pg_catalog.date`), `now()`, `CURRENT_DATE`/`CURRENT_TIMESTAMP`, `time`/`timetz` |
| A date/time value `+` or `-` a constant interval (`INTERVAL '7 days'`, `'7 days'::interval`, `make_interval(...)`), `date_trunc(unit, source[, zone])`, `date_bin(stride, source, origin)`, `EXTRACT(field FROM source)` and casts from one date/time type to another, over constants and columns. `timestamp - timestamp` compared with an interval | [Some of these](#dates--times) in a time zone with recurring daylight saving time, `INTERVAL` columns and results, `date - date`, `date + 1`, `date_part`, ISO 8601 intervals |
| Numeric literals: `1.5`, `.5`, `5.`, `1e3`, `1_000.5`, integers beyond `bigint`, `'…'::numeric[(p[,s])]`, `CAST('…' AS numeric)`, `NUMERIC '…'`/`DECIMAL '…'`/`DEC '…'`, `int` ↔ `numeric` literal casts (`5::numeric`, `1.5::int`), typed `NULL` (`NULL::numeric(10,2)`) | Casts between `numeric` and `bool` or date/time types |
| Casts of columns and expressions among integer types and `numeric[(p[,s])]` (`quantity::numeric`, `COUNT(*)::numeric`, `price::int`, `(price + fee)::numeric(10,2)`, `SUM(price::int)`), and `bool` to `bool`. [Cast errors](#exact-numerics-numeric) are not checked. | Casts of columns and expressions to or from `text`, casts between `bool` and a number, `varchar(n)` |
| `elem <@ range` and `range @> elem` over a constant `daterange`/`tsrange`/`tstzrange` | Range-typed columns, range bounds that reference columns, range-to-range operators, `numrange` |
| **[PrestoDB 0.300](#prestodb)** · `[session]` `dialect = "presto"` with `catalog` and `schema` | Other catalogs, PostgreSQL session settings, unmodeled casts and coercions |
| Single `SELECT`, ordinary CTEs, projections, `DISTINCT`, `WHERE`, inner and left joins with `ON`, `GROUP BY`, `COUNT`, `MIN`, `MAX`, `ORDER BY` with optional integer `LIMIT`. NULLs sort last by default in both directions. | Unordered limits, parameterized limits, `OFFSET`, `USING`, materialized CTEs, column alias lists, subqueries in `FROM` or predicates, `HAVING`, `SUM`, `AVG`, arithmetic and division checks |
| Case-insensitive names, double quotes, one to three table name parts, `?` application parameters, booleans, BIGINT, text equality, finite DECIMAL up to precision 38, exact casts and three-valued predicates | `$1`, `::`, temporal and range types, patterns, exponent notation, decimal rounding, nonfinite values and symbolic decimals without a fixed precision and scale |
<!-- sql:end -->

### Subquery predicates

Name resolution checks the inner query before the outer query. As in a default PostgreSQL build, SQL identifiers are limited to 63 bytes, including quoted aliases. Truncation preserves complete UTF-8 characters. Quote columns named after reserved words or qualify them with the table name. For example, use `t.current_role` or `"current_role"` for a column that would otherwise refer to the session role.

`EXISTS` keeps each outer row once if any inner row qualifies, even if several rows match. Use a literal, a column or `*` in the select list. The subquery needs a `FROM` clause and can read a previously defined CTE. Hidden system columns such as `ctid` are unsupported. Qualify an outer CTE column of the same name explicitly.

`NOT IN` keeps a row only when every inner comparison is false. An empty subquery keeps even a NULL outer value. A NULL in the subquery prevents any outer row from passing. Use `NOT EXISTS` with an equality condition when an unknown comparison should count as a nonmatch.

In `WHERE amount > (SELECT AVG(amount) FROM payments)`, the subquery returns one value for the whole statement. An ungrouped aggregate or an ordered `LIMIT 1` guarantees at most one row. A tied first row can be any legal winner, shared by all outer rows. If the subquery returns no rows or a NULL value, the comparison is unknown and the filter discards the row even under `NOT`. sqlws rejects a subquery that could return multiple rows, even with a verification bound of one.

A scalar subquery can also supply a value in a `SELECT` item or inside a larger `WHERE` condition. It never adds or removes the rows that read it, and it is NULL when it returns no rows:

```sql
SELECT c.customer_id,
       (SELECT COUNT(*) FROM orders o WHERE o.customer_id = c.customer_id) AS orders,
       (SELECT MAX(o.quantity) FROM orders o WHERE o.customer_id = c.customer_id) AS largest
FROM customers c
```

A customer without orders keeps one row, with `orders = 0` and `largest = NULL`. `COUNT` returns zero over no rows, while `SUM`, `AVG`, `MIN` and `MAX` return NULL. A NULL key matches no inner row. A correlated subquery must select one aggregate expression, and its `WHERE` clause must relate the two queries through `inner column = outer column` conditions joined by `AND`. Other conditions may read only the inner query. In a query with `GROUP BY`, those outer columns must be group keys.

A `SELECT` without `FROM` returns one row, or none if its `WHERE` condition is not true. For example, `SELECT (SELECT COUNT(*) FROM orders) - (SELECT COUNT(*) FROM payments) AS gap` returns one row even when both tables are empty.

With `filtered = true`, ordinary conditions that read only the input table still filter the expected rows. A subquery can remove rows and break a preservation law. The existing restriction on reading the same input table twice also applies to subqueries. When a law adds several inputs, a condition inside the subquery or CTE that reads an input also filters that input's expected rows.

</details>

<details>
<summary>Dates, timestamps, time zones and ranges</summary>

### Dates & Times

`date`, `timestamp`, and `timestamptz` columns follow PostgreSQL 16 semantics, including `-infinity`/`infinity`, constant `daterange`/`tsrange`/`tstzrange` containment (`<@` and `@>`), bundled IANA time zones (release 2026f), and daylight-saving transitions:

```sql
-- @law unique(open_time)
-- @law not_null(open_time)
SELECT token, open_time, close_time, open, high, low, close
FROM analytics.int_binance_token_prices
WHERE token = 'BTC'
  AND open_time <@ tstzrange('2026-11-01+00', '2026-11-08+00')
```

With a `unique` axiom on `(token, open_time)` both laws pass. Without it, `unique(open_time)` fails with two `BTC` rows that both open at `2026-11-01 00:00:00+00`.

Configure session-dependent resolution in `[session]` inside `schema.toml`:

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
| `text_collation` | Unspecified | `"builtin_c_utf8"` | [Text comparisons, patterns, MIN, MAX and ordered limits](#text-ordering) |
| `search_path` | `["public"]` | List of concrete schema names; `[]` is allowed (requiring every base table reference to be schema-qualified); `"$user"`, empty strings, and NUL bytes are rejected (exit `2`) | Unqualified table lookups in `FROM`/`JOIN` (after in-scope CTEs) and the input tables of `-- @law preserves_sum`, `preserves_count`, `at_most_once` and `at_least_once`; never changes which schema a `[[tables]]` or `[[axioms]]` entry belongs to |

**Value domain.** Values use PostgreSQL's storage representation, so every input cell ranges over exactly the values PostgreSQL can store:

| Type | Stored as | Finite range | Special values |
| :--- | :--- | :--- | :--- |
| `date` | Days since 2000-01-01 | `4714-11-24 BC` to `5874897-12-31` | `-infinity`, `infinity` |
| `timestamp` | Microseconds since 2000-01-01 00:00:00, wall clock | `4714-11-24 00:00:00 BC` to `294276-12-31 23:59:59.999999` | `-infinity`, `infinity` |
| `timestamptz` | Microseconds since 2000-01-01 00:00:00 UTC, an instant | Same as `timestamp`, read in UTC | `-infinity`, `infinity` |

Calendar math is proleptic Gregorian, as in PostgreSQL. Column precision is not modelled: declare a `timestamp(3)` column as `timestamp`, and it ranges over every microsecond, which only widens the set of databases a proof covers.

**Sign convention and session scope.** Offsets with a leading sign use the ISO 8601 sign. PostgreSQL reads `SET TimeZone = '+05:30'` as a POSIX zone 5:30 *west* of UTC; write that session as `time_zone = "-05:30"`. Session-dependent literals and unqualified table names are resolved statically, so a proof holds for the configured session only.

**Named time zones.** Zone names resolve through the bundled IANA time zone database (release 2026f); the host's `zoneinfo` is never read, so a verdict does not depend on the machine. An unknown `time_zone` exits `2` when the schema loads. Daylight-saving changes follow PostgreSQL:

* A wall-clock time skipped by a spring-forward change or repeated by a fall-back change denotes the *later* of its two instants (`TIMESTAMPTZ '2026-03-08 02:30'` under `America/New_York` is `07:30+00`).
* A `date` or `timestamp` column compared with a `timestamptz` value is converted per row through the zone, as PostgreSQL does. `sqlws` lowers that to the exact set of wall-clock values whose instant satisfies the comparison, which around a spring-forward gap can be two windows: under `America/New_York`, `logged_at >= TIMESTAMPTZ '2026-03-08 07:00+00' AND logged_at < TIMESTAMPTZ '2026-03-08 07:30+00'` holds for `02:00 <= logged_at < 02:30` and for `03:00 <= logged_at < 03:30`.
* Past a zone's last scheduled change its rules repeat every 400 years, and before its first change its local mean time applies, as in PostgreSQL.

PostgreSQL uses its own copy of the time zone database. If your server uses a different release, check whether its rules agree with the bundled version for the zones and dates in your query.

**Literals and casts.** Every PostgreSQL date/time input form for the three types is accepted, with the result PostgreSQL 16 gives under the configured session: ISO 8601 (`2026-11-01`, `2026-11-01T10:00:00.5Z`, `20261101T100000`), a date with a zone and no time (`2026-11-01+00`), month names (`November 1, 2026`, `1-Nov-2026`), `date_order`-dependent numeric dates (`11/01/2026`), day of year (`2026.305`), Julian days (`J2461346`), `AM`/`PM`, `BC`/`AD`, `24:00:00`, numeric offsets (`-8`, `-08:00`, `+05:30:15`), `Z`/`UTC`/`GMT`, the abbreviations of PostgreSQL's `Default` set (`EST`, `PDT`, `CET`, and date-dependent ones such as `MSK`, which take the offset the zone used them with at that date), IANA zone names (`'2026-11-01 00:00 America/Sao_Paulo'`), POSIX zone specs (`'2026-11-01 00:00 UTC+05'`), and `epoch`, `infinity`, `-infinity`. Clock-dependent inputs (`now`, `today`, `tomorrow`, `yesterday`) exit `2`.

Write literals as typed literals (`DATE '…'`, `TIMESTAMP '…'`, `TIMESTAMP(3) '…'`, `TIMESTAMPTZ '…'`, `TIMESTAMP WITH TIME ZONE '…'`, `TIMESTAMP WITHOUT TIME ZONE '…'`) or as casts of string literals (`'…'::date`, `CAST('…' AS timestamptz)`). A literal can also be cast from one temporal type to another (`DATE '2026-11-01'::timestamp`), and a precision `p` rounds the literal as PostgreSQL does. Casting a column to its own type is a no-op. A column can be cast to another date/time type (`placed_at::date`), within the [limits below](#dates--times). Any other cast of a column exits `2`.

**Typed `NULL`.** `NULL::type` and `CAST(NULL AS type)` keep their type, as in PostgreSQL, for `int` (`smallint`, `integer`, `bigint`, `int2`/`int4`/`int8`), `bool`, `text`, `varchar[(n)]`, `numeric[(p[,s])]` (also `decimal`, `dec`), `date`, `timestamp[(p)]`, and `timestamptz`. `SELECT NULL::date AS d` projects a nullable `date` column, `NULL::date = '2026-11-01'` reads the string as a `date`, and a typed `NULL` range bound is unbounded while still requiring a type the range accepts. Casts of a typed `NULL` follow PostgreSQL's explicit casts (`NULL::text::date` is a `date`); a pair PostgreSQL cannot cast, such as `NULL::int::date`, exits `2` with `cannot cast type INT to DATE`. `int` to `bool` exits `2` as well because PostgreSQL casts only a 4-byte integer to `boolean`, and `sqlws` `int` does not track width. Other types (`real`, `char`, `json`, ...) are rejected.

**Comparisons and coercion.** Both operands of a comparison must have the same type (except `int` with `numeric`, see [Exact Numerics](#exact-numerics-numeric)), with PostgreSQL's literal resolution on top:

* An untyped string literal takes the type of the temporal operand it is compared with, so `seen_at >= '2026-11-01'` reads the literal as `timestamptz`.
* A literal of another temporal type compared with a column follows PostgreSQL's implicit casts `date` → `timestamp` → `timestamptz` through the session `time_zone`. `sqlws` folds the conversion into the literal, or rewrites the comparison when PostgreSQL would convert the column (`date_col < TIMESTAMP '2026-11-01 12:00'` becomes `date_col <= DATE '2026-11-01'`).
* Two columns of different types, such as a `timestamp` and a `timestamptz`, are a type error.

**`BETWEEN` and ranges.** `x [NOT] BETWEEN a AND b` lowers to `x >= a AND x <= b`, wrapped in `NOT` when negated. `elem <@ range` and `range @> elem` lower to comparisons when the range is a constant: a `daterange`/`tsrange`/`tstzrange(lo, hi[, '[)' | '[]' | '(]' | '()'])` call or a range literal with an explicit cast (`'[2026-11-01,2026-11-08)'::tstzrange`, `'empty'::daterange`):

```text
open_time <@ tstzrange('2026-11-01+00', '2026-11-08+00')
  →  open_time >= TIMESTAMPTZ '2026-11-01 00:00:00+00' AND open_time < TIMESTAMPTZ '2026-11-08 00:00:00+00'
```

A `NULL` or omitted bound is unbounded on that side, an empty range matches no row, and a `NULL` element never matches. A lower bound above the upper bound exits `2`, because PostgreSQL raises an error for it. Range bounds that reference columns are rejected.

**Intervals and time buckets.** Write an interval as a constant: `INTERVAL '7 days'`, `INTERVAL '90' MINUTE`, `'7 days'::interval` or `make_interval(hours => 1)`. You can add it to a `date`, `timestamp` or `timestamptz`, or subtract it. `date_trunc(unit, source[, zone])` and `date_bin(stride, source, origin)` round a date/time value down. The results are those of PostgreSQL 16:

* A day is a calendar day in the session `time_zone`. It can last 23 or 25 hours, so `INTERVAL '1 day'` and `INTERVAL '24 hours'` can move a `timestamptz` by different amounts.
* Adding months stops at the end of a shorter month: `DATE '2026-01-31' + INTERVAL '1 month'` is `2026-02-28 00:00:00`.
* `date_trunc` reads a `timestamptz` in `zone`, or in the session `time_zone` without one. It turns a `date` into a `timestamptz`.
* `infinity` and `-infinity` stay the same, and `NULL` gives `NULL`.

`EXTRACT(field FROM source)` gives a `numeric`. The field can be `epoch`, `year`, `quarter`, `month`, `day`, `dow`, `isodow`, `doy`, `hour`, `minute`, `second`, `milliseconds` or `microseconds`. For an infinite value, `epoch` and `year` are infinite and every other field is `NULL`.

You can use these over a column as output, beside another column, in a join condition, in `GROUP BY` and `HAVING`, and in an aggregate argument:

```sql
SELECT date_trunc('day', placed_at) AS day, COUNT(*) AS orders FROM orders
GROUP BY date_trunc('day', placed_at)
```

When you compare a shifted, truncated or converted column with a constant, `sqlws` finds the column values that satisfy the comparison:

```text
date_trunc('day', placed_at) = TIMESTAMPTZ '2026-11-08 00:00+00'
  →  placed_at >= TIMESTAMPTZ '2026-11-08 00:00:00+00' AND placed_at < TIMESTAMPTZ '2026-11-09 00:00:00+00'
```

You can compare the difference of two timestamps with an interval, as in `paid_at - placed_at < INTERVAL '1 day'`. As in PostgreSQL, a day counts as 24 hours there and a month as 30 days.

These limits apply:

* **Recurring daylight saving time.** Some zones, such as `America/New_York`, still change their clocks every year. There, over a `timestamptz` column, a shift or cut of a day or longer and a cast to `date` or `timestamp` work only in a comparison with a constant. So do a cast of a `date` or `timestamp` column to `timestamptz` and `date_trunc` over a `date` column. `EXTRACT` of an hour or a longer field exits `2`. `UTC` and zones that no longer change their clocks, such as `America/Sao_Paulo`, do not have this limit.
* **Results out of range.** PostgreSQL raises an error for a row whose result it cannot store. `sqlws` does not check for that error. Laws skip databases where a computed value falls outside PostgreSQL's range, and can also skip times within a day of its ends (4714 BC and AD 294276). In a comparison with a constant, such a result counts as later or earlier than every finite value.
* **Differences of infinite timestamps.** PostgreSQL 16 raises an error for them. `sqlws` keeps those rows, so a counterexample can hold `infinity` or `-infinity`.

**Counterexample rendering.** Cells print in PostgreSQL's ISO output style: `2026-11-01` (`date`), `2026-11-01 08:00:00` (`timestamp`), `2026-11-01 00:00:00.5+00` (`timestamptz`, always in UTC whatever the session `time_zone`), `0001-12-31 BC`, `infinity`, `-infinity`. JSON output tags each cell with its type: `{"Date": "2026-11-01"}`, `{"Timestamp": "2026-11-01 08:00:00"}`, `{"TimestampTz": "2026-11-01 00:00:00+00"}`, and `{"Numeric": "12.5"}` for `numeric`.

**Not supported.** `INTERVAL` columns and results, such as `paid_at - placed_at AS wait`, the difference of two dates, a `date` plus an integer (`event_day + 1`), `date_part`, `EXTRACT` of weeks, decades and longer units, ISO 8601 intervals (`'P1D'`), interval field ranges (`DAY TO HOUR`) and precision, `now()`, `CURRENT_DATE`/`CURRENT_TIMESTAMP` and other clock-dependent input, `time`/`timetz`, range-typed columns and range-to-range operators, POSIX zone specs with explicit transition rules (`EST5EDT,M3.2.0,M11.1.0`) or a daylight-saving offset beyond 24:59:59, 3-part catalog-qualified names (`database.schema.table`), qualified functions/types (`pg_catalog.sum`), `$user` in `[session].search_path`, and `timestamp(p)` column precision.

</details>

<details>
<summary>Exact numerics, scale, NaN and infinities</summary>

### Exact Numerics (`numeric`)

`numeric` columns follow PostgreSQL 16 semantics (`numeric`, `numeric(p)`, or `numeric(p,s)` in `schema.toml`; `DECIMAL` and `DEC` are SQL aliases). Money and quantity columns support comparisons, `+`, `-`, `*`, `SUM`, and `preserves_sum`, including PostgreSQL's `NaN`, `Infinity`, and `-Infinity` rules.

| Type | Finite values | Special values |
| :--- | :--- | :--- |
| `numeric(p,s)` | `u * 10^-s` for an integer `u` of at most `p` digits; `p` is `1..=1000`, `s` is `-1000..=1000` | `NaN` |
| `numeric(p)` | Same as `numeric(p,0)` | `NaN` |
| `numeric` | Up to 131072 digits before the decimal point and 16383 after | `NaN`, `Infinity`, `-Infinity` |

**Ordering and scale.** Scale may be negative or exceed precision: `numeric(2,-3)` holds `12000`, and `numeric(3,5)` holds `0.0012`. Equality and ordering compare values (`1.0 = 1.00`). `NaN = NaN` is true and `NaN` sorts above `Infinity` (so `NaN > 100000`); `GROUP BY`, `DISTINCT`, `unique`, and join keys use the same equality.

**Literals and casts.**

* Numeric constants `1.5`, `.5`, `5.`, `1e3`, `1.5E-3`, and `1_000.5` are `numeric`, as are integer constants outside the `bigint` range (`99999999999999999999`). Underscores also work in integer constants (`1_000`).
* String input through `'…'::numeric[(p[,s])]`, `CAST('…' AS numeric(10,2))`, `NUMERIC '…'`, `DECIMAL '…'`, and `DEC '…'` follows PostgreSQL's `numeric_in`: surrounding whitespace, a sign, underscores between digits, an exponent, `0x`/`0o`/`0b` prefixes (`'0x1F'::numeric` is `31`), and `'NaN'`, `'Infinity'`, `'-Infinity'`, or `'inf'` (case-insensitive). Invalid input exits `2` with PostgreSQL's message, such as `invalid input syntax for type numeric: "abc"`.
* A typmod rounds half away from zero to `s` fractional digits, then checks precision: `'1.005'::numeric(10,2)` is `1.01`, `'12500'::numeric(2,-3)` is `13000`, and `'123.45'::numeric(4,2)` or `'Infinity'::numeric(5,0)` exits `2` with `numeric field overflow`.
* `int` to `numeric` is exact (`5::numeric`). `numeric` to `smallint`, `int`, or `bigint` rounds half away from zero (`2.5::int` is `3`, `(-2.5)::int` is `-3`). A literal exits `2` on `NaN`, infinities, and out-of-range values. Casts between `numeric` and `bool` or date/time types exit `2` (`cannot cast type NUMERIC to BOOL`).
* Columns and expressions follow the same rules: `quantity::numeric`, `COUNT(*)::numeric`, `COALESCE(SUM(quantity), 0)::int`, `price::int` and `(price + fee)::numeric(10,2)`. `NULL` stays `NULL`, and `NaN` stays `NaN` in `numeric(p,s)`. A cast from one integer type to another changes nothing, because sqlws has one integer type.
* `NULL::numeric[(p[,s])]` and `CAST(NULL AS numeric)` are typed `NULL`s.

**Cast errors.** PostgreSQL raises an error when it casts `NaN` or an infinity to an integer, casts an infinity to `numeric(p,s)`, or rounds a value that then needs more than `p - s` integer digits. A query that raises an error returns no rows, so sqlws checks laws only on the results a query returns:

* A PASS covers every database, within the bound, on which the query returns a result. It does not say that the casts succeed. sqlws does not check cast errors, just as it does not check integer overflow.
* A FAIL shows a database on which no rounding cast raises one of these errors on a row that reaches it, including rows that `LIMIT` then removes. PostgreSQL can test the conditions of a query in another order, so it can still raise an error on a row that a different condition would remove.
* If the check finds only databases on which a cast raises an error, it is inconclusive and exits `2`. Filter out those rows, as the [`finite`](#finite) example does, or add a `finite` axiom.
* `int` has no range in the model, so a value too large for `smallint`, `int` or `bigint` is not reported.

**Typing and coercion.**

* `+`, `-`, and unary `-` on `numeric` yield `numeric`. `NaN` absorbs every operand, `Infinity + -Infinity` is `NaN`, and an infinity absorbs finite values.
* `*` on two `int` operands yields `int`. With a `numeric` operand it yields `numeric` without a precision or scale, so `amount * 2` does not match `returns(total numeric(10,2))`, but `(amount * 2)::numeric(10,2)` does. `NaN` absorbs every operand, an infinity times zero is `NaN`, and an infinity times any other value is an infinity with the sign of the product.
* A product keeps at most 16383 fractional digits and rounds half away from zero. Products of `int` and `numeric(p,s)` columns stay within that limit unless you chain many of them. A product can round when one operand is an unconstrained `numeric` column and the other is not an `int`. If rounding could change the verdict, the check exits `2`. Declare `numeric(p,s)` in `schema.toml` to avoid this.
* An `int` operand combined with a `numeric` one is promoted to `numeric` (`order_id + amount`, `order_id * amount` and `quantity >= order_id` are valid).
* An untyped string literal compared with, added to, subtracted from, or multiplied by a `numeric` operand is read as `numeric`: `amount > '1.5'`, and `1.5 + '2.5'` is `4.0`.
* `SUM(numeric)` is `numeric` and evaluates to `NULL` over zero non-`NULL` rows, even when the column is `nullable = false`.
* `AVG(col)` returns a nullable `numeric`. NULL inputs are skipped and duplicates contribute separately. For integer values 1, 0 and 0, PostgreSQL returns `0.33333333333333333333`. The checker models [PostgreSQL's decimal rounding](docs/adr/0015-average.md), including ties away from zero. Use `int`, `numeric(p)` or `numeric(p,s)` columns, or cast an expression to `numeric(p,s)`, as in `AVG((quantity * price)::numeric(12,2))`. Unconstrained numerics and computed numeric results with unknown scale are rejected because stored trailing zeros can change the average. In an inner `JOIN USING` between `numeric(p,s)` and unrestricted `numeric`, PostgreSQL takes the merged value from the unrestricted side. Qualify the fixed-scale column to average that side explicitly.

**Counterexample rendering.** Cells print in canonical form without trailing zeros: `12.5`, `-0.001`, `NaN`, `Infinity`, `-Infinity`. Display scale is not modelled. JSON output carries the exact text, `{"Numeric": "12.5"}`.

**Not supported.** `/`, `%`, `round`, `trunc`, `abs`, and other numeric functions; `real`, `double precision`, and `money`; display scale; casts to or from `text`; rounding casts of an application parameter without a fixed value; `numrange`; and foreign keys between `int` and `numeric` columns (leaving such an axiom out of `schema.toml` only widens the set of databases a proof covers).

</details>

<details>
<summary>Opaque columns such as UUIDs, JSON and arrays</summary>

### Opaque Columns (`opaque`)

`opaque` represents PostgreSQL types `sqlws` does not model (or `text`/`varchar` columns with nondeterministic collations): `uuid`, `json`, `jsonb`, `inet`, `char(n)`, `citext`, `interval`, `time`, arrays, and enums. `introspect.sql` writes these as `type = "opaque"` with a `# uuid` comment naming the original type while keeping deterministic `text`/`varchar` columns as `text`.

| Supported | Rejected (Exit 2) |
| :--- | :--- |
| `=` and `<>` between `opaque` columns, `IS [NOT] NULL`, comparison with `NULL` | Comparing an `opaque` column with a string literal: `id = '…'`, `'…' <> id`, `id BETWEEN '…' AND '…'` |
| Join keys, `GROUP BY`, `DISTINCT`, `COUNT(col)` | `<`, `<=`, `>`, `>=`, `+`, `-`, `SUM`, `preserves_sum` |
| `unique`, `not_null`, and `foreign_key` axioms; a foreign key joins two `opaque` columns; row-count and `opaque`-keyed `by` forms of `preserves_count`, `at_most_once`, and `at_least_once` (and `opaque`-keyed `by` on `preserves_sum`) | Comparing with a column of another type (`text` included); casts such as `id::text`, `NULL::opaque`, or `'…'::uuid` |

`same_as`, `deterministic()`, `on_empty` and `safe_division()` require `opaque_nulls = "scalar"` under `[session]` for `IS NULL` or `IS NOT NULL` on an opaque value. Regenerate the schema with `introspect.sql` to check the selected columns. The script writes the setting only when every opaque column has scalar NULL tests. An array has scalar NULL tests even if its elements are rows. For a composite such as `ROW(1, NULL)`, both tests are false. Leave the setting out for composites and domains over composites.

String literals are rejected on `opaque` columns because PostgreSQL parses literals through the column's input function, where multiple spellings denote one value (uppercase and lowercase `uuid`, `jsonb` key order, `inet` `'10.0.0.1'` vs `'10.0.0.1/32'`, `citext` case). Treating a `uuid` as `text` would make `id = 'a0eebc99-...' AND id = 'A0EEBC99-...'` look impossible and yield a false proof. Opaque counterexample cells render as distinct labels `v0`, `v1`, ... (JSON: `{"Opaque": "v0"}`).

</details>

## How verification works

For each law, `sqlws` asks Z3 whether any input satisfying your schema can break it. The search starts with zero or one row per table, then increases the limit one row at a time. It includes duplicates and `NULL` wherever the schema allows them.

- **FAIL** shows a counterexample at the first failing bound. Z3 can choose any example at that bound, so the total number of rows and the values may vary.
- **PASS** rules out counterexamples up to the stated bound, under the declared assumptions and supported SQL semantics. It says nothing about rules you didn't write.

<details>
<summary>Which tables and values does a proof cover?</summary>

### Guarantees and boundaries

A check needs the tables read by the query and the law, plus any tables their constraints require. For example, a foreign key from `payments` to `orders` requires checking the parent orders when checking payments. An order can exist without payments, so an orders-only check can leave the payments table empty.

`int` uses mathematical integers without machine overflow. A check does not report [cast errors](#exact-numerics-numeric). `text` and `opaque` support equality. [Text ordering](#text-ordering) requires a known collation. Check that your PostgreSQL type supports the operations you use. For example, PostgreSQL has no equality operator for `json`.

For dates, timestamps and exact numerics, `sqlws` models PostgreSQL 16 values. Session-dependent results use the settings in your schema. The model ignores timestamp column precision and numeric display scale.

For [ordered limits](docs/adr/0012-ordered-limit.md) and [cutoffs per group](docs/adr/draft-per-group-limit.md), the verifier checks every permitted choice among tied rows at the cutoff. PostgreSQL can return a different tied row when you replay a counterexample. Add a unique final sort key to make the result deterministic.

Before solving `deterministic()` or `same_as`, sqlws checks how many rows can reach each cutoff, including those in CTEs, `FROM` subqueries, scalar subqueries and references. A scan can supply up to the bound. Grouping can produce at most one group per input row. Joining two scans can produce up to four rows at bound 2, enough to exercise `LIMIT 3`. These are upper bounds. Filters, duplicate values, join conditions and schema constraints may leave fewer matching rows.

The suggested bound is the smallest one that gives every relevant cutoff room to exclude a row. `LIMIT 0` always returns an empty result. A limit that could never drop a row also needs no increase. For example, a global aggregate returns one row even on empty input, and an outer `LIMIT 5` can never trim the result of an inner `LIMIT 2`. The inner cutoff still needs coverage. A cutoff per group can keep every row, so it never lowers the count that reaches an outer limit.

### Text ordering

The schema script writes `text_collation = "builtin_c_utf8"` under `[session]` when the database uses PostgreSQL's builtin C.UTF-8 locale and UTF8 encoding, and every modeled text column uses the database default collation. Under this setting, comparisons, `BETWEEN`, `MIN`, `MAX` and ordered limits use [Unicode code point order](docs/adr/0013-text-order.md). For example, `'Z' < 'a'` and `'a' < 'aa'`.

Leave the setting out for other locales, including libc locales with similar names. sqlws then rejects text inequalities, text `MIN` and `MAX`, and text keys that select rows for a limit. Sorting a text column directly with `ORDER BY` and no limit does not affect the laws. Explicit `COLLATE` clauses remain unsupported.

The schema script writes `varchar(n)` as unrestricted `text`. A proof covers all legal lengths. A counterexample may use longer values, so check them against the widths in the generated schema notes.

### Text patterns

With `text_collation = "builtin_c_utf8"`, use `LIKE` for a case-sensitive literal pattern or `ILIKE` for an ASCII pattern matched without regard to case. The input can contain Unicode in both cases. The pattern covers the whole string. A percent sign matches any number of characters, an underscore matches one, and a backslash quotes the next character. Both `LIKE` and `NOT LIKE` yield UNKNOWN for a NULL input.

For example, `name ILIKE 'k%'` matches names starting with `k`, `K` or `K`. These spellings remain distinct under `GROUP BY` and `DISTINCT`. See [text patterns](docs/adr/0014-text-patterns.md) for details on overlapping matches and resource limits.

</details>

<details>
<summary>Rust crates, Z3 encoding and tests against DuckDB</summary>

```mermaid
flowchart LR
    S["schema.toml<br/>Tables + Axioms"] --> F["Frontend<br/>sqlparser + TOML"]
    Q["query.sql<br/>-- @law + SELECT"] --> F
    F --> IR["Relational IR<br/>Typed & Validated"]
    IR --> Z3["Z3 Solver<br/>k = 1..N rows/table"]
    Z3 -->|"UNSAT up to N"| P["PASS (exit 0)<br/>Proven up to N rows/table"]
    Z3 -->|"SAT at bound k"| C["FAIL (exit 1)<br/>Counterexample tables"]
```

### Workspace architecture

The nine workspace crates form a one-way dependency graph.

| Crate | Role | External Boundary |
| :--- | :--- | :--- |
| `crates/ir` | Pure domain types (`Catalog`, `RelationalExpression`, `ScalarExpression`, `Claim`, `Probe`, `ClaimResult`, `Counterexample`) and type/nullability validation. | Zero parser or solver dependencies. |
| `crates/laws` | Each law as violation queries (probes) and as a plain check over rows; the registry the frontend binds through. | Depends on `ir` only. |
| `crates/frontend` | Parses `schema.toml`, `-- @law` directives, and PostgreSQL SQL; binds laws and axioms through `laws`; lowers them into validated `ir` plans and claims. | Owns `sqlparser` and `toml`. |
| `crates/solver` | Encodes `ir` plans and claims into Z3 constraints and extracts concrete counterexamples and witness rows. | Owns `z3`. |
| `crates/macros` | Generates typed input keys for `schema!`. | Reads the schema through the frontend. The generated code uses the caller's name for `sqlws-rs`. |
| `crates/sqlws-rs` | The Rust API for annotated SQL, application queries and structured reports. | Connects the frontend to the solver. ORM adapters and `schema!` are opt-in features. |
| `crates/node` | Native Node-API binding for the `@sqlws/node` npm package. | Depends on `sqlws-rs`. Owns napi-rs and generates the native TypeScript declarations. |
| `crates/cli` | The `sqlws` executable, with the command-line interface and JSON protocol. | Depends on `sqlws-rs`. Owns `clap`, `comfy-table` and `miette`. |
| `crates/lsp` | Standalone language server (`sqlws-lsp` binary) for directive highlighting, completion, hover, inlay hints, and check-on-save via `sqlws --format json`. | Depends on `frontend` and `ir` only; never links Z3 or the solver. |

All maps and sets across IR and solver are ordered (`BTreeMap`/`BTreeSet`) with stable Z3 symbol names (`t{i}_{table}__r{r}__present`, `t{i}_{table}__r{r}__c{j}_{col}__null`, `t{i}_{table}__r{r}__c{j}_{col}__val`), keeping SMT output deterministic across runs.

#### Iterative deepening loop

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

#### Symbolic encoding of SQL semantics

**Nullable values (`SymVal`).** Every scalar value is a pair `(is_null: Bool, val)`:

* `INT` maps to an unbounded Z3 `Int`. The arithmetic is linear unless a query multiplies two columns.
* `BOOL` maps to a Z3 `Bool`.
* `DATE`, `TIMESTAMP`, and `TIMESTAMPTZ` map to Z3 `Int`s counting days or microseconds since `2000-01-01`, constrained to PostgreSQL's finite range or `-infinity`/`infinity`.
* `NUMERIC` maps to a pair (`kind`, `finite`): `kind` is a Z3 `Int` in `0..=3` for `-Infinity`, finite, `Infinity`, and `NaN`, and `finite` is a Z3 `Real` fixed to `0` unless finite. `numeric(p,s)` constrains `finite` to `u * 10^-s` for a Z3 `Int` `u` of at most `p` digits (or `NaN`). Unconstrained `numeric` solves over the reals, retrying with scale `10^-16383` (and digit cap `< 10^131072`) if a model picks a non-terminating rational like `1/3`, keeping verdicts exact. A product that can exceed 16383 fractional digits carries a bounded rounding error. A proof must hold for every such error, and a counterexample uses only values that do not round. A rounding cast to scale `s` takes `floor(x * 10^s + 1/2)`, less one on a negative tie, and gives a non-NULL stand-in where PostgreSQL raises an error. Queries without numeric operands stay in pure integer arithmetic.
* `TEXT` maps to integer IDs in a [bounded domain](docs/adr/0013-text-order.md). IDs preserve equality and, when enabled, text ordering. Literal patterns also preserve the [LIKE and ILIKE match results](docs/adr/0014-text-patterns.md).
* `OPAQUE` maps to an unconstrained Z3 `Int` ID with no literals; distinct IDs decode to `v0`, `v1`, ....

**Tables and bag semantics.** Each base table allocates `k` slots `SymRow { present, cols }` with prefix-packing symmetry breaking (`present[i+1] => present[i]`). Two active slots can hold identical column values, preserving SQL multiset (bag) semantics until an explicit `DISTINCT` runs.

**Three-valued (Kleene) logic.**

* `is_true(b) = ¬b.is_null ∧ b.val`, `is_false(b) = ¬b.is_null ∧ ¬b.val`.
* `AND` yields `FALSE` if either side is definitely false, `TRUE` if both are definitely true, and `UNKNOWN` otherwise (`OR` is its dual; `NOT` preserves `is_null` and negates `val`).
* Comparisons and arithmetic yield `NULL` when either operand is `NULL`. `IS NULL` and `IS NOT NULL` always return non-null booleans.
* `WHERE` and `ON` predicates use `is_true(pred)`, filtering out `UNKNOWN`.
* `GROUP BY`, `DISTINCT`, and `unique(..., nulls_distinct = false)` compare via `IS NOT DISTINCT FROM`: `(a.is_null ∧ b.is_null) ∨ (¬a.is_null ∧ ¬b.is_null ∧ a.val = b.val)`.

**Purely structural relational operators.** Operators transform input slot vectors into output slot vectors with updated `present` guards without asserting global side constraints:

| IR Operator | Output Slots | Encoding |
| :--- | :--- | :--- |
| `Scan` | `k` | Reuses base table slots, qualifying columns under the table alias when aliased or `schema.table` otherwise. |
| `Filter` | `n` | `present' = present ∧ is_true(pred)`. |
| `Project` | `n` | Same `present` flags; evaluates each projection expression per slot (no deduplication). |
| `Inner Join` | `n × m` | Cross product with `present = l.present ∧ r.present ∧ is_true(on)`. |
| `Left Join` | `n × (m + 1)` | For each left row: `m` match slots (`l.present ∧ r.present ∧ is_true(on)`) plus 1 fallback slot (`l.present ∧ ¬⋁ matches`) with right columns set to typed `NULL`s. |
| `Full Join` | `n × (m + 1) + m` | The `Left Join` slots, then 1 fallback slot per right row (`r.present ∧ ¬⋁ matches`) with left columns set to typed `NULL`s. |
| `Union All` | `n + m` | The left slots followed by the right slots, each with its own `present` flag, so every copy of a row stays. |
| `Distinct` | `n` | Slot `i` stays active iff `present_i ∧ ∀ j < i: ¬(present_j ∧ row_j ≡ row_i)` under `IS NOT DISTINCT FROM`. |
| `Aggregate` (grouped) | `n` | Slot `i` is a group representative active iff no earlier active slot `j < i` shares its group key (`IS NOT DISTINCT FROM`). Aggregates fold over the member mask for `rows[i..]`. |
| `Aggregate` (ungrouped) | `1` | Single row with `present = true`, even when all input slots are absent. |

Aggregates over member mask `m_i`: `COUNT(*)` is `Σ ite(m_i, 1, 0)`; `COUNT(c)` is `Σ ite(m_i ∧ ¬c_i.is_null, 1, 0)`; `SUM(c)` sets `is_null = ¬⋁(m_i ∧ ¬c_i.is_null)` so summing zero non-null rows yields `NULL` (with PostgreSQL `NaN`/infinity propagation on `numeric`).

`MIN` and `MAX` skip NULLs and return a value of the input type. They return NULL if no non-NULL member remains. `ALL` and `DISTINCT` give the same result. For numeric columns, `MAX` selects NaN if present, and `MIN` selects NaN only if every non-NULL input is NaN.

**Axioms and laws as probes.** Every axiom and law compiles to relational probe plans whose rows represent violations. Both `not_null` and `finite` select rows where `col IS NULL`. For `numeric` columns, `finite` also selects rows containing `NaN`, `Infinity` or `-Infinity`. `unique` groups and keeps `COUNT(*) > 1`, `foreign_key` keeps unmatched child keys, totals laws compare totals overall or via paired grouped `LEFT JOIN` probes for `by`, and `no_overlap` uses one grouped probe for duplicate ranges plus one self-join probe for distinct overlapping ranges. The solver asserts that no axiom probe row is present and at least one law probe row is present. The first present probe row is the counterexample witness.

#### DuckDB oracle testing

`crates/solver/tests/integration/fuzz_oracle.rs` runs a bidirectional `proptest` fuzzer against DuckDB (a test-only dependency never linked into `sqlws`). Every Z3 counterexample is replayed in DuckDB to confirm the violation reproduces, and every proven law is cross-checked against 25 sampled valid datasets within the bound. Because DuckDB has a narrower max timestamp (`294247-01-10 04:00:54.775806`) and lacks `DECIMAL` `NaN`/infinities, oracle runs use `sqlws_solver::verify_in_domain` while PostgreSQL 16 `NaN`/infinity behavior and `finite` are tested against expectations recorded directly from PostgreSQL 16 and the concrete row checker. For inspecting generated constraints in Rust tests, `sqlws_solver::dump_smt2` emits deterministic SMT-LIB2 assertions.

</details>

## Development

See [Contributing](https://github.com/iankressin/sqlws/blob/main/CONTRIBUTING.md) and the [repository guidelines](https://github.com/iankressin/sqlws/blob/main/AGENTS.md) for setup. Run `just check` before submitting a change.

## License

Choose either the [Apache License 2.0](https://github.com/iankressin/sqlws/blob/main/LICENSE-APACHE) or the [MIT License](https://github.com/iankressin/sqlws/blob/main/LICENSE-MIT).
