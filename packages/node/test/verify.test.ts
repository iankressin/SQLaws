import assert from "node:assert/strict"
import { execFile } from "node:child_process"
import { fileURLToPath } from "node:url"
import { test } from "node:test"
import { promisify } from "node:util"

import { count, eq, gt, sql } from "drizzle-orm"
import { integer, numeric, pgTable, text, timestamp, uuid } from "drizzle-orm/pg-core"

import { CheckError, type Report, sqlws, ViolationError } from "../src/index.ts"
import { db, orderReport, orderReportCountingRows, orders, payments } from "./fixtures/drizzle.ts"
import * as generated from "./fixtures/sqlws.generated.ts"
import { offlineDataSource, Order, orderReport as typeOrmReport, Payment } from "./fixtures/typeorm.ts"
import { schemaFile } from "./stub.ts"

const reportSql = (counted: string) => `
  SELECT orders.order_id, COUNT(${counted}) AS payment_count
  FROM orders LEFT JOIN payments ON orders.order_id = payments.order_id
  GROUP BY orders.order_id`

const statuses = ({ results }: Report) => results.map(({ status }) => status)

function requireUnpaidOrder(report: Report) {
  assert.deepEqual(statuses(report), ["proven", "violated"])
  const violation = report.results[1]
  assert.ok(violation?.status === "violated")
  assert.ok(violation.witness.probe >= 0)
  assert.ok(violation.witness.row.length > 0)
  const { inputs, output } = violation.counterexample
  assert.equal(inputs.get("public.orders")?.rows.length, 1)
  assert.deepEqual(inputs.get("public.payments")?.rows, [])
  assert.deepEqual(output.rows[0]?.[1], { Int: "1" })
}

test("raw SQL finds the unpaid order and proves the corrected report", async () => {
  const verifier = await sqlws.fromFile(schemaFile)
  const check = (counted: string) =>
    verifier.verifySql(reportSql(counted), (law) => [
      law.unique("order_id"),
      law.preservesCount("payments", { output: "payment_count", by: "order_id" }),
    ])
  requireUnpaidOrder(await check("*"))
  const proven = await check("payments.order_id")
  assert.deepEqual(statuses(proven), ["proven", "proven"])
  assert.equal(proven.bound, 3)
})

test("a Presto schema binds anonymous parameters and checks finite decimals", async () => {
  const schema = new URL("../../../crates/cli/tests/fixtures/sql/presto/presto.toml", import.meta.url)
  const verifier = await sqlws.fromFile(schema)
  const query = sqlws.withParams(
    "SELECT CAST(? AS BIGINT) AS tag, amount FROM store.sales.offers WHERE id = ?",
    [sqlws.symbolic(), sqlws.fixed(42)],
  )
  const report = await verifier.verifySql(query, (law) => [law.finite("AMOUNT"), law.notNull("tag")], { bound: 2 })
  assert.deepEqual(statuses(report), ["proven", "violated"])
  assert.deepEqual(report.parameters.map((parameter) => parameter.position), [1, 2])
  const tag = report.results[1]
  assert.ok(tag?.status === "violated")
  assert.equal(tag.counterexample.parameters.get(1), "Null")
  assert.deepEqual(tag.counterexample.parameters.get(2), { Int: "42" })
  assert.deepEqual(tag.counterexample.inputs.get("sales.offers")?.rows[0]?.[0], { Int: "42" })
  await assert.rejects(verifier.verifySql("SELECT id FROM offers WHERE id = $1", (law) => [law.unique("id")]), {
    name: "CheckError",
    message: /anonymous/,
  })
})

test("Drizzle finds the unpaid order and proves the corrected report", async () => {
  const verifier = await sqlws.fromDrizzle({ tables: { orders, payments } })
  const check = (query: ReturnType<typeof orderReport>) =>
    verifier.verify(query, (law) => [
      law.unique("orderId"),
      law.preservesCount(payments, { output: "paymentCount", by: "orderId" }),
    ])
  requireUnpaidOrder(await check(orderReportCountingRows()))
  const proven = await check(orderReport())
  assert.deepEqual(statuses(proven), ["proven", "proven"])
  assert.deepEqual(new Set(proven.assumptions.map(({ source }) => source)), new Set(["adapter"]))
})

test("TypeORM finds the unpaid order and proves the corrected report", async () => {
  const dataSource = await offlineDataSource()
  const verifier = await sqlws.fromTypeORM({ dataSource, entities: [Order, Payment] })
  const check = (counted: "p.paymentId" | "*") =>
    verifier.verify(
      sqlws.withProjection(typeOrmReport(dataSource, counted), { orderId: "order_id", payments: "payment_count" }),
      (law) => [law.unique("orderId"), law.preservesCount(Payment, { output: "payments", by: "orderId" })],
    )
  requireUnpaidOrder(await check("*"))
  assert.deepEqual(statuses(await check("p.paymentId")), ["proven", "proven"])
})

