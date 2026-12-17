import assert from "node:assert/strict"
import { test } from "node:test"

import { and, eq, gt, gte, like, lte, or, sql } from "drizzle-orm"
import { integer, numeric, pgTable, text, timestamp, uuid } from "drizzle-orm/pg-core"
import { DataSource, EntitySchema } from "typeorm"

import { CheckError, defineSchema, type Report, sqlws, ViolationError } from "../src/index.ts"
import { db, orders, payments } from "./fixtures/drizzle.ts"
import { offlineDataSource, Order } from "./fixtures/typeorm.ts"
import { realVerifier, schemaFile } from "./stub.ts"

const visits = pgTable("visits", {
  customerId: integer("customer_id").notNull(),
  storeId: integer("store_id").notNull(),
})

const prices = pgTable("prices", {
  planId: integer("plan_id").notNull(),
  startsAt: timestamp("starts_at").notNull(),
  endsAt: timestamp("ends_at").notNull(),
})

class Price {
  declare planId: number
  declare startsAt: Date
  declare endsAt: Date
}

const priceSchema = new EntitySchema<Price>({
  name: "Price",
  target: Price,
  tableName: "prices",
  columns: {
    planId: { name: "plan_id", type: "int", primary: true },
    startsAt: { name: "starts_at", type: "timestamp", primary: true },
    endsAt: { name: "ends_at", type: "timestamp" },
  },
})

const status = (report: Report) => report.results[0]?.status

const positions = ({ parameters }: Report) =>
  parameters.map(({ position, name, sharedPosition, fixed }) => ({ position, name, sharedPosition, fixed }))

function counterexample(report: Report) {
  const [result] = report.results
  assert.ok(result?.status === "violated")
  return result.counterexample
}

async function refuses(check: Promise<unknown>, message: RegExp) {
  await assert.rejects(check, (error) => {
    assert.ok(error instanceof CheckError, String(error))
    assert.match(error.message, message)
    return true
  })
}

test("Drizzle values stay symbolic and the counterexample names the ones it chose", realVerifier, async () => {
  const verifier = await sqlws.fromDrizzle({ tables: { visits } })
  const query = db
    .select({ customerId: visits.customerId })
    .from(visits)
    .where(and(eq(visits.customerId, 7), eq(visits.storeId, 42)))
  const report = await verifier.verify(query, (law) => [law.unique("customerId")])
  assert.deepEqual(report.parameters, [
    { position: 1, name: undefined, sharedPosition: 1, type: "int", nullable: true, fixed: undefined },
    { position: 2, name: undefined, sharedPosition: 2, type: "int", nullable: true, fixed: undefined },
  ])
  const { parameters, inputs } = counterexample(report)
  const matching = inputs
    .get("public.visits")
    ?.rows.filter(([customer, store]) => {
      assert.ok(customer !== undefined && store !== undefined)
      return JSON.stringify([customer, store]) === JSON.stringify([parameters.get(1), parameters.get(2)])
    })
  assert.ok(matching !== undefined && matching.length >= 2)
})

test("a name follows the store through reordered filters and a position does not", realVerifier, async () => {
  const verifier = await sqlws.fromDrizzle({ tables: { visits } })
  const byCustomer = eq(visits.customerId, sql.placeholder("customerId"))
  const byStore = eq(visits.storeId, sql.placeholder("storeId"))
  const select = () => db.select({ customerId: visits.customerId, storeId: visits.storeId }).from(visits)
  const store42 = { Int: "42" }
  const positional = [sqlws.symbolic(), sqlws.fixed(42)]
  for (const { query, overrides, fixedPosition, fixedColumn } of [
    { query: and(byCustomer, byStore), overrides: { storeId: sqlws.fixed(42) }, fixedPosition: 2, fixedColumn: 1 },
    { query: and(byStore, byCustomer), overrides: { storeId: sqlws.fixed(42) }, fixedPosition: 1, fixedColumn: 1 },
    { query: and(byCustomer, byStore), overrides: positional, fixedPosition: 2, fixedColumn: 1 },
    { query: and(byStore, byCustomer), overrides: positional, fixedPosition: 2, fixedColumn: 0 },
  ]) {
    const report = await verifier.verify(sqlws.withParams(select().where(query), overrides), (law) => [
      law.unique("customerId"),
    ])
    assert.deepEqual(
      report.parameters.filter(({ fixed }) => fixed !== undefined).map(({ position, fixed }) => [position, fixed]),
      [[fixedPosition, store42]],
    )
    const { parameters, output } = counterexample(report)
    assert.deepEqual(parameters.get(fixedPosition), store42)
    assert.ok(output.rows.every((row) => JSON.stringify(row[fixedColumn]) === JSON.stringify(store42)))
  }
})

