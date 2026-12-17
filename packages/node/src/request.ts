import type { AdapterSchema, Assumption, Count, NullValue, Parameter, Query, Relation, Request } from "../native/index.cjs"

export type { ColumnKind, CountKind, Parameter, Query, Request, Table } from "../native/index.cjs"
export type Schema = Request["schema"]
export type Law = Query["laws"][number]
export type Axiom = Assumption
export type Constraint = AdapterSchema["axioms"][number]
export type KeyPair = NonNullable<Count["by"]>[number]

type KeysOfUnion<T> = T extends unknown ? keyof T : never
type Exclusive<T, Keys extends PropertyKey = KeysOfUnion<T>> =
  T extends object ? Readonly<T & Partial<Record<Exclude<Keys, keyof T>, never>>> : never

type FixedCell = Exclude<NonNullable<Parameter["fixed"]>, NullValue>
export type FixedValue = `${NullValue}` | Exclusive<FixedCell>

export function relation({ name, schema }: { name: string; schema: string | undefined }): Relation {
  return schema === undefined ? { name } : { name, schema }
}
