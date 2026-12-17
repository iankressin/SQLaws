import assert from "node:assert/strict"
import { test, type TestContext } from "node:test"

import { eq, sql } from "drizzle-orm"

import { CheckError, sqlws, ViolationError } from "../src/index.ts"
import { parseReply } from "../src/report.ts"
import type { Parameter, Query } from "../src/request.ts"
import { db, orders } from "./fixtures/drizzle.ts"
import { schemaFile, stubSqlws, type StubReply } from "./stub.ts"

const proven = { label: { text: "unique(order_id)" }, outcome: { Proven: { bound: 3, uses: [] } }, violation: null }

const violated = {
  label: { text: "preserves_count(payments -> payment_count, by = order_id)" },
  outcome: {
    Violated: {
      counterexample: {
        parameters: {},
        inputs: {
          "public.orders": { columns: ["order_id", "paid"], rows: [{ cells: [{ Int: "9007199254740993" }, "Null"] }] },
          "public.payments": { columns: ["order_id"], rows: [] },
        },
        output: {
          columns: ["order_id", "payment_count"],
          rows: [{ cells: [{ Int: "9007199254740993" }, { Int: "1" }] }],
        },
      },
      witness: { probe: 0, row: { cells: [{ Int: "9007199254740993" }, "Null"] } },
    },
  },
  violation: "The output counts 1 for a group with 0 input rows.",
}

const assumption = {
  label: { text: "not_null(orders.order_id)" },
  source: "application",
  because: "The API requires it.",
}

const report = { name: "orders", bound: 3, parameters: [], results: [proven], assumptions: [assumption] }

const region = { position: 1, shared_position: 1, type: "text", nullable: true, fixed: { Text: "north" } }
const store = { position: 2, shared_position: 2, type: "int", nullable: false }

function violatedWith(parameters: object) {
  const { counterexample, witness } = violated.outcome.Violated
  return { ...violated, outcome: { Violated: { counterexample: { ...counterexample, parameters }, witness } } }
}

function check(t: TestContext, reply: StubReply) {
  return stubSqlws(t, reply).then(async () => {
    const verifier = await sqlws.fromFile(schemaFile)
    return verifier.verifySql("SELECT 1", (law) => [law.unique("order_id")], { name: "orders" })
  })
}

const json = (body: object) => JSON.stringify({ version: 1, ...body })

function checkedParameters(
  sent: readonly Parameter[],
  parameters: readonly object[],
  results: readonly object[] = [proven],
) {
  const query: Query = {
    name: report.name,
    sql: "SELECT order_id FROM orders",
    parameters: sent,
    laws: [{ kind: "unique", columns: ["order_id"] }],
  }
  const [checked] = parseReply(
    { version: 1, reports: [{ ...report, parameters, results }] },
    { version: 1, queries: [query], schema: { toml: "" }, axioms: [] },
  )
  assert.ok(checked)
  return { ...checked, schemaSource: String(schemaFile), omittedConstraints: [] }
}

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
  const failed = violatedWith({ 1: { Text: "north" }, 2: { Int: "9007199254740993" } })
  await stubSqlws(t, { stdout: json({ reports: [{ ...report, parameters: [region, store], results: [proven, failed] }] }) })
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
  const result = failure.reports[0]?.results[1]
  assert.ok(result?.status === "violated")
  assert.deepEqual(result.witness, { probe: 0, row: [{ Int: "9007199254740993" }, "Null"] })
  assert.equal(
    failure.message,
    [
      "orders (up to 3 rows per table)",
      "PROVEN    unique(order_id)",
      "VIOLATED  preserves_count(payments -> payment_count, by = order_id)",
      "  The output counts 1 for a group with 0 input rows.",
      "  Parameter $1 = north",
      "  Parameter $2 = 9007199254740993",
      "  Input table public.orders (1 row)",
      "    order_id = 9007199254740993, paid = NULL",
      "  Input table public.payments (0 rows)",
      "  Query output (1 row)",
      "    order_id = 9007199254740993, payment_count = 1",
      "Parameter $1: fixed at north",
      "Parameter $2: any int",
      "Assuming not_null(orders.order_id) (application)",
      "  The API requires it.",
      `Schema: ${String(schemaFile)}`,
    ].join("\n"),
  )
})

