export type KeyPair = readonly [input: string, output: string]

interface InputTable {
  readonly input_table: string
  readonly input_schema?: string | undefined
}

interface OutputTable {
  readonly output_table: string
  readonly output_schema?: string | undefined
}

interface TableName {
  readonly table: string
  readonly schema?: string | undefined
}

interface UniqueFields {
  readonly kind: "unique"
  readonly columns: readonly string[]
  readonly nulls_distinct?: boolean | undefined
}

interface ColumnFields {
  readonly kind: "not_null" | "finite"
  readonly column: string
}

interface OverlapFields {
  readonly kind: "no_overlap"
  readonly start: string
  readonly end: string
  readonly by?: readonly string[] | undefined
}

export type CountKind = "preserves_count" | "at_most_once" | "at_least_once"

interface CountFields {
  readonly kind: CountKind
  readonly output_column?: string | undefined
  readonly by?: readonly KeyPair[] | undefined
}

interface SumFields {
  readonly kind: "preserves_sum"
  readonly input_column: string
  readonly output_column: string
  readonly by?: readonly KeyPair[] | undefined
}

interface ForeignKeyFields {
  readonly kind: "foreign_key"
  readonly child_table: string
  readonly child_schema?: string | undefined
  readonly child_column: string
  readonly parent_table: string
  readonly parent_schema?: string | undefined
  readonly parent_column: string
}

export type Law =
  | UniqueFields
  | ColumnFields
  | OverlapFields
  | ((CountFields | SumFields) & InputTable & { readonly filtered?: boolean | undefined })

export type Axiom = (
  | ((UniqueFields | ColumnFields | OverlapFields) & TableName)
  | ((CountFields | SumFields) & InputTable & OutputTable)
  | ForeignKeyFields
) & { readonly because?: string | undefined }

export interface Column {
  readonly name: string
  readonly type: string
  readonly nullable: boolean
}

export interface Table {
  readonly schema?: string | undefined
  readonly name: string
  readonly columns: readonly Column[]
}

export type Schema =
  | { readonly toml: string }
  | { readonly tables: readonly Table[]; readonly axioms: readonly Axiom[] }

export type FixedValue =
  | { readonly Int: string }
  | { readonly Text: string }
  | { readonly Bool: boolean }
  | "Null"

export interface Parameter {
  readonly position: number
  readonly name?: string | undefined
  readonly fixed?: FixedValue | undefined
  readonly type?: string | undefined
  readonly nullable?: boolean | undefined
}

export interface Field {
  readonly field: string
  readonly column: string
}

export interface Query {
  readonly name: string
  readonly sql: string
  readonly bound?: number | undefined
  readonly laws: readonly Law[]
  readonly projection?: readonly Field[] | undefined
  readonly parameters?: readonly Parameter[] | undefined
}

export interface Request {
  readonly version: 1
  readonly schema: Schema
  readonly axioms: readonly Axiom[]
  readonly queries: readonly Query[]
}
