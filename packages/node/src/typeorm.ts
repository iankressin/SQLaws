import { CheckError } from "./errors.ts"
import type { Axiom } from "./request.ts"
import type { AdapterTables, DescribedTable } from "./source.ts"
import { modeledType } from "./sql-type.ts"
import { type InputTable, unknownName } from "./tables.ts"
import type { RenderQuery } from "./verifier.ts"

export type EntityClass<Entity = object> = abstract new (...args: never[]) => Entity

interface ColumnMetadata {
  readonly databaseName: string
  readonly propertyPath: string
  readonly type: unknown
  readonly collation?: string | undefined
  readonly precision?: number | null | undefined
  readonly scale?: number | null | undefined
  readonly isArray: boolean
  readonly isNullable: boolean
  readonly isPrimary: boolean
  readonly isVirtualProperty: boolean
}

interface NamedConstraint {
  readonly name: string
}

interface EntityMetadata {
  readonly tableName: string
  readonly schema?: string | undefined
  readonly columns: readonly ColumnMetadata[]
  readonly primaryColumns: readonly ColumnMetadata[]
  readonly uniques: readonly { readonly columns: readonly ColumnMetadata[] }[]
  readonly indices: readonly (NamedConstraint & {
    readonly isUnique: boolean
    readonly where?: string | undefined
    readonly columns: readonly ColumnMetadata[]
  })[]
  readonly foreignKeys: readonly (NamedConstraint & {
    readonly columns: readonly ColumnMetadata[]
    readonly referencedColumns: readonly ColumnMetadata[]
    readonly referencedEntityMetadata: object
  })[]
  readonly checks: readonly NamedConstraint[]
  readonly exclusions: readonly NamedConstraint[]
  findColumnWithPropertyPath(path: string): ColumnMetadata | undefined
}

interface Driver {
  readonly maxAliasLength?: number | undefined
  normalizeType(column: { readonly type?: unknown }): string
  escapeQueryWithParameters(
    sql: string,
    parameters: Record<string, unknown>,
    nativeParameters: Record<string, unknown>,
  ): [string, unknown[]]
}

export interface TypeOrmDataSource {
  readonly options: { readonly type: string }
  readonly driver: Driver
  hasMetadata(target: EntityClass): boolean
  getMetadata(target: EntityClass): EntityMetadata
}

export interface TypeOrmQuery {
  readonly "@instanceof": symbol
  readonly expressionMap: {
    queryEntity: boolean
    readonly mainAlias?:
      | { readonly name: string; readonly hasMetadata: boolean; readonly metadata: EntityMetadata }
      | undefined
    readonly selects: readonly { readonly selection: string; readonly aliasName?: string | undefined }[]
    readonly joinAttributes: readonly unknown[]
    readonly skip?: number | undefined
    readonly take?: number | undefined
  }
  clone(): TypeOrmQuery
  getQuery(): string
  getParameters(): object
  getQueryAndParameters(): [string, unknown[]]
  getMany(): Promise<unknown[]>
}

class ParameterName {
  readonly value: string

  constructor(value: string) {
    this.value = value
  }
}

const POSTGRES_DRIVERS = ["postgres", "aurora-postgres"]

export function typeOrmRenderer({ driver, options }: TypeOrmDataSource): RenderQuery {
  if (!POSTGRES_DRIVERS.includes(options.type)) {
    throw new CheckError(`sqlws checks PostgreSQL, but this data source uses ${options.type}.`)
  }
  return (query, keys) => {
    if (!isSelectQuery(query)) {
      throw new CheckError("fromTypeORM checks select query builders. Pass other statements to assertSql.")
    }
    const rendered = query.clone()
    if (keys === "inferred") {
      requireOneStatement(rendered)
      rendered.expressionMap.queryEntity = true
    }
    const [sql] = rendered.getQueryAndParameters()
    return {
      sql,
      parameterNames: parameterNames(rendered, sql, driver),
      column: (property) => entityLabel(rendered, property, driver),
    }
  }
}

export function typeOrmTables(entities: readonly EntityClass[], dataSource: TypeOrmDataSource): AdapterTables {
  const registered = new Map(
    entities.map((entity) => {
      if (!dataSource.hasMetadata(entity)) {
        throw new CheckError(
          `The data source has no metadata for ${entity.name}. List the entity there and initialize the data source first.`,
        )
      }
      const metadata = dataSource.getMetadata(entity)
      return [entity, { metadata, input: inputTable(metadata) }]
    }),
  )
  const byEntity: ReadonlyMap<unknown, { readonly input: InputTable }> = registered
  const byMetadata = new Map<object, InputTable>(
    Array.from(registered.values(), ({ metadata, input }) => [metadata, input]),
  )
  return {
    resolveTable: (entity) => {
      const found = byEntity.get(entity)
      if (found === undefined) {
        throw new CheckError("This entity is not in the entities passed to fromTypeORM.")
      }
      return found.input
    },
    describe: () =>
      Array.from(registered.values(), ({ metadata }) => describeEntity(metadata, byMetadata, dataSource.driver)),
  }
}

