import type { ColumnOf } from "./keys.ts"
import type { Axiom, CountKind, KeyPair, Law } from "./request.ts"
import type { InputTable, ResolveTable } from "./tables.ts"

type OneOrMore<T> = T | readonly [T, ...T[]]

type Keys<Input extends string, Output extends string> = OneOrMore<
  (Input & Output) | { readonly input: Input; readonly output: Output }
>

export interface UniqueOptions {
  readonly nullsDistinct?: boolean
}

export interface OverlapOptions<Column extends string> {
  readonly start: Column
  readonly end: Column
  readonly by?: OneOrMore<Column>
}

export interface CountOptions<Input extends string, Output extends string> {
  readonly output?: Output
  readonly by?: Keys<Input, Output>
}

export interface SumOptions<Input extends string, Output extends string> {
  readonly input: Input
  readonly output: Output
  readonly by?: Keys<Input, Output>
}

export interface FilterOption {
  readonly filtered?: boolean
}

export interface Reason {
  readonly because?: string
}

type CountLaw<Table, Output extends string> = <T extends Table>(
  table: T,
  options?: CountOptions<ColumnOf<T>, Output> & FilterOption,
) => Law

export interface QueryLaws<Table, Output extends string> {
  readonly unique: (columns: OneOrMore<Output>, options?: UniqueOptions) => Law
  readonly notNull: (column: Output) => Law
  readonly finite: (column: Output) => Law
  readonly noOverlap: (options: OverlapOptions<Output>) => Law
  readonly preservesCount: CountLaw<Table, Output>
  readonly atMostOnce: CountLaw<Table, Output>
  readonly atLeastOnce: CountLaw<Table, Output>
  readonly preservesSum: <T extends Table>(
    table: T,
    options: SumOptions<ColumnOf<T>, Output> & FilterOption,
  ) => Law
}

type ColumnAxiom<Table> = <T extends Table>(table: T, column: ColumnOf<T>, options?: Reason) => Axiom

type CountAxiom<Table> = <I extends Table, O extends Table>(
  input: I,
  output: O,
  options?: CountOptions<ColumnOf<I>, ColumnOf<O>> & Reason,
) => Axiom

export interface InputAxioms<Table> {
  readonly unique: <T extends Table>(
    table: T,
    columns: OneOrMore<ColumnOf<T>>,
    options?: UniqueOptions & Reason,
  ) => Axiom
  readonly notNull: ColumnAxiom<Table>
  readonly finite: ColumnAxiom<Table>
  readonly noOverlap: <T extends Table>(table: T, options: OverlapOptions<ColumnOf<T>> & Reason) => Axiom
  readonly foreignKey: <C extends Table, P extends Table>(
    child: C,
    childColumn: ColumnOf<C>,
    parent: P,
    parentColumn: ColumnOf<P>,
    options?: Reason,
  ) => Axiom
  readonly preservesCount: CountAxiom<Table>
  readonly atMostOnce: CountAxiom<Table>
  readonly atLeastOnce: CountAxiom<Table>
  readonly preservesSum: <I extends Table, O extends Table>(
    input: I,
    output: O,
    options: SumOptions<ColumnOf<I>, ColumnOf<O>> & Reason,
  ) => Axiom
}

type Rename = (key: string) => string

export function queryLaws(resolveTable: ResolveTable, output: Rename): QueryLaws<unknown, string> {
  const count =
    (kind: CountKind): CountLaw<unknown, string> =>
    (table, options = {}) => {
      const input = resolveTable(table)
      return { kind, ...inputTable(input), ...countFields(options, input.column, output), filtered: options.filtered }
    }
  return {
    unique: (columns, options) => ({ kind: "unique", ...uniqueFields(columns, options, output) }),
    notNull: (column) => ({ kind: "not_null", column: output(column) }),
    finite: (column) => ({ kind: "finite", column: output(column) }),
    noOverlap: (options) => ({ kind: "no_overlap", ...overlapFields(options, output) }),
    preservesCount: count("preserves_count"),
    atMostOnce: count("at_most_once"),
    atLeastOnce: count("at_least_once"),
    preservesSum: (table, options) => {
      const input = resolveTable(table)
      return {
        kind: "preserves_sum",
        ...inputTable(input),
        ...sumFields(options, input.column, output),
        filtered: options.filtered,
      }
    },
  }
}

