import assert from "node:assert/strict"
import { test } from "node:test"

import { CheckError, defineSchema, sqlws } from "../src/index.ts"
import { onlyQuery, schemaFile, stubSqlws } from "./stub.ts"

const sql = "SELECT order_id, payment_count FROM report"

test("each law reaches sqlws with its own fields", async (t) => {
  const request = await stubSqlws(t)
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
  ])
  assert.deepEqual(onlyQuery(await request()).laws, [
    { kind: "unique", columns: ["order_id"] },
    { kind: "unique", columns: ["order_id", "payment_count"], nulls_distinct: true },
    { kind: "not_null", column: "order_id" },
    { kind: "finite", column: "payment_count" },
    { kind: "no_overlap", start: "starts_at", end: "ends_at", by: ["order_id"] },
    { kind: "preserves_count", input_table: "payments" },
    {
      kind: "preserves_count",
      input_table: "payments",
      input_schema: "billing",
      output_column: "payment_count",
      by: [["order_id", "order_id"]],
    },
    { kind: "at_most_once", input_table: "payments", by: [["order_id", "id"]], filtered: true },
    {
      kind: "at_least_once",
      input_table: "payments",
      by: [
        ["order_id", "order_id"],
        ["store_id", "store"],
      ],
    },
    {
      kind: "preserves_sum",
      input_table: "payments",
      input_column: "amount",
      output_column: "total",
      by: [["order_id", "order_id"]],
    },
  ])
})

test("each axiom reaches sqlws with its reason", async (t) => {
  const request = await stubSqlws(t)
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
  assert.deepEqual((await request()).axioms, [
    {
      kind: "unique",
      table: "payments",
      columns: ["order_id"],
      nulls_distinct: true,
      because: "One payment per order.",
    },
    { kind: "not_null", table: "payments", column: "amount" },
    { kind: "finite", table: "payments", column: "amount", because: "The API rejects NaN." },
    {
      kind: "no_overlap",
      table: "prices",
      start: "starts_at",
      end: "ends_at",
      by: ["plan_id"],
      because: "Checked on save.",
    },
    {
      kind: "foreign_key",
      child_table: "payments",
      child_column: "order_id",
      parent_table: "orders",
      parent_schema: "sales",
      parent_column: "id",
    },
    { kind: "preserves_count", input_table: "orders", output_table: "invoices", by: [["order_id", "id"]] },
    { kind: "at_most_once", input_table: "orders", output_table: "invoices" },
    { kind: "at_least_once", input_table: "orders", output_table: "invoices", output_column: "order_count" },
    {
      kind: "preserves_sum",
      input_table: "payments",
      output_table: "invoices",
      input_column: "amount",
      output_column: "total",
      because: "Nightly audit.",
    },
  ])
})

test("withAxioms leaves the original verifier unchanged", async (t) => {
  const request = await stubSqlws(t)
  const base = await sqlws.fromFile(schemaFile)
  const first = base.withAxioms((axiom) => [axiom.notNull("orders", "order_id")])
  const second = first.withAxioms((axiom) => [axiom.notNull("orders", "customer_id")])
  for (const [verifier, expected] of [
    [base, 0],
    [first, 1],
    [second, 2],
  ] as const) {
    await verifier.assertSql(sql, (law) => [law.unique("order_id")])
    assert.equal((await request()).axioms.length, expected)
  }
})

test("raw SQL sends no projection, parameters or bound of its own", async (t) => {
  const request = await stubSqlws(t)
  const verifier = await sqlws.fromFile(schemaFile)
  await verifier.assertSql(sql, (law) => [law.unique("order_id")], { name: "order report" })
  assert.deepEqual(onlyQuery(await request()), {
    name: "order report",
    sql,
    laws: [{ kind: "unique", columns: ["order_id"] }],
  })
})

test("a query without laws cannot pass", async (t) => {
  await stubSqlws(t)
  const verifier = await sqlws.fromFile(schemaFile)
  await assert.rejects(verifier.assertSql(sql, () => []), new CheckError("Declare at least one law for query."))
})

test("a missing schema file names its path", async () => {
  await assert.rejects(sqlws.fromFile("missing.toml"), { name: "CheckError", message: /missing\.toml/ })
})

test("a generated schema supplies its TOML and checks input names", async (t) => {
  const request = await stubSqlws(t)
  const schema = defineSchema("snapshot", [
    { schema: "public", name: "payments", columns: ["order_id"] },
    { schema: "public", name: "__proto__", columns: ["__proto__"] },
  ])
  const verifier = await sqlws.fromSchema(schema)
  await verifier.assertSql(sql, (law) => [
    law.preservesCount(schema.tables.public.payments, { by: "order_id" }),
    law.preservesCount(schema.tables.public["__proto__"], { by: { input: "__proto__", output: "order_id" } }),
  ])
  const sent = await request()
  assert.deepEqual(sent.schema, { toml: "snapshot" })
  assert.deepEqual(onlyQuery(sent).laws, [
    { kind: "preserves_count", input_table: "payments", input_schema: "public", by: [["order_id", "order_id"]] },
    { kind: "preserves_count", input_table: "__proto__", input_schema: "public", by: [["__proto__", "order_id"]] },
  ])
  const stale: string = "orderId"
  const { column } = verifier["source"].resolveTable(schema.tables.public.payments)
  assert.throws(() => column(stale), { name: "CheckError", message: /"orderId" in public\.payments.*order_id/ })
})