test("parameters report their names, links, types and assignments", () => {
  const parameters = [
    { position: 1, name: "from", shared_position: 1, type: "timestamp", nullable: true },
    { position: 3, name: "from", shared_position: 1, type: "timestamp", nullable: true },
  ]
  const at = { Timestamp: "2026-01-01 00:00:00" }
  const results = [violatedWith({ 1: at, 3: at })]
  const linked = checkedParameters([{ position: 1, name: "from" }, { position: 3, name: "from" }], parameters, results)
  const [result] = linked.results
  const from = { name: "from", sharedPosition: 1, type: "timestamp", nullable: true, fixed: undefined }
  assert.deepEqual(linked.parameters, [
    { position: 1, ...from },
    { position: 3, ...from },
  ])
  assert.ok(result?.status === "violated")
  assert.deepEqual(
    result.counterexample.parameters,
    new Map([
      [1, at],
      [3, at],
    ]),
  )
  const { message } = new ViolationError([linked])
  assert.match(message, /Parameter \$1 \(from\): any timestamp or NULL\nParameter \$3 \(from\): same input as \$1/)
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
  ["an empty proof", { stdout: json({ reports: [report] }).replace('{"bound":3,"uses":[]}', "null") }, /outcome.Proven/],
  ["a smaller proof bound", { stdout: json({ reports: [{ ...report, bound: 4 }] }) }, /outcome.Proven.bound/],
  [
    "an invalid witness number",
    { stdout: json({ reports: [{ ...report, results: [violated] }] }).replace('"probe":0', '"probe":-1') },
    /witness.probe/,
  ],
  [
    "an unknown cell tag",
    { stdout: json({ reports: [{ ...report, results: [violated] }] }).replace('{"Int":"1"}', '{"Other":"1"}') },
    /cells\[1\]/,
  ],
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

const withStore = (parameters: unknown, assignments: object = {}) => ({
  stdout: json({ reports: [{ ...report, parameters, results: [violatedWith(assignments)] }] }),
})

const badParameters: readonly (readonly [string, StubReply, RegExp])[] = [
  ["no parameter list", withStore(undefined), /reports\[0\]\.parameters/],
  ["a parameter without a type", withStore([{ ...store, type: undefined }]), /parameters\[0\]\.type/],
  ["an unknown parameter type", withStore([{ ...store, type: "money" }]), /parameters\[0\]\.type/],
  ["a parameter without nullability", withStore([{ ...store, nullable: undefined }]), /parameters\[0\]\.nullable/],
  ["position zero", withStore([{ ...store, position: 0 }]), /parameters\[0\]\.position/],
  ["a position in text", withStore([{ ...store, position: "2" }]), /parameters\[0\]\.position/],
  ["one position twice", withStore([store, store], { 2: "Null" }), /reports\[0\]\.parameters/],
  ["a link to an unlisted position", withStore([{ ...store, shared_position: 1 }]), /reports\[0\]\.parameters/],
  ["a fixed value in an unknown shape", withStore([{ ...region, fixed: {} }]), /parameters\[0\]\.fixed/],
  ["a counterexample without a value", withStore([store]), /counterexample\.parameters\.2/],
  ["a value for an unlisted position", withStore([], { 1: "Null" }), /counterexample\.parameters/],
  ["NULL outside the declared domain", withStore([store], { 2: "Null" }), /counterexample\.parameters/],
  ["a text assignment for an integer", withStore([store], { 2: { Text: "7" } }), /counterexample\.parameters/],
  ["a changed fixed assignment", withStore([region], { 1: { Text: "south" } }), /counterexample\.parameters/],
  [
    "unequal assignments for a shared input",
    withStore([{ ...store, name: "id" }, { ...store, name: "id", position: 3 }], { 2: { Int: "1" }, 3: { Int: "2" } }),
    /counterexample\.parameters/,
  ],
  [
    "a single shared position for different names",
    withStore([{ ...store, name: "id" }, { ...store, name: "store", position: 3 }], { 2: { Int: "1" }, 3: { Int: "1" } }),
    /reports\[0\]\.parameters/,
  ],
  ["a rounded value", withStore([store], { 2: { Int: 1 } }), /counterexample\.parameters\.2\.Int/],
  ["a value nobody fixed", withStore([region], { 1: { Text: "north" } }), /other parameters/],
  [
    "a short row",
    { stdout: json({ reports: [{ ...report, results: [violated] }] }).replace(',{"Int":"1"}', "") },
    /output\.rows/,
  ],
]

for (const [subject, reply, message] of [...unusable, ...badParameters]) {
  test(`${subject} raises CheckError`, async (t) => {
    await assert.rejects(check(t, reply), (error) => {
      assert.ok(error instanceof CheckError)
      assert.match(error.message, message)
      return true
    })
  })
}

const customer = { position: 1, name: "customer", shared_position: 1, type: "int", nullable: true }

test("a proof cannot change a fixed value or narrow a symbolic parameter", () => {
  const input = { position: 1 }
  const param = { position: 1, shared_position: 1, nullable: true, type: "int" }
  const numeric = { ...param, type: "numeric", fixed: { Numeric: "9007199254740992" } }
  const cases: readonly [string, Parameter, object][] = [
    ["rounded integer", { ...input, ...sqlws.fixed(9007199254740993n) }, numeric],
    ["wrong source text", { ...input, ...sqlws.fixed("7.00") }, { ...numeric, parsed_from: "9007199254740992" }],
    ["missing source text", { ...input, ...sqlws.fixed("7.00") }, numeric],
    ["text as integer", { ...input, ...sqlws.fixed("7") }, { ...param, fixed: { Int: "7" }, parsed_from: "7" }],
    ["cell outside its type", { ...input, ...sqlws.fixed("7") }, { ...param, fixed: { Text: "7" } }],
    ["changed Boolean", { ...input, ...sqlws.fixed(false) }, { ...param, type: "bool", fixed: { Bool: true } }],
    ["non-nullable NULL", { ...input, ...sqlws.fixed(null) }, { ...param, nullable: false, fixed: "Null" }],
    ["declared type", { ...input, type: "bool" }, param],
    ["undeclared name", input, customer],
    ["implicit non-null", input, { ...param, nullable: false }],
  ]
  for (const [reason, sent, reply] of cases) {
    assert.throws(() => checkedParameters([sent], [reply]), CheckError, reason)
  }
  assert.throws(() => checkedParameters([], [customer]), CheckError)
})

test("one position can supply the type and another the value of a shared input", () => {
  const amount = { ...customer, type: "numeric", nullable: false, fixed: { Numeric: "7" }, parsed_from: "007.0" }
  const positions = [amount, { ...amount, position: 3 }]
  const sent = [
    { position: 1, name: "customer", type: "numeric", nullable: false },
    { position: 3, name: "customer", ...sqlws.fixed("007.0") },
  ]
  const checked = checkedParameters(sent, positions)
  assert.deepEqual(checked.parameters.map(({ fixed }) => fixed), [{ Numeric: "7" }, { Numeric: "7" }])
  const changed = [{ ...amount, parsed_from: "008.0" }, { ...amount, position: 3 }]
  assert.throws(() => checkedParameters(sent, changed), CheckError)
})

for (const [change, parameters] of [
  ["drops", []],
  ["renames", [{ ...customer, name: "store" }]],
  ["unnames", [{ ...customer, name: undefined }]],
  ["frees", [customer]],
  ["changes", [{ ...customer, fixed: { Int: "8" } }]],
] as const) {
  test(`a reply that ${change} a sent parameter raises CheckError`, async (t) => {
    await stubSqlws(t, { stdout: json({ reports: [{ ...report, parameters }] }) })
    const verifier = await sqlws.fromDrizzle({ tables: { orders } })
    const query = db
      .select({ orderId: orders.orderId })
      .from(orders)
      .where(eq(orders.customerId, sql.placeholder("customer")))
    await assert.rejects(
      verifier.verify(sqlws.withParams(query, { customer: sqlws.fixed(7) }), (law) => [law.unique("orderId")], {
        name: "orders",
      }),
      { name: "CheckError", message: /other parameters/ },
    )
  })
}

test("requests with a bound require the same bound in the reply", async (t) => {
  await stubSqlws(t, { stdout: json({ reports: [report] }) })
  const verifier = await sqlws.fromFile(schemaFile)
  await assert.rejects(
    verifier.verifySql("SELECT order_id FROM orders", (law) => [law.unique("order_id")], { name: "orders", bound: 5 }),
    { name: "CheckError", message: /bound/ },
  )
})

test("reports in another order raise CheckError", async (t) => {
  const named = (name: string) => ({ ...report, name })
  await stubSqlws(t, { stdout: json({ reports: [named("second"), named("first")] }) })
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
