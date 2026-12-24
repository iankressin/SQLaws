# Verifying application queries in TypeScript and Rust

Choose an adapter explicitly, pass it a query your application already builds,
and check the result against a list of laws. The [TypeScript](#compile-time-feedback-in-typescript)
and [Rust](#where-rust-reports-a-mistake) sections describe what each compiler
can catch. The [CLI](../README.md#cli-usage--exit-codes) continues to accept
annotated SQL files.

## Available in this checkout

Install the [Node package](../packages/node/README.md) with `npm install @sqlws/node`.
For Rust, add [`sqlws-rs`](../README.md#check-a-query-from-rust) as a path
dependency and enable the [Cargo features](../README.md#use-an-existing-rust-query-builder)
for the libraries you use. Each link in the first column opens a working test.

| Application query | Entry point | Source of typed keys |
| --- | --- | --- |
| [Drizzle](../packages/node/test/drizzle.test.ts) | `sqlws.fromDrizzle({ tables })` | Table columns and the selected fields of a flat PostgreSQL query |
| [TypeORM](../packages/node/test/typeorm.test.ts) | `sqlws.fromTypeORM({ dataSource, entities })` | Entity properties or a caller-supplied `withProjection` mapping |
| [Prisma](../packages/node/test/prisma.test.ts) | `sqlws.fromPrisma({ schemaFile })` | Generated input schema if supplied, explicit output mapping or SQL labels |
| [SQLx](../crates/sqlws-rs/tests/sqlx.rs) | `Verifier::from_sqlx(db::SCHEMA)?` | `schema!` for input columns and `QueryAs` or `Map` for result fields |
| [SeaORM](../crates/sqlws-rs/tests/sea_orm.rs) | `Verifier::from_sea_orm((order::Entity,))?` | Entity columns and model selectors or an explicit result struct |
| [Diesel](../crates/sqlws-rs/tests/diesel.rs) | `Verifier::from_diesel((orders::table,))?` | Table declarations and an explicit result struct in select order |
| [TypeScript SQL](../packages/node/test/verify.test.ts) and [Rust SQL](../crates/sqlws-rs/tests/application.rs) | `sqlws.fromFile(path)` or `Verifier::from_toml(contents)?` | Optional generated input keys and SQL result labels |

The Node package loads a [native add-on](#typescript-distribution) that
calls `sqlws-rs` asynchronously. Rust tests call the same library directly.
Pass each application query to the adapter you selected.

## Goal

Developers should be able to test the SQL their application already generates.
They keep their ORM, driver, migrations and production execution path. A test
supplies a query and the laws its result should satisfy. Use the existing ORM
schema when available. For an incompatible ORM, incomplete metadata or any
other reason, the caller can load [`schema.toml`](../README.md#schema--axioms-schematoml)
directly. Both paths use the same Rust verifier.

One check covers **one statement in the selected dialect**. A proof holds for every database
within the row bound that satisfies the schema and any additional application
axioms, for every permitted parameter assignment. It says nothing about
unexamined branches, transactions, or objects that the application assembles
from multiple results.

## PrestoDB parameters

For PrestoDB 0.300, pass a schema with `dialect = "presto"`, `catalog` and
`schema` under `[session]`. The [merchant example](../README.md#prestodb)
supplies a complete `shop.toml`. Use the raw SQL entry points. The PostgreSQL
query builders keep their original SQL generation and placeholder syntax.

Each `?` in an application statement gets a one-based position in source
order. A question mark in a string, quoted name or comment consumes no
position. The first input below supplies the projected tag, even though the
filter runs before the projection. The second selects merchant 42.

```ts
import { sqlws } from "@sqlws/node"

const verifier = await sqlws.fromFile("shop.toml")
const orders = sqlws.withParams(
  "SELECT CAST(? AS BIGINT) AS tag, total FROM shop.sales.orders WHERE merchant_id = ?",
  [sqlws.symbolic({ nullable: false }), sqlws.fixed(42)],
)
await verifier.assertSql(orders, law => [law.notNull("tag"), law.finite("total")], { bound: 2 })
```

In Rust, use `Verifier::from_toml` and pass the same SQL to `with_params`.
The [parameter tests](../crates/sqlws-rs/tests/parameters.rs) show how to
read fixed and symbolic assignments from a counterexample. The JSON
protocol uses the same positions and schema settings.

A bare `?` needs an inferable or declared type. Supply a literal count for
an ordered `LIMIT`. Annotated SQL files and reference queries cannot bind
parameters.

For a fixed decimal, pass its exact digits and scale. In Rust,
`Param::fixed("2.50").typed(SqlType::Numeric)` retains both fractional
digits for type checking. SQLws accepts the comparison when the value
fits the column and the input scale is no larger than the column scale.
It checks the whole list or range before expanding `IN` or `BETWEEN`.
SQLws rejects symbolic decimals without a known precision and scale,
conversions that would round or overflow, and a scale increase of 38
digits. In PrestoDB 0.300, `CAST(0 AS DECIMAL(38,38))` fails while
`CAST(0.0 AS DECIMAL(38,38))` succeeds.

### Reproduce the engine checks

The [offline conformance cases](../crates/frontend/tests/frontend/dialects.rs)
use PrestoDB 0.300 with `parse_decimal_literals_as_double = false`. Run this
query in PrestoDB to check the input values and ordering used by the
[ordered-limit fixture](../crates/cli/tests/fixtures/sql/presto/presto_desc.sql).

```sql
WITH offers(price, amount) AS (
  VALUES (CAST(NULL AS BIGINT), DECIMAL '2.50'), (BIGINT '9', DECIMAL '2.50')
)
SELECT price, amount FROM offers ORDER BY price DESC LIMIT 1
```

Both the implicit order and `DESC NULLS LAST` return `(9, 2.50)`.
`DESC NULLS FIRST` returns `(NULL, 2.50)`. SQLws checks the two equivalent
queries with `same_as` over every permitted input up to the bound.

The verifier models `COUNT` as an integer and preserves the declared decimal
precision and scale of `MIN` and `MAX`. For empty input, an ungrouped count
is zero and both extrema are NULL. Arithmetic, `SUM`, `AVG`, temporal
operations and mixed numeric coercions that could change the result type
or overflow are outside this subset.

## Example workflow

Consider the [order report](../README.md#why-does-an-unpaid-order-show-one-payment). Each order has a
unique ID and every payment references an order. An order can have no payments.
The application builds this query with Drizzle.

```ts
export function orderReport(db: Database) {
  return db
    .select({
      orderId: orders.orderId,
      paymentCount: count().as("payment_count"),
    })
    .from(orders)
    .leftJoin(payments, eq(orders.orderId, payments.orderId))
    .groupBy(orders.orderId)
}
```

A TypeScript test supplies the existing builder first. Inside the callback
the editor can offer the selected keys `orderId` and
`paymentCount` as soon as the developer starts writing a law.

```ts
import { sqlws } from "@sqlws/node"
import { orderReport } from "./reports"
import { orders, payments } from "./schema"

const verifier = await sqlws.fromDrizzle({ tables: { orders, payments } })

test("orders report counts payments correctly", async () => {
  await verifier.assert(orderReport(db), law => [
    law.unique("orderId"),
    law.preservesCount(payments, { output: "paymentCount", by: "orderId" }),
  ])
})
```

In Rust, suppose `order_report()` already returns a PostgreSQL
[SQLx `QueryAs`](https://docs.rs/sqlx/latest/sqlx/query/struct.QueryAs.html)
with the application's `OrderReport` result type. A test can reuse the
factory and name the fields it needs without changing that struct.

```rust
use sqlws_rs::{Verifier, fields};
use sqlws_rs::laws::{CountOptions, preserves_count, unique};

mod db {
    sqlws_rs::schema!("schema.toml");
}

#[test]
fn order_report_counts_payments() -> sqlws_rs::Result<()> {
    let verifier = Verifier::from_sqlx(db::SCHEMA)?;
    let query = order_report();
    let row = fields!(&query, order_id, payment_count);
    let per_order = CountOptions::default()
        .output(row.payment_count)
        .by(db::payments::ORDER_ID, row.order_id);

    let laws = [
        unique(row.order_id),
        preserves_count(db::payments::TABLE, per_order),
    ];
    verifier.assert(query, &laws)
}
```

The optional [`schema!` macro](#optional-compile-time-schema-names) gives
Rust checked input keys from TOML. `fields!` checks the output keys against
`OrderReport`. The verifier checks both sides against the rendered SQL
before solving.

Both tests should explain the same failure. With one order and no payments,
the left join keeps a row. The order ID is unique, but `COUNT(*)` reports one
payment. Changing `count()` to `count(payments.orderId)` in Drizzle produces
`COUNT(payments.order_id)`, which skips that row's null payment key. Both
laws then hold through three rows per table under the example schema.

## Choosing an adapter and a schema in TypeScript

The constructor selects the adapter once. Applications install only the ORM
they use. No adapter registration is required.

```ts
const drizzle = await sqlws.fromDrizzle({ tables: { orders, payments } })
const typeorm = await sqlws.fromTypeORM({ dataSource, entities: [Order, Payment] })
const prisma = await sqlws.fromPrisma({ schemaFile: "schema.toml" })
```

The Drizzle verifier accepts Drizzle builders. The TypeORM verifier uses the
supplied data source's entity metadata and accepts TypeORM builders. Each
adapter owns SQL extraction and property mapping. The TypeScript signatures
should catch a mismatched builder during editing. At runtime, report a
mismatch against the selected adapter. Never probe for methods to identify
an ORM or try another adapter after a failure.

Drizzle and TypeORM read table definitions and supported constraints by default.
Prisma accepts a query event or the result of `db.toSql(plan)`. These records
contain SQL and sample binds, so supply the input schema separately. Rust
applies the usual session and row bound defaults.
An application can choose a different schema source for one query or a whole
suite without changing how it builds queries.

### Schema file fallback

Pass `schemaFile` to any adapter constructor to load the tables, axioms, session
settings and bound from the file. The named adapter still extracts SQL and
maps properties. For example, if Drizzle omits a foreign key, keep the typed
tables for name resolution and let the file supply all base constraints.

```ts
const reportVerifier = await sqlws.fromDrizzle({
  tables: { orders, payments },
  schemaFile: "schema.toml",
})
```

The original `law.preservesCount(payments, ...)` call still works. Rust
validates the mapped names against the file. If table metadata itself is
unavailable, omit the tables and use SQL input names. The builder can still
provide typed result properties.

```ts
const reports = await sqlws.fromDrizzle({ schemaFile: "schema.toml" })

await reports.assert(orderReport(db), law => [
  law.unique("orderId"),
  law.preservesCount("payments", {
    output: "paymentCount",
    by: { input: "order_id", output: "orderId" },
  }),
])
```

For an unsupported ORM or a plain SQL string, `fromFile` creates a verifier
with no ORM adapter. Pass the application's statement, including
its placeholders, to `assertSql`. All references use SQL names. None of
these paths requires code generation.

```ts
const sql = await sqlws.fromFile("schema.toml")

await sql.assertSql(reportSql, law => [
  law.unique("order_id"),
  law.preservesCount("payments", { output: "payment_count", by: "order_id" }),
])
```

### Optional TypeScript schema generation

The CLI includes an optional generator for applications that
want compile-time input checks from `schema.toml`. The Rust CLI uses the
existing [schema parser](../crates/frontend/src/schema.rs) and writes
`sqlws.generated.ts` beside the file.

```sh
npx @sqlws/node generate --schema schema.toml --lang typescript
```

```ts
import { sqlws } from "@sqlws/node"
import { schema, payments } from "./sqlws.generated"

const verifier = await sqlws.fromSchema(schema)

await verifier.assertSql(reportSql, law => [
  law.unique("order_id"),
  law.preservesCount(payments, {
    output: "payment_count",
    by: { input: "order_id", output: "order_id" },
  }),
])
```

Both sides of `by` say `order_id`. TypeScript checks `by.input` against
the generated `payments` table and rejects `"orderId"`. Rust checks
`by.output`, `unique` and `payment_count` against the SQL projection when
the verifier runs. Generated tables also provide input keys to `withAxioms`.

For a typed builder whose ORM lacks table metadata, keep the explicit
adapter. Pass the generated `schema` in place of `schemaFile` to retain
both generated input keys and the builder's selected result properties.

```ts
const reports = await sqlws.fromDrizzle({ schema })

await reports.assert(orderReport(db), law => [
  law.preservesCount(payments, {
    output: "paymentCount",
    by: { input: "order_id", output: "orderId" },
  }),
])
```

The generated module exports a snapshot of the schema, including its
axioms, session settings and bound. Rust validates the snapshot when
loading it. Keep table and column names as exact string literal types.
Every table is available by qualified name, such as
`schema.tables.public.payments`. Emit a named export like `payments` only
when it is a valid, unambiguous binding. Reject competing schema sources
in a single constructor.

`fromSchema` uses the snapshot. `fromFile` reads the current file directly.
Regenerate after editing the TOML so TypeScript can flag stale references.
Projects that commit the module can check it without writing files.

```sh
npx @sqlws/node generate --schema schema.toml --lang typescript --check
```

This compares the module with deterministic output from the current TOML.
It fails if the module is missing or stale, including when only an axiom
changed.

### Keeping proof assumptions visible

Use one base schema per check. An adapter failure should identify the
missing metadata and suggest `schemaFile` or `fromFile` as appropriate.
Never silently retry a check under different assumptions or merge competing
schema sources.

Only declared database constraints can become axioms through an ORM adapter.
An application relation alone cannot establish a foreign key. Report the
selected source and effective assumptions, including any omitted constraints
the adapter can identify. If required table or column metadata cannot be
resolved, stop before solving.

This matters for the example. Without the foreign key, a payment could
reference a missing order. The corrected left join would then omit the
payment and violate the count law.

## Adding application axioms

An **axiom** describes what the caller assumes about the input tables.
A **law** describes what the verifier must establish about the query result.
Use `withAxioms` to create a new verifier for checks that rely on an
additional business rule. Other checks can keep using the original verifier.

Suppose the billing application prevents two prices for the same plan from
being active at the same time. Its ORM schema does not express this rule.

```ts
const base = await sqlws.fromDrizzle({ tables: { prices } })

const billing = base.withAxioms(axiom => [
  axiom.noOverlap(prices, {
    start: "startsAt",
    end: "endsAt",
    by: "planId",
    because: "The pricing service rejects overlapping periods for the same plan.",
  }),
])

await billing.assert(activePricesAt(db, instant), law => [
  law.unique("planId"),
])
```

The input table determines completions for `startsAt`, `endsAt` and `planId`
inside `noOverlap`. The query determines completions inside `unique`. It can
select just the plan ID and amount, leaving both timestamps out of the result.

The example requires one instant `t` for both comparisons, as in
`starts_at <= $1 AND $1 < ends_at`. If the builder emits `$1` and `$2`,
the [parameter mapping](#resolving-parameters-in-rust) must establish
that both positions represent the same input for the proof to cover
every instant. Equal sample values alone cannot establish that link.

Two adjacent periods, 09:00–10:00 and 10:00–11:00, satisfy the half-open
interval axiom. At 10:00 the choice of comparison matters.

| Verifier | Query predicate | Expected result for `unique("planId")` |
| --- | --- | --- |
| `base` | `starts_at <= t AND t < ends_at` | Two overlapping periods for one plan can produce duplicate rows. |
| `billing` | `starts_at <= t AND t < ends_at` | At most one price per plan can match, under the declared axiom. |
| `billing` | `starts_at <= t AND t <= ends_at` | Both adjacent periods match at 10:00. Two rows suffice to break the law. |

### Explaining an assumption

Every application axiom accepts an optional `because` string. Use it to
explain why the application can rely on the assumption. In TypeScript it
belongs in the axiom's options. In Rust use
`.because("…")` on the axiom declaration.

For the half-open pricing query, a report could read as follows.

```text
PROVEN  unique(planId) up to 3 rows per table

Application assumption
  noOverlap(prices, startsAt, endsAt, by = planId)
  The pricing service rejects overlapping periods for the same plan.
```

Include each in-scope axiom's source and optional reason in both human-readable
and structured reports, including counterexamples. Omit the reason when absent.
The proof is conditional on the assumption. It does not establish that the
application enforces it. Only claim that a proof needed an axiom if the
solver establishes that.

Keep `because` with the declaration's source information, outside the
arguments passed to the Rust law registry. Editing the reason changes only
the report. It cannot change the constraints or the verification outcome.

### Scope and validation

- Each call to `withAxioms` adds assumptions to the derived verifier. It
  leaves the base schema, sibling verifiers and concurrent checks untouched.
  A test can derive one inline or share it across a suite.
- The callback returns typed declarations. The Rust frontend binds them
  through the same [axiom handling](../crates/frontend/src/axioms.rs) as
  `[[axioms]]` in TOML. It validates referenced tables, columns and types
  before solving. TypeScript validates the SQL bindings when it submits a
  check. Rust's `with_axioms` binds them immediately.
- Offer only the forms supported by the [law registry](../crates/laws/src/laws/mod.rs).
  For example, `axiom.foreignKey(payments, "orderId", orders, "orderId")`
  checks each key against its own table. The editor should reject
  `law.foreignKey` because it is available only as an input assumption.
- Use the same operation with a file-backed verifier. With SQL names,
  the equivalent declaration is
  `axiom.noOverlap("prices", { start: "starts_at", end: "ends_at", by: "plan_id" })`.
  The Rust library exposes the same immutable operation as
  `with_axioms`, returning a derived verifier or a typed error.

## Typed law functions

Each function returns one law specification. TypeScript callbacks return an
array of opaque declarations. Combine groups with array spread, as in
`[...keyChecks, law.notNull("orderId")]`. Object spread drops the declaration
and fails type checking. Rust passes a slice of laws. Neither step executes
the application query. Reusable groups of laws can declare the result
properties they require.

The host language checks which arguments and options a function accepts.
For example, `preservesCount` takes an input table and an optional output
column. Omitting `output` compares row counts. Supplying `output` compares the
input row count with the sum of that output column. In the example, the law
matches `payments.order_id` to the result property `orderId` and checks the
reported `paymentCount` for each order.

A query law can add the totals of several tables. TypeScript lists the other
tables in `plus`. A sum also names the column of each table.

```ts
law.preservesSum(storeOrders, {
  input: "amount",
  plus: [{ table: webOrders, input: "amount" }],
  output: "total",
})
law.preservesCount(storeOrders, { plus: [webOrders] })
```

Rust adds them with `plus_sum` and `plus_rows`.

```rust
let web_sum = CountOptions::default().plus_sum("web_orders", "amount");
let web_rows = CountOptions::default().plus_rows("web_orders");
let laws = [
    preserves_sum("store_orders", "amount", column("total"), web_sum),
    preserves_count("store_orders", web_rows),
];
```

With `by`, every input table needs the key column. An axiom takes one input.

### Compile-time feedback in TypeScript

Changing a projection should flag affected laws during editing, before the
verifier runs. The adapter infers the row type from the query's selection.
The law arguments cannot add keys to that type. For a flat selection, each
output reference accepts only the string keys of that row. The editor and
the project's normal TypeScript check should catch invalid keys without
loading a database, running Z3 or waiting for a test to execute.

| Edit to the order report | Expected editor feedback |
| --- | --- |
| Type `law.unique("` | Offer `orderId` and `paymentCount`. |
| Write `law.unique("order_id")` | Flag the SQL name at the argument and suggest `orderId`. |
| Rename `paymentCount` to `totalPayments` while keeping the SQL alias | Flag the stale `output: "paymentCount"` in the law. |
| Remove `orderId` from the projection | Flag both `unique("orderId")` and `by: "orderId"`, even if the source table still has the key. |
| Rename `payments.orderId` while keeping the result key | Flag `by: "orderId"` on the input side. Keep `unique("orderId")` valid. |

Apply the same rule to composite keys and reusable law groups. If a query
exposes only `any`, an open string index or no result metadata, require
an explicit mapping or the SQL entry point. A permissive overload must never
silently accept a misspelled property on a typed query.

With an ORM table, infer input keys from that table and output keys from the
query. Offer the `by: "orderId"` shorthand only for keys present on both
sides. When names differ, check `by.input` and `by.output` independently.
Each side maps to its own SQL column.

With ORM tables or a [generated schema](#optional-typescript-schema-generation),
require typed input references. Reject unregistered tables and unknown
input keys even when the output is a raw SQL label. With plain
`fromFile`, Rust checks input names during preparation. Raw SQL alone
provides no compile-time result keys.

## Rust API

Use `sqlws-rs` as a development dependency with a [Cargo feature](https://doc.rust-lang.org/cargo/reference/features.html)
for each required adapter, `sqlx`, `sea-orm` or `diesel`. The `schema` feature
adds the [`schema!` macro](#optional-compile-time-schema-names). Until the
package is published, point Cargo at a checkout of this repository.

```toml
[dev-dependencies]
sqlws-rs = { path = "../sqlws/crates/sqlws-rs", features = ["sqlx", "schema"] }
```

Rust code imports the package as `sqlws_rs` by default. Both `schema!` and
`fields!` also work if you rename the dependency in `Cargo.toml`.

Keep the query factory, result structs and execution code in the application.
Give the adapter a fresh query so it can consume the builder if necessary.
Rendering never fetches rows. The verifier needs no database connection of
its own.

### Selecting the schema

| Constructor | Source of input names and assumptions |
| --- | --- |
| `Verifier::from_sqlx(db::SCHEMA)?` | `schema!` supplies typed input keys from TOML. SQLx provides the query's result type when available. |
| `Verifier::from_sqlx(include_str!("../schema.toml"))?` | Use the same TOML with string input names. Keep typed SQLx result fields. |
| `Verifier::from_sea_orm((order::Entity, payment::Entity))?` | Read supported table and column definitions from the registered [entities](https://docs.rs/sea-orm/latest/sea_orm/entity/trait.EntityTrait.html). |
| `Verifier::from_diesel((orders::table, payments::table))?` | Use supported [`table!`](https://docs.rs/diesel/latest/diesel/macro.table.html) declarations and [column types](https://docs.rs/diesel/latest/diesel/query_source/trait.Column.html). |
| `Verifier::from_toml(include_str!("../schema.toml"))?` | Use the file and plain SQL in its selected dialect without an ORM feature. |

SeaORM and Diesel use ORM metadata by default. To override it, pass a
file-backed schema to the constructor so it can skip constraint extraction
entirely. Keep the native names when the bindings are available.

```rust
let schema = Schema::toml(include_str!("../schema.toml"))
    .with_names((order::Entity, payment::Entity));
let verifier = Verifier::from_sea_orm(schema)?;
```

Here the file supplies all base assumptions, even if the ORM declares
additional constraints. Omit `.with_names(...)` to use SQL input names
while keeping the adapter's query renderer. Never infer a foreign key from
a join, a Diesel association or a SeaORM relation alone. If rendering is
unavailable, load the schema with `from_toml` and pass the application's
statement to `assert_sql`.

### Checked result fields

Use `fields!(&query, ...)` when the adapter knows the result type. The
[declarative macro](https://doc.rust-lang.org/reference/macros-by-example.html)
expands each field into a checked accessor such as `|row: &OrderReport| &row.order_id`.
The adapter uses the query to infer the row type. It never invokes the
accessor. The returned keys are copyable and retain no borrow of the query,
so `assert` can take ownership of it. Ordinary Rust visibility rules apply.
Tests can sit beside the model if its fields are private.

```rust
let row = fields!(&query, order_id, total => "payment_count");
let per_order = CountOptions::default()
    .output(row.total)
    .by(db::payments::ORDER_ID, row.order_id);
verifier.assert(query, &[preserves_count(db::payments::TABLE, per_order)])
```

The default mapping requires the exact SQL label of the same name. Here
the application renamed its field to `total` and kept the SQL alias
`payment_count`. The macro cannot inspect another derive's rename attributes
or a custom decoder. The caller declares that mapping explicitly. The
verifier checks the label against the rendered statement and reports both
names on failure.

Carry the result type on each output key. Check input columns against
their owning table and keep input keys distinct from output keys. After
checking the arguments, all law functions return the same `Law<Inputs, Row>`
for a given input mode and result type. This lets `unique` and
`preserves_count` share a slice. A verifier with ORM or generated schema
keys rejects string input keys. A typed result rejects string output keys.

### Connecting the fields to the query

**SQLx.** In the [order report](#example-workflow), `assert` takes its row
type from `QueryAs`. A reusable law for another struct fails to compile
even if it has identically named fields. For [`query_as!`](https://docs.rs/sqlx/latest/sqlx/macro.query_as.html)
and [`query!`](https://docs.rs/sqlx/latest/sqlx/macro.query.html), target
the output of the [`Map`](https://docs.rs/sqlx/latest/sqlx/query/struct.Map.html)
closure. `fields!(&query, ...)` can check an anonymous record without
naming it. The [SQLx tests](../crates/sqlws-rs/tests/sqlx.rs) cover `QueryAs`,
`Map`, `QueryBuilder`, `Query` and `QueryScalar`. Use the SQL path if the
application exposes only the statement. Keep SQLx's own compile-time
checks and offline setup unchanged.

**SeaORM.** For `query.into_model::<OrderReport>()`, use `fields!(&selector, ...)`
on the returned selector and pass it to `assert`. A [custom select](https://www.sea-ql.org/SeaORM/docs/advanced-query/custom-select/)
can omit entity columns or add aggregates. When the builder lacks a result
type, use `fields!(OrderReport { ... })` to name the existing struct and
pass the mapping to `assert_as`. Here the query selects `order_id` and
`payment_count`. The input key comes from `payment::Column`.

```rust
let verifier = Verifier::from_sea_orm((order::Entity, payment::Entity))?;
let row = fields!(OrderReport { order_id, payment_count });
let per_order = CountOptions::default()
    .output(row.payment_count)
    .by(payment::Column::OrderId, row.order_id);

let laws = [unique(row.order_id), preserves_count(payment::Entity, per_order)];
verifier.assert_as(order_report(), &row, &laws)
```

**Diesel.** A derived [`Queryable`](https://docs.rs/diesel/latest/diesel/deserialize/derive.Queryable.html)
decodes by position. For a positional mapping, require the complete list in
select order. Check its length and each expected label at that position.
For example, this query should return one key for every order.

```rust
let verifier = Verifier::from_diesel((orders::table,))?;
let row = fields!(OrderKey { order_id });
let per_order = CountOptions::default().by(orders::order_id, row.order_id);

let laws = [unique(row.order_id), preserves_count(orders::table, per_order)];
verifier.assert_as(order_keys(), &row, &laws)
```

`assert_as` records a caller-supplied mapping. The compiler checks the
fields on the declared struct. The verifier checks each law's keys against
that mapping and the mapping against the SQL. The caller remains responsible
for matching the application's decoder, including the field order in a
Diesel model. Reserve `assert_as` for queries without a known row type so
it cannot override a type mismatch in `assert`.

**Plain SQL.** Keep the choice to use SQL labels visible. `sql::column`
creates an output key for the SQL-only path. Reuse the same law functions.

```rust
let verifier = Verifier::from_toml(include_str!("../schema.toml"))?;
verifier.assert_sql(REPORT_SQL, &[unique(sql::column("order_id"))])
```

### Scoped Rust axioms

The [pricing example](#adding-application-axioms) uses typed input columns
even though the output omits both timestamps. `with_axioms` binds the
declarations immediately and returns a new verifier. The reason is optional.

```rust
use price::Column as Price;
use sqlws_rs::axioms::{Interval, no_overlap};

let base = Verifier::from_sea_orm((price::Entity,))?;
let period = Interval::new(Price::StartsAt, Price::EndsAt).by(Price::PlanId);
let billing = base.with_axioms([
    no_overlap(price::Entity, period)
        .because("The pricing service rejects overlapping periods for the same plan."),
])?;

let row = fields!(ActivePrice { plan_id, amount });
billing.assert_as(active_prices_at(instant), &row, &[unique(row.plan_id)])
```

The same `base` can still check the query without the axiom. The two
comparisons in this example must share an input. For builders that render
two independent positions, see the [Rust pricing test](../crates/sqlws-rs/tests/parameters.rs)
for an explicit mapping from two positions to one named instant.

### Where Rust reports a mistake

| Change | Earliest feedback |
| --- | --- |
| Rename `OrderReport.payment_count` or misspell `row.order_id` | Rust flags the field in `fields!` or at the law call. |
| Change `QueryAs` to return `Summary` while keeping `OrderReport` laws | Rust rejects the law slice passed to `assert`. |
| Pair `payment::Entity` with `order::Column::OrderId` or use an input column in `unique` | Rust rejects the wrong table or role. |
| Rename `payments.order_id` in TOML while using `schema!` | Rust flags the stale `db::payments::ORDER_ID` reference on the next compile. |
| Drop a column referenced by a law, swap two positional SQL labels or misspell a string input name with `include_str!` | Preparation reports the missing or mismatched column before solving. |
| Keep the names but apply a count law to a text column | Law binding rejects the SQL type. |
| Count the null-extended row from the left join | Verification returns the unpaid order as a counterexample. |

For laws in test targets, [`cargo check --tests`](https://doc.rust-lang.org/cargo/commands/cargo-check.html)
or an editor checking those targets catches the Rust type and name errors.
With `include_str!`, Rust embeds the file and the verifier parses it when
the test runs. Keep SQL rendering and solving out of macro expansion and
build scripts. A derive could generate reusable result keys later if
listing fields across tests becomes repetitive.

### Optional compile-time schema names

The `schema` feature provides `sqlws_rs::schema!` as an opt-in
[procedural macro](https://doc.rust-lang.org/reference/procedural-macros.html).
Declare it once in a test module, as in the [order report](#example-workflow).
It generates `db::SCHEMA` and typed table and column keys from the same
file. Each column key belongs to its table, so `db::orders::ORDER_ID`
cannot stand in for `db::payments::ORDER_ID`.

Resolve the path relative to the consuming package's `Cargo.toml`. Track
the file as a build input so editing it alone refreshes the keys. Use the
same [schema parser](../crates/frontend/src/schema.rs) as the plain TOML
path. Report a missing or invalid file at the macro call with the path and
the location of the error when available. Preserve the original SQL names.
If two names would generate the same Rust path, report both and suggest the
plain TOML fallback.

For the same test in `tests/reports.rs` without `schema!`, pass the file
contents directly. Only the input references change to strings.

```rust
let verifier = Verifier::from_sqlx(include_str!("../schema.toml"))?;
let query = order_report();
let row = fields!(&query, order_id, payment_count);
let per_order = CountOptions::default()
    .output(row.payment_count)
    .by("order_id", row.order_id);

let laws = [unique(row.order_id), preserves_count("payments", per_order)];
verifier.assert(query, &laws)
```

Both forms use the same base schema, axioms, session settings and bound.
The macro checks input names at compile time. The test still renders the
query, validates its projection and runs the solver.

## Shared Rust interface

```mermaid
flowchart TD
    TS[TypeScript tests] --> A[Explicit ORM adapter or SQL input]
    A --> N[Node-API binding]
    N --> V[sqlws-rs library]
    R[Rust tests] --> RA[Explicit Rust adapter or SQL input]
    RA --> V
    Q[SQL files] --> C[sqlws CLI]
    C --> V
    V --> F[Frontend and law binding]
    F --> I[Validated relational IR and claims]
    I --> S[Solver and Z3]
    S --> O[Structured report or error]
```

Load the schema once per Rust verifier or Node batch. The Rust frontend validates ORM metadata or TOML and
produces a [`SchemaSpec`](../crates/frontend/src/schema.rs) in either case.
Each adapter converts its query and laws into the same request. Resolve
the host-language types at this boundary and keep the mapping from fields
to SQL labels for diagnostics. Use `verify` for one query or `verify_all`
for an ordered batch. Use `verify_sql` and `query_sql` for SQL strings or
`verify_as` and `query_as` for an explicit projection. Node exposes
`verify`, `verifySql` and `verifyEach`.

| Input | Meaning |
| --- | --- |
| SQL | One complete statement in the selected dialect with placeholders intact. |
| Projection | Field names, expected SQL labels and any required positions. |
| Laws | One or more typed law specifications with the same semantics as [SQL directives](../README.md#query-directives----law----bound). |
| Parameters | Symbolic or fixed values, types and nullability keyed by SQL position. Preserve any verified mapping from parameter names to positions. |
| Bound | Optional per-query override of the schema's row bound. |
| Origin | A case name for diagnostics. The SQL frontend includes source spans when available. |

In Rust, `verify` returns `Result<Report, CheckError>`. A violation is a
completed check with a counterexample. The test helpers `assert`,
`assert_as` and `assert_sql` return `sqlws_rs::Result<()>`. They require every
law to pass and distinguish `Error::Violated(report)` from
`Error::Check(diagnostic)`. A test can return that result directly or use
`?`. Include the witness or diagnostic in the error's
[`Debug` output](https://doc.rust-lang.org/std/process/trait.Termination.html)
so the failing test explains the problem without a panic in the library.

| Result | What the caller receives |
| --- | --- |
| Proven | The law, effective bound, parameter assumptions and applicable input axioms with their sources. |
| Violated | The law, input tables, parameter assignment, output rows and a witness explaining the failure. |
| Could not check | A diagnostic for invalid input, unsupported SQL, an unbound law, an extraction failure or an inconclusive solver result. |

Reports preserve query and law order. A missing query or an empty law list
cannot produce a passing test. TypeScript exposes the failing probe and row
as `result.witness`, alongside `result.counterexample`.

### Reuse the existing verifier

1. Use the [Rust registry](../crates/laws/src/laws/mod.rs) and its
   [parameter definitions](../crates/laws/src/params.rs) to generate or check
   the helpers for laws available on queries. The frontend converts their
   structured arguments to the same [`Call`](../crates/laws/src/call.rs) values
   that the [directive parser](../crates/frontend/src/directives/mod.rs)
   produces. This keeps quoting, validation and law semantics in Rust.
2. Let [query preparation](../crates/frontend/src/prepare.rs) accept laws
   supplied separately. Both input paths share SQL lowering, binding, bound
   resolution and selection of the relevant schema axioms.
3. Route annotated SQL and [application queries](../crates/sqlws-rs/src/application.rs)
   through the [same solver and counterexample handling](../crates/sqlws-rs/src/verify.rs)
   in `sqlws-rs`. The [CLI](../crates/cli/src/runner.rs) handles files, JSON
   transport, terminal rendering and exit codes.
4. Keep ORM types out of the IR. The [solver](../crates/solver/src/lib.rs)
   consumes validated plans and claims regardless of their origin.

### TypeScript distribution

The [native binding](../crates/node/src/lib.rs) runs `sqlws-rs` in a Node-API
worker. The TypeScript adapters render SQL and translate application keys.
Rust checks the query and returns a structured report. Exact integers and
decimals cross the boundary as strings. Both `npx @sqlws/node generate` and the Rust
CLI call the [same schema generator](../crates/sqlws-rs/src/typescript.rs).

The build generates native TypeScript declarations from Rust before running
`tsc`. Incompatible field changes surface when Rust builds the binding or
TypeScript checks the adapters. Integration tests cover changes to meaning
that still satisfy the types.

To build from source, use the repository’s Rust toolchain and Node 24.
From the repository root, run the following commands.

```sh
cd packages/node
npm ci --ignore-scripts
npm run typecheck
npm test
npm run pack:platform
npm run test:install
```

The [package workflow](../.github/workflows/npm.yml) tests the native
add-on on each supported platform. Each `@sqlws/native-*` package contains
one binary. The `@sqlws/node` wrapper pins all platforms to its exact version through
optional dependencies. The install test uses a temporary registry and a clean
application to compile generated keys and run a proof with install scripts
disabled.

## Obtaining the SQL

Prefer rendering a query with the application's own library. Where the final
statement depends on execution, capture it in an isolated integration test.
Capture may require a test database. Verification itself runs offline.

| Source | How to obtain the statement |
| --- | --- |
| Inline SQL | Pass the existing string. For a tagged template, use the library's SQL renderer so it can distinguish values, identifiers and fragments. |
| Drizzle | Use [`toSQL()`](https://orm.drizzle.team/docs/goodies) for PostgreSQL text and placeholders. Retain the builder's selection metadata to resolve result properties. |
| TypeORM | Use [`getQueryAndParameters()`](https://typeorm.io/docs/query-builder/select-query-builder/) on a configured builder. For repository calls, observe actual statements with a [query subscriber](https://typeorm.io/docs/listeners-and-subscribers/). |
| Prisma query events | Collect [query events](https://www.prisma.io/docs/orm/v7/prisma-client/observability-and-logging/logging) during a test. Associate statements with the operation that produced them. Pass each event to the Prisma verifier. |
| Prisma plans | Pass the result of [`db.toSql(plan)`](https://www.prisma.io/docs/orm/reference/transactions-and-runtime#dbtosqlplan) to the verifier. Check the final statement separately if middleware changes it. |
| SQLx | Read [`Execute::sql()`](https://docs.rs/sqlx/latest/sqlx/trait.Execute.html) or [`QueryBuilder::sql()`](https://docs.rs/sqlx/latest/sqlx/struct.QueryBuilder.html). Existing [offline metadata](https://docs.rs/sqlx/latest/sqlx/macro.query.html) can help discover macro queries. |
| SeaORM | Call `build(DbBackend::Postgres)` and read [`Statement.sql`](https://docs.rs/sea-orm/latest/sea_orm/struct.Statement.html). Keep the bound values separate. |
| Diesel | The adapter uses [`QueryFragment::to_sql`](https://docs.rs/diesel/2.4.1/diesel/query_builder/trait.QueryFragment.html) with `PgQueryBuilder`. This preserves placeholders and keeps sample values separate. |

Adapters must preserve the SQL the application would send. Never interpolate
captured values or silently remove unsupported clauses. If one operation
issues several statements, identify each one and require a clear target for
each law. A test that expected a statement and captured none should fail.

### Mapping result properties to SQL

The adapter must map each referenced property to one projected SQL column
using selection metadata or an explicit mapping. In the example, `orderId`
maps to `order_id` and `paymentCount` maps to the alias `payment_count`.
Never guess from casing. An application can rename a property independently
of the SQL alias.

Rust validates the mapped columns against the actual projection before
binding the laws. A missing or ambiguous mapping stops the check and
identifies the property and available SQL columns. Include both names in
diagnostics when they differ. An adapter that only extracts SQL can still
support `assertSql`. Property-based checks require a reliable mapping.

## Parameters and dynamic queries

All parameters are **symbolic by default**. Passing a query directly to
`assert` checks every permitted assignment, even if the application built
the query with concrete values. A SQL literal in the statement stays fixed.

Both named and positional overrides are available. The examples below use PostgreSQL. For anonymous markers, see [PrestoDB parameters](#prestodb-parameters). Suppose
an application selects orders by customer and store.

```sql
SELECT order_id FROM orders
WHERE customer_id = $1 AND store_id = $2
```

To check every customer at store `42`, fix only the store parameter.
`withParams` and `with_params` attach restrictions to one query and
preserve its result type. The same assertion helpers and laws still apply.
Other checks keep their own parameter domains.

### Named parameters

Use names when the selected adapter can map them to the rendered SQL.
Here the adapter knows that `storeId` maps to `$2`. Omitting `customerId`
leaves it symbolic.

```ts
const scoped = sqlws.withParams(query, { storeId: sqlws.fixed(42) })
await verifier.assert(scoped, law => [law.unique("orderId")])
```

In Rust, the built-in builders supply positions. A custom renderer can supply
names with `Statement::new(sql).with_parameter_names(["customerId", "storeId"])`.
`OrderParam` illustrates a query-specific `ParameterKey` type supplied by
an adapter. The table schema alone cannot supply parameter names.

```rust
let scoped = sqlws_rs::with_params(query, [(OrderParam::StoreId, Param::fixed(42))]);
let row = fields!(&scoped, order_id);
verifier.assert(scoped, &[unique(row.order_id)])
```

Check names at compile time when the adapter exposes them in its types.
If names are available only at runtime, validate them during preparation.
Resolve the mapping against each rendered statement. Never guess names
from columns, argument order or sample values. Reject unknown or ambiguous
names and suggest positional overrides when the mapping is unavailable.

### Positional parameters

Every adapter and the raw SQL entry points accept an ordered list. In PostgreSQL, the
first entry controls `$1` and the second controls `$2`, regardless of the
order in which they appear in the SQL. These examples express the same
store restriction as the named versions.

```ts
const scoped = sqlws.withParams(query, [
  sqlws.symbolic(),
  sqlws.fixed(42),
])
await verifier.assert(scoped, law => [law.unique("orderId")])
```

```rust
let scoped = sqlws_rs::with_params(query, [Param::symbolic(), Param::fixed(42)]);
let row = fields!(&scoped, order_id);
verifier.assert(scoped, &[unique(row.order_id)])
```

Omitted trailing positions remain symbolic. Use `symbolic()` to skip an
earlier position. For plain SQL, wrap the statement in the same way and
pass it to `assertSql` or `assert_sql`.

### When a builder reorders filters

The same overrides can check different claims after a change to the
builder. Both IDs are integers, so a type check alone cannot catch the swap.

| Rendered filter | Named override for `storeId` | Positional override for `$2` |
| --- | --- | --- |
| `customer_id = $1 AND store_id = $2` | Store 42, every customer | Store 42, every customer |
| `store_id = $1 AND customer_id = $2` | Store 42, every customer | Customer 42, every store |

Show the resolved positions, any known names and the fixed values in the
report so callers can see exactly what the proof covers.

### Resolving parameters in Rust

For the original statement, both forms produce the same constraints in
Rust. `$1` ranges over its permitted domain and `$2` is fixed at `42`.
Reject overrides for absent positions and incompatible values before solving.

- Represent parameters explicitly in the [scalar IR](../crates/ir/src/expression.rs).
  Infer a type from unambiguous SQL context or accept an explicit declaration.
  Report conflicting or unresolved types before solving.
- Reuse one value for every occurrence of `$1` across all rows, the output
  plan and every probe. Repeating `$1` consumes one list entry.
- Distinct positions vary independently and may take equal values. If the
  adapter establishes that one scalar input supplies several positions,
  use one value for the whole group, including when symbolic. Report that
  link and reject conflicting fixed values for the same input.
- Include `NULL` unless the declared parameter domain excludes it. Preserve SQL
  three-valued logic. Return the solver's assignment with a counterexample.

### Query branches

A parameter can vary a value. Application code can also change the statement
itself, for example by adding a store filter only when a store is selected.
Register the resulting statements as separate cases. Here the second query
has one placeholder for the store.

```ts
await verifier.assertEach(
  {
    allOrders: listOrders(db),
    store42: sqlws.withParams(listOrders(db, 42), [sqlws.fixed(42)]),
  },
  law => [law.unique("orderId")],
)
```

For `assertEach`, the editor offers only properties selected by every case.
Each case resolves its own projection and parameters. To check the filtered
branch for every store, pass `listOrders(db, 42)` directly. The sample
value selects the branch and `$1` stays symbolic.

A future discovery command could list observed statements, their laws and
results, including unsupported or unchecked queries.
Source scanning can also find complete SQL literals. Leave unresolved builder
logic to the host language and its ORM.

## Acceptance criteria

The [Rust integration tests](../crates/sqlws-rs/tests) and the
[TypeScript suite](../packages/node/test) cover the application APIs.
Automatic discovery and comparisons with live database executions remain
separate from these offline checks.

1. Support typed laws in Rust. Check that each query law and its equivalent
   SQL directive produce the same claims under the same schema and bound.
   Cover optional arguments, composite keys and different input and output
   key names. Bind programmatic axioms and TOML axioms identically. Adding,
   editing or omitting `because` must leave the bound claims unchanged.
   Reject unknown columns before solving. Include the optional Rust
   `schema!` macro in the first release. A TOML-only rename must flag stale
   keys at compile time. The macro and plain TOML paths must produce the
   same claims for equivalent inputs.
2. Support named and positional parameter overrides in both languages.
   Both store examples must produce identical constraints. Cover omitted
   parameters, repeated placeholders, independent positions with equal
   samples, shared inputs, nullability and replay of counterexamples. Reject
   unknown names, extra positions and conflicting values or types. Reorder
   the two filters and confirm that a named override follows the store
   while a positional override stays on `$2`.
   The pricing example should distinguish the base and derived verifiers and
   still expose the inclusive-endpoint bug in both languages.
3. Require editor feedback for invalid and renamed TypeScript keys and
   [Rust field, table and row mismatches](#where-rust-reports-a-mistake).
   Reject stale aliases and reordered positional projections before solving.
   Include optional TypeScript generation in the first release. After
   renaming `payments.order_id` and regenerating, TypeScript must flag
   stale `by.input` references. Removing a foreign key without changing
   column names must still fail `generate --check` until regeneration.
   Equivalent ORM, generated and plain file schemas must yield the same claims.
   Verify that a file-backed check retains typed builder outputs and can
   also run with SQL alone when no ORM integration is available. Reject
   mismatched builders without attempting another adapter.
   Exercise raw SQL, Drizzle, TypeORM, SQLx and SeaORM. The first cross-language
   milestone is the same order report in Drizzle and SQLx. Both must expose
   the unpaid-order bug and prove the corrected query through bound three.
4. Ship the asynchronous Node binding and test assertions. Check parity with
   Rust for proofs, violations, diagnostics and exact numeric values.
5. Expand the [supported SQL subset](../README.md#supported-sql-subset) using
   actual generated queries. Prioritize `IN`, result naming, ordering and
   pagination. Reject any form whose semantics the verifier cannot model.
6. Add version-tested Prisma and Diesel adapters, test-time capture and
   discovery. Compare rendered SQL with the statements executed in integration
   tests, including calls that issue multiple statements.

Across these stages, cover empty tables, duplicate rows and `NULL` values.
Compare the meaning of counterexamples across clients. Several different
counterexamples can witness the same violation at the same bound.
