import { CheckError } from "./errors.ts"

export interface TableDefinition {
  readonly schema: string
  readonly name: string
  readonly columns: readonly string[]
}

export interface QualifiedName {
  readonly schema: string
  readonly name: string
}

export type SqlTable = string | QualifiedName

type Definitions = readonly TableDefinition[]

export type TablesBySchema<D extends Definitions> = {
  readonly [S in D[number]["schema"]]: {
    readonly [N in Extract<D[number], { readonly schema: S }>["name"]]: Extract<
      D[number],
      { readonly schema: S; readonly name: N }
    >
  }
}

export interface GeneratedSchema<D extends Definitions = Definitions> {
  readonly toml: string
  readonly definitions: D
  readonly tables: TablesBySchema<D>
}

export function defineSchema<const D extends Definitions>(toml: string, definitions: D): GeneratedSchema<D>
export function defineSchema(toml: string, definitions: Definitions): GeneratedSchema {
  const schemas = [...new Set(definitions.map(({ schema }) => schema))]
  const tables = schemas.map((schema) => {
    const members = definitions.filter((table) => table.schema === schema)
    return [schema, Object.fromEntries(members.map((table) => [table.name, table]))] as const
  })
  return { toml, definitions, tables: Object.fromEntries(tables) }
}

export interface InputTable {
  readonly schema: string | undefined
  readonly name: string
  readonly column: (key: string) => string
}

export type ResolveTable = (table: unknown) => InputTable

export function resolveSqlTable(table: unknown): InputTable {
  const column = (name: string) => name
  if (typeof table === "string") {
    return { schema: undefined, name: table, column }
  }
  if (isQualifiedName(table)) {
    return { schema: table.schema, name: table.name, column }
  }
  throw new CheckError('Name input tables in SQL, such as "payments" or { schema: "billing", name: "payments" }.')
}

export function resolveGeneratedTable(definitions: Definitions): ResolveTable {
  return (table) => {
    const definition = definitions.find((candidate) => candidate === table)
    if (definition === undefined) {
      throw new CheckError("This input table is not part of the generated schema the verifier uses.")
    }
    const { schema, name, columns } = definition
    const column = (key: string) => {
      if (!columns.includes(key)) {
        throw unknownName(`column "${key}" in ${schema}.${name}`, columns)
      }
      return key
    }
    return { schema, name, column }
  }
}

export function unknownName(subject: string, available: Iterable<string>): CheckError {
  const names = [...available]
  return new CheckError(`There is no ${subject}. Available: ${names.length > 0 ? names.join(", ") : "none"}.`)
}

function isQualifiedName(table: unknown): table is QualifiedName {
  return (
    typeof table === "object" &&
    table !== null &&
    "schema" in table &&
    typeof table.schema === "string" &&
    "name" in table &&
    typeof table.name === "string"
  )
}
