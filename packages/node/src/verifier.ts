import { CheckError } from "./errors.ts"
import type { OutputKey } from "./keys.ts"
import { inputAxioms, type InputAxioms, queryLaws, type QueryLaws } from "./laws.ts"
import { verify } from "./native.ts"
import { asScoped, bindParameters, type ParameterOverrides, type ScopedQuery } from "./query.ts"
import { hasPassed, type Report, ViolationError } from "./report.ts"
import { type Axiom, Declaration, type Law, type Query, type Request } from "./request.ts"
import type { SchemaSource } from "./source.ts"
import { unknownName } from "./tables.ts"

export type DeclareLaws<Table, Output extends string> = (law: QueryLaws<Table, Output>) => readonly Law[]

export type DeclareAxioms<Table> = (axiom: InputAxioms<Table>) => readonly Axiom[]

export interface BatchOptions {
  readonly bound?: number
}

export interface CheckOptions extends BatchOptions {
  readonly name?: string
}

export interface RenderedQuery {
  readonly sql: string
  readonly parameterNames: readonly (string | undefined)[]
  readonly column: (field: string) => string
}

export type RenderQuery<Builder> = (query: Builder, keys: "inferred" | "declared") => RenderedQuery

type Checkable<Builder> = Builder | ScopedQuery<Builder, string>

export class SqlVerifier<Table> {
  protected readonly source: SchemaSource
  readonly #axioms: Request["axioms"]

  constructor(source: SchemaSource, axioms: Request["axioms"] = []) {
    this.source = source
    this.#axioms = axioms
  }

  withAxioms(declare: DeclareAxioms<Table>): SqlVerifier<Table> {
    return new SqlVerifier(this.source, this.extendAxioms(declare))
  }

  async verifySql(
    sql: Checkable<string>,
    laws: DeclareLaws<Table, string>,
    { name = "query", bound }: CheckOptions = {},
  ): Promise<Report> {
    const { query, overrides } = asScoped<string>(sql)
    const declared = laws(queryLaws(this.source.resolveTable, (label) => label))
    return this.submitOne({ name, sql: query, ...checks(name, bound, declared, overrides, []) })
  }

  async assertSql(sql: Checkable<string>, laws: DeclareLaws<Table, string>, options?: CheckOptions): Promise<void> {
    requirePass([await this.verifySql(sql, laws, options)])
  }

  protected extendAxioms(declare: DeclareAxioms<Table>): Request["axioms"] {
    const declarations = declare(inputAxioms(this.source.resolveTable))
    return [...this.#axioms, ...Declaration.values(declarations)]
  }

  protected async submitOne(query: Query): Promise<Report> {
    const [report] = await this.submit([query])
    if (report === undefined) {
      throw new CheckError(`sqlws sent no report for ${query.name}.`)
    }
    return report
  }

  protected async submit(queries: Query[]): Promise<readonly Report[]> {
    const { name, schema, omitted } = this.source
    const reports = await verify({ schema, axioms: this.#axioms, queries })
    return reports.map((report) => ({ ...report, schemaSource: name, omittedConstraints: omitted }))
  }
}

export class QueryVerifier<Table, Builder extends object> extends SqlVerifier<Table> {
  readonly #render: RenderQuery<Builder>

  constructor(render: RenderQuery<Builder>, source: SchemaSource, axioms: Request["axioms"] = []) {
    super(source, axioms)
    this.#render = render
  }

  override withAxioms(declare: DeclareAxioms<Table>): QueryVerifier<Table, Builder> {
    return new QueryVerifier(this.#render, this.source, this.extendAxioms(declare))
  }

  async verify<Q extends Checkable<Builder>>(
    query: Q,
    laws: DeclareLaws<Table, OutputKey<Q>>,
    { name = "query", bound }: CheckOptions = {},
  ): Promise<Report> {
    return this.submitOne(this.#prepare(query, laws, name, bound))
  }

  async assert<Q extends Checkable<Builder>>(
    query: Q,
    laws: DeclareLaws<Table, OutputKey<Q>>,
    options?: CheckOptions,
  ): Promise<void> {
    requirePass([await this.verify(query, laws, options)])
  }

  async verifyEach<Cases extends Readonly<Record<string, Checkable<Builder>>>>(
    cases: Cases,
    laws: DeclareLaws<Table, OutputKey<Cases[keyof Cases]>>,
    { bound }: BatchOptions = {},
  ): Promise<readonly Report[]> {
    const queries = Object.entries(cases).map(([name, query]) => this.#prepare(query, laws, name, bound))
    if (queries.length === 0) {
      throw new CheckError("There are no queries to check.")
    }
    return this.submit(queries)
  }

  async assertEach<Cases extends Readonly<Record<string, Checkable<Builder>>>>(
    cases: Cases,
    laws: DeclareLaws<Table, OutputKey<Cases[keyof Cases]>>,
    options?: BatchOptions,
  ): Promise<void> {
    requirePass(await this.verifyEach(cases, laws, options))
  }

  #prepare<Output extends string>(
    checkable: Checkable<Builder>,
    laws: DeclareLaws<Table, Output>,
    name: string,
    bound: number | undefined,
  ): Query {
    const { query, overrides, columns } = asScoped<Builder>(checkable)
    const rendered = this.#render(query, columns === undefined ? "inferred" : "declared")
    const projection = new Map<string, string>()
    const column = (field: string) => {
      const label = columns === undefined ? rendered.column(field) : declaredColumn(columns, field)
      projection.set(field, label)
      return label
    }
    const declared = laws(queryLaws(this.source.resolveTable, column))
    return {
      name,
      sql: rendered.sql,
      ...checks(name, bound, declared, overrides, rendered.parameterNames),
      projection: Array.from(projection, ([field, label]) => ({ field, column: label })),
    }
  }
}

function checks(
  name: string,
  bound: number | undefined,
  laws: readonly Law[],
  overrides: ParameterOverrides | undefined,
  parameterNames: readonly (string | undefined)[],
) {
  if (laws.length === 0) {
    throw new CheckError(`Declare at least one law for ${name}.`)
  }
  if (bound !== undefined && (!Number.isInteger(bound) || bound < 1 || bound > 0xffff_ffff)) {
    throw new CheckError("The row bound must be a positive 32-bit integer.")
  }
  const parameters = bindParameters(overrides, parameterNames)
  return {
    laws: Declaration.values(laws),
    ...(bound === undefined ? {} : { bound }),
    ...(parameters.length === 0 ? {} : { parameters }),
  }
}

function declaredColumn(columns: ReadonlyMap<string, string>, field: string): string {
  const column = columns.get(field)
  if (column === undefined) {
    throw unknownName(`result property "${field}" in withProjection`, columns.keys())
  }
  return column
}

function requirePass(reports: readonly Report[]): void {
  const failed = reports.filter((report) => !hasPassed(report))
  if (failed.length > 0) {
    throw new ViolationError(failed)
  }
}
