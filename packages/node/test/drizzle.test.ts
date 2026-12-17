import assert from "node:assert/strict"
import { test } from "node:test"

import { eq, sql } from "drizzle-orm"
import {
  check,
  foreignKey,
  index,
  integer,
  numeric,
  pgSchema,
  pgTable,
  primaryKey,
  serial,
  text,
  timestamp,
  unique,
  uniqueIndex,
  uuid,
  varchar,
} from "drizzle-orm/pg-core"

import { sqlws } from "../src/index.ts"
import { db, orderReport, orders, payments } from "./fixtures/drizzle.ts"
import { onlyQuery, schemaFile, captureRequest } from "./stub.ts"

test("result and input properties become the names in the rendered SQL", async (t) => {
  const request = captureRequest(t)
  const verifier = await sqlws.fromDrizzle({ tables: { orders, payments } })
  await verifier.assert(orderReport(), (law) => [
    law.unique("orderId"),
    law.preservesCount(payments, { output: "paymentCount", by: "orderId" }),
  ])
  assert.deepEqual(onlyQuery(request()), {
    name: "query",
    sql: 'select "orders"."order_id", count("payments"."order_id") as "payment_count" from "orders" left join "payments" on "orders"."order_id" = "payments"."order_id" group by "orders"."order_id"',
    laws: [
      { columns: ["order_id"] },
      {
        kind: "preserves_count",
        count: { input: { name: "payments" }, output: "payment_count", by: [["order_id", "order_id"]] },
      },
    ],
    projection: [
      { field: "orderId", column: "order_id" },
      { field: "paymentCount", column: "payment_count" },
    ],
  })
})

test("table definitions supply columns, keys and foreign keys", async (t) => {
  const request = captureRequest(t)
  const verifier = await sqlws.fromDrizzle({ tables: { orders, payments } })
  const report = await verifier.verify(orderReport(), (law) => [law.unique("orderId")])
  assert.deepEqual(request().schema, {
    tables: [
      {
        name: "orders",
        columns: [
          { name: "order_id", type: "int", nullable: false },
          { name: "customer_id", type: "int", nullable: false },
        ],
      },
      {
        name: "payments",
        columns: [
          { name: "payment_id", type: "int", nullable: false },
          { name: "order_id", type: "int", nullable: false },
        ],
      },
    ],
    axioms: [
      { table: { name: "orders" }, constraint: { columns: ["order_id"], nullsDistinct: false } },
      { table: { name: "payments" }, constraint: { columns: ["payment_id"], nullsDistinct: false } },
      {
        child: { name: "payments" },
        childColumn: "order_id",
        parent: { name: "orders" },
        parentColumn: "order_id",
      },
    ],
  })
  assert.equal(report.schemaSource, "Drizzle table definitions")
  assert.deepEqual(report.omittedConstraints, [])
})

test("only constraints sqlws can state in full become axioms", async (t) => {
  const request = captureRequest(t)
  const plans = pgSchema("billing").table(
    "plans",
    {
      region: text().notNull(),
      code: varchar({ length: 8 }),
      slug: text().unique("plans_slug", { nulls: "not distinct" }),
      email: text().unique(),
      parent: integer().references(() => orders.orderId),
      amount: numeric({ precision: 12, scale: 2 }),
      createdAt: timestamp("created_at", { withTimezone: true }),
      tags: text().array(),
      token: uuid(),
    },
    (table) => [
      primaryKey({ columns: [table.region, table.code] }),
      unique().on(table.region, table.email),
      uniqueIndex("plans_token").on(table.token),
      uniqueIndex("plans_active").on(table.email).where(sql`amount > 0`),
      uniqueIndex("plans_lower").on(sql`lower(${table.email})`),
      index("plans_amount").on(table.amount),
      check("plans_positive", sql`amount > 0`),
      foreignKey({
        name: "plans_self",
        columns: [table.region, table.code],
        foreignColumns: [table.region, table.code],
      }),
    ],
  )
  const verifier = await sqlws.fromDrizzle({ tables: { plans } })
  const { omittedConstraints } = await verifier.verify(db.select({ code: plans.code }).from(plans), (law) => [
    law.notNull("code"),
  ])
  const table = { name: "plans", schema: "billing" }
  assert.deepEqual(request().schema, {
    tables: [
      {
        schema: "billing",
        name: "plans",
        columns: [
          { name: "region", type: "text", nullable: false },
          { name: "code", type: "text", nullable: false },
          { name: "slug", type: "text", nullable: true },
          { name: "email", type: "text", nullable: true },
          { name: "parent", type: "int", nullable: true },
          { name: "amount", type: "numeric(12,2)", nullable: true },
          { name: "created_at", type: "timestamptz", nullable: true },
          { name: "tags", type: "opaque", nullable: true },
          { name: "token", type: "opaque", nullable: true },
        ],
      },
    ],
    axioms: [
      { table, constraint: { columns: ["region", "code"], nullsDistinct: false } },
      { table, constraint: { columns: ["slug"], nullsDistinct: false } },
      { table, constraint: { columns: ["email"], nullsDistinct: true } },
      { table, constraint: { columns: ["region", "email"], nullsDistinct: true } },
      { table, constraint: { columns: ["token"], nullsDistinct: true } },
    ],
  })
  assert.deepEqual(
    omittedConstraints.map((constraint) => constraint.split(" on ")[0]),
    [
      "check plans_positive",
      "unique index plans_active",
      "unique index plans_lower",
      "foreign key plans_parent_orders_order_id_fk",
      "foreign key plans_self",
    ],
  )
})