test("one Drizzle name links two positions and equal samples do not", realVerifier, async () => {
  const base = await sqlws.fromDrizzle({ tables: { prices } })
  const verifier = base.withAxioms((axiom) => [
    axiom.noOverlap(prices, { start: "startsAt", end: "endsAt", by: "planId" }),
  ])
  const activeAt = (start: typeof instant | Date, end: typeof instant | Date) =>
    db
      .select({ planId: prices.planId })
      .from(prices)
      .where(and(lte(prices.startsAt, start), gt(prices.endsAt, end)))
  const instant = sql.placeholder("instant")
  const now = new Date("2026-01-01T00:00:00Z")
  const linked = await verifier.verify(activeAt(instant, instant), (law) => [law.unique("planId")])
  assert.equal(status(linked), "proven")
  assert.deepEqual(positions(linked), [
    { position: 1, name: "instant", sharedPosition: 1, fixed: undefined },
    { position: 2, name: "instant", sharedPosition: 1, fixed: undefined },
  ])
  const separate = await verifier.verify(activeAt(now, now), (law) => [law.unique("planId")])
  const { parameters } = counterexample(separate)
  assert.notDeepEqual(parameters.get(1), parameters.get(2))
  const inclusive = db
    .select({ planId: prices.planId })
    .from(prices)
    .where(and(lte(prices.startsAt, instant), gte(prices.endsAt, instant)))
  const touching = counterexample(await verifier.verify(inclusive, (law) => [law.unique("planId")]))
  assert.deepEqual(touching.parameters.get(1), touching.parameters.get(2))
})

test("TypeORM reuses one position for a repeated name", realVerifier, async () => {
  const dataSource = new DataSource({ type: "postgres", entities: [priceSchema] })
  await dataSource["buildMetadatas"]()
  const base = await sqlws.fromTypeORM({ dataSource, entities: [Price] })
  const verifier = base.withAxioms((axiom) => [
    axiom.noOverlap(Price, { start: "startsAt", end: "endsAt", by: "planId" }),
  ])
  const active = (comparison: "<" | "<=") =>
    dataSource
      .getRepository(Price)
      .createQueryBuilder("price")
      .where(`price.startsAt <= :instant AND :instant ${comparison} price.endsAt`, { instant: new Date() })
  const report = await verifier.verify(active("<"), (law) => [law.unique("planId")])
  assert.equal(status(report), "proven")
  assert.deepEqual(positions(report), [{ position: 1, name: "instant", sharedPosition: 1, fixed: undefined }])
  assert.equal(status(await verifier.verify(active("<="), (law) => [law.unique("planId")])), "violated")
})

test("TypeORM fixes a named value beside a spread list", realVerifier, async () => {
  const dataSource = await offlineDataSource()
  const verifier = await sqlws.fromTypeORM({ dataSource, entities: [Order] })
  const query = dataSource
    .getRepository(Order)
    .createQueryBuilder("o")
    .where("o.customerId IN (:...customers)", { customers: [1, 2] })
    .andWhere("o.orderId = :order", { order: 9 })
  const report = await verifier.verify(sqlws.withParams(query, { order: sqlws.fixed(42) }), (law) => [
    law.unique("customerId"),
  ])
  assert.equal(status(report), "proven")
  assert.deepEqual(positions(report), [
    { position: 1, name: undefined, sharedPosition: 1, fixed: undefined },
    { position: 2, name: undefined, sharedPosition: 2, fixed: undefined },
    { position: 3, name: "order", sharedPosition: 3, fixed: { Int: "42" } },
  ])
})

test("raw SQL links repeated positions and keeps separate ones apart", realVerifier, async () => {
  const base = await sqlws.fromDrizzle({ tables: { prices } })
  const verifier = base.withAxioms((axiom) => [
    axiom.noOverlap(prices, { start: "startsAt", end: "endsAt", by: "planId" }),
  ])
  const active = (end: "$1" | "$2") => `SELECT plan_id FROM prices WHERE starts_at <= $1 AND ${end} < ends_at`
  assert.equal(status(await verifier.verifySql(active("$1"), (law) => [law.unique("plan_id")])), "proven")
  assert.equal(status(await verifier.verifySql(active("$2"), (law) => [law.unique("plan_id")])), "violated")
  const instant = sqlws.fixed("2026-01-01 10:00", { type: "timestamp" })
  const pinned = sqlws.withParams(active("$2"), [instant, instant])
  assert.equal(status(await verifier.verifySql(pinned, (law) => [law.unique("plan_id")])), "proven")
})

