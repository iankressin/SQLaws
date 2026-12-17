import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { createHash } from "node:crypto"
import { globSync, readFileSync } from "node:fs"
import { resolve } from "node:path"
import { publishMissing } from "./registry.mjs"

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

function npmPublish(pkg, ...options) {
  execFileSync(process.execPath, [
    process.env.npm_execpath, "publish", pkg.path, "--ignore-scripts", "--access", "public", ...options,
  ], { stdio: "inherit" })
}

const archives = packages()
if (publishing) {
  await publishMissing(archives, (pkg) => npmPublish(pkg, "--provenance"))
} else {
  for (const pkg of archives) npmPublish(pkg, "--dry-run", "--offline")
}
