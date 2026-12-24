import { count, sql } from "drizzle-orm"
import { integer, pgTable } from "drizzle-orm/pg-core"
import type { DataSource, SelectQueryBuilder } from "typeorm"

import type { DrizzleQuery, DrizzleTable } from "../src/drizzle-types.ts"
import type { drizzleRenderer } from "../src/drizzle.ts"
import {
  type ColumnOf,
  type OutputKey,
  type Parameter,
  type ParameterType,
  type PrismaQuery,
  type PrismaQueryEvent,
  type PrismaStatement,
  type QueryLaws,
  sqlws,
} from "../src/index.ts"
import type { renderPrisma } from "../src/prisma.ts"
import type { TypeOrmQuery, typeOrmRenderer } from "../src/typeorm.ts"
import { db, orderReport, orders, payments } from "./fixtures/drizzle.ts"
import * as generated from "./fixtures/sqlws.generated.ts"
import { Order, Payment } from "./fixtures/typeorm.ts"

type Expect<T extends true> = T

type Equal<A, B> =
  (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : false

type Accepts<Target, Value> = [Value] extends [Target] ? true : false

type Rejects<Target, Value> = [Value] extends [Target] ? false : true

type Verifier<Open extends (...args: never[]) => Promise<unknown>> = Awaited<ReturnType<Open>>

const openDrizzle = () => sqlws.fromDrizzle({ tables: { orders, payments } })
const openDrizzleFile = () => sqlws.fromDrizzle({ schemaFile: "schema.toml" })
const openGenerated = () => sqlws.fromSchema(generated.schema)
const openPrisma = () => sqlws.fromPrisma({ schema: generated.schema })
const openPrismaFile = () => sqlws.fromPrisma({ schemaFile: "schema.toml" })
const openTypeOrm = (dataSource: DataSource) => sqlws.fromTypeORM({ dataSource, entities: [Order, Payment] })

declare const drizzle: Verifier<typeof openDrizzle>
declare const drizzleFile: Verifier<typeof openDrizzleFile>
declare const snapshot: Verifier<typeof openGenerated>
declare const prisma: Verifier<typeof openPrisma>
declare const prismaFile: Verifier<typeof openPrismaFile>
declare const typeorm: Verifier<typeof openTypeOrm>

type Report = ReturnType<typeof orderReport>
type PaymentQuery = SelectQueryBuilder<Payment>

export type RendererChecks = [
  Expect<Equal<Parameters<typeof renderPrisma>[0], PrismaQuery>>,
  Expect<Equal<Parameters<ReturnType<typeof drizzleRenderer>>[0], DrizzleQuery>>,
  Expect<Equal<Parameters<ReturnType<typeof typeOrmRenderer>>[0], TypeOrmQuery>>,
]

type Law<Assert extends (...args: never[]) => unknown> = Parameters<Parameters<Assert>[1]>[0]
type Axiom<Extend extends (...args: never[]) => unknown> = Parameters<Parameters<Extend>[0]>[0]

declare const reportLaw: Law<typeof drizzle.assert<Report>>
declare const fileLaw: Law<typeof drizzleFile.assert<Report>>
declare const paymentLaw: Law<typeof typeorm.assert<PaymentQuery>>
declare const snapshotLaw: Law<typeof snapshot.assertSql>
declare const drizzleAxiom: Axiom<typeof drizzle.withAxioms>

const combinedLaw = () => ({ ...reportLaw.unique("orderId"), ...reportLaw.notNull("paymentCount") })
const combinedAxiom = () => ({
  ...drizzleAxiom.unique(orders, "orderId"),
  ...drizzleAxiom.notNull(orders, "customerId"),
})

type DeclaredLaw = ReturnType<typeof reportLaw.unique>
type DeclaredAxiom = ReturnType<typeof drizzleAxiom.unique>

export type DeclarationChecks = [
  Expect<Rejects<DeclaredLaw, ReturnType<typeof combinedLaw>>>,
  Expect<Rejects<DeclaredAxiom, ReturnType<typeof combinedAxiom>>>,
  Expect<Rejects<DeclaredLaw, DeclaredAxiom>>,
  Expect<Rejects<DeclaredAxiom, DeclaredLaw>>,
  Expect<Rejects<DeclaredLaw, { columns: string[] }>>,
]

type PaymentCount = Parameters<typeof reportLaw.preservesCount<typeof payments>>[1]
type EntityCount = Parameters<typeof paymentLaw.atMostOnce<typeof Payment>>[1]
type GeneratedCount = Parameters<typeof snapshotLaw.preservesCount<typeof generated.payments>>[1]
type TwoTableCount = Parameters<typeof reportLaw.preservesCount<typeof payments, typeof orders>>[1]
type TwoTableSum = Parameters<typeof reportLaw.preservesSum<typeof payments, readonly [typeof orders]>>[1]
type CountAxiom = NonNullable<Parameters<typeof drizzleAxiom.preservesCount<typeof payments, typeof orders>>[2]>
type SumAxiom = Parameters<typeof drizzleAxiom.preservesSum<typeof payments, typeof orders>>[2]
type ForeignKey = Parameters<typeof drizzleAxiom.foreignKey<typeof payments, typeof orders>>
type OrderSum = { input: "orderId"; output: "paymentCount"; plus: [{ table: typeof orders; input: "customerId" }] }
type WrongSum = { input: "orderId"; output: "paymentCount"; plus: [{ table: typeof orders; input: "paymentId" }] }

export type DrizzleChecks = [
  Expect<Equal<OutputKey<Report>, "orderId" | "paymentCount">>,
  Expect<Equal<ColumnOf<typeof payments>, "paymentId" | "orderId">>,
  Expect<Accepts<Parameters<typeof reportLaw.unique>[0], readonly ["orderId", "paymentCount"]>>,
  Expect<Rejects<Parameters<typeof reportLaw.unique>[0], "order_id">>,
  Expect<Rejects<Parameters<typeof reportLaw.unique>[0], readonly []>>,
  Expect<Rejects<Parameters<typeof reportLaw.notNull>[0], "customerId">>,
  Expect<Accepts<PaymentCount, { output: "paymentCount"; by: "orderId" }>>,
  Expect<Accepts<PaymentCount, { by: { input: "paymentId"; output: "orderId" } }>>,
  Expect<Rejects<PaymentCount, { output: "payment_count" }>>,
  Expect<Rejects<PaymentCount, { by: "paymentId" }>>,
  Expect<Rejects<PaymentCount, { by: { input: "customerId"; output: "orderId" } }>>,
  Expect<Accepts<TwoTableCount, { plus: (typeof orders)[] }>>,
  Expect<Rejects<TwoTableCount, { plus: "orders"[] }>>,
  Expect<Accepts<TwoTableSum, OrderSum>>,
  Expect<Rejects<TwoTableSum, WrongSum>>,
  Expect<Equal<"plus" extends keyof CountAxiom | keyof SumAxiom ? true : false, false>>,
  Expect<Equal<Parameters<typeof reportLaw.preservesCount>[0], typeof orders | typeof payments>>,
  Expect<Rejects<Parameters<typeof reportLaw.preservesCount>[0], "payments">>,
  Expect<Accepts<ForeignKey, [typeof payments, "orderId", typeof orders, "customerId"]>>,
  Expect<Rejects<ForeignKey, [typeof payments, "customerId", typeof orders, "orderId"]>>,
  Expect<Equal<Parameters<typeof fileLaw.unique>[0], Parameters<typeof reportLaw.unique>[0]>>,
  Expect<Accepts<Parameters<typeof fileLaw.preservesCount>[0], "payments">>,
]

export type TypeOrmChecks = [
  Expect<Equal<OutputKey<PaymentQuery>, "paymentId" | "orderId" | "order">>,
  Expect<Equal<ColumnOf<typeof Order>, "orderId" | "customerId">>,
  Expect<Accepts<EntityCount, { by: "orderId" }>>,
  Expect<Rejects<EntityCount, { by: "order_id" }>>,
  Expect<Rejects<Parameters<typeof paymentLaw.unique>[0], "customerId">>,
  Expect<Rejects<Parameters<typeof typeorm.assert>[0], Report>>,
  Expect<Rejects<Parameters<typeof drizzle.assert>[0], PaymentQuery>>,
  Expect<Rejects<Parameters<typeof drizzle.assert>[0], string>>,
]

export type GeneratedChecks = [
  Expect<Equal<ColumnOf<typeof generated.payments>, "payment_id" | "order_id">>,
  Expect<Accepts<GeneratedCount, { output: "payment_count"; by: { input: "order_id"; output: "order_id" } }>>,
  Expect<Rejects<GeneratedCount, { by: { input: "orderId"; output: "order_id" } }>>,
  Expect<Rejects<GeneratedCount, { by: "customer_id" }>>,
]

type Checked<Assert extends (...args: never[]) => unknown> = Parameters<Assert>[0]
type Statement = { sql: string; params: unknown[] }
type Event = { timestamp: Date; query: string; params: string; duration: number; target: string }

declare const statementLaw: Law<typeof prisma.assert<Statement>>
declare const prismaFileLaw: Law<typeof prismaFile.assert<Event>>

type PrismaCount = Parameters<typeof statementLaw.preservesCount<typeof generated.payments>>[1]

const projectedStatement = (query: PrismaQuery) => sqlws.withProjection(query, { orderId: "order_id" })
const statementParams = (query: PrismaStatement) => sqlws.withParams(query, [sqlws.fixed(1)])

export type PrismaChecks = [
  Expect<Accepts<PrismaStatement, Statement>>,
  Expect<Accepts<PrismaQueryEvent, Event>>,
  Expect<Accepts<Checked<typeof prisma.assert>, Statement | Event>>,
  Expect<Rejects<PrismaQuery, string>>,
  Expect<Rejects<PrismaQuery, { sql: string }>>,
  Expect<Rejects<PrismaQuery, { sql: string; values: unknown[] }>>,
  Expect<Rejects<PrismaQuery, { query: string; params: string }>>,
  Expect<Rejects<PrismaQuery, { timestamp: Date; message: string; target: string }>>,
  Expect<Rejects<PrismaQuery, Event & { sql: string }>>,
  Expect<Rejects<PrismaQuery, Promise<Statement>>>,
  Expect<Rejects<Checked<typeof prisma.assert>, Report>>,
  Expect<Rejects<Checked<typeof prisma.assert>, PaymentQuery>>,
  Expect<Rejects<Checked<typeof drizzle.assert>, Statement>>,
  Expect<Rejects<Checked<typeof typeorm.assert>, Event>>,
  Expect<Equal<OutputKey<Statement>, string>>,
  Expect<Equal<OutputKey<Event>, string>>,
  Expect<Equal<OutputKey<ReturnType<typeof statementParams>>, string>>,
  Expect<Equal<OutputKey<ReturnType<typeof projectedStatement>>, "orderId">>,
  Expect<Accepts<PrismaCount, { output: "payment_count"; by: "order_id" }>>,
  Expect<Rejects<PrismaCount, { by: { input: "orderId"; output: "order_id" } }>>,
  Expect<Rejects<Parameters<typeof statementLaw.preservesCount>[0], "payments">>,
  Expect<Accepts<Parameters<typeof prismaFileLaw.preservesCount>[0], "payments">>,
]

type Opens<Open, Options> = Open extends (options: Options) => unknown ? true : false
type Schema = typeof generated.schema
type Tables = { orders: typeof orders }

export type SourceChecks = [
  Expect<Opens<typeof sqlws.fromDrizzle, { tables: Tables; schemaFile: string }>>,
  Expect<Opens<typeof sqlws.fromDrizzle, { schema: Schema }>>,
  Expect<Equal<Opens<typeof sqlws.fromDrizzle, object>, false>>,
  Expect<Equal<Opens<typeof sqlws.fromDrizzle, { schema: Schema; schemaFile: string }>, false>>,
  Expect<Equal<Opens<typeof sqlws.fromDrizzle, { schema: Schema; tables: Tables }>, false>>,
  Expect<Rejects<DrizzleTable, typeof Order>>,
  Expect<Accepts<DrizzleTable, typeof orders>>,
  Expect<Opens<typeof sqlws.fromTypeORM, { dataSource: DataSource; schema: Schema }>>,
  Expect<Equal<Opens<typeof sqlws.fromTypeORM, { dataSource: DataSource }>, false>>,
  Expect<Equal<Opens<typeof sqlws.fromTypeORM, { entities: [typeof Order] }>, false>>,
  Expect<Opens<typeof sqlws.fromPrisma, { schemaFile: string }>>,
  Expect<Opens<typeof sqlws.fromPrisma, { schema: Schema }>>,
  Expect<Equal<Opens<typeof sqlws.fromPrisma, object>, false>>,
  Expect<Equal<Opens<typeof sqlws.fromPrisma, { schema: Schema; schemaFile: string }>, false>>,
]

const unlabeled = () => db.select({ orderId: orders.orderId, total: sql<number>`count(*)` }).from(orders)
const everyColumn = () => db.select().from(payments)
const summary = () => db.select({ id: orders.orderId, size: count().as("size") }).from(orders)
const overrides = () => sqlws.withParams(orderReport(), [sqlws.symbolic()])
const projected = (query: SelectQueryBuilder<Order>) => sqlws.withProjection(query, { total: "total_count" })
const entityParams = (query: PaymentQuery) => sqlws.withParams(query, { order: sqlws.fixed(1) })
const projectedParams = (query: SelectQueryBuilder<Order>) => sqlws.withParams(projected(query), { id: sqlws.fixed(1) })
const rawParams = () => sqlws.withParams("SELECT $1", [sqlws.fixed("2026-01-01", { type: "date" })])

export type ResultChecks = [
  Expect<Equal<OutputKey<ReturnType<typeof unlabeled>>, "orderId">>,
  Expect<Equal<OutputKey<ReturnType<typeof everyColumn>>, "paymentId" | "orderId">>,
  Expect<Equal<OutputKey<ReturnType<typeof overrides>>, "orderId" | "paymentCount">>,
  Expect<Equal<OutputKey<ReturnType<typeof projected>>, "total">>,
  Expect<Equal<OutputKey<Report | ReturnType<typeof unlabeled>>, "orderId">>,
  Expect<Equal<OutputKey<Report | ReturnType<typeof summary>>, never>>,
]

type Domain = NonNullable<Parameters<typeof sqlws.symbolic>[0]>
type FixedOptions = NonNullable<Parameters<typeof sqlws.fixed>[1]>

export type ParameterChecks = [
  Expect<Equal<OutputKey<ReturnType<typeof entityParams>>, OutputKey<PaymentQuery>>>,
  Expect<Equal<OutputKey<ReturnType<typeof projectedParams>>, "total">>,
  Expect<Accepts<Parameters<typeof snapshot.assertSql>[0], ReturnType<typeof rawParams>>>,
  Expect<Rejects<Parameters<typeof drizzle.assert>[0], ReturnType<typeof rawParams>>>,
  Expect<Rejects<Parameters<typeof drizzle.assert>[0], ReturnType<typeof entityParams>>>,
  Expect<Rejects<Parameters<typeof sqlws.withParams<string, string>>[1], { store: object }>>,
  Expect<Equal<ParameterType, "int" | "bool" | "text" | "numeric" | "date" | "timestamp" | "timestamptz">>,
  Expect<Accepts<Domain, { type: "numeric"; nullable: false }>>,
  Expect<Rejects<Domain, { type: "numeric(12,2)" }>>,
  Expect<Rejects<Domain, { type: "opaque" }>>,
  Expect<Accepts<FixedOptions, { type: "timestamptz" }>>,
  Expect<Rejects<FixedOptions, { type: "uuid" }>>,
  Expect<Accepts<Parameter, { fixed: "Null" | { Int: string } | { Text: string } | { Bool: boolean } }>>,
  Expect<Rejects<Parameter, { fixed: {} }>>,
  Expect<Rejects<Parameter, { fixed: { Int: string; Text: string } }>>,
  Expect<Rejects<Parameter, { fixed: { Bool: boolean; Int: string } }>>,
  Expect<Rejects<Parameter, { fixed: { Bool: boolean; Text: string } }>>,
  Expect<Rejects<Parameter, { fixed: { Bool: boolean; Int: string; Text: string } }>>,
]

type OrdersOnly = QueryLaws<typeof orders, "orderId">
type BothTables = QueryLaws<typeof orders | typeof payments, "orderId" | "paymentCount">

export type ReuseChecks = [
  Expect<Accepts<OrdersOnly, BothTables>>,
  Expect<Rejects<BothTables, OrdersOnly>>,
]

const prices = pgTable("prices", { planId: integer("plan_id"), startsAt: integer("starts_at"), endsAt: integer("ends_at") })

export async function documentedCalls(dataSource: DataSource): Promise<void> {
  const unique = (law: QueryLaws<unknown, "orderId">) => law.unique("orderId")
  await drizzle.assert(orderReport(), (law) => [
    unique(law),
    law.preservesCount(payments, { output: "paymentCount", by: "orderId" }),
    law.preservesCount(payments, { output: "paymentCount", plus: [orders] }),
    law.preservesSum(payments, {
      input: "paymentId",
      output: "paymentCount",
      plus: [{ table: orders, input: "customerId" }, { table: payments, input: "orderId" }],
    }),
    // @ts-expect-error `paymentId` is a column of `payments`.
    law.preservesSum(payments, { input: "orderId", output: "orderId", plus: [{ table: orders, input: "paymentId" }] }),
  ])
  await drizzleFile.assert(orderReport(), (law) => [
    law.preservesCount("payments", { output: "paymentCount", by: { input: "order_id", output: "orderId" } }),
  ])
  await snapshot.assertSql("SELECT 1", (law) => [
    law.preservesCount(generated.payments, { output: "payment_count", by: "order_id" }),
  ])
  const billing = (await sqlws.fromDrizzle({ tables: { prices } })).withAxioms((axiom) => [
    axiom.noOverlap(prices, { start: "startsAt", end: "endsAt", by: "planId", because: "One price at a time." }),
  ])
  await billing.assert(db.select({ planId: prices.planId }).from(prices), (law) => [law.unique("planId")])
  await typeorm.assertEach(
    {
      all: dataSource.getRepository(Order).createQueryBuilder("o"),
      one: sqlws.withParams(dataSource.getRepository(Order).createQueryBuilder("o"), { id: sqlws.fixed(1) }),
    },
    (law) => [law.unique("orderId"), law.notNull("customerId")],
  )
}