test("a schema file replaces every extracted table and constraint", async (t) => {
  const request = captureRequest(t)
  const verifier = await sqlws.fromDrizzle({ tables: { orders, payments }, schemaFile })
  const report = await verifier.verify(orderReport(), (law) => [law.preservesCount(payments, { by: "orderId" })])
  const { schema, queries } = request()
  assert.deepEqual(Object.keys(schema), ["toml"])
  assert.deepEqual(queries[0]?.laws, [
    { kind: "preserves_count", count: { input: { name: "payments" }, by: [["order_id", "order_id"]] } },
  ])
  assert.equal(report.schemaSource, String(schemaFile))
})

test("the casing option names columns as the database client does", async (t) => {
  const request = captureRequest(t)
  const seats = pgTable("seats", { seatId: serial().primaryKey(), eventId: integer().notNull() })
  const verifier = await sqlws.fromDrizzle({ tables: { seats }, casing: "snake_case" })
  await verifier.assert(db.select({ id: seats.seatId }).from(seats), (law) => [
    law.unique("id"),
    law.atMostOnce(seats, { by: { input: "seatId", output: "id" } }),
  ])
  const { schema, queries } = request()
  assert.deepEqual(queries[0]?.projection, [{ field: "id", column: "seat_id" }])
  assert.deepEqual(queries[0]?.laws[1], { kind: "at_most_once", count: { input: { name: "seats" }, by: [["seat_id", "seat_id"]] } })
  assert.match(JSON.stringify(schema), /"event_id"/)
})

test("withProjection names results that Drizzle does not label", async (t) => {
  const request = captureRequest(t)
  const verifier = await sqlws.fromDrizzle({ tables: { orders } })
  const query = db.select({ total: sql<number>`count(*)` }).from(orders)
  const unlabeled: never[] = ["total" as never]
  await assert.rejects(
    verifier.verify(query, (law) => unlabeled.map((key) => law.notNull(key))),
    { name: "CheckError", message: /"total" has no SQL label\. Add \.as/ },
  )
  await verifier.assert(sqlws.withProjection(query, { total: "count" }), (law) => [law.notNull("total")])
  assert.deepEqual(onlyQuery(request()).projection, [{ field: "total", column: "count" }])
})

test("assertEach checks each case and reports only the failures", async (t) => {
  const request = captureRequest(t)
  const verifier = await sqlws.fromDrizzle({ tables: { orders } })
  const listOrders = (customer?: number) => {
    const query = db.select({ orderId: orders.orderId }).from(orders).$dynamic()
    return customer === undefined ? query : query.where(eq(orders.customerId, customer))
  }
  const cases = { all: listOrders(), customer: sqlws.withParams(listOrders(7), [sqlws.fixed(7)]) }
  await verifier.assertEach(cases, (law) => [law.unique("orderId")], { bound: 2 })
  assert.deepEqual(
    request().queries.map(({ name, bound, parameters }) => ({ name, bound, parameters })),
    [
      { name: "all", bound: 2, parameters: undefined },
      { name: "customer", bound: 2, parameters: [{ position: 1, fixed: { Int: "7" } }] },
    ],
  )
  await assert.rejects(verifier.assertEach({}, () => []), { name: "CheckError", message: /no queries/ })
})

test("a builder or table from elsewhere stops the check", async (t) => {
  captureRequest(t)
  const verifier = await sqlws.fromDrizzle({ tables: { orders } })
  const insert: unknown = db.insert(orders).values({ orderId: 1, customerId: 1 })
  assert.throws(() => verifier["source"].resolveTable(payments), { name: "CheckError", message: /fromDrizzle/ })
  await assert.rejects(
    verifier.verify(insert as ReturnType<typeof orderReport>, (law) => [law.unique("orderId")]),
    { name: "CheckError", message: /PostgreSQL select builders/ },
  )
})
