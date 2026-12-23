import type { AdapterSchema, Assumption, Count, NullValue, Parameter, Query, Relation, Request } from "../native/index.cjs"
import { CheckError } from "./errors.ts"

export type { ColumnKind, CountKind, Parameter, Query, Request, Table } from "../native/index.cjs"
export type Schema = Request["schema"]
export type Law = Declaration<Query["laws"][number]>
export type Axiom = Declaration<Assumption>
export type Constraint = AdapterSchema["axioms"][number]
export type KeyPair = NonNullable<Count["by"]>[number]
export type AddedInput = NonNullable<Count["plus"]>[number]

type KeysOfUnion<T> = T extends unknown ? keyof T : never
type Exclusive<T, Keys extends PropertyKey = KeysOfUnion<T>> =
  T extends object ? Readonly<T & Partial<Record<Exclude<Keys, keyof T>, never>>> : never

type FixedCell = Exclude<NonNullable<Parameter["fixed"]>, NullValue>
export type FixedValue = `${NullValue}` | Exclusive<FixedCell>

export class Declaration<out T> {
  readonly #value: T

  private constructor(value: T) {
    this.#value = value
  }

  static law(value: Query["laws"][number]): Law {
    return new Declaration(value)
  }

  static axiom(axiom: Constraint, because?: string): Axiom {
    return new Declaration<Assumption>(because === undefined ? { axiom } : { axiom, because })
  }

  static values<T>(declarations: readonly Declaration<T>[]): T[] {
    return declarations.map((declaration) => {
      if (!(declaration instanceof Declaration)) {
        throw new CheckError("Return the laws or axioms from the builder as separate list entries.")
      }
      return declaration.#value
    })
  }
}

export function relation({ name, schema }: { name: string; schema: string | undefined }): Relation {
  return schema === undefined ? { name } : { name, schema }
}
