import type { TestContext } from "node:test"
import binding from "../native/index.cjs"
import type { Query, Request } from "../src/request.ts"

export const schemaFile = new URL("./fixtures/schema.toml", import.meta.url)

export function captureRequest(t: TestContext): () => Request {
  const verify = t.mock.method(binding, "verify", async ({ queries }: Request) =>
    queries.map(({ name, bound = 3, laws }) => ({
      name,
      bound,
      parameters: [],
      results: laws.map(() => ({ proven: "test law" })),
      assumptions: [],
    })),
  )
  return () => {
    const call = verify.mock.calls.at(-1)
    if (!call) throw new Error("Expected a call to the native verifier")
    return call.arguments[0]
  }
}

export function onlyQuery({ queries }: Request): Query {
  const [query, ...others] = queries
  if (query === undefined || others.length > 0) {
    throw new Error(`Expected one query, got ${queries.length}.`)
  }
  return query
}
