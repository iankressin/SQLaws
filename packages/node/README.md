# @sqlws/node

Check the SQL your TypeScript application builds. Pass a query and the laws its rows must satisfy. [sqlws](https://github.com/iankressin/sqlws) proves each law for every input up to a row limit, or shows the rows that break it. Checks need no database and never run your query.

```sh
npm install @sqlws/node
```

Use Node.js 20.19 or later. npm installs a matching native verifier with Z3 included.
Keep optional dependencies enabled. You can disable install scripts. No Rust toolchain,
separate CLI, or database server is required.

| Platform | Architectures |
| --- | --- |
| macOS 13.3 or later | Apple silicon and Intel |
| Linux with glibc 2.28 or later | x64 and arm64 |
| Linux with musl (Alpine) | x64 |
| Windows | x64 |

Use the ORM already installed in your application. The adapters support Drizzle 0.44 and 0.45,
TypeORM 0.3.20 or later and 1.x, and Prisma statements or query events.
For raw SQL, pass a schema file to `sqlws.fromFile`.

## Check a Drizzle query

```ts
import { sqlws } from "@sqlws/node"
import { count, eq } from "drizzle-orm"
import { test } from "node:test"
import { db, orders, payments } from "./schema"

const verifier = await sqlws.fromDrizzle({ tables: { orders, payments } })

test("the order report counts payments", async () => {
  const report = db
    .select({ orderId: orders.orderId, paymentCount: count().as("payment_count") })
    .from(orders)
    .leftJoin(payments, eq(orders.orderId, payments.orderId))
    .groupBy(orders.orderId)

  await verifier.assert(report, (law) => [
    law.unique("orderId"),
    law.preservesCount(payments, { output: "paymentCount", by: "orderId" }),
  ])
})
```

This test fails. `COUNT(*)` reports one payment for an order that has none. Use `count(payments.orderId)` and both laws hold.

Your editor offers the properties the query selects and the columns of each input table. Give every SQL expression a label with `.as("…")`. If two selected columns share a name, label one of them too.

If your database client sets `casing`, pass the same value to `fromDrizzle`.

## Check a TypeORM query

```ts
const verifier = await sqlws.fromTypeORM({ dataSource, entities: [Order, Payment] })

await verifier.assert(dataSource.getRepository(Payment).createQueryBuilder("p"), (law) => [
  law.unique("paymentId"),
])
```

Initialize the data source first. This checks the statement `getMany()` sends. Laws judge its SQL rows, before TypeORM merges joined rows into entities. If you call `getRawMany()`, map each property to its SQL label.

```ts
const report = sqlws.withProjection(orderReport(dataSource), {
  orderId: "order_id",
  payments: "payment_count",
})

await verifier.assert(report, (law) => [
  law.preservesCount(Payment, { output: "payments", by: "orderId" }),
])
```

`getMany()` runs two statements when a query has a join and `skip` or `take`. The verifier rejects such a query, so check each statement with `assertSql`.

## Check a Prisma query

Pass the result of [`db.toSql(plan)`](https://www.prisma.io/docs/orm/reference/transactions-and-runtime#dbtosqlplan). It needs no database.

```ts
const verifier = await sqlws.fromPrisma({ schemaFile: "schema.toml" })
const plan = db.sql.public.orders.select("order_id", "customer_id").build()

await verifier.assert(db.toSql(plan), (law) => [law.unique("order_id")])
```

Prisma leaves middleware out of `toSql`. If middleware rewrites your statement, check the final SQL.

For clients with [query events](https://www.prisma.io/docs/orm/v7/prisma-client/observability-and-logging/logging), enable `log: [{ emit: "event", level: "query" }]` on your test client. Capturing events requires running the operation against a test database.

```ts
import type { PrismaQueryEvent } from "@sqlws/node"

const events: PrismaQueryEvent[] = []
prisma.$on("query", (event) => {
  events.push(event)
})
```

One call can send several statements. Check that the expected event was captured and pass each statement to `assert` with its own laws.

If the statement has `OFFSET $2` and the application guarantees a zero offset, use `sqlws.withParams(event, [sqlws.symbolic(), sqlws.fixed(0)])`. Other offsets raise `CheckError`. The adapter never infers a zero offset from an observed value.

`fromPrisma` does not read your Prisma schema. Pass a `schemaFile` or a generated `schema`. It reads only the SQL text, never the values in `params`. Laws use the SQL labels of the result, such as `order_id`. Use `withProjection` to give them other names.

## Check plain SQL

```ts
const verifier = await sqlws.fromFile("schema.toml")

await verifier.assertSql(reportSql, (law) => [
  law.unique("order_id"),
  law.preservesCount("payments", { output: "payment_count", by: "order_id" }),
])
```

Use SQL names here. Every verifier has `assertSql`.

To check table and column names as you type, generate them from the schema file.

```sh
npx @sqlws/node generate --schema schema.toml --lang typescript
```

```ts
import { payments, schema } from "./sqlws.generated"

const verifier = await sqlws.fromSchema(schema)

await verifier.assertSql(reportSql, (law) => [
  law.preservesCount(payments, { output: "payment_count", by: "order_id" }),
])
```

Run the command with `--check` in CI to catch a stale file.

## Choose the schema

`fromDrizzle` and `fromTypeORM` read your tables, primary keys, unique constraints and single-column foreign keys. They cannot express checks, partial indexes or composite foreign keys. The report lists each constraint they leave out.

To use a [schema file](https://github.com/iankressin/sqlws#schema--axioms-schematoml) for all tables and constraints instead, pass `schemaFile`. You can drop `tables` or `entities` and name input tables in SQL. You can also pass a generated `schema` in their place.

```ts
const verifier = await sqlws.fromDrizzle({ tables: { orders, payments }, schemaFile: "schema.toml" })
```

## Laws

Return each law or axiom as a separate entry in the callback's array. To reuse
checks, spread the array of declarations. Each law gets its own result.

```ts
await verifier.assertSql("SELECT order_id FROM orders", (law) => {
  const keys = [law.unique("order_id")]
  return [...keys, law.notNull("order_id")]
})
```

| Law | What must hold |
| --- | --- |
| `unique(columns)` | No two rows share a key. |
| `notNull(column)` | The column has no `NULL`. |
| `finite(column)` | For `int`, this is equivalent to `notNull(column)`. A `numeric` column has no `NULL`, `NaN`, `Infinity` or `-Infinity`. |
| `noOverlap({ start, end, by })` | No two periods overlap. |
| `preservesCount(table, { output, by })` | The result counts every input row once. |
| `atMostOnce(table, { output, by })` | The result counts no input row twice. |
| `atLeastOnce(table, { output, by })` | The result misses no input row. |
| `preservesSum(table, { input, output, by })` | The totals match. |

If a key has another name in the result, write `by: { input: "userId", output: "id" }`. Pass a list for several keys.

When one total adds several tables, list the other tables in `plus`. `preservesSum` takes a table and a column for each. The count laws take tables, as in `plus: ["web_orders"]`.

```ts
await verifier.assertSql(totalSql, (law) => [
  law.preservesSum("store_orders", {
    input: "amount",
    plus: [{ table: "web_orders", input: "amount" }],
    output: "total",
  }),
])
```

The [laws guide](https://github.com/iankressin/sqlws#laws) has examples.

## State what you assume

Your application may enforce a rule that the schema does not. `withAxioms` returns a new verifier that assumes it. The first verifier does not change.

```ts
const billing = verifier.withAxioms((axiom) => [
  axiom.noOverlap(prices, {
    start: "startsAt",
    end: "endsAt",
    by: "planId",
    because: "The pricing service rejects overlapping periods for a plan.",
  }),
])
```

The report shows the assumption and your reason. sqlws does not check that your application enforces it.

## Check several queries

```ts
await verifier.assertEach(
  { everyOrder: listOrders(), oneCustomer: listOrders(7) },
  (law) => [law.unique("orderId")],
)
```

You can use only the properties that every query selects.

## Parameters

A parameter stands for every value of its type, and for `NULL`. The sample value you built the query with does not count. Use `withParams` to narrow a parameter for one query.

```ts
sqlws.withParams(query, { storeId: sqlws.fixed(42) })
sqlws.withParams(query, [sqlws.symbolic({ nullable: false }), sqlws.fixed(42)])
```

Names come from `sql.placeholder("storeId")` in Drizzle and `:storeId` in TypeORM. In a list, the first entry is `$1`. Use `symbolic()` to skip a position. Plain SQL and Prisma take only a list. A name or position that the statement lacks raises `CheckError`.

Positions that share a name hold one value. So does a repeated `$1`. If you pass the same JavaScript value twice, Drizzle sends two parameters and sqlws checks them apart. Use one placeholder to link them.

sqlws works out each type from the query. If it cannot, pass `type`: `int`, `bool`, `text`, `numeric`, `date`, `timestamp` or `timestamptz`. Write decimals and dates as text.

```ts
sqlws.fixed("19.99", { type: "numeric" })
sqlws.fixed("2026-01-01", { type: "date" })
```

Some parameters need a fixed value:

- **A `LIMIT` count.** Drizzle sends `.limit(10)` as a parameter, so fix it at `10`.
- **A `LIKE` or `ILIKE` pattern.** Patterns also need `text_collation` in the [schema file](https://github.com/iankressin/sqlws#text-ordering).

sqlws cannot check a parameter compared with a column type it does not model, such as `uuid` or an enum. You can fix such a parameter only at `NULL`.

## Read the result

`assert`, `assertEach` and `assertSql` throw a `ViolationError` if a law fails. Its message shows the parameter values, the input rows and the output rows that break the law. `reports` holds them as data. `verify`, `verifyEach` and `verifySql` return the same reports without throwing.

For a result with `status === "violated"`, `result.witness` identifies the failed probe and its row. `result.counterexample` contains the input tables, output rows and parameter assignments. Integer cells such as `{ Int: "9007199254740993" }` store decimal strings so the result stays exact.

All of them throw a `CheckError` if sqlws cannot check the query, for example because it uses SQL that sqlws does not support. A query never passes unchecked.

Each report lists every parameter with its position, name, type and fixed value, so you can see what a proof covers.

Integers and decimals in a report are strings, so JavaScript cannot round them.

Pass `{ bound: 2 }` as the last argument to change the row limit.
