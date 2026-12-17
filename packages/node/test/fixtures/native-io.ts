import assert from "node:assert/strict"
import { readFile } from "node:fs/promises"

import binding from "../../native/index.cjs"

const file = new URL("./schema.toml", import.meta.url)
const toml = await readFile(file, "utf8")
const queries = Array.from({ length: 32 }, (_, index) => ({
  name: String(index),
  sql: "SELECT order_id FROM orders",
  laws: [{ columns: ["order_id"] }],
}))

const batch = binding.verify({ schema: { toml }, axioms: [], queries })
const read = readFile(file).then(() => "read")
assert.equal(await Promise.race([batch.then(() => "proofs"), read]), "read")
assert.equal((await batch).length, queries.length)