test("a parameter in an unused CTE still has a counterexample value", realVerifier, async () => {
  const verifier = await sqlws.fromFile(schemaFile)
  const query = "WITH u AS (SELECT order_id FROM orders WHERE order_id = $1) SELECT customer_id FROM orders"
  const report = await verifier.verifySql(query, (law) => [law.unique("customer_id")])
  assert.equal(counterexample(report).parameters.has(1), true)
})

test("NULL is checked unless the parameter excludes it", realVerifier, async () => {
  const verifier = await sqlws.fromFile(schemaFile)
  const optionalFilter = "SELECT customer_id FROM orders WHERE $1 IS NULL OR order_id = $1"
  const check = (query: Parameters<typeof verifier.verifySql>[0]) =>
    verifier.verifySql(query, (law) => [law.unique("customer_id")])
  const open = await check(optionalFilter)
  assert.equal(counterexample(open).parameters.get(1), "Null")
  for (const [parameter, expected, nullable] of [
    [sqlws.symbolic(), "violated", true],
    [sqlws.symbolic({ nullable: false }), "proven", false],
    [sqlws.fixed(null), "violated", true],
    [sqlws.fixed(null, { type: "int" }), "violated", true],
    [sqlws.fixed(7), "proven", true],
  ] as const) {
    const report = await check(sqlws.withParams(optionalFilter, [parameter]))
    assert.equal(status(report), expected)
    assert.equal(report.parameters[0]?.nullable, nullable)
  }
})

test("fixed text becomes the declared type without rounding", realVerifier, async () => {
  const ledger = pgTable("ledger", {
    amount: numeric({ precision: 30, scale: 2 }),
    size: integer(),
    name: text(),
    at: timestamp({ withTimezone: true }),
  })
  const verifier = await sqlws.fromDrizzle({ tables: { ledger } })
  const query = "SELECT size FROM ledger WHERE amount = $1 AND size = $2 AND name = $3 AND at = $4 AND $5 = TRUE AND $6 > size"
  const report = await verifier.verifySql(
    sqlws.withParams(query, [
      sqlws.fixed("9007199254740993.25", { type: "numeric" }),
      sqlws.fixed(9007199254740993n),
      sqlws.fixed("it's $1"),
      sqlws.fixed("2026-01-01 10:00+02", { type: "timestamptz" }),
      sqlws.fixed(true),
      sqlws.symbolic({ type: "numeric", nullable: false }),
    ]),
    (law) => [law.unique("size")],
  )
  const fixed = [
    { Numeric: "9007199254740993.25" },
    { Int: "9007199254740993" },
    { Text: "it's $1" },
    { TimestampTz: "2026-01-01 08:00:00+00" },
    { Bool: true },
  ]
  assert.deepEqual(
    report.parameters.map((parameter) => parameter.fixed),
    [...fixed, undefined],
  )
  const { parameters } = counterexample(report)
  assert.deepEqual([...parameters.values()].slice(0, 5), fixed)
  assert.deepEqual([...parameters.keys()], [1, 2, 3, 4, 5, 6])
})

test("Rust resolves fixed input text using the session and preserves exact numeric values", realVerifier, async () => {
  const schema = defineSchema(
    `[session]
date_order = "DMY"
time_zone = "+05:30"
[[tables]]
name = "items"
columns = [{ name = "id", type = "int" }]`,
    [{ schema: "public", name: "items", columns: ["id"] }],
  )
  const verifier = await sqlws.fromSchema(schema)
  const query = sqlws.withParams(
    "SELECT id FROM items WHERE $1 IS NOT NULL AND $2 IS NOT NULL AND id < $3 AND id < $4",
    [
      sqlws.fixed("03/02/2026", { type: "date" }),
      sqlws.fixed("03/02/2026 08:30", { type: "timestamptz" }),
      sqlws.fixed("0007.00", { type: "numeric" }),
      sqlws.fixed(9007199254740993n, { type: "numeric" }),
    ],
  )
  const report = await verifier.verifySql(query, (law) => [law.unique("id")])
  assert.deepEqual(report.parameters.map(({ parsedFrom }) => parsedFrom), [
    "03/02/2026",
    "03/02/2026 08:30",
    "0007.00",
    undefined,
  ])
  assert.deepEqual(report.parameters.map(({ fixed }) => fixed), [
    { Date: "2026-02-03" },
    { TimestampTz: "2026-02-03 03:00:00+00" },
    { Numeric: "7" },
    { Numeric: "9007199254740993" },
  ])
})

