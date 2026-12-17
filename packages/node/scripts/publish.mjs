import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { createHash } from "node:crypto"
import { globSync, readFileSync } from "node:fs"
import { resolve } from "node:path"
import { setTimeout as delay } from "node:timers/promises"

const source = JSON.parse(readFileSync("package.json", "utf8"))
const prefix = source.napi.package.name + "-"
const publishing = process.argv.includes("--publish")
const root = archive("linux-x64-gnu", source.name)
const { version } = root.manifest
assert.match(version, /^\d+\.\d+\.\d+$/)
if (publishing) {
  assert.equal(version, process.env.SQLWS_VERSION)
  assert.equal(version, source.version)
}

function archive(platform, name) {
  const stem = name.replace("@", "").replace("/", "-")
  const archives = globSync(`artifacts/npm-${platform}/${stem}-[0-9]*.tgz`)
  assert.equal(archives.length, 1, `Expected one ${name} archive`)
  const [archivePath] = archives
  const path = resolve(archivePath)
  const manifest = JSON.parse(execFileSync("tar", ["-xOf", path, "package/package.json"], { encoding: "utf8" }))
  assert.equal(manifest.name, name)
  assert.equal(manifest.repository.url, source.repository.url)
  const integrity = "sha512-" + createHash("sha512").update(readFileSync(path)).digest("base64")
  return { path, manifest, integrity }
}

function packages() {
  const dependencies = Object.entries(root.manifest.optionalDependencies)
  assert.equal(dependencies.length, source.napi.triples.additional.length)
  const platforms = dependencies.map(([name, expected]) => {
    assert.ok(name.startsWith(prefix))
    assert.equal(expected, version)
    const platform = name.slice(prefix.length)
    assert.match(platform, /^[a-z0-9-]+$/)
    const pkg = archive(platform, name)
    assert.equal(pkg.manifest.version, version)
    assert.equal(pkg.manifest.main, `sqlws.${platform}.node`)
    return pkg
  })
  return [...platforms, root]
}

async function available({ manifest: { name }, integrity }) {
  const response = await fetch(`https://registry.npmjs.org/${name.replace("/", "%2F")}/${version}`)
  if (response.status === 404) return false
  if (!response.ok) throw new Error(`Cannot check ${name}@${version} on npm (HTTP ${response.status})`)
  const published = await response.json()
  assert.equal(published.dist.integrity, integrity, `${name}@${version} already exists with different contents`)
  return true
}

function npmPublish(pkg, ...options) {
  execFileSync(process.execPath, [
    process.env.npm_execpath, "publish", pkg.path, "--ignore-scripts", "--access", "public", ...options,
  ], { stdio: "inherit" })
}

async function publish(pkg) {
  npmPublish(pkg, "--provenance")
  for (let attempt = 0; attempt < 12; attempt++) {
    if (await available(pkg)) return
    await delay(5000)
  }
  throw new Error(`npm has not served ${pkg.manifest.name}@${version} yet`)
}

const pending = []
for (const pkg of packages()) {
  process.stdout.write(`Checked ${pkg.manifest.name}@${version}\n`)
  if (!publishing) {
    npmPublish(pkg, "--dry-run", "--offline")
  } else if (!(await available(pkg))) {
    pending.push(pkg)
  }
}

for (const pkg of pending) await publish(pkg)
