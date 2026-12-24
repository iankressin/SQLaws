# Writing SQL test cases

Start with the smallest query that exercises the rule. If the rule changes
lowering or encoding, cover NULLs, an empty input and duplicate rows. Use a
CLI fixture for visible behaviour and a case table for the specific plan,
value or error that explains it.

## Run a query through the CLI

Under [`crates/cli/tests/fixtures`](../crates/cli/tests/fixtures), put SQL cases
in `sql/<feature>/` and CLI cases in `cli/<behavior>/`. Keep a schema beside
the queries that use it. Move it to `schemas/` when a second folder needs it.
The [law fixtures](../crates/cli/tests/fixtures/laws) have their own layout.

The runner copies the SQL, `.pgsql` reference, schema and check files outside
`laws/` into a temporary project's `tests/fixtures/` directory. Use unique
filenames across these groups so that paths in checks and snapshots stay
stable when a case moves.

The [fixture runner](../crates/cli/tests/cli_integration.rs) runs the compiled
binary once for each `-- check:` header. Use plain comments for the checks.
The frontend treats `-- @…` as a directive and rejects unknown directives.

This [nullable foreign key case](../crates/cli/tests/fixtures/sql/qualified_names/multipart_fk_nullable.sql)
checks both the verdict and the cell that explains it.

```sql
-- check: multipart_fk.toml => Violated
--   counterexample 0: column(/inputs/billing.invoices, order_id) = ["Null"]
-- @law not_null(matched_order_id)
SELECT i.invoice_id, o.order_id AS matched_order_id
FROM billing.invoices i LEFT JOIN public.orders o ON i.order_id = o.order_id
```

The first word after `check:` names a schema by filename.
Additional arguments precede the fixture path on the command line.
For multiple files, list the outcomes in file order, then law order within
each file. The [order totals fixture](../crates/cli/tests/fixtures/cli/reports/passing_order_totals.sql)
also shows how to check an invalid bound.

```sql
-- check: schema.toml => Proven, Proven, Proven
--   snapshot: single_file_pass_text
--   json: /files/0/results/0/label/text = "unique(order_id)"
-- check: schema.toml --bound 0 => error: bound must be at least 1
--   no text: tests/fixtures/passing_order_totals.sql
```

The outcomes are `Proven`, `Violated` and `Inconclusive`. Verdict checks read
JSON, require empty stderr and check that only violated laws carry a violation
sentence. The process must exit with 1 for any violation, with 2 for an
inconclusive law and no violation, and with 0 otherwise. An error check
requires exit 2, empty stdout and the specified fragment in stderr. If the
error quotes the query, put the checks in a sibling
[`.checks` file](../crates/cli/tests/fixtures/sql/join_using/join_using_invalid_duplicate.checks)
to preserve the original line numbers. A sidecar error must name the query.

| Indented assertion | What it checks |
| --- | --- |
| `text: s` or `no text: s` | Presence or absence of a substring in the text report or error |
| `line: s` | A whole line, ignoring trailing whitespace |
| `snapshot: name` | The named text or error section of `fixture_outputs` |
| `json snapshot: name` | The named section of the JSON report |
| `json: a = b` or `json: a != b` | Two values within the report |
| `counterexample 0: a = b` | The same comparison within the first law's counterexample |

Text checks on verdicts run the binary again in text mode. Both runs must
agree on exit status. The text report must print `FAIL` exactly when a law is
violated and `INCONCLUSIVE` exactly when a law is inconclusive. Snapshot
sections are sorted by name. JSON snapshots check two-space indentation before
fitting blocks of at most 100 characters on one line.

A comparison operand can be a JSON literal or a JSON pointer such as
`/files/0/bound`. Use `len(pointer)` for array length, `keys(pointer)` for
sorted object keys and `column(pointer, name)` for the cells of a named
column in a non-empty table. Index laws from zero.

To vary one top-level schema setting, use a header such as
`-- check: schema_temporal.toml with axioms = [] => Violated, Proven`.
The runner replaces the one-line setting in a temporary copy. Its JSON
snapshot shows the declared override in place of the temporary path.

The folders `laws/<law>/pass/` and `laws/<law>/fail/` supply their own
expectations. The runner uses `laws/<law>/schema.toml` and checks the law
name and the verdict of every result.

## Check the frontend

The [shared helpers](../crates/frontend/tests/frontend/common.rs) accept
schema TOML with shorthand table lines such as
`billing.orders(id int not null, amount numeric(12,2))`. Omit the schema
name for `public`. Separate columns with a comma and a space, keep each
type together, and use `not null` for required columns.

| Helper | Input per case |
| --- | --- |
| `assert_outcomes` | SQL and expected columns, or `unsupported`, `unknown column`, `ambiguous column` or `rejected` |
| `assert_where_rows` | A WHERE condition and its lowered predicate |
| `assert_error_rows` | A SQL suffix, the exact source fragment and the message |
| `assert_unsupported_rows` | SQL, unsupported construct and source fragment |
| `assert_plan_report` | Unindented query lines followed by an indented plan and its `columns:` line |

Separate fields with ` | `. Use `rows` for one case per line and `cases`
for a fixed number of lines per case. Where the reader calls
`join_wrapped_cells`, a continuation begins with two spaces and `=> `.
Sections begin with `## ` and must contain cases. For directive and schema
errors, check the source span as well as the message. In the named-zone
tables each heading gives the name and zone used by the following conditions.

The [numeric](../crates/frontend/src/numeric/tests) and
[temporal](../crates/frontend/src/temporal/tests) TSV files record PostgreSQL
16 results. Preserve tabs, spaces and empty fields. The reader checks the
header, decodes escaped characters and accepts underscores in digit groups.
The long-number cases construct the input from a prefix, a repeated fill
and a suffix. Temporal values use days or microseconds since 2000-01-01,
with separate tokens for infinities and errors.

## Build law and solver cases

| Location | Example | Meaning |
| --- | --- | --- |
| [IR plans](../crates/ir/tests/plans.rs) | `s1.orders`, `orders o`, `o.amount` | Qualified table, aliased scan and qualified reference |
| [Law tests](../crates/laws/src/testing.rs) | `orders: id int, amount numeric` | A public table with nullable columns |
| Law `table_instance` | `1 NULL, 1 2.5` | Two rows separated by a comma |
| [Solver builders](../crates/solver/src/test_support/builders.rs) | `id int not null, amount numeric(12,2)` | Two columns with separate nullability rules |
| [Solver integration data](../crates/solver/tests/integration/support/data.rs) | `1 NULL; 1 2.5` | Two rows separated by a semicolon |

Use an empty string for an empty table. Solver integration rows accept
space-separated cells including `NULL`, booleans, quoted text, integers,
decimals, `NaN` and infinities. The `db` helper takes a table name, column
definitions and rows for each table. A repeated row contributes twice.

Use [`verifier`](../crates/solver/tests/integration/support/assert.rs) to
check laws against one catalog and bound. For violations, check the witness
and replay the counterexample in DuckDB when its values are representable.
Keep the regression cases and review any proposed snapshot change. Run
`INSTA_UPDATE=no just check` before submitting.
