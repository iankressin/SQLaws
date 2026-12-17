import assert from "node:assert/strict"
import { setTimeout as delay } from "node:timers/promises"

async function available({ manifest: { name, version }, integrity }, read, { retryTransient = false } = {}) {
  const url = `https://registry.npmjs.org/${name.replace("/", "%2F")}/${version}`
  const response = await read(url, { signal: AbortSignal.timeout(15_000) })
  if (response.status === 404) return false
  if (retryTransient && (response.status === 429 || response.status >= 500)) return false
  if (!response.ok) throw new Error(`Cannot check ${name}@${version} on npm (HTTP ${response.status})`)
  const published = await response.json()
  assert.equal(published.dist.integrity, integrity,
    `${name}@${version} already exists with different contents. Retry the failed job with the original archives.`)
  return true
}

async function waitForPackage(pkg, read, wait) {
  for (let attempt = 0; attempt < 60; attempt++) {
    if (await available(pkg, read, { retryTransient: true })) return
    await wait(5000)
  }
  throw new Error(`npm has not served ${pkg.manifest.name}@${pkg.manifest.version} yet`)
}

export async function publishMissing(packages, publish, { read = fetch, wait = delay } = {}) {
  const pending = []
  for (const pkg of packages) {
    if (!(await available(pkg, read))) pending.push(pkg)
  }
  for (const pkg of pending) {
    await publish(pkg)
    await waitForPackage(pkg, read, wait)
  }
}
