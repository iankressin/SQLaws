import assert from "node:assert/strict"
import { test } from "node:test"

import { and, eq, sql } from "drizzle-orm"

import { type ParameterType, sqlws } from "../src/index.ts"
import { db, orders } from "./fixtures/drizzle.ts"
import { onlyQuery, schemaFile, captureRequest } from "./stub.ts"

const open = () => sqlws.fromDrizzle({ tables: { orders } })

test("unknown parameter types and misspelled options cannot fall back to inference", async () => {
  const verifier = await sqlws.fromFile(schemaFile)
  const statement = "SELECT order_id FROM orders WHERE order_id = $1"
  const misspelled = { type: "int", nulable: false } as const
  const unsupported = sqlws.symbolic({ type: "decimal" as ParameterType })
  for (const [input, message] of [[misspelled, /nulable/], [unsupported, /decimal/]] as const) {
    const query = sqlws.withParams(statement, [input])
    await assert.rejects(verifier.assertSql(query, (law) => [law.unique("order_id")]), { name: "CheckError", message })
  }
})

test("untyped overrides cannot silently choose one of several fixed values", async () => {
  const verifier = await sqlws.fromFile(schemaFile)
  const sql = "SELECT order_id FROM orders WHERE order_id = $1"
  for (const fixed of [{ Int: "1", Text: "2" }, { Bool: false, Int: "1" }, { Text: "2", Bool: true }, {}, null]) {
    const query = sqlws.withParams(sql, [{ fixed: fixed as never }])
    await assert.rejects(verifier.verifySql(query, (law) => [law.unique("order_id")]), {
      name: "CheckError",
      message: /Parameter \$1 must have exactly one fixed value/,
    })
  }
})

test("a literal NULL override reaches the verifier", async () => {
  const verifier = await sqlws.fromFile(schemaFile)
  const query = sqlws.withParams("SELECT order_id FROM orders WHERE order_id = $1", [{ fixed: "Null" }])
  const report = await verifier.verifySql(query, (law) => [law.unique("order_id")])
  assert.equal(report.parameters[0]?.fixed, "Null")
})

function lookup() {
  return db
    .select({ orderId: orders.orderId })
    .from(orders)
    .where(and(eq(orders.customerId, sql.placeholder("customer")), eq(orders.orderId, sql.placeholder("order"))))
}

test("a named override follows its parameter to the rendered position", async (t) => {
  const request = captureRequest(t)
  const verifier = await open()
  const query = sqlws.withParams(lookup(), { order: sqlws.fixed(42) })
  await verifier.assert(query, (law) => [law.unique("orderId")])
  assert.deepEqual(onlyQuery(request()).parameters, [
    { position: 1, name: "customer" },
    { position: 2, name: "order", fixed: { Int: "42" } },
  ])
})

test("one name at several positions stays one input", async (t) => {
  const request = captureRequest(t)
  const verifier = await open()
  const id = sql.placeholder("id")
  const query = db
    .select({ orderId: orders.orderId })
    .from(orders)
    .where(and(eq(orders.customerId, id), eq(orders.orderId, id)))
  await verifier.assert(sqlws.withParams(query, { id: sqlws.symbolic({ nullable: false }) }), (law) => [
    law.unique("orderId"),
  ])
  assert.deepEqual(onlyQuery(request()).parameters, [
    { position: 1, name: "id", nullable: false },
    { position: 2, name: "id", nullable: false },
  ])
})

test("sample values stay out of the request", async (t) => {
  const request = captureRequest(t)
  const verifier = await open()
  const query = db.select({ orderId: orders.orderId }).from(orders).where(eq(orders.customerId, 31337))
  await verifier.assert(query, (law) => [law.unique("orderId")])
  const sent = onlyQuery(request())
  assert.equal(sent.parameters, undefined)
  assert.match(sent.sql, /\$1/)
  assert.doesNotMatch(JSON.stringify(sent), /31337/)
})

test("every listed position reaches sqlws, even one without a restriction", async (t) => {
  const request = captureRequest(t)
  const verifier = await sqlws.fromFile(schemaFile)
  const query = sqlws.withParams("SELECT order_id FROM orders WHERE a = $1 AND b = $2 AND c = $3 AND d = $4", [
    sqlws.symbolic(),
    sqlws.fixed(2n ** 70n),
    sqlws.fixed("it's"),
    sqlws.fixed(null, { type: "date" }),
  ])
  await verifier.assertSql(query, (law) => [law.unique("order_id")])
  assert.deepEqual(onlyQuery(request()).parameters, [
    { position: 1 },
    { position: 2, fixed: { Int: "1180591620717411303424" } },
    { position: 3, fixed: { Text: "it's" } },
    { position: 4, fixed: "Null", type: "date" },
  ])
})

test("an unknown parameter name stops the check", async (t) => {
  captureRequest(t)
  const verifier = await open()
  const query = sqlws.withParams(lookup(), { store: sqlws.fixed(1) })
  await assert.rejects(
    verifier.verify(query, (law) => [law.unique("orderId")]),
    { name: "CheckError", message: /"store".*customer, order.*by position/ },
  )
})

test("a query takes its overrides in one call", () => {
  const once = sqlws.withParams(lookup(), { order: sqlws.fixed(42) })
  assert.throws(() => sqlws.withParams(once, { customer: sqlws.fixed(7) }), {
    name: "CheckError",
    message: /already has parameter overrides/,
  })
})

test("fixed rejects numbers that JavaScript cannot hold exactly", () => {
  for (const value of [0.1, Number.MAX_SAFE_INTEGER + 1, Number.NaN, Number.POSITIVE_INFINITY]) {
    assert.throws(() => sqlws.fixed(value), { name: "CheckError" })
  }
})
