import assert from "node:assert/strict"
import { execFile } from "node:child_process"
import { copyFile, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { test } from "node:test"
import { fileURLToPath } from "node:url"
import { promisify } from "node:util"

import { CheckError, sqlws, ViolationError } from "../src/index.ts"
import { schemaFile } from "./stub.ts"

test("proofs leave Node's file system worker available", async () => {
  const probe = fileURLToPath(new URL("./fixtures/native-io.ts", import.meta.url))
  await promisify(execFile)(process.execPath, [probe], { env: { ...process.env, UV_THREADPOOL_SIZE: "1" } })
})

test("proofs retain their own bound, assumptions and schema across parallel checks", async () => {
  const base = await sqlws.fromFile(schemaFile)
  const because = "One account per customer."
  const verifier = base.withAxioms((axiom) => [axiom.unique("orders", "customer_id", { because })])
  const checks = [1, 2, 3, 4, 5, 6].map((bound) =>
    verifier.verifySql("SELECT customer_id FROM orders", (law) => [law.unique("customer_id")], {
      bound,
      name: "orders-" + bound,
    }),
  )
  for (const [index, report] of (await Promise.all(checks)).entries()) {
    assert.equal(report.name, "orders-" + (index + 1))
    assert.equal(report.bound, index + 1)
    assert.equal(report.schemaSource, String(schemaFile))
    assert.deepEqual(report.results, [{ status: "proven", law: "unique(customer_id)" }])
    assert.ok(report.assumptions.some((input) => input.source === "application" && input.because === because))
  }
})

test("a counterexample preserves an exact integer and NULL in every occurrence", async () => {
  const verifier = await sqlws.fromFile(schemaFile)
  const input = sqlws.fixed(9007199254740993n, { type: "int" })
  const query = sqlws.withParams("SELECT $1 AS sample, NULL::int AS missing FROM orders", [input])
  const report = await verifier.verifySql(query, (law) => [law.notNull("missing")], { bound: 1 })
  const [result] = report.results
  assert.ok(result?.status === "violated")
  const value = { Int: "9007199254740993" }
  assert.deepEqual(report.parameters[0]?.fixed, value)
  assert.deepEqual(result.witness.row, [value, "Null"])
  assert.deepEqual(result.counterexample.parameters.get(1), value)
  assert.deepEqual(result.counterexample.output.rows, [[value, "Null"]])
  assert.equal(result.counterexample.inputs.get("public.orders")?.rows.length, 1)
  await assert.rejects(verifier.assertSql(query, (law) => [law.notNull("missing")], { bound: 1 }), (error) => {
    assert.ok(error instanceof ViolationError)
    assert.match(error.message, /sample = 9007199254740993, missing = NULL/)
    assert.deepEqual(error.reports, [report])
    return true
  })
})

test("invalid bounds cannot silently truncate to a different scope", async () => {
  const verifier = await sqlws.fromFile(schemaFile)
  for (const bound of [0, -1, 1.5, Number.NaN, Infinity, 2 ** 32 + 1]) {
    const check = verifier.verifySql("SELECT order_id FROM orders", (law) => [law.unique("order_id")], { bound })
    await assert.rejects(check, CheckError)
  }
})

test("the npm command generates and checks a schema without the Rust CLI", async (t) => {
  const folder = await mkdtemp(join(tmpdir(), "sqlws-generate-"))
  t.after(() => rm(folder, { recursive: true }))
  const file = join(folder, "schema.toml")
  const generated = join(folder, "sqlws.generated.ts")
  await copyFile(schemaFile, file)
  const cli = fileURLToPath(new URL("../dist/cli.js", import.meta.url))
  const generate = (...args: string[]) =>
    promisify(execFile)(process.execPath, [cli, "generate", "--schema", file, "--lang", "typescript", ...args])
  await assert.rejects(generate("--check"), { code: 1 })
  await generate()
  const source = await readFile(generated, "utf8")
  assert.match(source, /from "@sqlws\/node"/)
  await generate("--check")
  await writeFile(generated, source + "\n")
  await assert.rejects(generate("--check"), { code: 1 })
  assert.equal(await readFile(generated, "utf8"), source + "\n")
  await assert.rejects(generate("--invalid-option"), { code: 2 })
})
