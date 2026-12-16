import { CheckError } from "./errors.ts"
import type { Parameter, Request } from "./request.ts"

export type Cell = "Null" | Readonly<Record<string, string | boolean>>

export interface TableRows {
  readonly columns: readonly string[]
  readonly rows: readonly (readonly Cell[])[]
}

export interface Counterexample {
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
  readonly results: readonly LawResult[]
  readonly assumptions: readonly Assumption[]
}

export interface Report extends QueryReport {
  readonly parameters: readonly Parameter[]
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
  for (const [index, { name, laws }] of request.queries.entries()) {
    const report = reports[index]
    if (report?.name !== name) {
      throw new CheckError(`sqlws answered ${report?.name} where it should have answered ${name}.`)
    }
    const answered = report.results.length
    if (answered < laws.length) {
      throw new CheckError(`sqlws answered ${answered} of ${laws.length} laws for ${name}.`)
    }
  }
  return reports
}

export function formatReport(report: Report): string {
  const omitted = report.omittedConstraints.map((constraint) => `  Not assumed: ${constraint}`)
  return [
    `${report.name} (up to ${report.bound} rows per table)`,
    ...report.results.flatMap(formatResult),
    ...report.parameters.map(formatParameter),
    ...report.assumptions.map(formatAssumption),
    `Schema: ${report.schemaSource}`,
    ...omitted,
  ].join("\n")
}

function formatResult(result: LawResult): string[] {
  if (result.status === "proven") {
    return [`PROVEN    ${result.law}`]
  }
  const { inputs, output } = result.counterexample
  return [
    `VIOLATED  ${result.law}`,
    ...(result.explanation === undefined ? [] : [`  ${result.explanation}`]),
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

function formatParameter({ position, name, fixed, type = "value", nullable }: Parameter): string {
  const subject = name === undefined ? `$${position}` : `$${position} (${name})`
  const domain = nullable === false ? `any ${type} except NULL` : `any ${type}`
  return `Parameter ${subject}: ${fixed === undefined ? domain : formatCell(fixed)}`
}

function formatAssumption({ axiom, source, because }: Assumption): string {
  const reason = because === undefined ? "" : `\n  ${because}`
  return `Assuming ${axiom} (${source})${reason}`
}

function readReport(value: unknown, path: string): QueryReport {
  const report = readObject(value, path)
  return {
    name: readString(report.get("name"), `${path}.name`),
    bound: readNumber(report.get("bound"), `${path}.bound`),
    results: readList(report.get("results"), `${path}.results`, readResult),
    assumptions: readList(report.get("assumptions"), `${path}.assumptions`, readAssumption),
  }
}

function readResult(value: unknown, path: string): LawResult {
  const result = readObject(value, path)
  const law = readLabel(result.get("label"), `${path}.label`)
  const outcome = readObject(result.get("outcome"), `${path}.outcome`)
  if (outcome.has("Violated")) {
    const violated = readObject(outcome.get("Violated"), `${path}.outcome.Violated`)
    return {
      status: "violated",
      law,
      explanation: readOptionalString(result.get("violation"), `${path}.violation`),
      counterexample: readCounterexample(violated.get("counterexample"), `${path}.counterexample`),
    }
  }
  if (outcome.has("Proven")) {
    return { status: "proven", law }
  }
  throw malformed(`${path}.outcome`)
}

function readCounterexample(value: unknown, path: string): Counterexample {
  const counterexample = readObject(value, path)
  const inputs = readObject(counterexample.get("inputs"), `${path}.inputs`)
  return {
    inputs: new Map([...inputs].map(([name, rows]) => [name, readRows(rows, `${path}.${name}`)])),
    output: readRows(counterexample.get("output"), `${path}.output`),
  }
}

function readRows(value: unknown, path: string): TableRows {
  const table = readObject(value, path)
  return {
    columns: readList(table.get("columns"), `${path}.columns`, readString),
    rows: readList(table.get("rows"), `${path}.rows`, (row, at) =>
      readList(readObject(row, at).get("cells"), `${at}.cells`, readCell),
    ),
  }
}

function readCell(value: unknown, path: string): Cell {
  if (value === "Null") {
    return value
  }
  const entries = [...readObject(value, path)].map(([type, content]): [string, string | boolean] => {
    if (typeof content !== "string" && typeof content !== "boolean") {
      throw malformed(`${path}.${type}`)
    }
    return [type, content]
  })
  return Object.fromEntries(entries)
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

function readNumber(value: unknown, path: string): number {
  if (typeof value !== "number") {
    throw malformed(path)
  }
  return value
}

function malformed(path: string): CheckError {
  return new CheckError(`sqlws sent a reply that @sqlws/node cannot read at ${path}. Install matching versions.`)
}
