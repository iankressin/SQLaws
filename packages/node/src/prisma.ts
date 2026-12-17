import { CheckError } from "./errors.ts"
import type { RenderedQuery } from "./verifier.ts"

export interface PrismaStatement {
  readonly sql: string
  readonly params: readonly unknown[]
  readonly query?: never
}

export interface PrismaQueryEvent {
  readonly query: string
  readonly params: string
  readonly duration: number
  readonly target: string
  readonly timestamp: Date
  readonly sql?: never
}

export type PrismaQuery = PrismaStatement | PrismaQueryEvent

const EVENT_FIELDS = ["params", "duration", "target", "timestamp"]

export function renderPrisma(query: unknown): RenderedQuery {
  return { sql: statementText(query), parameterNames: [], column: (label) => label }
}

function statementText(query: unknown): string {
  if (typeof query === "object" && query !== null) {
    const isStatement = "sql" in query && "params" in query
    const isEvent = "query" in query && EVENT_FIELDS.every((field) => field in query)
    if (isStatement && !("query" in query) && typeof query.sql === "string") {
      return query.sql
    }
    if (isEvent && !("sql" in query) && typeof query.query === "string") {
      return query.query
    }
  }
  throw new CheckError("fromPrisma checks the result of db.toSql(plan) or one query event. Pass other SQL to assertSql.")
}
