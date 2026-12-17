import { readFile } from "node:fs/promises"

import { CheckError } from "./errors.ts"
import type { Constraint, Schema, Table } from "./request.ts"
import { type GeneratedSchema, resolveGeneratedTable, resolveSqlTable, type ResolveTable } from "./tables.ts"

export interface SchemaSource {
  readonly name: string
  readonly schema: Schema
  readonly omitted: readonly string[]
  readonly resolveTable: ResolveTable
}

export interface SchemaOverride {
  readonly schema?: GeneratedSchema | undefined
  readonly schemaFile?: string | URL | undefined
}

export interface DescribedTable {
  readonly table: Table
  readonly axioms: readonly Constraint[]
  readonly omitted: readonly string[]
}

export interface AdapterTables {
  readonly resolveTable: ResolveTable
  readonly describe: () => readonly DescribedTable[]
}

export async function fileSource(
  path: string | URL,
  resolveTable: ResolveTable = resolveSqlTable,
): Promise<SchemaSource> {
  const toml = await readFile(path, "utf8").catch((cause: unknown) => {
    throw new CheckError(`Cannot read the schema file ${String(path)}.`, { cause })
  })
  return { name: String(path), schema: { toml }, omitted: [], resolveTable }
}

export function generatedSource({ toml, definitions }: GeneratedSchema): SchemaSource {
  const resolveTable = resolveGeneratedTable(definitions)
  return { name: "generated schema", schema: { toml }, omitted: [], resolveTable }
}

export async function adapterSource(
  adapter: string,
  { schema, schemaFile }: SchemaOverride,
  tables: AdapterTables | undefined,
): Promise<SchemaSource> {
  if (schema !== undefined) {
    if (schemaFile !== undefined || tables !== undefined) {
      throw new CheckError("A generated schema already supplies the tables. Pass no other schema source with it.")
    }
    return generatedSource(schema)
  }
  if (schemaFile !== undefined) {
    return fileSource(schemaFile, tables?.resolveTable)
  }
  if (tables === undefined) {
    throw new CheckError(`${adapter} needs table definitions, a generated schema or schemaFile.`)
  }
  const described = tables.describe()
  return {
    name: `${adapter} table definitions`,
    schema: {
      tables: described.map(({ table }) => table),
      axioms: described.flatMap(({ axioms }) => axioms),
    },
    omitted: described.flatMap(({ omitted }) => omitted),
    resolveTable: tables.resolveTable,
  }
}
