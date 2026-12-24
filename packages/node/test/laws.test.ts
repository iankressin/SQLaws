import assert from "node:assert/strict"
import { test } from "node:test"

import { CheckError, defineSchema, sqlws } from "../src/index.ts"
import { onlyQuery, schemaFile, captureRequest } from "./stub.ts"

const sql = "SELECT order_id, payment_count FROM report"

test("array spread preserves both results and merging the laws into one object fails", async () => {
  const verifier = await sqlws.fromFile(schemaFile)
  const statement = "SELECT order_id, NULL::int AS missing FROM orders"
  const report = await verifier.verifySql(statement, (law) => {
    const keys = [law.unique("order_id")]
    return [...keys, law.notNull("missing")]
  })
  assert.deepEqual(report.results.map(({ status }) => status), ["proven", "violated"])
  await assert.rejects(
    verifier.assertSql(statement, (law) => [Object.assign({}, law.unique("order_id"), law.notNull("missing"))]),
    { name: "CheckError", message: /separate list entries/ },
  )
})

test("withAxioms rejects two assumptions merged into one object", async () => {
  const verifier = await sqlws.fromFile(schemaFile)
  assert.throws(
    () => verifier.withAxioms((axiom) => [
      Object.assign({}, axiom.unique("orders", "order_id"), axiom.notNull("orders", "customer_id")),
    ]),
    { name: "CheckError", message: /separate list entries/ },
  )
})

test("each law reaches sqlws with its own fields", async (t) => {
  const request = captureRequest(t)
  const verifier = await sqlws.fromFile(schemaFile)
  await verifier.assertSql(sql, (law) => [
    law.unique("order_id"),
    law.unique(["order_id", "payment_count"], { nullsDistinct: true }),
    law.notNull("order_id"),
    law.finite("payment_count"),
    law.noOverlap({ start: "starts_at", end: "ends_at", by: "order_id" }),
    law.preservesCount("payments"),
    law.preservesCount({ schema: "billing", name: "payments" }, { output: "payment_count", by: "order_id" }),
    law.atMostOnce("payments", { by: { input: "order_id", output: "id" }, filtered: true }),
    law.atLeastOnce("payments", { by: ["order_id", { input: "store_id", output: "store" }] }),
    law.preservesSum("payments", { input: "amount", output: "total", by: "order_id" }),
    law.preservesCount("payments", { plus: ["refunds", { schema: "billing", name: "credits" }] }),
    law.preservesSum("payments", { input: "amount", output: "total", plus: [{ table: "refunds", input: "value" }] }),
  ])
  const input = { name: "payments" }
  assert.deepEqual(onlyQuery(request()).laws, [
    { columns: ["order_id"] },
    { columns: ["order_id", "payment_count"], nullsDistinct: true },
    { kind: "not_null", column: "order_id" },
    { kind: "finite", column: "payment_count" },
    { start: "starts_at", end: "ends_at", by: ["order_id"] },
    { kind: "preserves_count", count: { input } },
    {
      kind: "preserves_count",
      count: { input: { ...input, schema: "billing" }, output: "payment_count", by: [["order_id", "order_id"]] },
    },
    { kind: "at_most_once", count: { input, by: [["order_id", "id"]], filtered: true } },
    { kind: "at_least_once", count: { input, by: [["order_id", "order_id"], ["store_id", "store"]] } },
    { count: { input, by: [["order_id", "order_id"]] }, inputColumn: "amount", outputColumn: "total" },
    {
      kind: "preserves_count",
      count: { input, plus: [{ table: { name: "refunds" } }, { table: { name: "credits", schema: "billing" } }] },
    },
    {
      count: { input, plus: [{ table: { name: "refunds" }, column: "value" }] },
      inputColumn: "amount",
      outputColumn: "total",
    },
  ])
})

