# @sqlws/node

Check the SQL your TypeScript application builds. Pass a query and the laws its rows must satisfy. [sqlws](https://github.com/iankressin/sqlws) proves each law for every input up to a row limit, or shows the rows that break it. Checks need no database and never run your query.

You need Node 20.19 or later and the `sqlws` command. Set `SQLWS_BIN` to its path if it is not on your `PATH`. The package works with Drizzle 0.44 and 0.45, and with TypeORM 0.3.20 or later and 1.x.

To try this checkout, build the CLI and the local package from the repository root. To run the TypeScript test sources directly, use Node 22.18 or later.

```sh
cargo build -p sqlws
npm ci --prefix packages/node
npm run build --prefix packages/node
SQLWS_BIN="$PWD/target/debug/sqlws" npm test --prefix packages/node
```

In the consuming application, use `npm install --save-dev /path/to/sqlws/packages/node` and point `SQLWS_BIN` at the binary you built.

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
sqlws generate --schema schema.toml --lang typescript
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

| Law | What must hold |
| --- | --- |
| `unique(columns)` | No two rows share a key. |
| `notNull(column)` | The column has no `NULL`. |
| `finite(column)` | The column has no `NaN` or infinity. |
| `noOverlap({ start, end, by })` | No two periods overlap. |
| `preservesCount(table, { output, by })` | The result counts every input row once. |
| `atMostOnce(table, { output, by })` | The result counts no input row twice. |
| `atLeastOnce(table, { output, by })` | The result misses no input row. |
| `preservesSum(table, { input, output, by })` | The totals match. |

If a key has another name in the result, write `by: { input: "userId", output: "id" }`. Pass a list for several keys. The [laws guide](https://github.com/iankressin/sqlws#laws) has examples.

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

> **sqlws cannot check queries with parameters yet.** A check that sends one throws `CheckError`. The functions below describe the request, so your tests will not need to change. Drizzle also sends `limit` and compared values as parameters.

A parameter stands for any value, whatever sample value you built the query with. Use `withParams` to fix one.

```ts
sqlws.withParams(query, { storeId: sqlws.fixed(42) })
sqlws.withParams(query, [sqlws.symbolic(), sqlws.fixed(42)])
```

Names come from `sql.placeholder("storeId")` in Drizzle and `:storeId` in TypeORM. In a list, the first entry is `$1`. Plain SQL takes a list.

## Read the result

`assert`, `assertEach` and `assertSql` throw a `ViolationError` if a law fails. Its message shows the input and output rows, and `reports` holds them as data. `verify`, `verifyEach` and `verifySql` return the same reports without throwing.

All of them throw a `CheckError` if sqlws cannot check the query, for example because it uses SQL that sqlws does not support. A query never passes unchecked.

Integers and decimals in a report are strings, so JavaScript cannot round them.

Pass `{ bound: 2 }` as the last argument to change the row limit.
