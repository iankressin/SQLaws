import assert from "node:assert/strict"
import { execFile } from "node:child_process"
import { once } from "node:events"
import { createReadStream, existsSync, readFileSync, readdirSync } from "node:fs"
import { copyFile, mkdtemp, rm, writeFile } from "node:fs/promises"
import { createServer } from "node:http"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { promisify } from "node:util"

const manifest = (folder) => JSON.parse(readFileSync(join(folder, "package.json"), "utf8"))
const root = manifest("artifacts/package")
assert.equal(root.name, "@sqlws/node")
const platforms = readdirSync("npm").map((name) => manifest(join("npm", name)))
const packages = new Map([root, ...platforms].map((pkg) => [pkg.name, pkg]))
const tarballs = new Set(readdirSync("artifacts").filter((file) => file.endsWith(".tgz")))
const { version } = root
const registry = createServer((request, response) => {
  const key = decodeURIComponent(request.url.slice(1))
  const pkg = packages.get(key)
  if (pkg) {
    const filename = pkg.name.replace("@", "").replace("/", "-") + "-" + version + ".tgz"
    const dist = { tarball: url + "/" + filename }
    response.setHeader("content-type", "application/json")
    response.end(JSON.stringify({
      name: pkg.name,
      "dist-tags": { latest: version },
      versions: { [version]: { ...pkg, version, dist } },
    }))
  } else if (tarballs.has(key)) {
    createReadStream(join("artifacts", key)).pipe(response)
  } else {
    response.writeHead(404).end()
  }
})

registry.listen(0, "127.0.0.1")
await once(registry, "listening")
const url = "http://127.0.0.1:" + registry.address().port
const cwd = await mkdtemp(join(tmpdir(), "sqlws-install-"))
const run = (...args) => promisify(execFile)(process.execPath, args, { cwd })

try {
  await writeFile(join(cwd, "package.json"), JSON.stringify({ private: true, type: "module" }))
  await run(process.env.npm_execpath, "install", root.name, "--registry", url, "--cache", join(cwd, "cache"),
    "--ignore-scripts", "--no-audit", "--no-fund", "--fetch-retries=0")
  const installed = join(cwd, "node_modules", root.name)
  assert.equal(manifest(installed).version, version)
  assert.deepEqual(readdirSync(join(installed, "native")).sort(), ["index.cjs", "index.d.cts"])
  const nativePackages = platforms.map((pkg) => join(cwd, "node_modules", pkg.name)).filter(existsSync)
  assert.equal(nativePackages.length, 1)
  const [nativePackage] = nativePackages
  assert.equal(manifest(nativePackage).version, version)
  assert.ok(!existsSync(join(installed, "dist", "process.js")))
  await copyFile("test/fixtures/schema.toml", join(cwd, "schema.toml"))
  await run(process.env.npm_execpath, "exec", "--offline", "--yes=false", "--", root.name,
    "generate", "--schema", "schema.toml", "--lang", "typescript")
  await writeFile(join(cwd, "consumer.ts"), [
    'import { sqlws, type Axiom, type Law } from "@sqlws/node"',
    'import { schema } from "./sqlws.generated.js"',
    'type ExpectFalse<T extends false> = T',
    'type LawIsNotAxiom = ExpectFalse<Law extends Axiom ? true : false>',
    'type AxiomIsNotLaw = ExpectFalse<Axiom extends Law ? true : false>',
    'const verifier = await sqlws.fromSchema(schema)',
    'await verifier.assertSql("SELECT order_id FROM orders", (law) => [law.unique("order_id")])',
  ].join("\n"))
  await run(resolve("node_modules/typescript/bin/tsc"), "--strict", "--target", "ES2022", "--module", "NodeNext",
    "--verbatimModuleSyntax", "--noUncheckedIndexedAccess", "--exactOptionalPropertyTypes", "consumer.ts")
  await run("consumer.js")
  await rm(nativePackage, { recursive: true })
  const cli = join(installed, root.bin.sqlws)
  const diagnostic = new RegExp(`${process.platform}-${process.arch}.*npm install --include=optional ${root.name}`)
  await run(cli, "--help")
  await assert.rejects(run(cli, "generate", "--schema", "schema.toml", "--lang", "typescript", "--check"), {
    code: 2,
    stderr: diagnostic,
  })
  await assert.rejects(run("consumer.js"), { stderr: diagnostic })
  process.stdout.write(`Installed and verified ${root.name}@${version} on ${process.platform}-${process.arch}\n`)
} finally {
  registry.close()
  await rm(cwd, { recursive: true, force: true })
}
