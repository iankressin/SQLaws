import { CheckError } from "./errors.ts"
import type { Query, Request } from "./request.ts"

export type Cell = "Null" | Readonly<Record<string, string | boolean>>

export interface TableRows {
  readonly columns: readonly string[]
  readonly rows: readonly (readonly Cell[])[]
}

export interface ReportedParameter {
  readonly position: number
  readonly name: string | undefined
  readonly sharedPosition: number
  readonly type: string
  readonly nullable: boolean
  readonly fixed: Cell | undefined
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
  const reported = new Map(parameters.map((parameter) => [parameter.position, parameter]))
  const fixedInputs = new Set(
    sent.filter(({ fixed }) => fixed !== undefined).map(({ position }) => reported.get(position)?.sharedPosition),
  )
  return (
    sent.every(({ position, name }) => reported.has(position) && reported.get(position)?.name === name) &&
    parameters.every(({ fixed, sharedPosition }) => (fixed !== undefined) === fixedInputs.has(sharedPosition))
  )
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
  return {
    name: readString(report.get("name"), `${path}.name`),
    bound: readCount(report.get("bound"), `${path}.bound`),
    parameters,
    results: readList(report.get("results"), `${path}.results`, (result, at) => readResult(result, at, parameters)),
    assumptions: readList(report.get("assumptions"), `${path}.assumptions`, readAssumption),
  }
}

function readParameters(value: unknown, path: string): readonly ReportedParameter[] {
  const parameters = readList(value, path, readParameter)
  const positions = new Set(parameters.map(({ position }) => position))
  const areLinked = parameters.every(({ sharedPosition }) => positions.has(sharedPosition))
  if (positions.size !== parameters.length || !areLinked) {
    throw malformed(path)
  }
  return parameters
}

function readParameter(value: unknown, path: string): ReportedParameter {
  const parameter = readObject(value, path)
  const fixed = parameter.get("fixed")
  return {
    position: readCount(parameter.get("position"), `${path}.position`),
    name: readOptionalString(parameter.get("name"), `${path}.name`),
    sharedPosition: readCount(parameter.get("shared_position"), `${path}.shared_position`),
    type: readString(parameter.get("type"), `${path}.type`),
    nullable: readBoolean(parameter.get("nullable"), `${path}.nullable`),
    fixed: fixed === undefined ? undefined : readCell(fixed, `${path}.fixed`),
  }
}

function readResult(value: unknown, path: string, parameters: readonly ReportedParameter[]): LawResult {
  const result = readObject(value, path)
  const law = readLabel(result.get("label"), `${path}.label`)
  const outcome = readObject(result.get("outcome"), `${path}.outcome`)
  if (outcome.has("Violated")) {
    const violated = readObject(outcome.get("Violated"), `${path}.outcome.Violated`)
    return {
      status: "violated",
      law,
      explanation: readOptionalString(result.get("violation"), `${path}.violation`),
      counterexample: readCounterexample(violated.get("counterexample"), `${path}.counterexample`, parameters),
    }
  }
  if (outcome.has("Proven")) {
    return { status: "proven", law }
  }
  throw malformed(`${path}.outcome`)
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
  return assignments
}

function readRows(value: unknown, path: string): TableRows {
  const table = readObject(value, path)
  const columns = readList(table.get("columns"), `${path}.columns`, readString)
  const rows = readList(table.get("rows"), `${path}.rows`, (row, at) =>
    readList(readObject(row, at).get("cells"), `${at}.cells`, readCell),
  )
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
  if (typeof content !== "string" && typeof content !== "boolean") {
    throw malformed(`${path}.${type}`)
  }
  return { [type]: content }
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
