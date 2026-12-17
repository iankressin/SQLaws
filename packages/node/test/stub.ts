import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import type { TestContext } from "node:test"

import type { Query, Request } from "../src/request.ts"

export interface StubReply {
  readonly stdout: string
  readonly stderr?: string
  readonly exitCode?: number
}

export const realVerifier = {
  skip: process.env["SQLWS_BIN"] === undefined && "Set SQLWS_BIN to the sqlws binary to run the real verifier.",
}

export const schemaFile = new URL("./fixtures/schema.toml", import.meta.url)

export async function stubSqlws(t: TestContext, reply?: StubReply): Promise<() => Promise<Request>> {
  const folder = await mkdtemp(join(tmpdir(), "sqlws-node-"))
  const binary = join(folder, "sqlws.cjs")
  const recorded = join(folder, "request.json")
  const previous = process.env["SQLWS_BIN"]
  await writeFile(binary, stubScript(recorded, reply), { mode: 0o755 })
  process.env["SQLWS_BIN"] = binary
  t.after(async () => {
    if (previous === undefined) {
      delete process.env["SQLWS_BIN"]
    } else {
      process.env["SQLWS_BIN"] = previous
    }
    await rm(folder, { recursive: true })
  })
  return async () => JSON.parse(await readFile(recorded, "utf8"))
}

export function onlyQuery({ queries }: Request): Query {
  const [query, ...others] = queries
  if (query === undefined || others.length > 0) {
    throw new Error(`Expected one query, got ${queries.length}.`)
  }
  return query
}

function stubScript(recorded: string, reply: StubReply | undefined): string {
  return `#!${process.execPath}
const { readFileSync, writeFileSync } = require("node:fs")
const input = readFileSync(0, "utf8")
writeFileSync(${JSON.stringify(recorded)}, input)
const report = (sent) => {
  const input = ({ position, name }) => sent.find((other) => name !== undefined && other.name === name) ?? { position }
  const fixed = (parameter) =>
    sent.find((other) => other.fixed !== undefined && input(other).position === input(parameter).position)?.fixed
  return sent.map((parameter) => {
    const value = fixed(parameter)
    const [tag] = typeof value === "object" ? Object.keys(value) : []
    return {
      type: tag?.toLowerCase() ?? "int",
      nullable: true,
      ...parameter,
      shared_position: input(parameter).position,
      fixed: value,
    }
  })
}
const reports = JSON.parse(input).queries.map(({ name, bound = 3, laws, parameters = [] }) => ({
  name,
  bound,
  parameters: report(parameters),
  results: laws.map(({ kind }) => ({ label: { text: kind }, outcome: { Proven: { bound, uses: [] } }, violation: null })),
  assumptions: [],
}))
const proven = { stdout: JSON.stringify({ version: 1, reports }) }
const { stdout, stderr = "", exitCode = 0 } = ${JSON.stringify(reply)} ?? proven
process.stderr.write(stderr)
process.stdout.write(stdout)
process.exitCode = process.argv[2] === "verify-json" ? exitCode : 64
`
}
