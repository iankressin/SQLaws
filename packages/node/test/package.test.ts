import assert from "node:assert/strict"
import { cp, mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { test } from "node:test"
import { pathToFileURL } from "node:url"

import { schemaFile } from "./stub.ts"

test("the built package loads without an ORM and names the one it needs", async (t) => {
  const folder = await mkdtemp(join(tmpdir(), "sqlws-node-"))
  t.after(() => rm(folder, { recursive: true }))
  await cp(new URL("../dist", import.meta.url), join(folder, "dist"), { recursive: true })
  await cp(new URL("../native", import.meta.url), join(folder, "native"), { recursive: true })
  await writeFile(join(folder, "package.json"), '{ "type": "module" }')
  const entry = pathToFileURL(join(folder, "dist", "index.js")).href
  const { sqlws }: typeof import("../src/index.ts") = await import(entry)
  await sqlws.fromFile(schemaFile)
  await assert.rejects(sqlws.fromDrizzle({ schemaFile }), { name: "CheckError", message: /Install.*0\.44/ })
})
