import { binding } from "./binding.ts"
import type { ColumnOf } from "./keys.ts"
import {
  type AddedInput,
  type Axiom,
  type ColumnKind,
  type CountKind,
  Declaration,
  type KeyPair,
  type Law,
  relation,
} from "./request.ts"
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

/** More tables whose row counts the law adds. `by` needs its input columns in every table. */
export interface AddedTables<Table> {
  readonly plus?: readonly Table[]
}

/** More columns whose sums the law adds. `by` needs its input columns in every table. */
export interface AddedSums<Tables extends readonly unknown[]> {
  readonly plus?: { readonly [I in keyof Tables]: { readonly table: Tables[I]; readonly input: ColumnOf<Tables[I]> } }
}

export interface Reason {
  readonly because?: string
}

type CountLaw<Table, Output extends string> = <T extends Table, More extends Table = never>(
  table: T,
  options?: CountOptions<ColumnOf<T>, Output> & FilterOption & AddedTables<More>,
) => Law

export interface QueryLaws<Table, Output extends string> {
  readonly unique: (columns: OneOrMore<Output>, options?: UniqueOptions) => Law
  readonly notNull: (column: Output) => Law
  readonly finite: (column: Output) => Law
  readonly noOverlap: (options: OverlapOptions<Output>) => Law
  readonly preservesCount: CountLaw<Table, Output>
  readonly atMostOnce: CountLaw<Table, Output>
  readonly atLeastOnce: CountLaw<Table, Output>
  readonly preservesSum: <T extends Table, const More extends readonly Table[] = readonly []>(
    table: T,
    options: SumOptions<ColumnOf<T>, Output> & FilterOption & AddedSums<More>,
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
      return Declaration.law({
        kind,
        count: {
          input: relation(input),
          ...plus(options.plus?.map((added) => ({ table: relation(resolveTable(added)) }))),
          ...countOutput(options, output),
          ...keyPairs(options.by, input.column, output),
          ...filter(options),
        },
      })
    }
  return {
    unique: (columns, options) => Declaration.law(uniqueFields(columns, options, output)),
    notNull: (column) => Declaration.law({ kind: binding.ColumnKind.NotNull, column: output(column) }),
    finite: (column) => Declaration.law({ kind: binding.ColumnKind.Finite, column: output(column) }),
    noOverlap: (options) => Declaration.law(overlapFields(options, output)),
    preservesCount: count(binding.CountKind.PreservesCount),
    atMostOnce: count(binding.CountKind.AtMostOnce),
    atLeastOnce: count(binding.CountKind.AtLeastOnce),
    preservesSum: (table, options) => {
      const input = resolveTable(table)
      const added = options.plus?.map((sum) => {
        const from = resolveTable(sum.table)
        return { table: relation(from), column: from.column(sum.input) }
      })
      return Declaration.law({
        count: {
          input: relation(input),
          ...plus(added),
          ...keyPairs(options.by, input.column, output),
          ...filter(options),
        },
        inputColumn: input.column(options.input),
        outputColumn: output(options.output),
      })
    },
  }
}

export function inputAxioms(resolveTable: ResolveTable): InputAxioms<unknown> {
  const count =
    (kind: CountKind): CountAxiom<unknown> =>
    (input, output, options = {}) => {
      const from = resolveTable(input)
      const to = resolveTable(output)
      const tables = pairing(from, to, options.by)
      return Declaration.axiom({ kind, tables, ...countOutput(options, to.column) }, options.because)
    }
  const column =
    (kind: ColumnKind): ColumnAxiom<unknown> =>
    (table, name, { because } = {}) => {
      const on = resolveTable(table)
      return Declaration.axiom({ table: relation(on), constraint: { kind, column: on.column(name) } }, because)
    }
  return {
    unique: (table, columns, options = {}) => {
      const on = resolveTable(table)
      const constraint = uniqueFields(columns, options, on.column)
      return Declaration.axiom({ table: relation(on), constraint }, options.because)
    },
    notNull: column(binding.ColumnKind.NotNull),
    finite: column(binding.ColumnKind.Finite),
    noOverlap: (table, options) => {
      const on = resolveTable(table)
      const constraint = overlapFields(options, on.column)
      return Declaration.axiom({ table: relation(on), constraint }, options.because)
    },
    foreignKey: (child, childColumn, parent, parentColumn, { because } = {}) => {
      const from = resolveTable(child)
      const to = resolveTable(parent)
      return Declaration.axiom({
        child: relation(from),
        childColumn: from.column(childColumn),
        parent: relation(to),
        parentColumn: to.column(parentColumn),
      }, because)
    },
    preservesCount: count(binding.CountKind.PreservesCount),
    atMostOnce: count(binding.CountKind.AtMostOnce),
    atLeastOnce: count(binding.CountKind.AtLeastOnce),
    preservesSum: (input, output, options) => {
      const from = resolveTable(input)
      const to = resolveTable(output)
      return Declaration.axiom({
        tables: pairing(from, to, options.by),
        inputColumn: from.column(options.input),
        outputColumn: to.column(options.output),
      }, options.because)
    },
  }
}

function pairing(from: InputTable, to: InputTable, by: Keys<string, string> | undefined) {
  return { input: relation(from), output: relation(to), ...keyPairs(by, from.column, to.column) }
}

function uniqueFields(columns: OneOrMore<string>, options: UniqueOptions = {}, rename: Rename) {
  const fields = { columns: list(columns).map(rename) }
  return options.nullsDistinct === undefined ? fields : { ...fields, nullsDistinct: options.nullsDistinct }
}

function overlapFields({ start, end, by }: OverlapOptions<string>, rename: Rename) {
  const interval = { start: rename(start), end: rename(end) }
  return by === undefined ? interval : { ...interval, by: list(by).map(rename) }
}

function countOutput({ output }: CountOptions<string, string>, rename: Rename) {
  return output === undefined ? {} : { output: rename(output) }
}

function plus(inputs: AddedInput[] | undefined) {
  return inputs === undefined ? {} : { plus: inputs }
}

function filter({ filtered }: FilterOption) {
  return filtered === undefined ? {} : { filtered }
}

function keyPairs(keys: Keys<string, string> | undefined, input: Rename, output: Rename): { by?: KeyPair[] } {
  if (keys === undefined) {
    return {}
  }
  const by = list(keys).map((key): KeyPair =>
    typeof key === "string" ? [input(key), output(key)] : [input(key.input), output(key.output)],
  )
  return { by }
}

function list<T>(items: OneOrMore<T>): readonly T[] {
  return isTuple(items) ? items : [items]
}

function isTuple<T>(items: OneOrMore<T>): items is readonly [T, ...T[]] {
  return Array.isArray(items)
}
