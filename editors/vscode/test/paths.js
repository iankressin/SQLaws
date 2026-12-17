const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const test = require('node:test')
const { resolvePaths } = require('../paths')

function tools(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'sqlws test '))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))
  const env = { PATH: path.join(root, 'search'), CARGO_HOME: path.join(root, 'cargo') }
  function install(name, directory = env.PATH) {
    fs.mkdirSync(directory, { recursive: true })
    const file = path.join(directory, process.platform === 'win32' ? name + '.exe' : name)
    fs.writeFileSync(file, '', { mode: 0o755 })
    return file
  }
  return { root, env, install }
}

test('portable extension finds each executable separately and omits empty settings', async t => {
  const { root, env, install } = tools(t)
  const server = install('sqlws-lsp')
  assert.deepEqual(await resolvePaths(root, { schemaPath: '', checkerPath: '' }, env), {
    server, initializationOptions: {},
  })
  const checker = install('sqlws', path.join(env.CARGO_HOME, 'bin'))
  assert.deepEqual(await resolvePaths(root, { serverPath: '', schemaPath: 'db/schema.toml' }, env), {
    server, initializationOptions: { schemaPath: 'db/schema.toml', sqlwsPath: checker },
  })
})

test('explicit paths take precedence over packaged tools, then PATH', async t => {
  const { root, env, install } = tools(t)
  const serverPath = install('sqlws-lsp')
  install('sqlws')
  const server = install('sqlws-lsp', path.join(root, 'bin'))
  const checker = install('sqlws', path.join(root, 'bin'))
  assert.deepEqual(await resolvePaths(root, {}, env), {
    server, initializationOptions: { sqlwsPath: checker },
  })
  const checkerPath = path.join(root, 'missing checker')
  assert.deepEqual(await resolvePaths(root, { serverPath, checkerPath }, env), {
    server: serverPath, initializationOptions: { sqlwsPath: checkerPath },
  })
})

test('executable overrides never resolve relative to the project or silently fall back', async t => {
  const { root, env, install } = tools(t)
  install('sqlws-lsp')
  for (const serverPath of ['./sqlws-lsp', root, path.join(root, 'missing')]) {
    await assert.rejects(resolvePaths(root, { serverPath }, env), /sqlws\.serverPath/)
  }
  await assert.rejects(resolvePaths(root, { checkerPath: './sqlws' }, env), /sqlws\.checkerPath/)
  const relative = path.relative(process.cwd(), env.PATH)
  env.PATH = ['', '.', relative].join(path.delimiter)
  await assert.rejects(resolvePaths(root, {}, env), /sqlws\.serverPath/)
})
