import { isDeepStrictEqual } from "node:util"

import { CheckError } from "./errors.ts"
import type { ParameterType } from "./query.ts"
import type { FixedValue, Query, Request } from "./request.ts"

export type Cell =
  | FixedValue
  | { readonly Date: string }
  | { readonly Timestamp: string }
  | { readonly TimestampTz: string }
  | { readonly Numeric: string }
  | { readonly Opaque: string }

export interface Witness {
  readonly probe: number
  readonly row: readonly Cell[]
}

export interface TableRows {
  readonly columns: readonly string[]
  readonly rows: readonly (readonly Cell[])[]
}

export interface ReportedParameter {
  readonly position: number
  readonly name: string | undefined
  readonly sharedPosition: number
  readonly type: ParameterType | "opaque"
  readonly nullable: boolean
  readonly fixed: Cell | undefined
  readonly parsedFrom?: string
}

export interface Counterexample {
  readonly parameters: ReadonlyMap<number, Cell>
  readonly inputs: ReadonlyMap<string, TableRows>
  readonly output: TableRows
}

export type LawResult =
  | { readonly status: "proven"; readonly law: string }
  | {
      readonly status: "violated"
      readonly law: string
      readonly explanation: string | undefined
      readonly witness: Witness
      readonly counterexample: Counterexample
    }

export interface Assumption {
  readonly axiom: string
  readonly source: string
  readonly because: string | undefined
}

export interface QueryReport {
  readonly name: string
  readonly bound: number
  readonly parameters: readonly ReportedParameter[]
  readonly results: readonly LawResult[]
  readonly assumptions: readonly Assumption[]
}

export interface Report extends QueryReport {
  readonly schemaSource: string
  readonly omittedConstraints: readonly string[]
}

export class ViolationError extends Error {
  override readonly name = "ViolationError"
  readonly reports: readonly Report[]

  constructor(reports: readonly Report[]) {
    super(reports.map(formatReport).join("\n\n"))
    this.reports = reports
  }
}

export function hasPassed(report: QueryReport): boolean {
  return report.results.length > 0 && report.results.every(({ status }) => status === "proven")
}

export function parseReply(reply: unknown, request: Request): readonly QueryReport[] {
  const body = readObject(reply, "reply")
  const version = body.get("version")
  if (version !== request.version) {
    throw new CheckError(
      `sqlws replied with format version ${String(version)}, but @sqlws/node reads version ${request.version}. Install matching versions.`,
    )
  }
  const error = body.get("error") ?? undefined
  if (error !== undefined) {
    throw new CheckError(readString(readObject(error, "error").get("message"), "error.message"))
  }
  const reports = readList(body.get("reports"), "reports", readReport)
  if (reports.length !== request.queries.length) {
    throw new CheckError(`sqlws answered ${reports.length} of ${request.queries.length} queries.`)
  }
  for (const [index, query] of request.queries.entries()) {
    const { name, laws } = query
    const report = reports[index]
    if (report?.name !== name) {
      throw new CheckError(`sqlws answered ${report?.name} where it should have answered ${name}.`)
    }
    if (query.bound !== undefined && query.bound !== report.bound) {
      throw new CheckError(`sqlws checked ${name} with bound ${report.bound}, expected ${query.bound}.`)
    }
    const answered = report.results.length
    if (answered < laws.length) {
      throw new CheckError(`sqlws answered ${answered} of ${laws.length} laws for ${name}.`)
    }
    if (!hasSentParameters(report, query)) {
      throw new CheckError(`sqlws checked ${name} with other parameters than @sqlws/node sent.`)
    }
  }
  return reports
}

function hasSentParameters({ parameters }: QueryReport, { parameters: sent = [] }: Query): boolean {
  const pending = new Map(sent.map((input) => [input.position, input]))
  const nonNull = new Set<string | number>()
  const fixed = new Map<string | number, FixedValue>()
  for (const input of sent) {
    const key = input.name ?? input.position
    if (input.nullable === false) nonNull.add(key)
    if (input.fixed !== undefined) fixed.set(key, input.fixed)
  }

  for (const reply of parameters) {
    const { position, name, type, nullable } = reply
    const spec = pending.get(position)
    const key = name ?? position
    const expected = {
      name: spec?.name,
      type: spec?.type ?? type,
      nullable: spec?.nullable ?? !nonNull.has(key),
      fixed: spec?.fixed ?? fixed.get(key),
    }
    const actual = { name, type, nullable, fixed: suppliedValue(reply) }
    if (!isDeepStrictEqual(expected, actual)) return false
    pending.delete(position)
  }
  return pending.size === 0
}

