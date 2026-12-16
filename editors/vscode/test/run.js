const { runTests } = require('@vscode/test-electron')
const fs = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')
const { buildTools } = require('../build')

async function toolsForTest(root, packaged, settings) {
  if (packaged && !process.argv.includes('--portable')) {
    const suffix = process.platform === 'win32' ? '.exe' : ''
    for (const name of ['sqlws-lsp', 'sqlws']) {
      const file = path.join(packaged, 'bin', name + suffix)
      await fs.access(file, fs.constants.X_OK)
      if (!(await fs.stat(file)).isFile()) throw new Error('Invalid tool ' + file)
    }
    return {}
  }
  const { server, checker } = buildTools()
  if (packaged) return { PATH: path.dirname(server) + path.delimiter + process.env.PATH }
  settings['sqlws.serverPath'] = server
  settings['sqlws.checkerPath'] = checker
  if (process.platform === 'win32') return {}
  const delayed = path.join(root, 'delayed server')
  await fs.writeFile(delayed, '#!/bin/sh\nsleep 0.4\nexec "$SQLWS_TEST_SERVER"\n', { mode: 0o755 })
  settings['sqlws.serverPath'] = delayed
  return { SQLWS_TEST_SERVER: server }
}

async function run() {
  const repo = path.resolve(__dirname, '../../..')
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'sqlws editor '))
  const project = path.join(root, 'workspace')
  const workspace = path.join(root, 'test.code-workspace')
  const profile = path.join(root, 'profile')
  const packaged = process.env.SQLWS_TEST_EXTENSION
  try {
    await fs.mkdir(path.join(project, 'sql'), { recursive: true })
    await fs.mkdir(path.join(root, 'other/sql'), { recursive: true })
    await fs.writeFile(path.join(root, 'other/schema.toml'), [
      '[[tables]]',
      'name = "items"',
      'columns = [{ name = "id", type = "int", nullable = false }]',
    ].join('\n'))
    await fs.writeFile(workspace, JSON.stringify({
      folders: [{ path: 'workspace' }, { path: 'other' }],
      settings: {
        'sqlws.serverPath': path.join(project, 'untrusted-server'),
        'sqlws.checkerPath': path.join(project, 'untrusted-checker'),
      },
    }))
    await fs.copyFile(
      path.join(repo, 'crates/cli/tests/fixtures/schemas/schema.toml'),
      path.join(project, 'schema.toml'),
    )
    const settings = {
      'telemetry.telemetryLevel': 'off',
      'extensions.autoUpdate': false,
      'workbench.startupEditor': 'none',
    }
    const extensionTestsEnv = await toolsForTest(root, packaged, settings)
    await fs.mkdir(path.join(profile, 'User'), { recursive: true })
    await fs.writeFile(path.join(profile, 'User/settings.json'), JSON.stringify(settings))
    await runTests({
      vscodeExecutablePath: process.env.SQLWS_TEST_EDITOR,
      version: 'stable',
      extensionDevelopmentPath: packaged || path.resolve(__dirname, '..'),
      extensionTestsPath: path.join(__dirname, 'smoke.js'),
      extensionTestsEnv,
      launchArgs: [
        workspace, '--disable-extensions', '--disable-telemetry',
        '--user-data-dir=' + profile, '--extensions-dir=' + path.join(root, 'extensions'),
      ],
    })
  } finally {
    await fs.rm(root, { recursive: true, force: true, maxRetries: 3 })
  }
}

run().catch(error => {
  console.error(error)
  process.exitCode = 1
})