test("TypeORM entity queries prove laws on their own labels", async () => {
  const dataSource = await offlineDataSource()
  const verifier = await sqlws.fromTypeORM({ dataSource, entities: [Order, Payment] })
  const query = dataSource.getRepository(Payment).createQueryBuilder("p").innerJoin("p.order", "o")
  await verifier.assert(query, (law) => [
    law.unique("paymentId"),
    law.preservesCount(Payment, { by: ["paymentId", "orderId"] }),
  ])
})

test("extracted, generated and file schemas reach the same verdicts", async () => {
  const extracted = await sqlws.fromDrizzle({ tables: { orders, payments } })
  const fromFile = await sqlws.fromDrizzle({ tables: { orders, payments }, schemaFile })
  const fromNames = await sqlws.fromDrizzle({ schema: generated.schema })
  const query = orderReport()
  const reports = [
    await extracted.verify(query, (law) => [law.preservesCount(payments, { output: "paymentCount", by: "orderId" })]),
    await fromFile.verify(query, (law) => [law.preservesCount(payments, { output: "paymentCount", by: "orderId" })]),
    await fromNames.verify(query, (law) => [
      law.preservesCount(generated.payments, {
        output: "paymentCount",
        by: { input: "order_id", output: "orderId" },
      }),
    ]),
  ]
  for (const report of reports) {
    assert.deepEqual(report.results, reports[0]?.results)
    assert.deepEqual(
      report.assumptions.map(({ axiom }) => axiom).sort(),
      reports[0]?.assumptions.map(({ axiom }) => axiom).sort(),
    )
  }
})

test("generated names check raw SQL and stay in step with the schema file", async () => {
  const verifier = await sqlws.fromSchema(generated.schema)
  await verifier.assertSql(reportSql("payments.order_id"), (law) => [
    law.unique("order_id"),
    law.preservesCount(generated.payments, { output: "payment_count", by: "order_id" }),
  ])
  const schema = fileURLToPath(schemaFile)
  await promisify(execFile)(process.execPath, [
    fileURLToPath(new URL("../dist/cli.js", import.meta.url)),
    "generate",
    "--schema",
    schema,
    "--lang",
    "typescript",
    "--check",
  ])
})

test("an application axiom changes only the verifier that declares it", async () => {
  const prices = pgTable("prices", {
    planId: integer("plan_id").notNull(),
    startsAt: timestamp("starts_at").notNull(),
    endsAt: timestamp("ends_at").notNull(),
  })
  const at = new Date("2026-01-01T00:00:00Z").toISOString().slice(0, 19).replace("T", " ")
  const activeSql = `SELECT plan_id AS "planId" FROM prices
    WHERE starts_at <= TIMESTAMP '${at}' AND TIMESTAMP '${at}' < ends_at`
  const base = await sqlws.fromDrizzle({ tables: { prices } })
  const because = "The pricing service rejects overlapping periods for the same plan."
  const billing = base.withAxioms((axiom) => [
    axiom.noOverlap(prices, { start: "startsAt", end: "endsAt", by: "planId", because }),
  ])
  const before = await base.verifySql(activeSql, (law) => [law.unique("planId")])
  const after = await billing.verifySql(activeSql, (law) => [law.unique("planId")])
  assert.deepEqual([statuses(before), before.assumptions], [["violated"], []])
  assert.deepEqual(statuses(after), ["proven"])
  assert.deepEqual(
    after.assumptions.map(({ source, because: reason }) => ({ source, reason })),
    [{ source: "application", reason: because }],
  )
  const touching = activeSql.replace("< ends_at", "<= ends_at")
  assert.deepEqual(statuses(await billing.verifySql(touching, (law) => [law.unique("planId")])), ["violated"])
})

test("extracted UUID keys and constraints support proofs", async () => {
  const users = pgTable("users", { id: uuid().primaryKey(), email: text().notNull().unique() })
  const invoices = pgTable("invoices", {
    id: uuid().primaryKey(),
    userId: uuid("user_id")
      .notNull()
      .references(() => users.id),
    amount: numeric({ precision: 12, scale: 2 }).notNull(),
  })
  const verifier = await sqlws.fromDrizzle({ tables: { users, invoices } })
  const perUser = { input: "userId", output: "id" } as const
  const totals = db
    .select({
      id: users.id,
      email: users.email,
      invoices: count(invoices.id).as("invoice_count"),
      amount: sql<string>`sum(${invoices.amount})`.as("amount"),
    })
    .from(users)
    .leftJoin(invoices, eq(users.id, invoices.userId))
    .groupBy(users.id, users.email)
  await verifier.assert(totals, (law) => [
    law.unique("id"),
    law.unique("email"),
    law.preservesCount(invoices, { output: "invoices", by: perUser }),
    law.preservesSum(invoices, { input: "amount", output: "amount", by: perUser }),
  ])
})

