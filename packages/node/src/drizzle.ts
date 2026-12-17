import { Column, getTableColumns, is, Param, Placeholder, SQL } from "drizzle-orm"
import { CasingCache } from "drizzle-orm/casing"
import { getTableConfig, PgSelectQueryBuilderBase, PgTable } from "drizzle-orm/pg-core"

import type { DrizzleQuery } from "./drizzle-types.ts"
import { CheckError } from "./errors.ts"
import type { Axiom } from "./request.ts"
import type { AdapterTables, DescribedTable } from "./source.ts"
import { modeledType } from "./sql-type.ts"
import { type InputTable, unknownName } from "./tables.ts"
import type { RenderQuery } from "./verifier.ts"

export type DrizzleCasing = "snake_case" | "camelCase"

type ColumnName = (column: Column) => string

type TableConfig = ReturnType<typeof getTableConfig>

type IndexColumns = TableConfig["indexes"][number]["config"]["columns"]

export function columnNames(casing: DrizzleCasing | undefined): ColumnName {
  const cache = new CasingCache(casing)
  return (column) => cache.getColumnCasing(column)
}

export function drizzleRenderer(nameOf: ColumnName): RenderQuery<DrizzleQuery> {
  return (query) => {
    if (!is(query, PgSelectQueryBuilderBase)) {
      throw new CheckError("fromDrizzle checks PostgreSQL select builders. Pass other statements to assertSql.")
    }
    const { sql, params } = query.toSQL()
    const { fields } = query._.config
    return { sql, parameterNames: params.map(placeholderName), column: (field) => label(fields, field, nameOf) }
  }
}

export function drizzleTables(tables: Readonly<Record<string, unknown>>, nameOf: ColumnName): AdapterTables {
  const registered = new Map(
    Object.entries(tables).map(([key, table]) => {
      if (!is(table, PgTable)) {
        throw new CheckError(`"${key}" in tables is not a PostgreSQL Drizzle table.`)
      }
      return [table, inputTable(table, nameOf)]
    }),
  )
  const lookup: ReadonlyMap<unknown, InputTable> = registered
  return {
    resolveTable: (table) => {
      const input = lookup.get(table)
      if (input === undefined) {
        throw new CheckError("This input table is not in the tables passed to fromDrizzle.")
      }
      return input
    },
    describe: () => Array.from(registered, ([table, input]) => describeTable(table, input, lookup, nameOf)),
  }
}

function placeholderName(param: unknown): string | undefined {
  const value = is(param, Param) ? param.value : param
  return is(value, Placeholder) ? value.name : undefined
}

function label(fields: Readonly<Record<string, unknown>>, field: string, nameOf: ColumnName): string {
  const selected = Object.hasOwn(fields, field) ? fields[field] : undefined
  if (selected === undefined) {
    throw unknownName(`selected property "${field}"`, Object.keys(fields))
  }
  if (is(selected, Column)) {
    return nameOf(selected)
  }
  if (is(selected, SQL.Aliased)) {
    return selected.fieldAlias
  }
  if (is(selected, SQL)) {
    throw new CheckError(`"${field}" has no SQL label. Add .as("...") to its expression.`)
  }
  throw new CheckError(`"${field}" selects several columns. Select each column a law needs as its own property.`)
}

function inputTable(table: PgTable, nameOf: ColumnName): InputTable {
  const { name, schema } = getTableConfig(table)
  const columns = getTableColumns(table)
  const column = (key: string) => {
    const found = Object.hasOwn(columns, key) ? columns[key] : undefined
    if (found === undefined) {
      throw unknownName(`property "${key}" in table ${name}`, Object.keys(columns))
    }
    return nameOf(found)
  }
  return { name, schema, column }
}

function describeTable(
  table: PgTable,
  { name, schema }: InputTable,
  registered: ReadonlyMap<unknown, InputTable>,
  nameOf: ColumnName,
): DescribedTable {
  const config = getTableConfig(table)
  const axioms: Axiom[] = []
  const omitted = config.checks.map((check) => `check ${check.name} on ${name}`)
  const addUnique = (columns: readonly Column[], nullsDistinct: boolean) => {
    axioms.push({ kind: "unique", table: name, schema, columns: columns.map(nameOf), nulls_distinct: nullsDistinct })
  }

  const primaryKeys = [
    ...config.columns.filter((column) => column.primary).map((column) => [column]),
    ...config.primaryKeys.map(({ columns }) => columns),
  ]
  for (const columns of primaryKeys) {
    addUnique(columns, false)
  }
  for (const column of config.columns.filter(({ isUnique }) => isUnique)) {
    addUnique([column], column.uniqueType !== "not distinct")
  }
  for (const { columns, nullsNotDistinct } of config.uniqueConstraints) {
    addUnique(columns, !nullsNotDistinct)
  }
  for (const { config: index } of config.indexes.filter((candidate) => candidate.config.unique)) {
    const columns = indexedColumns(index.columns, config)
    if (columns === undefined || index.where !== undefined || index.only) {
      omitted.push(`unique index ${index.name ?? "(unnamed)"} on ${name}, which covers an expression or part of the table`)
    } else {
      addUnique(columns, true)
    }
  }
  for (const key of config.foreignKeys) {
    const { columns, foreignColumns } = key.reference()
    const [child, ...others] = columns
    const [parent] = foreignColumns
    const target = registered.get(parent?.table)
    if (child === undefined || parent === undefined || others.length > 0) {
      omitted.push(`foreign key ${key.getName()} on ${name}, which spans several columns`)
    } else if (target === undefined) {
      omitted.push(`foreign key ${key.getName()} on ${name}, whose parent table is not in tables`)
    } else {
      axioms.push({
        kind: "foreign_key",
        child_table: name,
        child_schema: schema,
        child_column: nameOf(child),
        parent_table: target.name,
        parent_schema: target.schema,
        parent_column: nameOf(parent),
      })
    }
  }

  const required = new Set(primaryKeys.flat().map(nameOf))
  const columns = config.columns.map((column) => ({
    name: nameOf(column),
    type: modeledType(column.getSQLType()),
    nullable: !column.notNull && !required.has(nameOf(column)),
  }))
  return { table: { name, schema, columns }, axioms, omitted }
}

function indexedColumns(indexed: IndexColumns, { columns }: TableConfig): readonly Column[] | undefined {
  const found = indexed.map((entry) =>
    "name" in entry ? columns.find((column) => column.name === entry.name) : undefined,
  )
  return found.every((column) => column !== undefined) ? found : undefined
}
