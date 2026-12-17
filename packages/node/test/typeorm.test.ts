import assert from "node:assert/strict"
import { test } from "node:test"

import { sqlws } from "../src/index.ts"
import { offlineDataSource, Order, orderReport, Payment } from "./fixtures/typeorm.ts"
import { onlyQuery, schemaFile, captureRequest } from "./stub.ts"

const dataSource = await offlineDataSource()
const open = () => sqlws.fromTypeORM({ dataSource, entities: [Order, Payment] })

test("a missing selection identifies both the entity property and the SQL label", async () => {
  const verifier = await open()
  const query = dataSource.getRepository(Payment).createQueryBuilder("p").select(["p.paymentId"])
  await assert.rejects(verifier.assert(query, (law) => [law.notNull("orderId")]), {
    name: "CheckError",
    message: /result field `orderId` expects SQL column `p_order_id`/,
  })
})

test("entity properties map to the labels getMany reads", async (t) => {
  const request = captureRequest(t)
  const verifier = await open()
  const query = dataSource
    .getRepository(Payment)
    .createQueryBuilder("p")
    .select(["p.orderId"])
    .where("p.orderId = :order", { order: 31337 })
  await verifier.assert(query, (law) => [
    law.unique("paymentId"),
    law.atMostOnce(Payment, { by: ["paymentId", "orderId"] }),
  ])
  const sent = onlyQuery(request())
  assert.equal(
    sent.sql,
    'SELECT "p"."order_id" AS "p_order_id", "p"."payment_id" AS "p_payment_id" FROM "payments" "p" WHERE "p"."order_id" = $1',
  )
  assert.deepEqual(sent.projection, [
    { field: "paymentId", column: "p_payment_id" },
    { field: "orderId", column: "p_order_id" },
  ])
  assert.deepEqual(sent.laws, [
    { columns: ["p_payment_id"] },
    {
      kind: "at_most_once",
      count: {
        input: { name: "payments" },
        by: [
          ["payment_id", "p_payment_id"],
          ["order_id", "p_order_id"],
        ],
      },
    },
  ])
  assert.deepEqual(sent.parameters, [{ position: 1, name: "order" }])
  assert.equal(query.expressionMap.queryEntity, false)
})

test("entity metadata supplies columns, keys and foreign keys", async (t) => {
  const request = captureRequest(t)
  const verifier = await open()
  const query = dataSource.getRepository(Order).createQueryBuilder("o")
  const report = await verifier.verify(query, (law) => [law.unique("orderId")])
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
  assert.equal(report.schemaSource, "TypeORM table definitions")
})

test("withProjection checks the statement getRawMany sends", async (t) => {
  const request = captureRequest(t)
  const verifier = await open()
  const query = sqlws.withProjection(orderReport(dataSource, "p.paymentId"), {
    orderId: "order_id",
    payments: "payment_count",
  })
  await verifier.assert(query, (law) => [
    law.preservesCount(Payment, { output: "payments", by: "orderId" }),
  ])
  const sent = onlyQuery(request())
  assert.equal(sent.sql, orderReport(dataSource, "p.paymentId").getQuery())
  assert.deepEqual(sent.projection, [
    { field: "payments", column: "payment_count" },
    { field: "orderId", column: "order_id" },
  ])
})

test("named, repeated and spread parameters resolve to their positions", async (t) => {
  const request = captureRequest(t)
  const verifier = await open()
  const query = dataSource
    .getRepository(Order)
    .createQueryBuilder("o")
    .where("o.customerId IN (:...customers)", { customers: [1, 2] })
    .andWhere("(o.orderId = :id OR o.customerId = :id)", { id: 9 })
  await verifier.assert(sqlws.withParams(query, { id: sqlws.fixed(42) }), (law) => [law.unique("orderId")])
  const { sql, parameters } = onlyQuery(request())
  assert.match(sql, /IN \(\$1, \$2\) AND \("o"\."order_id" = \$3 OR "o"\."customer_id" = \$3\)/)
  assert.deepEqual(parameters, [{ position: 3, name: "id", fixed: { Int: "42" } }])
})

test("a schema file works without entities", async (t) => {
  const request = captureRequest(t)
  const verifier = await sqlws.fromTypeORM({ dataSource, schemaFile })
  const query = dataSource.getRepository(Payment).createQueryBuilder("p")
  await verifier.assert(query, (law) => [
    law.preservesCount("payments", { by: { input: "order_id", output: "orderId" } }),
  ])
  const { schema, queries } = request()
  assert.deepEqual(Object.keys(schema), ["toml"])
  assert.deepEqual(queries[0]?.laws, [
    { kind: "preserves_count", count: { input: { name: "payments" }, by: [["order_id", "p_order_id"]] } },
  ])
})

test("queries TypeORM splits or relabels stop the check", async (t) => {
  captureRequest(t)
  const verifier = await open()
  const paged = dataSource
    .getRepository(Payment)
    .createQueryBuilder("p")
    .leftJoinAndSelect("p.order", "o")
    .take(10)
  const longAlias = dataSource.getRepository(Payment).createQueryBuilder("p".repeat(60))
  const update: unknown = dataSource.createQueryBuilder().update(Order)
  for (const [query, message] of [
    [paged, /two statements/],
    [longAlias, /shorter alias/],
    [update as typeof paged, /select query builders/],
  ] as const) {
    await assert.rejects(
      verifier.verify(query, (law) => [law.unique("paymentId")]),
      { name: "CheckError", message },
    )
  }
})

test("a data source must use PostgreSQL and know each entity", async () => {
  class Unlisted {}
  await assert.rejects(sqlws.fromTypeORM({ dataSource, entities: [Unlisted] }), {
    name: "CheckError",
    message: /no metadata for Unlisted/,
  })
  const { driver } = dataSource
  const mysql = {
    driver,
    options: { type: "mysql" },
    hasMetadata: () => true,
    getMetadata: () => dataSource.getMetadata(Order),
  }
  await assert.rejects(sqlws.fromTypeORM({ dataSource: mysql, entities: [Order] }), {
    name: "CheckError",
    message: /mysql/,
  })
})