function isSelectQuery(query: unknown): query is TypeOrmQuery {
  return (
    typeof query === "object" &&
    query !== null &&
    "@instanceof" in query &&
    query["@instanceof"] === Symbol.for("SelectQueryBuilder")
  )
}

function requireOneStatement({ expressionMap: { skip, take, joinAttributes } }: TypeOrmQuery): void {
  if ((skip || take) && joinAttributes.length > 0) {
    throw new CheckError("getMany() runs two statements for skip() or take() with a join. Check each one with assertSql.")
  }
}

function parameterNames(query: TypeOrmQuery, sql: string, driver: Driver): readonly (string | undefined)[] {
  const markers = Object.entries(query.getParameters()).map(([name, value]: [string, unknown]) => {
    if (typeof value === "function" || Array.isArray(value)) {
      return [name, value]
    }
    return [name, new ParameterName(name)]
  })
  const [marked, values] = driver.escapeQueryWithParameters(query.getQuery(), Object.fromEntries(markers), {})
  if (marked !== sql) {
    throw new CheckError("TypeORM rendered this query differently on a second pass. Pass its SQL to assertSql.")
  }
  return values.map((value) => (value instanceof ParameterName ? value.value : undefined))
}

function entityLabel({ expressionMap }: TypeOrmQuery, property: string, driver: Driver): string {
  const { mainAlias, selects } = expressionMap
  if (!mainAlias?.hasMetadata) {
    throw new CheckError("This builder has no main entity. Map its result properties with withProjection.")
  }
  const { name, metadata } = mainAlias
  const column = metadata.findColumnWithPropertyPath(property)
  if (column === undefined) {
    throw unknownName(`property "${property}" in ${metadata.tableName}`, propertyPaths(metadata))
  }
  const selected = selects.find(({ selection }) => selection === `${name}.${column.propertyPath}`)
  const label = selected?.aliasName ?? `${name}_${column.databaseName}`
  if (label.length > (driver.maxAliasLength ?? Infinity)) {
    throw new CheckError(`TypeORM shortens the label ${label}. Use a shorter alias or withProjection.`)
  }
  return label
}

function inputTable(metadata: EntityMetadata): InputTable {
  const { tableName, schema } = metadata
  const column = (property: string) => {
    const found = metadata.findColumnWithPropertyPath(property)
    if (found === undefined) {
      throw unknownName(`property "${property}" in ${tableName}`, propertyPaths(metadata))
    }
    return found.databaseName
  }
  return { name: tableName, schema, column }
}

function propertyPaths({ columns }: EntityMetadata): readonly string[] {
  return columns.map(({ propertyPath }) => propertyPath)
}

function describeEntity(
  metadata: EntityMetadata,
  registered: ReadonlyMap<object, InputTable>,
  driver: Driver,
): DescribedTable {
  const { tableName: name, schema } = metadata
  const axioms: Axiom[] = []
  const omitted = [
    ...metadata.checks.map((check) => `check ${check.name} on ${name}`),
    ...metadata.exclusions.map((exclusion) => `exclusion ${exclusion.name} on ${name}`),
  ]
  const addUnique = (columns: readonly ColumnMetadata[], nullsDistinct: boolean) => {
    axioms.push({ kind: "unique", table: name, schema, columns: columns.map(databaseName), nulls_distinct: nullsDistinct })
  }

  if (metadata.primaryColumns.length > 0) {
    addUnique(metadata.primaryColumns, false)
  }
  for (const { columns } of metadata.uniques) {
    addUnique(columns, true)
  }
  for (const index of metadata.indices.filter(({ isUnique }) => isUnique)) {
    if (index.where === undefined && index.columns.length > 0) {
      addUnique(index.columns, true)
    } else {
      omitted.push(`unique index ${index.name} on ${name}, which covers an expression or part of the table`)
    }
  }
  for (const key of metadata.foreignKeys) {
    const [child, ...others] = key.columns
    const [parent] = key.referencedColumns
    const target = registered.get(key.referencedEntityMetadata)
    if (child === undefined || parent === undefined || others.length > 0) {
      omitted.push(`foreign key ${key.name} on ${name}, which spans several columns`)
    } else if (target === undefined) {
      omitted.push(`foreign key ${key.name} on ${name}, whose parent entity is not in entities`)
    } else {
      axioms.push({
        kind: "foreign_key",
        child_table: name,
        child_schema: schema,
        child_column: child.databaseName,
        parent_table: target.name,
        parent_schema: target.schema,
        parent_column: parent.databaseName,
      })
    }
  }

  const columns = metadata.columns
    .filter(({ isVirtualProperty }) => !isVirtualProperty)
    .map((column) => ({
      name: column.databaseName,
      type: columnType(column, driver),
      nullable: column.isNullable && !column.isPrimary,
    }))
  return { table: { name, schema, columns }, axioms, omitted }
}

function databaseName(column: ColumnMetadata): string {
  return column.databaseName
}

function columnType(column: ColumnMetadata, driver: Driver): string {
  if (column.isArray || column.collation) {
    return "opaque"
  }
  const type = driver.normalizeType(column)
  const modifiers = [column.precision, column.scale].filter((modifier) => modifier != null)
  return modeledType(type === "numeric" && modifiers.length > 0 ? `numeric(${modifiers.join(",")})` : type)
}