function suppliedValue({ fixed, parsedFrom }: ReportedParameter): Cell | undefined {
  if (parsedFrom !== undefined) return { Text: parsedFrom }
  if (fixed && fixed !== "Null" && "Numeric" in fixed) return { Int: fixed.Numeric }
  return fixed
}

export function formatReport(report: Report): string {
  const omitted = report.omittedConstraints.map((constraint) => `  Not assumed: ${constraint}`)
  return [
    `${report.name} (up to ${report.bound} rows per table)`,
    ...report.results.flatMap((result) => formatResult(result, report.parameters)),
    ...report.parameters.map(formatParameter),
    ...report.assumptions.map(formatAssumption),
    `Schema: ${report.schemaSource}`,
    ...omitted,
  ].join("\n")
}

function formatResult(result: LawResult, parameters: readonly ReportedParameter[]): string[] {
  if (result.status === "proven") {
    return [`PROVEN    ${result.law}`]
  }
  const { inputs, output, parameters: assignments } = result.counterexample
  const labels = new Map(parameters.map((parameter) => [parameter.position, parameterLabel(parameter)]))
  return [
    `VIOLATED  ${result.law}`,
    ...(result.explanation === undefined ? [] : [`  ${result.explanation}`]),
    ...[...assignments].map(([position, value]) => `  Parameter ${labels.get(position)} = ${formatCell(value)}`),
    ...[...inputs].flatMap(([table, rows]) => formatRows(`Input table ${table}`, rows)),
    ...formatRows("Query output", output),
  ]
}

function formatRows(title: string, { columns, rows }: TableRows): string[] {
  const count = rows.length === 1 ? "1 row" : `${rows.length} rows`
  const lines = rows.map((cells) =>
    cells.map((cell, index) => `${columns[index]} = ${formatCell(cell)}`).join(", "),
  )
  return [`  ${title} (${count})`, ...lines.map((line) => `    ${line}`)]
}

function formatCell(cell: Cell): string {
  return cell === "Null" ? "NULL" : Object.values(cell).map(String).join()
}

function formatParameter(parameter: ReportedParameter): string {
  return `Parameter ${parameterLabel(parameter)}: ${formatDomain(parameter)}`
}

function formatDomain({ position, sharedPosition, type, nullable, fixed }: ReportedParameter): string {
  if (fixed !== undefined) {
    return `fixed at ${formatCell(fixed)}`
  }
  if (sharedPosition !== position) {
    return `same input as $${sharedPosition}`
  }
  return nullable ? `any ${type} or NULL` : `any ${type}`
}

function parameterLabel({ position, name }: ReportedParameter): string {
  return name === undefined ? `$${position}` : `$${position} (${name})`
}

function formatAssumption({ axiom, source, because }: Assumption): string {
  const reason = because === undefined ? "" : `\n  ${because}`
  return `Assuming ${axiom} (${source})${reason}`
}

function readReport(value: unknown, path: string): QueryReport {
  const report = readObject(value, path)
  const parameters = readParameters(report.get("parameters"), `${path}.parameters`)
  const bound = readCount(report.get("bound"), `${path}.bound`)
  return {
    name: readString(report.get("name"), `${path}.name`),
    bound,
    parameters,
    results: readList(report.get("results"), `${path}.results`, (result, at) => readResult(result, at, parameters, bound)),
    assumptions: readList(report.get("assumptions"), `${path}.assumptions`, readAssumption),
  }
}

