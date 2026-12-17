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

export function renderPrisma(input: PrismaQuery): RenderedQuery {
  const sql = statementText(input)
  if (typeof sql !== "string") {
    throw new CheckError("fromPrisma checks the result of db.toSql(plan) or one query event. Pass other SQL to assertSql.")
  }
  return { sql, parameterNames: [], column: (label) => label }
}

function statementText(input: PrismaQuery): string | undefined {
  if (typeof input !== "object" || input === null || !("params" in input)) {
    return undefined
  }
  if ("sql" in input) {
    return "query" in input ? undefined : input.sql
  }
  return "duration" in input && "target" in input && "timestamp" in input ? input.query : undefined
}
