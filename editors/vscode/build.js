const { execFileSync } = require('node:child_process')
const os = require('node:os')
const path = require('node:path')

const cwd = path.resolve(__dirname, '../..')
const platforms = {
  'aarch64-apple-darwin': 'darwin-arm64',
  'x86_64-apple-darwin': 'darwin-x64',
  'aarch64-unknown-linux-gnu': 'linux-arm64',
  'x86_64-unknown-linux-gnu': 'linux-x64',
  'aarch64-pc-windows-msvc': 'win32-arm64',
  'x86_64-pc-windows-msvc': 'win32-x64',
}

function buildTools() {
  const host = execFileSync('rustc', ['--print', 'host-tuple'], { cwd, encoding: 'utf8' }).trim()
  const target = platforms[host]
  if (!target) throw new Error('Use the portable VSIX on ' + host)
  const flags = [
    '--remap-path-prefix=' + os.homedir() + '=~',
    '--remap-path-prefix=' + cwd + '=.',
  ]
  const output = execFileSync('cargo', [
    'build', '--release', '--locked', '--target', host, '-p', 'sqlws-lsp', '-p', 'sqlws',
    '--config', 'build.rustflags=' + JSON.stringify(flags), '--message-format=json-render-diagnostics',
  ], { cwd, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 })
  const events = output.trim().split('\n').map(line => JSON.parse(line))
  function executable(name) {
    const artifact = events.find(event => event.executable && event.target.name === name)
    if (!artifact) throw new Error('Cargo did not build ' + name)
    return artifact.executable
  }
  return { target, events, server: executable('sqlws-lsp'), checker: executable('sqlws') }
}

module.exports = { buildTools }
