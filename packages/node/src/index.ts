import type { DrizzleQuery, DrizzleTable } from "./drizzle-types.ts"
import { CheckError } from "./errors.ts"
import { type PrismaQuery, renderPrisma } from "./prisma.ts"
import { fixed, symbolic, withParams, withProjection } from "./query.ts"
import { adapterSource, fileSource, generatedSource, type SchemaOverride } from "./source.ts"
import type { GeneratedSchema, SqlTable, TableDefinition } from "./tables.ts"
import {
  type EntityClass,
  type TypeOrmDataSource,
  type TypeOrmQuery,
  typeOrmRenderer,
  typeOrmTables,
} from "./typeorm.ts"
import { QueryVerifier, SqlVerifier } from "./verifier.ts"

export { CheckError }
export type { ColumnOf, OutputKey } from "./keys.ts"
export type { InputAxioms, QueryLaws } from "./laws.ts"
export type { PrismaQuery, PrismaQueryEvent, PrismaStatement } from "./prisma.ts"
export type { Parameter, ParameterOverrides, ParameterType, ScopedQuery } from "./query.ts"
export {
  type Assumption,
  type Cell,
  type Counterexample,
  type LawResult,
  type Report,
  type ReportedParameter,
  type Witness,
  ViolationError,
} from "./report.ts"
export type { Axiom, Law } from "./request.ts"
export { defineSchema, type GeneratedSchema, type SqlTable, type TableDefinition } from "./tables.ts"
export type { BatchOptions, CheckOptions, QueryVerifier, SqlVerifier } from "./verifier.ts"

interface TablesOnly {
  readonly schemaFile?: string | URL
  readonly schema?: never
}

interface FileOnly {
  readonly schemaFile: string | URL
  readonly schema?: never
}

interface GeneratedOnly<Definitions extends readonly TableDefinition[]> {
  readonly schema: GeneratedSchema<Definitions>
  readonly schemaFile?: never
}

export interface DrizzleOptions {
  readonly casing?: "snake_case" | "camelCase"
}

type DrizzleTables = Readonly<Record<string, DrizzleTable>>

async function fromFile(path: string | URL): Promise<SqlVerifier<SqlTable>> {
  return new SqlVerifier(await fileSource(path))
}

async function fromSchema<Definitions extends readonly TableDefinition[]>(
  schema: GeneratedSchema<Definitions>,
): Promise<SqlVerifier<Definitions[number]>> {
  return new SqlVerifier(generatedSource(schema))
}

async function fromDrizzle<Tables extends DrizzleTables>(
  options: DrizzleOptions & TablesOnly & { readonly tables: Tables },
): Promise<QueryVerifier<Tables[keyof Tables], DrizzleQuery>>
async function fromDrizzle<Definitions extends readonly TableDefinition[]>(
  options: DrizzleOptions & GeneratedOnly<Definitions> & { readonly tables?: never },
): Promise<QueryVerifier<Definitions[number], DrizzleQuery>>
async function fromDrizzle(
  options: DrizzleOptions & FileOnly & { readonly tables?: never },
): Promise<QueryVerifier<SqlTable, DrizzleQuery>>
async function fromDrizzle({
  tables,
  casing,
  ...override
}: DrizzleOptions & SchemaOverride & { readonly tables?: DrizzleTables }): Promise<QueryVerifier<unknown, DrizzleQuery>> {
  const { columnNames, drizzleRenderer, drizzleTables } = await import("./drizzle.ts").catch((cause: unknown) => {
    throw new CheckError("fromDrizzle cannot load drizzle-orm. Install version 0.44 or 0.45 in this project.", { cause })
  })
  const nameOf = columnNames(casing)
  const registered = tables === undefined ? undefined : drizzleTables(tables, nameOf)
  return new QueryVerifier(drizzleRenderer(nameOf), await adapterSource("Drizzle", override, registered))
}

async function fromTypeORM<const Entities extends readonly EntityClass[]>(
  options: TablesOnly & { readonly dataSource: TypeOrmDataSource; readonly entities: Entities },
): Promise<QueryVerifier<Entities[number], TypeOrmQuery>>
async function fromTypeORM<Definitions extends readonly TableDefinition[]>(
  options: GeneratedOnly<Definitions> & { readonly dataSource: TypeOrmDataSource; readonly entities?: never },
): Promise<QueryVerifier<Definitions[number], TypeOrmQuery>>
async function fromTypeORM(
  options: FileOnly & { readonly dataSource: TypeOrmDataSource; readonly entities?: never },
): Promise<QueryVerifier<SqlTable, TypeOrmQuery>>
async function fromTypeORM({
  dataSource,
  entities,
  ...override
}: SchemaOverride & {
  readonly dataSource: TypeOrmDataSource
  readonly entities?: readonly EntityClass[]
}): Promise<QueryVerifier<unknown, TypeOrmQuery>> {
  const render = typeOrmRenderer(dataSource)
  const registered = entities === undefined ? undefined : typeOrmTables(entities, dataSource)
  return new QueryVerifier(render, await adapterSource("TypeORM", override, registered))
}

async function fromPrisma<Definitions extends readonly TableDefinition[]>(
  options: GeneratedOnly<Definitions>,
): Promise<QueryVerifier<Definitions[number], PrismaQuery>>
async function fromPrisma(options: FileOnly): Promise<QueryVerifier<SqlTable, PrismaQuery>>
async function fromPrisma({ schema, schemaFile }: SchemaOverride): Promise<QueryVerifier<unknown, PrismaQuery>> {
  if (schema === undefined && schemaFile === undefined) {
    throw new CheckError("fromPrisma does not read your Prisma schema. Pass schemaFile or a generated schema.")
  }
  return new QueryVerifier(renderPrisma, await adapterSource("Prisma", { schema, schemaFile }, undefined))
}

export const sqlws = {
  fromFile,
  fromSchema,
  fromDrizzle,
  fromTypeORM,
  fromPrisma,
  withParams,
  withProjection,
  fixed,
  symbolic,
}