test("each axiom reaches sqlws with its reason", async (t) => {
  const request = captureRequest(t)
  const base = await sqlws.fromFile(schemaFile)
  const verifier = base.withAxioms((axiom) => [
    axiom.unique("payments", "order_id", { nullsDistinct: true, because: "One payment per order." }),
    axiom.notNull("payments", "amount"),
    axiom.finite("payments", "amount", { because: "The API rejects NaN." }),
    axiom.noOverlap("prices", { start: "starts_at", end: "ends_at", by: ["plan_id"], because: "Checked on save." }),
    axiom.foreignKey("payments", "order_id", { schema: "sales", name: "orders" }, "id"),
    axiom.preservesCount("orders", "invoices", { by: { input: "order_id", output: "id" } }),
    axiom.atMostOnce("orders", "invoices"),
    axiom.atLeastOnce("orders", "invoices", { output: "order_count" }),
    axiom.preservesSum("payments", "invoices", { input: "amount", output: "total", because: "Nightly audit." }),
  ])
  await verifier.assertSql(sql, (law) => [law.unique("order_id")])
  const payments = { name: "payments" }
  const invoices = { name: "invoices" }
  const tables = { input: { name: "orders" }, output: invoices }
  assert.deepEqual(request().axioms, [
    {
      axiom: { table: payments, constraint: { columns: ["order_id"], nullsDistinct: true } },
      because: "One payment per order.",
    },
    { axiom: { table: payments, constraint: { kind: "not_null", column: "amount" } } },
    {
      axiom: { table: payments, constraint: { kind: "finite", column: "amount" } },
      because: "The API rejects NaN.",
    },
    {
      axiom: {
        table: { name: "prices" },
        constraint: { start: "starts_at", end: "ends_at", by: ["plan_id"] },
      },
      because: "Checked on save.",
    },
    {
      axiom: {
        child: payments,
        childColumn: "order_id",
        parent: { name: "orders", schema: "sales" },
        parentColumn: "id",
      },
    },
    { axiom: { kind: "preserves_count", tables: { ...tables, by: [["order_id", "id"]] } } },
    { axiom: { kind: "at_most_once", tables } },
    { axiom: { kind: "at_least_once", tables, output: "order_count" } },
    {
      axiom: { tables: { input: payments, output: invoices }, inputColumn: "amount", outputColumn: "total" },
      because: "Nightly audit.",
    },
  ])
})

test("withAxioms leaves the original verifier unchanged", async (t) => {
  const request = captureRequest(t)
  const base = await sqlws.fromFile(schemaFile)
  const first = base.withAxioms((axiom) => [axiom.notNull("orders", "order_id")])
  const second = first.withAxioms((axiom) => [axiom.notNull("orders", "customer_id")])
  for (const [verifier, expected] of [
    [base, 0],
    [first, 1],
    [second, 2],
  ] as const) {
    await verifier.assertSql(sql, (law) => [law.unique("order_id")])
    assert.equal(request().axioms.length, expected)
  }
})

test("raw SQL sends no projection, parameters or bound of its own", async (t) => {
  const request = captureRequest(t)
  const verifier = await sqlws.fromFile(schemaFile)
  await verifier.assertSql(sql, (law) => [law.unique("order_id")], { name: "order report" })
  assert.deepEqual(onlyQuery(request()), {
    name: "order report",
    sql,
    laws: [{ columns: ["order_id"] }],
  })
})

test("a query without laws cannot pass", async (t) => {
  captureRequest(t)
  const verifier = await sqlws.fromFile(schemaFile)
  await assert.rejects(verifier.assertSql(sql, () => []), new CheckError("Declare at least one law for query."))
})

test("a missing schema file names its path", async () => {
  await assert.rejects(sqlws.fromFile("missing.toml"), { name: "CheckError", message: /missing\.toml/ })
})

test("a generated schema supplies its TOML and checks input names", async (t) => {
  const request = captureRequest(t)
  const schema = defineSchema("snapshot", [
    { schema: "public", name: "payments", columns: ["order_id"] },
    { schema: "public", name: "__proto__", columns: ["__proto__"] },
  ])
  const verifier = await sqlws.fromSchema(schema)
  await verifier.assertSql(sql, (law) => [
    law.preservesCount(schema.tables.public.payments, { by: "order_id" }),
    law.preservesCount(schema.tables.public["__proto__"], { by: { input: "__proto__", output: "order_id" } }),
  ])
  const sent = request()
  assert.deepEqual(sent.schema, { toml: "snapshot" })
  assert.deepEqual(onlyQuery(sent).laws, [
    { kind: "preserves_count", count: { input: { name: "payments", schema: "public" }, by: [["order_id", "order_id"]] } },
    { kind: "preserves_count", count: { input: { name: "__proto__", schema: "public" }, by: [["__proto__", "order_id"]] } },
  ])
  const stale: string = "orderId"
  const { column } = verifier["source"].resolveTable(schema.tables.public.payments)
  assert.throws(() => column(stale), { name: "CheckError", message: /"orderId" in public\.payments.*order_id/ })
})
