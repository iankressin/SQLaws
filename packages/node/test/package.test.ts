import { execFile } from "node:child_process"
import { cp, mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { test } from "node:test"
import { promisify } from "node:util"

test("the built package loads without an ORM and names the one it needs", async (t) => {
  const folder = await mkdtemp(join(tmpdir(), "sqlws-node-"))
  t.after(() => rm(folder, { recursive: true }))
  for (const file of ["dist", "native", "package.json"]) {
    await cp(new URL(`../${file}`, import.meta.url), join(folder, file), { recursive: true })
  }
  for (const file of ["schema.toml", "without-orm.ts"]) {
    await cp(new URL(`./fixtures/${file}`, import.meta.url), join(folder, file))
  }
  await promisify(execFile)(process.execPath, ["without-orm.ts"], { cwd: folder })
})
