import assert from "node:assert/strict"
import { test } from "node:test"

import { CheckError, type PrismaQueryEvent, type PrismaStatement, type Report, sqlws } from "../src/index.ts"
import * as generated from "./fixtures/sqlws.generated.ts"
import { onlyQuery, realVerifier, schemaFile, stubSqlws } from "./stub.ts"

const listSql = `SELECT "public"."orders"."order_id", "public"."orders"."customer_id"
  FROM "public"."orders" WHERE "public"."orders"."customer_id" = $1`

const reportSql = (counted: string) => `
  SELECT "o"."order_id", COUNT(${counted}) AS "payment_count"
  FROM "public"."orders" AS "o"
  LEFT JOIN "public"."payments" AS "p" ON "p"."order_id" = "o"."order_id"
  GROUP BY "o"."order_id"`

const statement = (sql: string, params: readonly unknown[] = []): PrismaStatement => ({ sql, params })

const queryEvent = (query: string, params = "[]"): PrismaQueryEvent => ({
  query,
  params,
  duration: 12,
  target: "quaint::connector::metrics",
  timestamp: new Date(0),
})

const open = () => sqlws.fromPrisma({ schemaFile })
const statuses = ({ results }: Report) => results.map(({ status }) => status)

test("statements and query events send their SQL and nothing else", async (t) => {
  const request = await stubSqlws(t)
  const verifier = await open()
  await verifier.assertEach(
    { statement: statement(listSql, ["secret-31337"]), event: queryEvent(listSql, '["secret-31337"]') },
    (law) => [law.unique("order_id")],
  )
  const sent = await request()
  const laws = [{ kind: "unique", columns: ["order_id"] }]
  const projection = [{ field: "order_id", column: "order_id" }]
  assert.deepEqual(sent.queries, [
    { name: "statement", sql: listSql, laws, projection },
    { name: "event", sql: listSql, laws, projection },
  ])
  assert.doesNotMatch(JSON.stringify(sent), /secret-31337|quaint|duration|timestamp/)
})

test("sample values are never read and the input never changes", async (t) => {
  await stubSqlws(t)
  const verifier = await open()
  const unreadable = (field: string) => ({
    enumerable: true,
    get: () => assert.fail(`The adapter read ${field}.`),
  })
  const lazyStatement = Object.freeze(
    Object.defineProperties(statement(listSql), { params: unreadable("params") }),
  )
  const lazyEvent = Object.freeze(
    Object.defineProperties(queryEvent(listSql), {
      params: unreadable("params"),
      duration: unreadable("duration"),
      target: unreadable("target"),
      timestamp: unreadable("timestamp"),
    }),
  )
  const cases = {
    statement: sqlws.withParams(lazyStatement, [sqlws.fixed(7)]),
    event: sqlws.withProjection(lazyEvent, { id: "order_id" }),
  }
  await verifier.assert(cases.statement, (law) => [law.unique("order_id")])
  await verifier.assert(cases.event, (law) => [law.unique("id")])

  const params = Object.freeze([Object.freeze({ customer: 7 })])
  const frozen = Object.freeze(statement(listSql, params))
  await verifier.assert(frozen, (law) => [law.unique("order_id")])
  assert.deepEqual(frozen, { sql: listSql, params: [{ customer: 7 }] })
  assert.equal(frozen.params, params)
})

test("overrides go by position because Prisma statements carry no names", async (t) => {
  const request = await stubSqlws(t)
  const verifier = await open()
  const query = statement(listSql, [31337])
  await verifier.assert(sqlws.withParams(query, [sqlws.fixed(7, { type: "int" })]), (law) => [law.unique("order_id")])
  assert.deepEqual(onlyQuery(await request()).parameters, [{ position: 1, type: "int", fixed: { Int: "7" } }])
  for (const unnamed of [query, queryEvent(listSql, "[31337]")]) {
    await assert.rejects(
      verifier.assert(sqlws.withParams(unnamed, { customerId: sqlws.fixed(7) }), (law) => [law.unique("order_id")]),
      (error) => error instanceof CheckError && /no parameter named "customerId".*by position/s.test(error.message),
    )
  }
})

test("withProjection names results and rejects any other property", async (t) => {
  const request = await stubSqlws(t)
  const verifier = await sqlws.fromPrisma({ schema: generated.schema })
  const report = sqlws.withProjection(statement(reportSql('"p"."payment_id"')), {
    orderId: "order_id",
    payments: "payment_count",
  })
  await verifier.assert(report, (law) => [
    law.preservesCount(generated.payments, { output: "payments", by: { input: "order_id", output: "orderId" } }),
  ])
  const sent = onlyQuery(await request())
  assert.deepEqual(sent.projection, [
    { field: "payments", column: "payment_count" },
    { field: "orderId", column: "order_id" },
  ])
  assert.deepEqual(sent.laws, [
    {
      kind: "preserves_count",
      input_schema: "public",
      input_table: "payments",
      output_column: "payment_count",
      by: [["order_id", "order_id"]],
    },
  ])
  const misspelled: string = "order_id"
  await assert.rejects(
    verifier.assert(report, (law) => [law.unique(misspelled as "orderId")]),
    (error) => error instanceof CheckError && /"order_id" in withProjection/.test(error.message),
  )
})

