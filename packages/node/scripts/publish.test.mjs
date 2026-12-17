import assert from "node:assert/strict"
import { test } from "node:test"
import { publishMissing } from "./registry.mjs"

const version = "1.2.3"
const packages = ["@sqlws/native-linux-x64-gnu", "@sqlws/native-darwin-arm64", "@sqlws/node"].map((name) => ({
  manifest: { name, version },
  integrity: `sha512-${name}`,
}))

function registry() {
  const contents = new Map()
  const uploads = []
  function publish({ manifest: { name }, integrity }) {
    assert.ok(!contents.has(name))
    uploads.push(name)
    contents.set(name, integrity)
  }
  function read(url) {
    const path = decodeURIComponent(new URL(url).pathname)
    assert.ok(path.endsWith("/" + version))
    const name = path.slice(1, -version.length - 1)
    if (!contents.has(name)) return new Response(null, { status: 404 })
    return Response.json({ dist: { integrity: contents.get(name) } })
  }
  return { contents, uploads, publish, read, wait() {} }
}

test("a retry publishes only missing archives, with @sqlws/node last", async () => {
  const npm = registry()
  const [first, second, root] = packages
  npm.contents.set(first.manifest.name, first.integrity)
  await publishMissing(packages, npm.publish, npm)
  await publishMissing(packages, npm.publish, npm)
  assert.deepEqual(npm.uploads, [second.manifest.name, root.manifest.name])
})

test("a conflicting wrapper stops the release before the first upload", async () => {
  const npm = registry()
  npm.contents.set("@sqlws/node", "sha512-different")
  await assert.rejects(publishMissing(packages, npm.publish, npm), /different contents/)
  assert.deepEqual(npm.uploads, [])
})

test("registry errors during preflight never authorize a publish", async () => {
  const npm = registry()
  npm.read = () => new Response(null, { status: 503 })
  await assert.rejects(publishMissing(packages, npm.publish, npm), /HTTP 503/)
  assert.deepEqual(npm.uploads, [])
})

test("a native package must be readable before publishing the next package", async () => {
  const npm = registry()
  const statuses = [404, 429, 503]
  const read = (url) => {
    if (npm.uploads.length !== 1 || !statuses.length) return npm.read(url)
    return new Response(null, { status: statuses.shift() })
  }
  await publishMissing(packages, npm.publish, { ...npm, read })
  assert.deepEqual(statuses, [])
  assert.deepEqual(npm.uploads, packages.map((pkg) => pkg.manifest.name))
})

test("a package that never appears blocks the wrapper", async () => {
  const npm = registry()
  npm.read = () => new Response(null, { status: 404 })
  await assert.rejects(publishMissing(packages, npm.publish, npm), /has not served/)
  assert.deepEqual(npm.uploads, [packages[0].manifest.name])
})