test("totals over two tables fail when the query subtracts or leaves out a table", async () => {
  const storeOrders = pgTable("store_orders", { customerId: integer("customer_id"), amount: numeric() })
  const webOrders = pgTable("web_orders", { customerId: integer("customer_id"), paid: integer() })
  const verifier = await sqlws.fromDrizzle({ tables: { storeOrders, webOrders } })
  const total = (operator: "+" | "-") => `
    SELECT COALESCE((SELECT SUM(amount) FROM store_orders), 0) ${operator}
      COALESCE((SELECT SUM(paid) FROM web_orders), 0) AS total,
      (SELECT COUNT(*) FROM store_orders) + (SELECT COUNT(*) FROM web_orders) AS orders`
  const check = (query: string) =>
    verifier.verifySql(query, (law) => [
      law.preservesSum(storeOrders, { input: "amount", output: "total", plus: [{ table: webOrders, input: "paid" }] }),
      law.preservesCount(storeOrders, { output: "orders", plus: [webOrders] }),
    ])
  assert.deepEqual(statuses(await check(total("+"))), ["proven", "proven"])
  assert.deepEqual(statuses(await check(total("-"))), ["violated", "proven"])

  const rows = await verifier.verifySql(
    "SELECT customer_id, amount FROM store_orders UNION ALL SELECT customer_id, paid FROM web_orders",
    (law) => [
      law.preservesCount(storeOrders, { plus: [webOrders], by: { input: "customerId", output: "customer_id" } }),
      law.preservesCount(storeOrders),
    ],
  )
  assert.deepEqual(statuses(rows), ["proven", "violated"])
})

test("a batch keeps the case names in order around a violation", async () => {
  const verifier = await sqlws.fromDrizzle({ tables: { orders, payments } })
  const cases = { counted: orderReport(), rows: orderReportCountingRows() }
  const failure = await verifier
    .assertEach(
      cases,
      (law) => [law.preservesCount(payments, { output: "paymentCount", by: "orderId" })],
      { bound: 2 },
    )
    .then(
      () => undefined,
      (error: unknown) => error,
    )
  assert.ok(failure instanceof ViolationError)
  assert.deepEqual(
    failure.reports.map(({ name, bound }) => [name, bound]),
    [["rows", 2]],
  )
})

test("the verifier accepts every law and axiom field the package sends", async () => {
  const items = pgTable("items", {
    itemId: integer("item_id").primaryKey(),
    amount: integer("amount").notNull(),
    rate: numeric("rate", { precision: 6, scale: 2 }).notNull(),
    startsAt: timestamp("starts_at").notNull(),
    endsAt: timestamp("ends_at").notNull(),
  })
  const copies = pgTable("copies", { itemId: integer("item_id").notNull(), amount: integer("amount").notNull() })
  const base = await sqlws.fromDrizzle({ tables: { items, copies } })
  const verifier = base.withAxioms((axiom) => [
    axiom.unique(copies, "itemId", { nullsDistinct: true, because: "Copied once." }),
    axiom.notNull(copies, "amount"),
    axiom.finite(items, "rate"),
    axiom.noOverlap(items, { start: "startsAt", end: "endsAt", by: "amount" }),
    axiom.foreignKey(copies, "itemId", items, "itemId"),
    axiom.preservesCount(items, copies, { by: "itemId" }),
    axiom.atMostOnce(items, copies, { by: "itemId" }),
    axiom.atLeastOnce(items, copies),
    axiom.preservesSum(items, copies, { input: "amount", output: "amount", by: "itemId" }),
  ])
  const query = db.select().from(items).where(gt(items.amount, items.itemId))
  const { results } = await verifier.verify(
    query,
    (law) => [
      law.unique("itemId", { nullsDistinct: true }),
      law.notNull("amount"),
      law.finite("rate"),
      law.noOverlap({ start: "startsAt", end: "endsAt", by: ["amount"] }),
      law.preservesCount(items, { filtered: true }),
      law.atMostOnce(items, { by: "itemId" }),
      law.atLeastOnce(items, { by: "itemId", filtered: true }),
      law.preservesSum(items, { input: "amount", output: "amount", filtered: true }),
    ],
    { bound: 1 },
  )
  assert.deepEqual(
    results.map(({ status }) => status),
    results.map(() => "proven"),
  )
})

test("problems found by the verifier raise CheckError with its message", async () => {
  const verifier = await sqlws.fromFile(schemaFile)
  for (const [sql, label, message] of [
    ["SELECT order_id FROM orders", "orderId", /orderId/],
    ["-- @law returns(columns = 1)\nSELECT order_id FROM orders", "order_id", /laws are supplied separately/],
    ["SELECT nothing FROM orders", "nothing", /nothing/],
    ["DELETE FROM orders", "order_id", /./],
  ] as const) {
    await assert.rejects(verifier.assertSql(sql, (law) => [law.unique(label)]), (error) => {
      assert.ok(error instanceof CheckError)
      assert.match(error.message, message)
      return true
    })
  }
})