const { query: _, ...eventWithoutText } = queryEvent(listSql)

const unusable: Readonly<Record<string, unknown>> = {
  nothing: undefined,
  null: null,
  text: listSql,
  list: [statement(listSql)],
  promise: Promise.resolve(statement(listSql)),
  function: () => statement(listSql),
  "text without params": { sql: listSql },
  "Prisma.sql template": { sql: listSql, values: [] },
  "text that is not a string": { sql: { text: listSql }, params: [] },
  "log message": { message: listSql, target: "quaint", timestamp: new Date(0) },
  "event without text": eventWithoutText,
  "event text that is not a string": { ...queryEvent(listSql), query: { text: listSql } },
  "event with too few fields": { query: listSql, params: "[]" },
  "both shapes at once": { ...queryEvent(listSql), sql: listSql },
  "compiled query from another builder": { query: { kind: "SelectQueryNode" }, sql: listSql, parameters: [] },
}

test("anything but one Prisma statement stops the check", async (t) => {
  await stubSqlws(t)
  const verifier = await open()
  for (const [kind, query] of Object.entries(unusable)) {
    await assert.rejects(
      verifier.verify(query as PrismaStatement, (law) => [law.unique("order_id")]),
      (error) => error instanceof CheckError && /db\.toSql\(plan\) or one query event/.test(error.message),
      kind,
    )
  }
})

test("fromPrisma needs exactly one schema", async () => {
  const openWith = sqlws.fromPrisma as (options: object) => Promise<unknown>
  await assert.rejects(openWith({}), (error) => error instanceof CheckError && /Pass schemaFile/.test(error.message))
  await assert.rejects(
    openWith({ schemaFile, schema: generated.schema }),
    (error) => error instanceof CheckError && /no other schema source/.test(error.message),
  )
})

test("Prisma statements find the unpaid order and prove the corrected report", realVerifier, async () => {
  const verifier = await sqlws.fromPrisma({ schema: generated.schema })
  const reports = await verifier.verifyEach(
    {
      everyRow: statement(reportSql("*")),
      everyRowEvent: queryEvent(reportSql("*")),
      payments: statement(reportSql('"p"."payment_id"')),
      paymentsEvent: queryEvent(reportSql('"p"."payment_id"')),
    },
    (law) => [law.unique("order_id"), law.preservesCount(generated.payments, { output: "payment_count", by: "order_id" })],
  )
  assert.deepEqual(
    reports.map((report) => [report.name, ...statuses(report)]),
    [
      ["everyRow", "proven", "violated"],
      ["everyRowEvent", "proven", "violated"],
      ["payments", "proven", "proven"],
      ["paymentsEvent", "proven", "proven"],
    ],
  )
})

test("a Prisma parameter covers every value until a position fixes it", realVerifier, async () => {
  const verifier = await open()
  const query = queryEvent(
    'SELECT "o"."customer_id" FROM "public"."orders" AS "o" WHERE "o"."order_id" = 1 OR "o"."order_id" = $1',
    "[1]",
  )
  const check = (checked: Parameters<typeof verifier.verify>[0]) =>
    verifier.verify(checked, (law) => [law.unique("customer_id")])
  const symbolic = await check(query)
  assert.deepEqual(statuses(symbolic), ["violated"])
  assert.equal(symbolic.parameters[0]?.fixed, undefined)
  const fixed = await check(sqlws.withParams(query, [sqlws.fixed(1)]))
  assert.deepEqual(statuses(fixed), ["proven"])
  await assert.rejects(check(sqlws.withParams(query, [sqlws.symbolic(), sqlws.symbolic()])), /parameter \$2/)
})

test("a fixed zero offset preserves duplicate matches and the replay value", realVerifier, async () => {
  const verifier = await open()
  const event = queryEvent(`${listSql} OFFSET $2`, "[7,0]")
  const atOffset = (offset: number) => sqlws.withParams(event, [sqlws.symbolic(), sqlws.fixed(offset)])
  const report = await verifier.verify(atOffset(0), (law) => [law.unique("customer_id")])
  const [result] = report.results
  assert.ok(result?.status === "violated")
  assert.equal(result.counterexample.output.rows.length, 2)
  assert.deepEqual(result.counterexample.parameters.get(2), { Int: "0" })
  await verifier.assert(atOffset(0), (law) => [law.notNull("customer_id")])
  await assert.rejects(verifier.verify(atOffset(1), (law) => [law.unique("customer_id")]), /OFFSET/)
})

test("statements sqlws cannot check raise CheckError", realVerifier, async () => {
  const verifier = await open()
  const cases = [
    [queryEvent(`${listSql} OFFSET $2`, "[7,0]"), /LIMIT\/OFFSET/],
    [queryEvent("BEGIN"), /non-SELECT statement/],
    [queryEvent('db.orders.aggregate([{ $match: { customer_id: 7 } }])'), /SQL parse error/],
    [statement(" "), /no SQL statement/],
  ] as const
  for (const [query, message] of cases) {
    await assert.rejects(
      verifier.assert(query, (law) => [law.unique("order_id")]),
      (error) => error instanceof CheckError && message.test(error.message),
    )
  }
})