function readParameters(value: unknown, path: string): readonly ReportedParameter[] {
  const parameters = readList(value, path, readParameter)
  const positions = new Set(parameters.map(({ position }) => position))
  if (positions.size !== parameters.length) {
    throw malformed(path)
  }
  const named = new Map<string, Omit<ReportedParameter, "position">>()
  for (const { position, ...input } of parameters) {
    const first = input.name === undefined ? undefined : named.get(input.name)
    if (first !== undefined) {
      if (!isDeepStrictEqual(input, first)) throw malformed(path)
      continue
    }
    if (input.sharedPosition !== position) throw malformed(path)
    if (input.name !== undefined) named.set(input.name, input)
  }
  return parameters
}

const CELL_TAGS: Record<ReportedParameter["type"], string> = {
  bool: "Bool",
  int: "Int",
  text: "Text",
  numeric: "Numeric",
  date: "Date",
  timestamp: "Timestamp",
  timestamptz: "TimestampTz",
  opaque: "Opaque",
}

function isParameterType(value: unknown): value is ReportedParameter["type"] {
  return typeof value === "string" && Object.hasOwn(CELL_TAGS, value)
}

function inDomain({ type, nullable }: ReportedParameter, cell: Cell): boolean {
  return cell === "Null" ? nullable : CELL_TAGS[type] in cell
}

const PARSED_TYPES = new Set<ReportedParameter["type"]>(["date", "timestamp", "timestamptz", "numeric"])

function readParameter(value: unknown, path: string): ReportedParameter {
  const parameter = readObject(value, path)
  const type = parameter.get("type")
  if (!isParameterType(type)) throw malformed(`${path}.type`)
  const fixed = parameter.get("fixed")
  const input: ReportedParameter = {
    position: readCount(parameter.get("position"), `${path}.position`),
    name: readOptionalString(parameter.get("name"), `${path}.name`),
    sharedPosition: readCount(parameter.get("shared_position"), `${path}.shared_position`),
    type,
    nullable: readBoolean(parameter.get("nullable"), `${path}.nullable`),
    fixed: fixed === undefined ? undefined : readCell(fixed, `${path}.fixed`),
  }
  if (input.fixed !== undefined && !inDomain(input, input.fixed)) throw malformed(`${path}.fixed`)
  if (!parameter.has("parsed_from")) return input
  if (input.fixed === undefined || input.fixed === "Null" || !PARSED_TYPES.has(type)) {
    throw malformed(`${path}.parsed_from`)
  }
  return { ...input, parsedFrom: readString(parameter.get("parsed_from"), `${path}.parsed_from`) }
}

function readResult(value: unknown, path: string, parameters: readonly ReportedParameter[], bound: number): LawResult {
  const result = readObject(value, path)
  const law = readLabel(result.get("label"), `${path}.label`)
  const outcome = readObject(result.get("outcome"), `${path}.outcome`)
  if (outcome.size !== 1) {
    throw malformed(`${path}.outcome`)
  }
  if (outcome.has("Violated")) {
    const violated = readObject(outcome.get("Violated"), `${path}.outcome.Violated`)
    return {
      status: "violated",
      law,
      explanation: readOptionalString(result.get("violation"), `${path}.violation`),
      witness: readWitness(violated.get("witness"), `${path}.witness`),
      counterexample: readCounterexample(violated.get("counterexample"), `${path}.counterexample`, parameters),
    }
  }
  if (outcome.has("Proven")) {
    const proof = readObject(outcome.get("Proven"), `${path}.outcome.Proven`)
    if (proof.get("bound") !== bound) {
      throw malformed(`${path}.outcome.Proven.bound`)
    }
    readList(proof.get("uses"), `${path}.outcome.Proven.uses`, readLabel)
    return { status: "proven", law }
  }
  throw malformed(`${path}.outcome`)
}

function readWitness(value: unknown, path: string): Witness {
  const witness = readObject(value, path)
  const probe = witness.get("probe")
  if (typeof probe !== "number" || !Number.isSafeInteger(probe) || probe < 0) {
    throw malformed(`${path}.probe`)
  }
  return { probe, row: readRow(witness.get("row"), `${path}.row`) }
}

