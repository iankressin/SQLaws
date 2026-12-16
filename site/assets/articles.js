window.SQLWS_ARTICLES = [
  {
    slug: "what-is-sqlws",
    title: "What sqlws does, in five minutes",
    summary: "Write a rule about your query, and sqlws proves it or shows tables that break it.",
    tags: ["Basics"],
    tldr: [
      "You write a rule about your query as a SQL comment.",
      "sqlws checks it against every small database your schema allows.",
      "You get a proof up to N rows per table, or tables that break the rule.",
    ],
    body: [
      { type: "p", text: "Many SQL bugs hide in data you did not think to test. An order with two payments. A table with no rows. A NULL where you expected a number." },
      { type: "p", text: "sqlws looks for that data for you. It reads your query and your schema. It needs no database server. It needs no test data." },
      { type: "h2", text: "Four words to know" },
      {
        type: "table",
        head: ["Word", "Meaning"],
        rows: [
          ["Law", "A rule your query's output must follow. Example: no two rows share an `order_id`."],
          ["Axiom", "A rule your database already enforces. Example: `order_id` is unique in `orders`."],
          ["Counterexample", "Small input tables that break a law, plus what the query returns for them."],
          ["Bound", "The most rows per table that sqlws considers. The default is 3."],
        ],
      },
      { type: "h2", text: "What you give it" },
      { type: "p", text: "You give sqlws two kinds of file:" },
      {
        type: "list",
        items: [
          "`schema.toml` lists your tables, their column types and your axioms.",
          "A `.sql` file holds one `SELECT`. Laws go on top, as `-- @law` comments.",
        ],
      },
      {
        type: "code",
        lang: "sql",
        caption: "order_revenue.sql",
        code: `-- @law preserves_sum(orders.amount -> total_amount)
SELECT o.order_id, o.amount AS total_amount
FROM orders o
LEFT JOIN payments p ON o.order_id = p.order_id`,
      },
      { type: "p", text: "This law says the output keeps the total of `orders.amount`. Nothing is lost. Nothing is counted twice." },
      { type: "code", lang: "sh", code: "sqlws check --schema schema.toml order_revenue.sql" },
      { type: "h2", text: "What you get back" },
      { type: "p", text: "For each law, sqlws prints one of two results:" },
      {
        type: "list",
        items: [
          "**PASS**: no database with up to N rows per table breaks the law.",
          "**FAIL**: sqlws prints a counterexample. You see the input tables and the query output.",
        ],
      },
      { type: "p", text: "The law above fails. Two payments for one order repeat the order row, so the total changes. [The LEFT JOIN that counts money twice](#left-join-fanout) walks through the real output." },
      {
        type: "table",
        head: ["Exit code", "Meaning"],
        rows: [
          ["`0`", "Every law was proven up to the bound."],
          ["`1`", "At least one law broke. A counterexample is printed."],
          ["`2`", "Bad schema or directives, unsupported SQL, a file error or a solver error."],
        ],
      },
      { type: "h2", text: "How it finds a counterexample" },
      { type: "p", text: "sqlws never runs your query on real data. It turns the schema, the query and the law into one logic problem. The Z3 solver then searches for input tables that break the law." },
      {
        type: "list",
        ordered: true,
        items: [
          "The frontend reads `schema.toml` and parses the SQL as PostgreSQL.",
          "It builds a typed plan of the query.",
          "Z3 checks the plan against the law: up to 1 row per table, then 2, up to N.",
          "The result is PASS (exit 0) or FAIL with counterexample tables (exit 1).",
        ],
      },
      { type: "p", text: "Because it counts up, a counterexample uses as few rows per table as possible. [What proven up to N rows means](#proven-up-to-n) explains what a PASS covers." },
      { type: "h2", text: "The seven laws" },
      {
        type: "table",
        head: ["Law", "Plain meaning"],
        rows: [
          ["`unique(order_id)`", "No two output rows share these columns."],
          ["`not_null(total_amount)`", "This output column is never NULL."],
          ["`preserves_sum(orders.amount -> total_amount)`", "The output total equals the input table's total."],
          ["`preserves_count(orders)`", "The output has as many rows as the input table."],
          ["`at_most_once(orders)`", "The output has no more rows than the input table."],
          ["`at_least_once(orders)`", "The output has no fewer rows than the input table."],
          ["`no_overlap(start, end)`", "No two `[start, end)` ranges in the output overlap."],
        ],
      },
      { type: "h2", text: "What SQL it reads" },
      { type: "p", text: "sqlws parses SQL as PostgreSQL. It supports a defined subset:" },
      {
        type: "list",
        items: [
          "One `SELECT`, with `WITH` CTEs that are not recursive.",
          "`INNER JOIN` and `LEFT JOIN`, with `ON` or `USING`.",
          "`WHERE`, `DISTINCT`, and `GROUP BY` on plain columns.",
          "`COUNT(*)`, `COUNT(col)` and `SUM(col)`.",
          "Comparisons, `+`, `-`, `AND`, `OR`, `NOT`, `IS NULL` and `BETWEEN`.",
          "Column types `int`, `bool`, `text`, `numeric`, `date`, `timestamp`, `timestamptz` and `opaque`.",
        ],
      },
      { type: "p", text: "The README has the full list. SQL outside it exits with code 2, for example `ORDER BY`, `CASE` or `AVG`. The error points at the part of the query sqlws cannot read." },
      { type: "h2", text: "Where to go next" },
      {
        type: "list",
        items: [
          "[Your first law, step by step](#your-first-law): install sqlws and run a check.",
          "[Axioms](#axioms): tell sqlws what your database enforces.",
          "[SUM of nothing is NULL](#sum-of-nothing): an edge case sqlws catches.",
        ],
      },
    ],
  },
  {
    slug: "your-first-law",
    title: "Your first law, step by step",
    summary: "Install sqlws, add a law to a query, run the check and act on the result.",
    tags: ["Guides"],
    tldr: [
      "Install sqlws with cargo install sqlws.",
      "Describe your tables in schema.toml and put -- @law lines above your query.",
      "When a law fails, fix the query, or add an axiom your database really enforces.",
    ],
    body: [
      { type: "p", text: "This guide follows the example from the sqlws README. There are two tables: `orders` and `payments`. New words are explained in [What sqlws does](#what-is-sqlws)." },
      { type: "h2", text: "Step 1: install" },
      { type: "p", text: "sqlws needs Rust 1.93 or newer. Install it with Cargo:" },
      { type: "code", lang: "sh", code: "cargo install sqlws" },
      { type: "p", text: "You do not need to install Z3 on macOS, or on Linux with glibc 2.38 or newer. The build downloads a prebuilt copy." },
      { type: "note", tone: "tip", title: "Z3 download limits", text: "The Z3 download calls the GitHub API, which limits anonymous requests. If a fresh build hits that limit, set `READ_ONLY_GITHUB_TOKEN` and build again." },
      { type: "h2", text: "Step 2: describe your tables" },
      { type: "p", text: "Create `schema.toml`. List each table, its columns and their types." },
      {
        type: "code",
        lang: "toml",
        caption: "schema.toml",
        code: `[[tables]]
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

[[axioms]]
kind = "unique"
table = "payments"
columns = ["payment_id"]`,
      },
      {
        type: "list",
        items: [
          "`nullable = false` means the column never holds NULL. Columns are nullable by default.",
          "Each `[[axioms]]` entry is a rule the database enforces. Here, `order_id` is unique in `orders`.",
          "A primary key is `nullable = false` plus a `unique` axiom.",
        ],
      },
      { type: "p", text: "Already have a PostgreSQL database? A script can write this file for you. See [Axioms](#axioms)." },
      { type: "h2", text: "Step 3: add laws to a query" },
      { type: "p", text: "Save this as `order_revenue.sql`. Laws go at the top, one per `-- @law` line." },
      {
        type: "code",
        lang: "sql",
        caption: "order_revenue.sql",
        code: `-- @law unique(order_id)
-- @law preserves_sum(orders.amount -> total_amount)
SELECT o.order_id, o.amount AS total_amount
FROM orders o
LEFT JOIN payments p ON o.order_id = p.order_id`,
      },
      {
        type: "list",
        items: [
          "`unique(order_id)`: no two output rows share an `order_id`.",
          "`preserves_sum(orders.amount -> total_amount)`: the sum of `total_amount` equals the sum of `orders.amount`.",
        ],
      },
      { type: "note", title: "Directive rules", text: "Use `--` line comments, not `/* */`. Put them before the SQL statement. Every file needs at least one `-- @law`." },
      { type: "h2", text: "Step 4: run the check" },
      { type: "code", lang: "sh", code: "sqlws check --schema schema.toml order_revenue.sql" },
      { type: "p", text: "You can pass several query files at once. Flags and file paths can come in any order." },
      { type: "p", text: "Here, both laws fail. sqlws prints a counterexample for each one." },
      {
        type: "code",
        lang: "text",
        caption: "The first of the two failures",
        highlight: { "Query output": [1] },
        code: `==> order_revenue.sql (bound: 3)
FAIL  unique(order_id)  [counterexample found: 4 input rows]
  Violation: order_id = 0: 2 rows
  Input table: public.orders (2 rows)
  ┌──────────┬────────┐
  │ order_id ┆ amount │
  ╞══════════╪════════╡
  │ 0        ┆ 0      │
  ├╌╌╌╌╌╌╌╌╌╌┼╌╌╌╌╌╌╌╌┤
  │ 1        ┆ 0      │
  └──────────┴────────┘
  Input table: public.payments (2 rows)
  ┌────────────┬──────────┐
  │ payment_id ┆ order_id │
  ╞════════════╪══════════╡
  │ 0          ┆ 0        │
  ├╌╌╌╌╌╌╌╌╌╌╌╌┼╌╌╌╌╌╌╌╌╌╌┤
  │ 1          ┆ 0        │
  └────────────┴──────────┘
  Query output (3 rows)
  ┌──────────┬──────────────┐
  │ order_id ┆ total_amount │
  ╞══════════╪══════════════╡
  │ 0        ┆ 0            │
  ├╌╌╌╌╌╌╌╌╌╌┼╌╌╌╌╌╌╌╌╌╌╌╌╌╌┤
  │ 0        ┆ 0            │
  ├╌╌╌╌╌╌╌╌╌╌┼╌╌╌╌╌╌╌╌╌╌╌╌╌╌┤
  │ 1        ┆ 0            │
  └──────────┴──────────────┘`,
      },
      { type: "h2", text: "Step 5: read a failure" },
      { type: "p", text: "A failure report has the same parts every time:" },
      {
        type: "table",
        head: ["Part", "What it tells you"],
        rows: [
          ["`==> order_revenue.sql (bound: 3)`", "The file, and the most rows per table that were tried."],
          ["`FAIL` and the law", "Which law broke, and how many input rows the counterexample has."],
          ["`Violation:`", "The values that break the law."],
          ["`Input table:`", "The rows of one base table. Together they are the counterexample."],
          ["`Query output`", "What your query returns for those rows."],
        ],
      },
      { type: "p", text: "Table names print with their schema, such as `public.orders`. A table is in `public` unless you set its `schema`." },
      { type: "p", text: "[The LEFT JOIN that counts money twice](#left-join-fanout) walks through a real report for the same `SELECT`. The cause is simple. `payments.order_id` is not unique. One order can match two payments, so the join returns it twice." },
      { type: "h2", text: "Step 6: fix the query or add an axiom" },
      { type: "p", text: "Now ask one question. Can one order really have two payments?" },
      {
        type: "list",
        items: [
          "**Yes**: the query has a real bug. Remove the join that repeats rows. Do not add an axiom.",
          "**No, the database forbids it**: tell sqlws with an axiom.",
        ],
      },
      { type: "p", text: "Say the database enforces one payment per order. Add that to `schema.toml`:" },
      {
        type: "code",
        lang: "toml",
        code: `[[axioms]]
kind = "unique"
table = "payments"
columns = ["order_id"]`,
      },
      { type: "p", text: "Run the check again. Both laws now pass:" },
      {
        type: "code",
        lang: "text",
        caption: "Real output from the sqlws README",
        code: `==> order_revenue.sql (bound: 3)
PASS  unique(order_id)  [proven up to 3 rows/table]
PASS  preserves_sum(public.orders.amount -> total_amount)  [proven up to 3 rows/table]`,
      },
      { type: "p", text: "`proven up to 3 rows/table` means no database with 0 to 3 rows per table breaks the law. [What proven up to N rows means](#proven-up-to-n) covers the details." },
      { type: "note", tone: "warn", title: "Never add a false axiom", text: "An axiom your database does not enforce makes sqlws prove things that are false for your real data." },
      { type: "h2", text: "Step 7: run it in CI" },
      { type: "p", text: "The exit code tells a script what happened:" },
      {
        type: "list",
        items: [
          "`0`: every law was proven up to the bound.",
          "`1`: at least one law broke.",
          "`2`: bad input, unsupported SQL, or an error.",
        ],
      },
      { type: "p", text: "For tools, add `--format json`. It prints one JSON object with the results for every file." },
      { type: "code", lang: "sh", code: "sqlws check --schema schema.toml --format json order_revenue.sql" },
    ],
  },
  {
    slug: "left-join-fanout",
    title: "The LEFT JOIN that counts money twice",
    summary: "A LEFT JOIN can repeat rows, and every total over them grows.",
    tags: ["SQL gotchas"],
    tldr: [
      "A LEFT JOIN returns one row per match, so an order with two payments appears twice.",
      "Any total over those rows counts that order twice.",
      "A preserves_sum law catches this, and sqlws shows the exact tables.",
    ],
    body: [
      { type: "p", text: "This query looks safe. It lists each order and its amount. The join to `payments` seems harmless." },
      {
        type: "code",
        lang: "sql",
        caption: "order_revenue.sql",
        code: `-- @law preserves_sum(orders.amount -> total_amount)
SELECT o.order_id, o.amount AS total_amount
FROM orders o
LEFT JOIN payments p ON o.order_id = p.order_id`,
      },
      { type: "p", text: "Test data often has one payment per order. With that data, each order comes back once. The bug stays hidden." },
      { type: "h2", text: "What a LEFT JOIN really returns" },
      { type: "p", text: "A LEFT JOIN keeps every row of the left table. For each left row, it returns one row per matching right row:" },
      {
        type: "list",
        items: [
          "No match: one row, with NULL in the right table's columns.",
          "One match: one row.",
          "Two matches: two rows. The left row is repeated.",
        ],
      },
      { type: "p", text: "The last case is called **fanout**. One input row fans out into many output rows." },
      { type: "h2", text: "Ask sqlws" },
      { type: "p", text: "The law `preserves_sum(orders.amount -> total_amount)` says the total must not change. The sum of `total_amount` must equal the sum of `orders.amount`." },
      { type: "code", lang: "sh", code: "sqlws check --schema schema.toml order_revenue.sql" },
      {
        type: "code",
        lang: "text",
        caption: "Real output from the sqlws README",
        highlight: { "Query output": [1] },
        code: `==> order_revenue.sql (bound: 3)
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
  └──────────┴──────────────┘`,
      },
      { type: "h2", text: "Reading the counterexample" },
      {
        type: "list",
        ordered: true,
        items: [
          "`orders` has two rows. Order `-1` has amount `-1`. Order `0` has amount `0`.",
          "`payments` has two rows. Both point at order `-1`.",
          "The LEFT JOIN matches order `-1` twice, so it returns that order twice.",
          "Order `0` has no payment. The LEFT JOIN keeps it once.",
          "The output total is `-1 + -1 + 0 = -2`. The input total is `-1`.",
        ],
      },
      { type: "p", text: "The values look odd, but they are valid. The schema allows any integer, negative ones too. Z3 returns the first values it finds. It does not look for small or tidy ones." },
      { type: "p", text: "Bound 3 means up to 3 rows in each table. The 4 input rows are spread over two tables." },
      { type: "h2", text: "The same bug breaks unique" },
      { type: "p", text: "Order `-1` appears twice in the output. So `unique(order_id)` fails too. [Your first law](#your-first-law) checks both laws on this query, and both fail." },
      { type: "h2", text: "Fix 1: one payment per order" },
      { type: "p", text: "Maybe the database has a unique constraint on `payments.order_id`. Then this counterexample cannot happen. Tell sqlws with an axiom:" },
      {
        type: "code",
        lang: "toml",
        code: `[[axioms]]
kind = "unique"
table = "payments"
columns = ["order_id"]`,
      },
      { type: "p", text: "With this axiom, both laws pass:" },
      {
        type: "code",
        lang: "text",
        caption: "Real output from the sqlws README",
        code: `==> order_revenue.sql (bound: 3)
PASS  unique(order_id)  [proven up to 3 rows/table]
PASS  preserves_sum(public.orders.amount -> total_amount)  [proven up to 3 rows/table]`,
      },
      { type: "h2", text: "Fix 2: many payments per order" },
      { type: "p", text: "If an order can have many payments, the counterexample is a real bug. Do not add the axiom. Fix the query instead." },
      { type: "p", text: "This query reads no column from `payments`. The join adds nothing but repeated rows. Remove it:" },
      {
        type: "code",
        lang: "sql",
        code: `-- @law preserves_sum(orders.amount -> total_amount)
SELECT o.order_id, o.amount AS total_amount
FROM orders o`,
      },
      { type: "p", text: "Now each order appears exactly once, so the total cannot change." },
      { type: "note", tone: "warn", title: "GROUP BY does not fix the total", text: "Adding `GROUP BY o.order_id` makes `order_id` unique again. But `SUM(o.amount)` still adds the amount once per matching payment. Keep the `preserves_sum` law on that query and let sqlws check it." },
      { type: "h2", text: "When a LEFT JOIN is safe" },
      { type: "p", text: "A LEFT JOIN never drops a left row. It repeats a row only when the right side has several matches." },
      { type: "p", text: "So it keeps sums and counts when the join key is unique on the right side. A `unique` axiom on that key lets sqlws prove it. That is what Fix 1 did." },
      { type: "p", text: "An `INNER JOIN` has the opposite risk. It drops orders that have no match. A `preserves_sum` law catches that as well." },
    ],
  },
  {
    slug: "sum-of-nothing",
    title: "SUM of nothing is NULL",
    summary: "SUM over zero rows is NULL, COUNT is 0, and NULL comparisons drop rows in WHERE.",
    tags: ["SQL gotchas"],
    tldr: [
      "SUM over zero rows is NULL, even when the column is NOT NULL.",
      "COUNT over zero rows is 0.",
      "A comparison with NULL is UNKNOWN, and WHERE drops UNKNOWN rows.",
    ],
    body: [
      { type: "p", text: "Here is a small query. It adds up every order amount. The `amount` column is declared NOT NULL. So the total can never be NULL. Right?" },
      {
        type: "code",
        lang: "sql",
        caption: "empty_sum.sql",
        code: `-- @law not_null(total_amount)
SELECT SUM(o.amount) AS total_amount
FROM orders o`,
      },
      {
        type: "code",
        lang: "text",
        caption: "Real output from the sqlws README",
        code: `==> empty_sum.sql (bound: 3)
FAIL  not_null(total_amount)  [counterexample found: 0 input rows]
  Violation: total_amount is NULL
  Input table: public.orders (0 rows)
  Input table: public.payments (0 rows)
  Query output (1 row)
  ┌──────────────┐
  │ total_amount │
  ╞══════════════╡
  │ <NULL>       │
  └──────────────┘`,
      },
      { type: "h2", text: "Why the total is NULL" },
      { type: "p", text: "The counterexample has no rows at all. Both tables are empty." },
      { type: "p", text: "SQL defines `SUM` over zero rows as NULL, not 0. A query with an aggregate and no `GROUP BY` always returns one row. With no input rows, that row holds NULL." },
      { type: "p", text: "`NOT NULL` on the column does not help. It says each stored value is not NULL. It says nothing about a sum over no values." },
      { type: "p", text: "`SUM` skips NULL values. So it is also NULL when every value it sees is NULL." },
      { type: "h2", text: "COUNT is different" },
      {
        type: "table",
        head: ["Aggregate", "Over zero rows", "Can it be NULL?"],
        rows: [
          ["`COUNT(*)`", "`0`", "No"],
          ["`COUNT(col)`", "`0`", "No"],
          ["`SUM(col)`", "NULL", "Yes"],
        ],
      },
      { type: "p", text: "So this law holds, even on an empty table:" },
      {
        type: "code",
        lang: "sql",
        code: `-- @law not_null(order_count)
SELECT COUNT(*) AS order_count FROM orders`,
      },
      { type: "h2", text: "What to do about it" },
      {
        type: "list",
        items: [
          "Decide what an empty table should mean. If NULL is the honest answer, drop the `not_null` law.",
          "With `GROUP BY`, an empty table gives zero groups. Then no row holds that NULL.",
          "In PostgreSQL you might write `COALESCE(SUM(amount), 0)`. sqlws does not support `COALESCE` today. A query that uses it exits with code 2.",
        ],
      },
      { type: "h2", text: "NULL means unknown" },
      { type: "p", text: "SQL uses three truth values: TRUE, FALSE and UNKNOWN. A comparison with NULL gives UNKNOWN. This is called three-valued logic." },
      {
        type: "table",
        head: ["Expression", "Result"],
        rows: [
          ["`NULL = NULL`", "UNKNOWN"],
          ["`NULL <> 1`", "UNKNOWN"],
          ["`NULL + 1`", "NULL"],
          ["`NULL IS NULL`", "TRUE"],
          ["`NULL = 1 AND 1 = 2`", "FALSE"],
          ["`NULL = 1 OR 1 = 1`", "TRUE"],
        ],
      },
      { type: "p", text: "`AND` is FALSE when either side is FALSE. `OR` is TRUE when either side is TRUE. Otherwise an UNKNOWN side makes the result UNKNOWN." },
      { type: "p", text: "`WHERE` keeps a row only when its condition is TRUE. Rows that are FALSE or UNKNOWN are both dropped. A join's `ON` condition works the same way." },
      { type: "h2", text: "Rows that vanish in WHERE" },
      { type: "p", text: "Say `status` is nullable. You want every row except status 1:" },
      { type: "code", lang: "sql", code: "SELECT hash FROM transactions WHERE NOT (status = 1)" },
      { type: "p", text: "Rows with a NULL status vanish too. `NULL = 1` is UNKNOWN, and `NOT` of UNKNOWN is still UNKNOWN." },
      { type: "p", text: "To keep them, say so:" },
      { type: "code", lang: "sql", code: "SELECT hash FROM transactions WHERE status <> 1 OR status IS NULL" },
      { type: "h2", text: "NULLs from NOT NULL columns" },
      { type: "p", text: "A NULL can show up in a column declared NOT NULL. Two common ways:" },
      {
        type: "list",
        items: [
          "`SUM` over zero rows, as above.",
          "A `LEFT JOIN` with no match. The right table's columns are filled with NULL.",
        ],
      },
      {
        type: "code",
        lang: "sql",
        code: `-- @law not_null(name)
SELECT o.order_id, c.name
FROM orders o
LEFT JOIN customers c ON o.customer_id = c.customer_id`,
      },
      { type: "p", text: "Here `customers.name` is `nullable = false`. The law still fails. An order with no matching customer gets a NULL `name`." },
      { type: "h2", text: "NULL in GROUP BY, DISTINCT and unique" },
      { type: "p", text: "Grouping treats NULLs as equal. `GROUP BY` and `DISTINCT` put all NULLs in one group." },
      { type: "p", text: "The `unique` law does the same by default. Two NULL keys count as a collision. Write `unique(order_id, nulls_distinct = true)` to let NULLs repeat, like a plain PostgreSQL `UNIQUE`." },
      { type: "p", text: "sqlws models all of these rules. Every PASS already covers NULLs and empty tables. See [What proven up to N rows means](#proven-up-to-n)." },
    ],
  },
  {
    slug: "axioms",
    title: "Axioms: tell sqlws what your database promises",
    summary: "Axioms describe the rules your database enforces, so sqlws only considers data that can really exist.",
    tags: ["Guides"],
    tldr: [
      "An axiom is a rule your database already enforces, such as a unique key.",
      "Write only axioms the database really enforces. A false one makes proofs false.",
      "A PostgreSQL script, also packaged as an agent skill, writes them for you.",
    ],
    body: [
      { type: "h2", text: "Why axioms matter" },
      { type: "p", text: "sqlws checks a law against every database that fits `schema.toml`. Without axioms, that means any rows that match the column types and nullability." },
      { type: "p", text: "Real databases promise more. Keys are unique. Payments point at real orders. An axiom states one such promise. sqlws then skips every database that breaks it." },
      { type: "p", text: "Fewer possible databases means fewer counterexamples. That is how an axiom can turn a FAIL into a PASS. [Your first law](#your-first-law) shows this with a `unique` axiom." },
      { type: "h2", text: "The three common kinds" },
      {
        type: "table",
        head: ["Kind", "Required fields", "Meaning"],
        rows: [
          ["`unique`", "`table`, `columns`", "No two rows share these columns."],
          ["`not_null`", "`table`, `column`", "The column never holds NULL. Same as `nullable = false`."],
          ["`foreign_key`", "`child_table`, `child_column`, `parent_table`, `parent_column`", "Every non-NULL child value matches a parent value."],
        ],
      },
      {
        type: "code",
        lang: "toml",
        code: `[[axioms]]
kind = "unique"
table = "orders"
columns = ["order_id"]

[[axioms]]
kind = "foreign_key"
child_table = "payments"
child_column = "order_id"
parent_table = "orders"
parent_column = "order_id"`,
      },
      { type: "p", text: "A primary key is `nullable = false` on the column plus a `unique` axiom. Each axiom also takes an optional `schema` field. It defaults to `public`." },
      { type: "h3", text: "Two details that trip people up" },
      {
        type: "list",
        items: [
          "A `unique` axiom treats NULLs as equal by default. A plain PostgreSQL `UNIQUE` lets many NULLs coexist. Add `nulls_distinct = true` to match it.",
          "A `foreign_key` lets NULL child values through. It does not make the parent column unique. Add a `unique` axiom for that.",
        ],
      },
      { type: "h2", text: "Axioms over two tables" },
      { type: "p", text: "Five laws also work as axioms: `preserves_sum`, `preserves_count`, `at_most_once`, `at_least_once` and `no_overlap`. The first four describe how two stored tables relate." },
      {
        type: "code",
        lang: "toml",
        code: `[[axioms]]
kind = "preserves_count"
input_table = "transactions"
output_table = "block_stats"
output_column = "tx_count"`,
      },
      { type: "p", text: "This says the sum of `block_stats.tx_count` equals the number of rows in `transactions`. [Laws are queries for violations](#laws-are-queries) shows a law that passes because of it." },
      { type: "h2", text: "Never add a false axiom" },
      { type: "p", text: "An axiom removes databases from the search. If your real database can hold that data, sqlws stops looking at real cases. A PASS can then be wrong about your data." },
      { type: "p", text: "A missing axiom is safe. It only makes sqlws more cautious. The sqlws-schema skill puts the rule like this:" },
      { type: "quote", text: "The file must say what the database enforces and nothing more." },
      { type: "p", text: "So when a law fails, ask one question. Can this data exist in my database? If yes, the counterexample is a real bug. Fix the query." },
      { type: "note", tone: "tip", title: "Assuming something on purpose", text: "Sometimes you know a rule the database does not enforce. You can still add it as an axiom. Mark it as assumed with a TOML comment. Every proof now depends on that rule being true." },
      { type: "h2", text: "Let PostgreSQL write the file" },
      { type: "p", text: "Hand-written axioms are easy to get wrong. The `skills/sqlws-schema` folder holds a script that reads PostgreSQL's catalogs. It writes `schema.toml` with only what the database enforces." },
      {
        type: "code",
        lang: "sh",
        code: `psql "$DATABASE_URL" -X -f skills/sqlws-schema/introspect.sql -o schema.toml
psql "$DATABASE_URL" -X -v tables='orders,payments' -f skills/sqlws-schema/introspect.sql -o schema.toml`,
      },
      {
        type: "list",
        items: [
          "With no options, it lists every ordinary table on the connection's `search_path`.",
          "`-v tables='orders,payments'` lists exactly these tables.",
          "`-v schemas='app,billing'` lists every ordinary table in those schemas.",
        ],
      },
      { type: "p", text: "It only reads catalogs, inside a read-only transaction. It is tested on PostgreSQL 14, 16 and 18." },
      { type: "h3", text: "Read the Notes block" },
      { type: "p", text: "The file ends with a `# Notes` block. It lists each constraint the script left out, with the reason. Those are the places where sqlws may show a counterexample you believe is impossible." },
      { type: "p", text: "`CHECK` constraints have no sqlws axiom. Partial and expression indexes, multi-column foreign keys and `NOT VALID` constraints are left out too." },
      { type: "p", text: "Types sqlws does not model, such as `uuid` or `jsonb`, come out as `type = \"opaque\"`. Do not change them to `text`. The proof could then be false." },
      { type: "h2", text: "Or ask your agent" },
      { type: "p", text: "The same folder is an agent skill. Copy it into `.claude/skills/` in your project, or into `~/.claude/skills/`. Then ask your agent for a `schema.toml`." },
      {
        type: "list",
        items: [
          "It runs the script into a new file, never over your `schema.toml`.",
          "It keeps old axioms the database does not enforce out of the new file. It lists them and asks you about each one.",
          "It checks that sqlws loads the new file.",
          "It shows the diff and asks before it replaces your file.",
          "It explains the Notes block in plain words.",
        ],
      },
    ],
  },
  {
    slug: "proven-up-to-n",
    title: "What proven up to N rows means",
    summary: "What a PASS covers: every database with 0 to N rows per table, and nothing more.",
    tags: ["Under the hood"],
    tldr: [
      "Each table gets N row slots, and each slot is either present or absent.",
      "sqlws tries 1, 2, up to N rows per table, so failures use as few rows as possible.",
      "A PASS covers NULLs, duplicates and empty tables, but not bugs that need more rows.",
    ],
    body: [
      { type: "p", text: "A law that holds prints a line like this:" },
      { type: "code", lang: "text", caption: "Real output from the sqlws README", code: "PASS  unique(order_id)  [proven up to 3 rows/table]" },
      { type: "p", text: "The 3 is the **bound**. It is the most rows per table that sqlws considers. This page explains what the proof covers, and what it does not." },
      { type: "h2", text: "Row slots" },
      { type: "p", text: "sqlws does not fill tables with sample data. For bound k, it gives each table k row slots. Each slot has a `present` flag." },
      {
        type: "list",
        items: [
          "A present slot is a row of the table.",
          "An absent slot is ignored.",
          "Each cell holds a value, or NULL if the column allows it. Nothing is fixed in advance.",
        ],
      },
      { type: "p", text: "For bound 3, the solver sees `orders` like this. Each `?` is open until Z3 picks it." },
      {
        type: "table",
        head: ["Slot", "present", "order_id", "amount"],
        rows: [
          ["1", "?", "?", "?"],
          ["2", "?", "?", "?"],
          ["3", "?", "?", "?"],
        ],
      },
      { type: "p", text: "So k slots stand for every table with 0 to k rows. An empty table is just k absent slots." },
      { type: "p", text: "Two present slots may hold the same values. That is a duplicate row. SQL tables are bags, not sets, and sqlws keeps them that way until a `DISTINCT` runs." },
      { type: "p", text: "Present slots always come first. This saves Z3 from checking the same table with gaps in different places." },
      { type: "h2", text: "The search, step by step" },
      { type: "p", text: "sqlws turns the schema, the query and the law into one formula. The question is: does a database exist that fits the schema and axioms, and breaks the law? The cell values are unknowns. Z3 solves for them. It does not try them one by one." },
      {
        type: "list",
        ordered: true,
        items: [
          "Start with k = 1.",
          "Build a fresh formula with k slots per table.",
          "If Z3 finds a database, stop. That is the counterexample. Exit code 1.",
          "If Z3 proves there is none, add 1 to k and repeat.",
          "If k = N also finds nothing, the law passes. Exit code 0.",
        ],
      },
      { type: "p", text: "If Z3 cannot decide, sqlws reports a solver error and exits with code 2. Each law in a file is checked on its own." },
      { type: "h3", text: "Why count up from 1?" },
      { type: "p", text: "Bound N already covers every smaller table. Counting up adds no coverage. It does one thing: a counterexample comes at the smallest row count per table that can trigger it." },
      { type: "p", text: "Nothing else is shrunk. Within that bound, Z3 returns the first model it finds. It does not make numbers small or drop spare rows. That is why the [LEFT JOIN example](#left-join-fanout) has an extra order `0`." },
      { type: "h2", text: "What a PASS covers" },
      { type: "p", text: "A PASS rules out every valid database with 0 to N rows per base table. That includes:" },
      {
        type: "list",
        items: [
          "Empty tables.",
          "NULLs in nullable columns.",
          "Duplicate rows.",
          "Negative integers.",
          "Numeric `NaN`, `Infinity` and `-Infinity`. See [Numbers that are not numbers](#numbers-that-are-not-numbers).",
          "Infinite dates and timestamps.",
        ],
      },
      { type: "h2", text: "What a PASS does not cover" },
      {
        type: "list",
        items: [
          "Bugs that only show up with more than N rows in a table.",
          "64-bit integer overflow. An `int` is modelled as a math integer with no limit.",
          "Text order, collation or length. `text` models equality only.",
          "Other session settings. A proof holds for the `time_zone`, `date_order` and `search_path` in `[session]` only.",
          "Data your axioms rule out. A false axiom gives a false proof. See [Axioms](#axioms).",
        ],
      },
      { type: "h2", text: "Choosing the bound" },
      { type: "p", text: "The default bound is 3. You can set it in three places. The first one in this list wins:" },
      {
        type: "table",
        head: ["Where", "Example", "Applies to"],
        rows: [
          ["Command-line flag", "`--bound 5`", "This run"],
          ["Line in the query file", "`-- @bound 4`", "That file"],
          ["Key in `schema.toml`", "`max_bound = 5`", "Every file checked with that schema"],
          ["Default", "`3`", "Everything else"],
        ],
      },
      {
        type: "code",
        lang: "sql",
        code: `-- @bound 4
-- @law unique(order_id)
-- @law not_null(order_id)
SELECT o.order_id, o.amount AS total_amount
FROM orders o`,
      },
      { type: "p", text: "N must be at least 1. Put `max_bound` at the top of `schema.toml`. Under a table header, TOML reads it as part of that table." },
      { type: "p", text: "A bigger bound covers more data. It also makes bigger formulas, so checks take longer." },
      { type: "h2", text: "How the encoding is tested" },
      { type: "p", text: "A fuzzer compares the Z3 encoding with DuckDB, a real SQL engine. It runs in tests only. DuckDB is never part of the sqlws binary." },
      {
        type: "list",
        items: [
          "Every counterexample Z3 finds is replayed in DuckDB. The violation must show up there too.",
          "Every proven law is checked against 25 sampled valid datasets within the bound.",
        ],
      },
      { type: "p", text: "DuckDB has no numeric `NaN` or infinities. Those rules are tested against results recorded from PostgreSQL 16." },
    ],
  },
  {
    slug: "laws-are-queries",
    title: "Laws are queries for violations",
    summary: "Inside sqlws, every law and every axiom becomes a small query whose rows are the violations.",
    tags: ["Under the hood"],
    tldr: [
      "Each law becomes probes: small queries whose rows are violations.",
      "For a law, sqlws looks for a database where a probe returns a row.",
      "For an axiom, it only allows databases where every probe returns nothing.",
    ],
    body: [
      { type: "p", text: "A law states what must be true. sqlws turns it around. It asks what a violation would look like." },
      { type: "p", text: "The answer is a small query whose rows are the violations. sqlws calls it a **probe**. The design is written up in ADR 0009, Laws as violation queries." },
      { type: "h2", text: "Probes for each law" },
      {
        type: "table",
        head: ["Law", "What its probe keeps"],
        rows: [
          ["`not_null(col)`", "Rows where `col IS NULL`."],
          ["`unique(cols)`", "Groups of `cols` with `COUNT(*) > 1`."],
          ["`foreign_key`", "Child keys with no parent row."],
          ["`preserves_sum`, `preserves_count`, `at_most_once`, `at_least_once`", "One row holding both totals, kept when the comparison fails."],
          ["`no_overlap`", "Two probes: equal non-empty ranges, and different ranges that overlap."],
        ],
      },
      { type: "p", text: "With `by`, the four laws that compare totals use two probes each. One covers keys on the input side. The other covers keys found only in the output." },
      { type: "h3", text: "A probe, sketched in SQL" },
      { type: "p", text: "Take `unique(order_id)` on a query. Its probe asks roughly this:" },
      {
        type: "code",
        lang: "sql",
        caption: "A sketch only. sqlws builds probes as plans, not as SQL text.",
        code: `SELECT order_id, COUNT(*)
FROM (the query) AS q
GROUP BY order_id
HAVING COUNT(*) > 1`,
      },
      { type: "p", text: "If this can return a row, the law can break. `GROUP BY` puts NULLs in one group. So two NULL keys count as a collision, which is the law's default." },
      { type: "h2", text: "One probe, two uses" },
      { type: "p", text: "Laws and axioms use the same probes. Only the question changes." },
      {
        type: "table",
        head: ["Used as", "Probes run over", "The solver requires"],
        rows: [
          ["Law, in `-- @law`", "The query's output", "Some probe row exists"],
          ["Axiom, in `[[axioms]]`", "A stored table", "No probe row exists"],
        ],
      },
      { type: "p", text: "Together this is one question for Z3. Is there a database where every axiom probe is empty, but some law probe is not?" },
      { type: "p", text: "If yes, that database is the counterexample. The first probe row found is the **witness**. The `Violation:` line is printed from it. With `--format json`, the witness appears as `witness.probe` and `witness.row`." },
      { type: "h2", text: "Same fields in both places" },
      { type: "p", text: "A law that also works as an axiom has the same name and fields in both forms. Here, a stats table promises a count of transactions:" },
      {
        type: "code",
        lang: "toml",
        code: `[[axioms]]
kind = "preserves_count"
input_table = "transactions"
output_table = "block_stats"
output_column = "tx_count"`,
      },
      { type: "p", text: "With that axiom, this law passes, although the query never reads `transactions`:" },
      {
        type: "code",
        lang: "sql",
        code: `-- @law preserves_count(transactions -> tx_count)
SELECT hash, tx_count FROM block_stats`,
      },
      { type: "p", text: "The axiom's probe must be empty. That leaves no room for the law's probe to find a row." },
      { type: "h2", text: "Why build it this way" },
      { type: "p", text: "Before this design, each law had its own Z3 formula, written by hand. A new law touched the parser, the core types and the solver. It also touched the test oracle, the fuzzer and the README. A law that was also an axiom repeated that work." },
      { type: "p", text: "Now each law lives in one file in the `laws` crate. A typical new law adds that file, a registry line, a README row and a test fixture. The solver and the CLI know no law names. The solver just encodes probes." },
      { type: "h2", text: "Three checks for every law" },
      {
        type: "list",
        ordered: true,
        items: [
          "Z3 runs the probes. This is what ships in sqlws.",
          "In tests, DuckDB runs the same probes as SQL. This tests the solver.",
          "A plain Rust function, `holds`, states the law a second time over rows. It sees no plans. A test compares it with DuckDB on thousands of sampled datasets. This tests the law's own definition.",
        ],
      },
      { type: "p", text: "Each law also needs three kinds of example data. One has an empty table. One has a NULL in a column the law reads. One has a duplicate row. A test checks that the examples really have them." },
      { type: "p", text: "Each law has a human-owned fixture of must-pass and must-fail queries. So one change cannot alter both a law and the cases that test it." },
      { type: "h2", text: "Guarding against NULL mistakes" },
      { type: "p", text: "A probe that compares nullable values could lose rows by accident. `NOT (a = b)` is UNKNOWN when either side is NULL, and a filter drops UNKNOWN rows. [SUM of nothing is NULL](#sum-of-nothing) explains why." },
      { type: "p", text: "So the shared probe code only accepts conditions that are always TRUE or FALSE. A probe with `NOT (a = b)` over nullable columns does not compile." },
    ],
  },
  {
    slug: "numbers-that-are-not-numbers",
    title: "Numbers that are not numbers",
    summary: "Numeric columns can hold NaN and Infinity, and dates can be infinite.",
    tags: ["SQL gotchas"],
    tldr: [
      "Every PostgreSQL numeric column can hold NaN, even numeric(5,0).",
      "In PostgreSQL, NaN = NaN is true and NaN sorts above every number.",
      "Dates and timestamps can be infinity or -infinity.",
    ],
    body: [
      { type: "p", text: "Here is a filter that looks like it can never remove a row:" },
      {
        type: "code",
        lang: "sql",
        code: `-- @law preserves_sum(stock.quantity -> quantity)
SELECT item_id, quantity
FROM stock
WHERE quantity + 1 > quantity`,
      },
      { type: "p", text: "`quantity + 1` is always bigger than `quantity`. Or is it? The law says the filter keeps the total of `quantity`." },
      { type: "h2", text: "Same query, two schemas" },
      { type: "p", text: "With `quantity` declared `int`, the law passes:" },
      {
        type: "code",
        lang: "toml",
        code: `[[tables]]
name = "stock"
columns = [
  { name = "item_id", type = "int", nullable = false },
  { name = "quantity", type = "int", nullable = false },
]`,
      },
      { type: "p", text: "With `quantity` declared `numeric(5,0)`, it fails:" },
      {
        type: "code",
        lang: "toml",
        code: `[[tables]]
name = "stock"
columns = [
  { name = "item_id", type = "int", nullable = false },
  { name = "quantity", type = "numeric(5,0)", nullable = false },
]`,
      },
      { type: "p", text: "The counterexample has one row. Its `quantity` is `NaN`, short for not a number." },
      { type: "h2", text: "Why NaN breaks the filter" },
      {
        type: "list",
        ordered: true,
        items: [
          "`NaN + 1` is `NaN`.",
          "`NaN > NaN` is false.",
          "So the filter drops the `NaN` row.",
          "The input total counts that row. The output total does not. The law breaks.",
        ],
      },
      { type: "p", text: "An `int` has no `NaN`, so the filter is always true there. sqlws models `int` as a math integer. It does not model 64-bit overflow." },
      { type: "h2", text: "What a numeric column can hold" },
      {
        type: "table",
        head: ["Type", "Special values"],
        rows: [
          ["`numeric(p,s)`", "`NaN`"],
          ["`numeric(p)`", "`NaN`"],
          ["`numeric`", "`NaN`, `Infinity`, `-Infinity`"],
        ],
      },
      { type: "p", text: "So every numeric column can hold `NaN`, even one with no decimal places. Only a plain `numeric` with no precision can also hold the infinities." },
      { type: "h2", text: "The rules for NaN and Infinity" },
      { type: "p", text: "PostgreSQL has its own rules here, and sqlws follows them:" },
      {
        type: "list",
        items: [
          "`NaN = NaN` is true.",
          "`NaN` sorts above `Infinity`. So `NaN > 100000` is true.",
          "`NaN` plus or minus anything is `NaN`. One `NaN` row makes a `SUM` `NaN`.",
          "`Infinity + -Infinity` is `NaN`.",
          "An infinity plus a finite number stays that infinity.",
          "`1.0 = 1.00`. Values compare by value, not by spelling.",
        ],
      },
      { type: "p", text: "The same equality applies to `GROUP BY`, `DISTINCT`, `unique` and join keys." },
      { type: "h2", text: "Infinite dates and timestamps" },
      { type: "p", text: "`date`, `timestamp` and `timestamptz` columns can hold `infinity` and `-infinity`. `infinity` comes after every real date. `-infinity` comes before every real date." },
      { type: "p", text: "So `event_day >= DATE '2026-11-01'` also keeps a row whose day is `infinity`. A law about a date window must hold for that row too." },
      { type: "p", text: "Counterexamples print these values as `infinity` and `-infinity`." },
      { type: "h2", text: "Getting the types right" },
      {
        type: "list",
        items: [
          "Declare each column with the type it has in PostgreSQL. A `numeric` column declared `int` hides `NaN`.",
          "The `sqlws-schema` script writes `numeric(p,0)` as `numeric(p,0)`, not `int`, so `NaN` is covered. See [Axioms](#axioms).",
          "`real`, `double precision` and `money` are not modelled. The script writes them as `opaque`.",
          "`*`, `/`, `AVG` and functions such as `round` are not supported. A query that uses them exits with code 2.",
        ],
      },
      { type: "p", text: "Display scale is not modelled. PostgreSQL prints a `numeric(10,2)` value as `12.50`, and sqlws prints `12.5`. It is the same value." },
      { type: "p", text: "Within the bound, a PASS covers `NaN`, both infinities and infinite dates. See [What proven up to N rows means](#proven-up-to-n)." },
    ],
  },
];