export function inputAxioms(resolveTable: ResolveTable): InputAxioms<unknown> {
  const count =
    (kind: CountKind): CountAxiom<unknown> =>
    (input, output, options = {}) => {
      const [from, to] = [resolveTable(input), resolveTable(output)]
      return {
        kind,
        ...inputTable(from),
        ...outputTable(to),
        ...countFields(options, from.column, to.column),
        because: options.because,
      }
    }
  const column =
    (kind: "not_null" | "finite"): ColumnAxiom<unknown> =>
    (table, name, { because } = {}) => {
      const on = resolveTable(table)
      return { kind, ...axiomTable(on), column: on.column(name), because }
    }
  return {
    unique: (table, columns, options = {}) => {
      const on = resolveTable(table)
      const fields = uniqueFields(columns, options, on.column)
      return { kind: "unique", ...axiomTable(on), ...fields, because: options.because }
    },
    notNull: column("not_null"),
    finite: column("finite"),
    noOverlap: (table, options) => {
      const on = resolveTable(table)
      return { kind: "no_overlap", ...axiomTable(on), ...overlapFields(options, on.column), because: options.because }
    },
    foreignKey: (child, childColumn, parent, parentColumn, { because } = {}) => {
      const [from, to] = [resolveTable(child), resolveTable(parent)]
      return {
        kind: "foreign_key",
        child_table: from.name,
        child_schema: from.schema,
        child_column: from.column(childColumn),
        parent_table: to.name,
        parent_schema: to.schema,
        parent_column: to.column(parentColumn),
        because,
      }
    },
    preservesCount: count("preserves_count"),
    atMostOnce: count("at_most_once"),
    atLeastOnce: count("at_least_once"),
    preservesSum: (input, output, options) => {
      const [from, to] = [resolveTable(input), resolveTable(output)]
      return {
        kind: "preserves_sum",
        ...inputTable(from),
        ...outputTable(to),
        ...sumFields(options, from.column, to.column),
        because: options.because,
      }
    },
  }
}

function axiomTable({ name, schema }: InputTable) {
  return { table: name, schema }
}

function inputTable({ name, schema }: InputTable) {
  return { input_table: name, input_schema: schema }
}

function outputTable({ name, schema }: InputTable) {
  return { output_table: name, output_schema: schema }
}

function uniqueFields(columns: OneOrMore<string>, options: UniqueOptions | undefined, rename: Rename) {
  return { columns: list(columns).map(rename), nulls_distinct: options?.nullsDistinct }
}

function overlapFields({ start, end, by }: OverlapOptions<string>, rename: Rename) {
  return { start: rename(start), end: rename(end), by: by === undefined ? undefined : list(by).map(rename) }
}

function countFields({ output: name, by }: CountOptions<string, string>, input: Rename, output: Rename) {
  return { output_column: name === undefined ? undefined : output(name), by: keyPairs(by, input, output) }
}

function sumFields(options: SumOptions<string, string>, input: Rename, output: Rename) {
  return {
    input_column: input(options.input),
    output_column: output(options.output),
    by: keyPairs(options.by, input, output),
  }
}

function keyPairs(
  keys: Keys<string, string> | undefined,
  input: Rename,
  output: Rename,
): readonly KeyPair[] | undefined {
  if (keys === undefined) {
    return undefined
  }
  return list(keys).map((key) =>
    typeof key === "string" ? [input(key), output(key)] : [input(key.input), output(key.output)],
  )
}

function list<T>(items: OneOrMore<T>): readonly T[] {
  return isTuple(items) ? items : [items]
}

function isTuple<T>(items: OneOrMore<T>): items is readonly [T, ...T[]] {
  return Array.isArray(items)
}
