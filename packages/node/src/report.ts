import type * as Native from "../native/index.cjs"

export type Cell = `${Native.NullValue}` | Readonly<Exclude<Native.Cell["value"], Native.NullValue>>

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
  readonly type: `${Native.ReportedType}`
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

export function queryReport(report: Native.Report): QueryReport {
  return {
    name: report.name,
    bound: report.bound,
    results: report.results.map(lawResult),
    parameters: report.parameters.map(({ name, fixed, ...parameter }) => ({
      ...parameter,
      name,
      fixed: fixed?.value,
    })),
    assumptions: report.assumptions.map(({ axiom, source, because }) => ({ axiom, source, because })),
  }
}

function lawResult(result: Native.Report["results"][number]): LawResult {
  if ("proven" in result) {
    return { status: "proven", law: result.proven }
  }
  const { law, explanation, witness, counterexample } = result
  return {
    status: "violated",
    law,
    explanation,
    witness: { probe: witness.probe, row: witness.row.map(cellValue) },
    counterexample: {
      parameters: new Map(counterexample.parameters.map(({ position, cell }) => [position, cell.value])),
      inputs: new Map(counterexample.inputs.map(({ name, table }) => [name, tableRows(table)])),
      output: tableRows(counterexample.output),
    },
  }
}

function tableRows({ columns, rows }: Native.TableRows): TableRows {
  return { columns, rows: rows.map((row) => row.map(cellValue)) }
}

function cellValue({ value }: Native.Cell): Cell {
  return value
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
