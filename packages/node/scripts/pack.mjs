import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { copyFileSync, cpSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs"
import { join, resolve } from "node:path"

const readManifest = (folder) => JSON.parse(readFileSync(join(folder, "package.json"), "utf8"))
const { name, description, license, repository, type, bin, engines, exports, peerDependencies, peerDependenciesMeta, napi } =
  readManifest(".")
const metadata = JSON.parse(execFileSync("cargo", ["metadata", "--format-version=1", "--no-deps"], { encoding: "utf8" }))
const { version } = metadata.packages.find((pkg) => pkg.name === "sqlws-node")
const packages = readdirSync("npm").map((target) => readManifest(join("npm", target)))
assert.equal(packages.length, napi.triples.additional.length)
const binaries = readdirSync("native").filter((file) => file.endsWith(".node"))
const local = packages.filter((pkg) => binaries.includes(pkg.main))
assert.equal(local.length, 1, "Build exactly one supported native target before packing")
const [platform] = local
const staging = "artifacts"
mkdirSync(staging, { recursive: true })

function pack(folder, manifest) {
  for (const file of ["LICENSE-MIT", "LICENSE-APACHE"]) {
    copyFileSync(join("../..", file), join(folder, file))
  }
  writeFileSync(join(folder, "package.json"), JSON.stringify({ ...manifest, version }, null, 2) + "\n")
  execFileSync(process.execPath, [process.env.npm_execpath, "pack", "--ignore-scripts", "--pack-destination", resolve(staging)], {
    cwd: folder,
    stdio: "inherit",
  })
}

const target = platform.name.slice(napi.package.name.length + 1)
const folder = join("npm", target)
copyFileSync(join("native", platform.main), join(folder, platform.main))
copyFileSync("LICENSE-Z3", join(folder, "LICENSE-Z3"))
pack(folder, { ...platform, files: [platform.main, "LICENSE-Z3", "LICENSE-MIT", "LICENSE-APACHE"] })

const root = join(staging, "package")
rmSync(root, { recursive: true, force: true })
mkdirSync(join(root, "native"), { recursive: true })
for (const file of ["README.md", "dist", "native/index.cjs", "native/index.d.cts"]) {
  cpSync(file, join(root, file), { recursive: true })
}
pack(root, {
  name,
  description,
  license,
  repository,
  type,
  bin,
  engines,
  exports,
  peerDependencies,
  peerDependenciesMeta,
  optionalDependencies: Object.fromEntries(packages.map((pkg) => [pkg.name, version])),
})
