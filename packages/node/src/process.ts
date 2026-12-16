import { spawn } from "node:child_process"
import { once } from "node:events"
import { text } from "node:stream/consumers"

import { CheckError } from "./errors.ts"
import { parseReply, type QueryReport } from "./report.ts"
import type { Request } from "./request.ts"

export async function verify(request: Request): Promise<readonly QueryReport[]> {
  const binary = process.env["SQLWS_BIN"] || "sqlws"
  const { stdout, stderr, succeeded, status } = await run(binary, JSON.stringify(request))
  const reply = readJson(stdout)
  const reports = reply === undefined ? undefined : parseReply(reply, request)
  if (!succeeded || reports === undefined) {
    throw new CheckError(`${binary} verify-json ended with ${status} and no usable reply. ${stderr.trim()}`.trimEnd())
  }
  return reports
}

async function run(binary: string, input: string) {
  const child = spawn(binary, ["verify-json"], { stdio: "pipe" })
  child.stdin.on("error", () => undefined)
  child.stdin.end(input)
  try {
    const [stdout, stderr, [code, signal]] = await Promise.all([
      text(child.stdout),
      text(child.stderr),
      once(child, "close"),
    ])
    const status = signal === null ? `exit code ${code}` : `signal ${signal}`
    return { stdout, stderr, succeeded: code === 0, status }
  } catch (cause) {
    throw new CheckError(`Cannot run ${binary}. Install the sqlws CLI or set SQLWS_BIN to its path.`, { cause })
  }
}

function readJson(stdout: string): unknown {
  try {
    return JSON.parse(stdout)
  } catch {
    return undefined
  }
}
