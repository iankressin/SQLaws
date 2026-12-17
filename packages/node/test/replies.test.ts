import assert from "node:assert/strict"
import { test, type TestContext } from "node:test"

import { CheckError, sqlws, ViolationError } from "../src/index.ts"
import { schemaFile, stubSqlws, type StubReply } from "./stub.ts"

const proven = { label: { text: "unique(order_id)" }, outcome: { Proven: { bound: 3, uses: [] } }, violation: null }

const violated = {
  label: { text: "preserves_count(payments -> payment_count, by = order_id)" },
  outcome: {
    Violated: {
      counterexample: {
        inputs: {
          "public.orders": { columns: ["order_id", "paid"], rows: [{ cells: [{ Int: "9007199254740993" }, "Null"] }] },
          "public.payments": { columns: ["order_id"], rows: [] },
        },
        output: {
          columns: ["order_id", "payment_count"],
          rows: [{ cells: [{ Int: "9007199254740993" }, { Int: "1" }] }],
        },
      },
      witness: { probe: 0, row: { cells: [] } },
    },
  },
  violation: "The output counts 1 for a group with 0 input rows.",
}

const assumption = {
  label: { text: "not_null(orders.order_id)" },
  source: "application",
  because: "The API requires it.",
}

const report = { name: "orders", bound: 3, results: [proven], assumptions: [assumption] }

function check(t: TestContext, reply: StubReply) {
  return stubSqlws(t, reply).then(async () => {
    const verifier = await sqlws.fromFile(schemaFile)
    return verifier.verifySql("SELECT 1", (law) => [law.unique("order_id")], { name: "orders" })
  })
}

const json = (body: object) => JSON.stringify({ version: 1, ...body })

test("a proof carries its bound, assumptions and schema source", async (t) => {
  assert.deepEqual(await check(t, { stdout: json({ reports: [report] }) }), {
    name: "orders",
    bound: 3,
    results: [{ status: "proven", law: "unique(order_id)" }],
    assumptions: [
      { axiom: "not_null(orders.order_id)", source: "application", because: "The API requires it." },
    ],
    parameters: [],
    schemaSource: String(schemaFile),
    omittedConstraints: [],
  })
})

test("a violation throws the counterexample with exact integers", async (t) => {
  await stubSqlws(t, { stdout: json({ reports: [{ ...report, results: [proven, violated] }] }) })
  const verifier = await sqlws.fromFile(schemaFile)
  const query = sqlws.withParams("SELECT $1, $2", [
    sqlws.fixed("north"),
    sqlws.symbolic({ type: "int", nullable: false }),
  ])
  const failure = await verifier
    .assertSql(query, (law) => [law.unique("order_id"), law.preservesCount("payments")], { name: "orders" })
    .then(
      () => undefined,
      (error: unknown) => error,
    )
  assert.ok(failure instanceof ViolationError)
  assert.equal(failure.reports.length, 1)
  assert.equal(
    failure.message,
    [
      "orders (up to 3 rows per table)",
      "PROVEN    unique(order_id)",
      "VIOLATED  preserves_count(payments -> payment_count, by = order_id)",
      "  The output counts 1 for a group with 0 input rows.",
      "  Input table public.orders (1 row)",
      "    order_id = 9007199254740993, paid = NULL",
      "  Input table public.payments (0 rows)",
      "  Query output (1 row)",
      "    order_id = 9007199254740993, payment_count = 1",
      "Parameter $1: north",
      "Parameter $2: any int except NULL",
      "Assuming not_null(orders.order_id) (application)",
      "  The API requires it.",
      `Schema: ${String(schemaFile)}`,
    ].join("\n"),
  )
})

test("verifySql returns a violation without throwing", async (t) => {
  const { results } = await check(t, { stdout: json({ reports: [{ ...report, results: [violated] }] }) })
  assert.deepEqual(
    results.map(({ status }) => status),
    ["violated"],
  )
})

const unusable: readonly (readonly [string, StubReply, RegExp])[] = [
  [
    "an error reply",
    { stdout: json({ error: { message: "unknown table `orders`" } }), exitCode: 2 },
    /^unknown table `orders`$/,
  ],
  ["an error reply with exit code 0", { stdout: json({ error: { message: "bad" } }) }, /^bad$/],
  ["reports after a nonzero exit", { stdout: json({ reports: [report] }), exitCode: 1 }, /exit code 1/],
  ["output that is not JSON", { stdout: "PROVEN", stderr: "unexpected argument", exitCode: 2 }, /unexpected argument/],
  ["empty output", { stdout: "" }, /exit code 0/],
  ["another version", { stdout: JSON.stringify({ version: 2, reports: [report] }) }, /version 2.*version 1/],
  ["no reports", { stdout: json({ reports: [] }) }, /0 of 1 queries/],
  ["an extra report", { stdout: json({ reports: [report, report] }) }, /2 of 1 queries/],
  ["a report for another query", { stdout: json({ reports: [{ ...report, name: "other" }] }) }, /other.*orders/],
  ["no results", { stdout: json({ reports: [{ ...report, results: [] }] }) }, /0 of 1 laws/],
  [
    "an unknown outcome",
    { stdout: json({ reports: [{ ...report, results: [{ ...proven, outcome: { Unknown: {} } }] }] }) },
    /reports\[0\]\.results\[0\]\.outcome/,
  ],
  [
    "a rounded integer",
    {
      stdout: json({
        reports: [{ ...report, results: [violated] }],
      }).replace('{"Int":"1"}', '{"Int":1}'),
    },
    /rows\[0\]\.cells\[1\]\.Int/,
  ],
]

for (const [subject, reply, message] of unusable) {
  test(`${subject} raises CheckError`, async (t) => {
    await assert.rejects(check(t, reply), (error) => {
      assert.ok(error instanceof CheckError)
      assert.match(error.message, message)
      return true
    })
  })
}

test("reports in another order raise CheckError", async (t) => {
  const named = (name: string) => ({ ...report, name })
  await stubSqlws(t, { stdout: json({ reports: [named("second"), named("first")] }) })
  const { db, orders } = await import("./fixtures/drizzle.ts")
  const verifier = await sqlws.fromDrizzle({ tables: { orders } })
  const query = db.select({ orderId: orders.orderId }).from(orders)
  await assert.rejects(
    verifier.verifyEach({ first: query, second: query }, (law) => [law.unique("orderId")]),
    { name: "CheckError", message: /second.*first/ },
  )
})

test("a missing binary explains SQLWS_BIN", async (t) => {
  await stubSqlws(t)
  process.env["SQLWS_BIN"] = "/nonexistent/sqlws"
  const verifier = await sqlws.fromFile(schemaFile)
  await assert.rejects(
    verifier.verifySql("SELECT 1", (law) => [law.unique("order_id")]),
    { name: "CheckError", message: /SQLWS_BIN/ },
  )
})