function readCounterexample(
  value: unknown,
  path: string,
  parameters: readonly ReportedParameter[],
): Counterexample {
  const counterexample = readObject(value, path)
  const inputs = readObject(counterexample.get("inputs"), `${path}.inputs`)
  return {
    parameters: readAssignments(counterexample.get("parameters"), `${path}.parameters`, parameters),
    inputs: new Map([...inputs].map(([name, rows]) => [name, readRows(rows, `${path}.${name}`)])),
    output: readRows(counterexample.get("output"), `${path}.output`),
  }
}

function readAssignments(
  value: unknown,
  path: string,
  parameters: readonly ReportedParameter[],
): ReadonlyMap<number, Cell> {
  const cells = readObject(value, path)
  const assignments = new Map(
    parameters.map(({ position }) => [position, readCell(cells.get(String(position)), `${path}.${position}`)]),
  )
  if (cells.size !== assignments.size) {
    throw malformed(path)
  }
  for (const input of parameters) {
    const { position, sharedPosition, fixed } = input
    const value = assignments.get(position)
    if (value === undefined || !inDomain(input, value)) throw malformed(`${path}.${position}`)
    if (fixed !== undefined && !isDeepStrictEqual(value, fixed)) throw malformed(`${path}.${position}`)
    if (!isDeepStrictEqual(value, assignments.get(sharedPosition))) throw malformed(`${path}.${position}`)
  }
  return assignments
}

function readRow(value: unknown, path: string): Cell[] {
  return readList(readObject(value, path).get("cells"), `${path}.cells`, readCell)
}

function readRows(value: unknown, path: string): TableRows {
  const table = readObject(value, path)
  const columns = readList(table.get("columns"), `${path}.columns`, readString)
  const rows = readList(table.get("rows"), `${path}.rows`, readRow)
  if (rows.some((cells) => cells.length !== columns.length)) {
    throw malformed(`${path}.rows`)
  }
  return { columns, rows }
}

function readCell(value: unknown, path: string): Cell {
  if (value === "Null") {
    return value
  }
  const [entry, ...others] = readObject(value, path)
  if (entry === undefined || others.length > 0) {
    throw malformed(path)
  }
  const [type, content] = entry
  const at = `${path}.${type}`
  switch (type) {
    case "Bool": return { Bool: readBoolean(content, at) }
    case "Int": {
      const digits = readString(content, at)
      if (!/^-?\d+$/.test(digits)) throw malformed(at)
      return { Int: digits }
    }
    case "Text": return { Text: readString(content, at) }
    case "Date": return { Date: readString(content, at) }
    case "Timestamp": return { Timestamp: readString(content, at) }
    case "TimestampTz": return { TimestampTz: readString(content, at) }
    case "Numeric": return { Numeric: readString(content, at) }
    case "Opaque": return { Opaque: readString(content, at) }
    default: throw malformed(at)
  }
}

function readAssumption(value: unknown, path: string): Assumption {
  const assumption = readObject(value, path)
  return {
    axiom: readLabel(assumption.get("label"), `${path}.label`),
    source: readString(assumption.get("source"), `${path}.source`),
    because: readOptionalString(assumption.get("because"), `${path}.because`),
  }
}

function readLabel(value: unknown, path: string): string {
  return readString(readObject(value, path).get("text"), `${path}.text`)
}

function readObject(value: unknown, path: string): ReadonlyMap<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw malformed(path)
  }
  return new Map<string, unknown>(Object.entries(value))
}

function readList<T>(value: unknown, path: string, read: (item: unknown, path: string) => T): T[] {
  if (!Array.isArray(value)) {
    throw malformed(path)
  }
  return value.map((item: unknown, index) => read(item, `${path}[${index}]`))
}

function readString(value: unknown, path: string): string {
  if (typeof value !== "string") {
    throw malformed(path)
  }
  return value
}

function readOptionalString(value: unknown, path: string): string | undefined {
  return value === null || value === undefined ? undefined : readString(value, path)
}

function readCount(value: unknown, path: string): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 1) {
    throw malformed(path)
  }
  return value
}

function readBoolean(value: unknown, path: string): boolean {
  if (typeof value !== "boolean") {
    throw malformed(path)
  }
  return value
}

function malformed(path: string): CheckError {
  return new CheckError(`sqlws sent a reply that @sqlws/node cannot read at ${path}. Install matching versions.`)
}