test("overrides that do not fit the statement raise CheckError", realVerifier, async () => {
  const verifier = await sqlws.fromDrizzle({ tables: { visits } })
  const both = sql.placeholder("both")
  const shared = db
    .select({ customerId: visits.customerId })
    .from(visits)
    .where(or(eq(visits.customerId, both), eq(visits.storeId, both)))
  const raw = "SELECT customer_id FROM visits WHERE customer_id = $1"
  const checkShared = (overrides: Parameters<typeof sqlws.withParams<typeof shared>>[1]) =>
    verifier.verify(sqlws.withParams(shared, overrides), (law) => [law.unique("customerId")])
  const checkRaw = (overrides: Parameters<typeof sqlws.withParams<string, string>>[1]) =>
    verifier.verifySql(sqlws.withParams(raw, overrides), (law) => [law.unique("customer_id")])

  await refuses(checkShared({ other: sqlws.fixed(1) }), /"other".*both/)
  await refuses(checkShared([sqlws.fixed(1), sqlws.fixed(2)]), /conflicting fixed values.*`both`/)
  await refuses(checkShared([sqlws.symbolic({ type: "int" }), sqlws.symbolic({ type: "text" })]), /conflicting types/)
  await refuses(checkRaw([sqlws.symbolic(), sqlws.symbolic()]), /\$2 declared but absent/)
  await refuses(checkRaw([sqlws.fixed("north")]), /\$1 of type INT with a fixed TEXT value/)
  await refuses(checkRaw([sqlws.symbolic({ type: "date" })]), /\$1 declared as DATE/)
  await refuses(checkRaw([sqlws.fixed(2n ** 70n)]), /too large/)
  await refuses(checkRaw([{ ...sqlws.fixed(null), nullable: false }]), /fixed NULL.*not nullable/)
})

test("LIMIT, LIKE and opaque comparisons need a value sqlws can model", realVerifier, async () => {
  const verifier = await sqlws.fromDrizzle({ tables: { orders } })
  const firstOrders = db
    .select({ customerId: orders.customerId })
    .from(orders)
    .where(gt(orders.orderId, 0))
    .orderBy(orders.orderId)
    .limit(1)
  const checkLimit = (query: Parameters<typeof verifier.verify<typeof firstOrders>>[0]) =>
    verifier.verify(query, (law) => [law.unique("customerId")])
  await refuses(checkLimit(firstOrders), /\$2 as a LIMIT count \(give it a fixed integer value\)/)
  const limited = (size: number) => sqlws.withParams(firstOrders, [sqlws.symbolic(), sqlws.fixed(size)])
  const checkSize = (size: number) =>
    verifier.verify(limited(size), (law) => [law.unique("customerId")]).then(status)
  assert.deepEqual([await checkSize(1), await checkSize(2)], ["proven", "violated"])

  const people = defineSchema(
    `[session]
text_collation = "builtin_c_utf8"
[[tables]]
name = "people"
columns = [{ name = "name", type = "text", nullable = false }]`,
    [{ schema: "public", name: "people", columns: ["name"] }],
  )
  const names = pgTable("people", { name: text().notNull() })
  const byName = await sqlws.fromDrizzle({ schema: people })
  const matching = db.select({ name: names.name }).from(names).where(like(names.name, "a%"))
  await refuses(byName.verify(matching, (law) => [law.unique("name")]), /\$1/)
  const prefixed = await byName.verify(sqlws.withParams(matching, [sqlws.fixed("a%")]), (law) => [law.unique("name")])
  assert.ok(counterexample(prefixed).output.rows.every(([cell]) => /"a/.test(JSON.stringify(cell))))

  const tokens = pgTable("tokens", { id: uuid().primaryKey() })
  const byToken = await sqlws.fromDrizzle({ tables: { tokens } })
  const found = db.select({ id: tokens.id }).from(tokens).where(eq(tokens.id, "00000000-0000-0000-0000-000000000000"))
  await refuses(byToken.verify(found, (law) => [law.unique("id")]), /\$1 of an opaque type/)
})

test("each case of a batch keeps its own parameters", realVerifier, async () => {
  const verifier = await sqlws.fromDrizzle({ tables: { orders, payments } })
  const listOrders = (customer?: number) => {
    const query = db.select({ customerId: orders.customerId }).from(orders).$dynamic()
    return customer === undefined ? query : query.where(eq(orders.orderId, customer))
  }
  const failure = await verifier
    .assertEach(
      { all: listOrders(), any: listOrders(7), one: sqlws.withParams(listOrders(7), [sqlws.fixed(7)]) },
      (law) => [law.unique("customerId")],
    )
    .then(
      () => undefined,
      (error: unknown) => error,
    )
  assert.ok(failure instanceof ViolationError)
  assert.deepEqual(
    failure.reports.map(({ name, parameters }) => [name, parameters.length]),
    [["all", 0]],
  )
})
