#!/usr/bin/env node
import { parseArgs } from "node:util"
import binding from "../native/index.cjs"

const usage = "Usage: sqlws generate --schema <path> --lang typescript [--check]"

function main(): number {
  const { positionals, values } = parseArgs({
    allowPositionals: true,
    options: {
      schema: { type: "string" },
      lang: { type: "string" },
      check: { type: "boolean", default: false },
      help: { type: "boolean", short: "h" },
    },
  })
  if (values.help) {
    process.stdout.write(usage + "\n")
    return 0
  }
  if (positionals.length !== 1 || positionals[0] !== "generate" || !values.schema || values.lang !== "typescript") {
    throw new Error(usage)
  }
  const { current, message } = binding.generateSchema(values.schema, values.check)
  const output = current ? process.stdout : process.stderr
  output.write(message + "\n")
  return current ? 0 : 1
}

try {
  process.exitCode = main()
} catch (error) {
  process.stderr.write((error instanceof Error ? error.message : String(error)) + "\n")
  process.exitCode = 2
}
