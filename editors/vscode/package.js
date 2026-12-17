const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { createVSIX } = require('@vscode/vsce')
const { buildSync } = require('esbuild')
const { buildTools } = require('./build')
const manifest = require('./package.json')
const { packages } = require('./package-lock.json')

const repo = path.resolve(__dirname, '../..')
const native = process.argv.includes('--native')

function notices(directory, name) {
  const files = fs.readdirSync(directory, { withFileTypes: true })
    .filter(file => file.isFile() && /^(licen[cs]e|copyright|notice|thirdpartynotices)/i.test(file.name))
  return files.map(file => [name, file.name, fs.readFileSync(path.join(directory, file.name), 'utf8')].join('\n'))
}

function bundleClient(cwd) {
  buildSync({
    absWorkingDir: __dirname,
    entryPoints: ['extension.js'],
    platform: 'node',
    target: 'node20',
    external: ['vscode'],
    bundle: true,
    minify: true,
    outfile: path.join(cwd, 'extension.js'),
  })
  return Object.entries(packages)
    .filter(([directory, dep]) => directory && !dep.dev)
    .flatMap(([directory, dep]) => {
      const name = directory.slice('node_modules/'.length)
      return notices(path.join(__dirname, directory), name + '@' + dep.version)
    })
}

function bundleTools(cwd, { events, server, checker }) {
  const bin = path.join(cwd, 'bin')
  fs.mkdirSync(bin)
  for (const executable of [server, checker]) {
    const bytes = fs.readFileSync(executable)
    if ([repo, os.homedir()].some(directory => bytes.includes(directory + path.sep))) {
      throw new Error('Local paths in ' + path.basename(executable) + '. Check Cargo rustflags.')
    }
    fs.copyFileSync(executable, path.join(bin, path.basename(executable)))
  }
  const z3 = events.find(event => event.out_dir && event.package_id.includes('#z3-sys@'))
  const distribution = z3 && fs.readdirSync(z3.out_dir).find(name => name.startsWith('z3-'))
  if (!distribution) throw new Error('Missing Z3 release for third-party notices')
  const licenses = notices(path.join(z3.out_dir, distribution), 'Z3')
  for (const event of events) {
    if (event.manifest_path && event.package_id.startsWith('registry+') && event.target.kind.includes('lib')) {
      licenses.push(...notices(path.dirname(event.manifest_path), event.package_id.split('#').pop()))
    }
  }
  return licenses
}

async function pack() {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'sqlws-vsix-'))
  try {
    const tools = native ? buildTools() : undefined
    const target = tools?.target
    const filename = [manifest.name, manifest.version, target].filter(Boolean).join('-') + '.vsix'
    const licenses = bundleClient(cwd)
    if (tools) licenses.push(...bundleTools(cwd, tools))
    fs.writeFileSync(path.join(cwd, 'ThirdPartyNotices.txt'), [...new Set(licenses)].sort().join('\n\n'))
    fs.copyFileSync(path.join(repo, 'LICENSE-MIT'), path.join(cwd, 'LICENSE.txt'))
    fs.copyFileSync(path.join(repo, 'LICENSE-APACHE'), path.join(cwd, 'LICENSE-APACHE'))
    for (const file of ['README.md', manifest.icon]) {
      fs.copyFileSync(path.join(__dirname, file), path.join(cwd, file))
    }
    const { private: npmPrivate, scripts, dependencies, devDependencies, overrides, ...extension } = manifest
    extension.files = fs.readdirSync(cwd)
    fs.writeFileSync(path.join(cwd, 'package.json'), JSON.stringify(extension, null, 2))
    await createVSIX({
      cwd, target, dependencies: false, githubBranch: 'main',
      packagePath: path.join(__dirname, filename),
    })
  } finally {
    fs.rmSync(cwd, { recursive: true, force: true })
  }
}

pack().catch(error => {
  console.error(error)
  process.exitCode = 1
})
