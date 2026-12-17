import type { ParameterType as NativeParameterType } from "../native/index.cjs"
import { binding } from "./binding.ts"
import { CheckError } from "./errors.ts"
import type { OutputKey } from "./keys.ts"
import type { FixedValue, Parameter as NativeParameter } from "./request.ts"
import { unknownName } from "./tables.ts"

export type ParameterType = `${NativeParameterType}`

const parameterTypes = {
  int: binding.ParameterType.Int,
  bool: binding.ParameterType.Bool,
  text: binding.ParameterType.Text,
  numeric: binding.ParameterType.Numeric,
  date: binding.ParameterType.Date,
  timestamp: binding.ParameterType.Timestamp,
  timestamptz: binding.ParameterType.Timestamptz,
} satisfies { [Domain in ParameterType]: Domain }

export interface Parameter {
  readonly fixed?: FixedValue
  readonly type?: ParameterType
  readonly nullable?: boolean
}

export type ParameterList = readonly Parameter[]

export type ParameterOverrides = ParameterList | Readonly<Record<string, Parameter>>

export class ScopedQuery<out Query, out Key extends string> {
  readonly query: Query
  readonly overrides: ParameterOverrides | undefined
  readonly columns: ReadonlyMap<string, string> | undefined
  protected readonly key?: Key

  constructor(
    query: Query,
    overrides: ParameterOverrides | undefined,
    columns: ReadonlyMap<string, string> | undefined,
  ) {
    this.query = query
    this.overrides = overrides
    this.columns = columns
  }
}

export function symbolic(domain: Pick<Parameter, "type" | "nullable"> = {}): Parameter {
  return domain
}

type FixedInput = number | bigint | string | boolean | null

export function fixed(value: FixedInput, options: Pick<Parameter, "type"> = {}): Parameter {
  return { ...options, fixed: fixedValue(value) }
}

export function withParams<Query, Key extends string>(
  query: ScopedQuery<Query, Key>,
  overrides: Query extends string ? ParameterList : ParameterOverrides,
): ScopedQuery<Query, Key>
export function withParams(query: string, overrides: ParameterList): ScopedQuery<string, string>
export function withParams<Query extends object>(
  query: Query,
  overrides: ParameterOverrides,
): ScopedQuery<Query, OutputKey<Query>>
export function withParams(query: unknown, overrides: ParameterOverrides): ScopedQuery<unknown, string> {
  const scoped = asScoped(query)
  if (scoped.overrides !== undefined) {
    throw new CheckError("This query already has parameter overrides. Pass them all in one withParams call.")
  }
  return new ScopedQuery(scoped.query, overrides, scoped.columns)
}

export function withProjection<Query extends object, Key extends string>(
  query: ScopedQuery<Query, string>,
  columns: Readonly<Record<Key, string>>,
): ScopedQuery<Query, Key>
export function withProjection<Query extends object, Key extends string>(
  query: Query,
  columns: Readonly<Record<Key, string>>,
): ScopedQuery<Query, Key>
export function withProjection(
  query: unknown,
  columns: Readonly<Record<string, string>>,
): ScopedQuery<unknown, string> {
  const scoped = asScoped(query)
  return new ScopedQuery(scoped.query, scoped.overrides, new Map(Object.entries(columns)))
}

export function asScoped<Query>(query: Query | ScopedQuery<Query, string>): ScopedQuery<Query, string> {
  return query instanceof ScopedQuery ? query : new ScopedQuery(query, undefined, undefined)
}

export function bindParameters(
  overrides: ParameterOverrides = [],
  names: readonly (string | undefined)[],
): NativeParameter[] {
  const override = isList(overrides) ? byPosition(overrides) : byName(overrides, names)
  const length = isList(overrides) ? Math.max(names.length, overrides.length) : names.length
  return Array.from({ length }, (_, index) => ({ position: index + 1, name: names[index], parameter: override(index) }))
    .filter(({ name, parameter }) => name !== undefined || parameter !== undefined)
    .map(({ position, name, parameter }) => bindParameter(position, name, parameter))
}

function bindParameter(position: number, name: string | undefined, parameter: Parameter = {}): NativeParameter {
  const { type, nullable, fixed, ...extra } = parameter
  const [unknown] = Object.keys(extra)
  if (unknown !== undefined) {
    throw new CheckError(`Unknown option "${unknown}" for parameter $${position}.`)
  }
  if (type !== undefined && !Object.hasOwn(parameterTypes, type)) {
    throw new CheckError(`Unknown type "${type}" for parameter $${position}.`)
  }
  const input: NativeParameter = { position }
  if (name !== undefined) input.name = name
  if (type !== undefined) input.type = parameterTypes[type]
  if (nullable !== undefined) input.nullable = nullable
  if (fixed !== undefined) input.fixed = bindFixed(position, fixed)
  return input
}

function bindFixed(position: number, fixed: FixedValue): NonNullable<NativeParameter["fixed"]> {
  if (fixed === "Null") return binding.NullValue.Null
  const cell = { ...fixed }
  if (Object.keys(cell).length !== 1) {
    throw new CheckError(`Parameter $${position} must have exactly one fixed value.`)
  }
  return cell
}

type FindOverride = (index: number) => Parameter | undefined

function byPosition(overrides: ParameterList): FindOverride {
  return (index) => overrides[index]
}

function byName(
  overrides: Readonly<Record<string, Parameter>>,
  names: readonly (string | undefined)[],
): FindOverride {
  const parameters = new Map(Object.entries(overrides))
  const known = new Set(names.filter((name) => name !== undefined))
  for (const name of parameters.keys()) {
    if (!known.has(name)) {
      const { message } = unknownName(`parameter named "${name}" in the rendered SQL`, known)
      throw new CheckError(`${message} Pass a list to set parameters by position.`)
    }
  }
  return (index) => {
    const name = names[index]
    return name === undefined ? undefined : parameters.get(name)
  }
}

function isList(overrides: ParameterOverrides): overrides is ParameterList {
  return Array.isArray(overrides)
}

function fixedValue(value: FixedInput): FixedValue {
  if (value === null) {
    return "Null"
  }
  if (typeof value === "string") {
    return { Text: value }
  }
  if (typeof value === "boolean") {
    return { Bool: value }
  }
  if (typeof value === "bigint" || Number.isSafeInteger(value)) {
    return { Int: String(value) }
  }
  throw new CheckError(
    `fixed() cannot hold ${String(value)} exactly. Pass a bigint, or a string with { type: "numeric" }.`,
  )
}
