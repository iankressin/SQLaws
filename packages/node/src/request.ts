import type { AdapterSchema, Assumption, Count, NullValue, Parameter, Query, Relation, Request } from "../native/index.cjs"

export type { ColumnKind, CountKind, Parameter, Query, Request, Table } from "../native/index.cjs"
export type Schema = Request["schema"]
export type Law = Query["laws"][number]
export type Axiom = Assumption
export type Constraint = AdapterSchema["axioms"][number]
export type KeyPair = NonNullable<Count["by"]>[number]
export type FixedValue = `${NullValue}` | Readonly<Exclude<NonNullable<Parameter["fixed"]>, NullValue>>

export function relation({ name, schema }: { name: string; schema: string | undefined }): Relation {
  return schema === undefined ? { name } : { name, schema }
}
