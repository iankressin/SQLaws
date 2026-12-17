import binding, { type Request } from "../native/index.cjs"
import { CheckError } from "./errors.ts"
import { queryReport, type QueryReport } from "./report.ts"

export async function verify(request: Request): Promise<readonly QueryReport[]> {
  try {
    const reports = await binding.verify(request)
    return reports.map(queryReport)
  } catch (cause) {
    throw new CheckError(cause instanceof Error ? cause.message : String(cause), { cause })
  }
}
