import { createRequire } from "node:module"
import { CheckError } from "./errors.ts"

const installAdvice =
  ' Run "npm install --include=optional @sqlws/node" to install it, or check the README for supported platforms.'

export const binding = loadBinding()

function loadBinding(): typeof import("../native/index.cjs") {
  try {
    return createRequire(import.meta.url)("../native/index.cjs")
  } catch (cause) {
    const target = `${process.platform}-${process.arch}`
    const advice = isMissingModule(cause) ? installAdvice : ""
    const reason = cause instanceof Error ? cause.message : String(cause)
    throw new CheckError(`sqlws cannot load its native package for ${target}.${advice}\n${reason}`, { cause })
  }
}

function isMissingModule(error: unknown): boolean {
  return error instanceof Error && "code" in error && error.code === "MODULE_NOT_FOUND"
}
