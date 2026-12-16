const fs = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')

async function executable(file) {
  if (!path.isAbsolute(file)) return false
  try {
    await fs.access(file, fs.constants.X_OK)
    return (await fs.stat(file)).isFile()
  } catch {
    return false
  }
}

async function findTool(name, directories) {
  const filename = process.platform === 'win32' ? name + '.exe' : name
  for (const directory of directories) {
    const candidate = path.join(directory, filename)
    if (await executable(candidate)) return candidate
  }
}

async function resolvePaths(root, settings, env = process.env) {
  const cargo = env.CARGO_HOME || path.join(os.homedir(), '.cargo')
  const directories = [
    path.join(root, 'bin'),
    ...(env.PATH || '').split(path.delimiter),
    path.join(cargo, 'bin'),
  ].filter(path.isAbsolute)
  const server = settings.serverPath || await findTool('sqlws-lsp', directories)
  if (!server || !(await executable(server))) {
    throw new Error('Install sqlws-lsp or set sqlws.serverPath to its absolute executable path.')
  }
  const checker = settings.checkerPath || await findTool('sqlws', directories)
  if (checker && !path.isAbsolute(checker)) {
    throw new Error('Set sqlws.checkerPath to an absolute path or clear it for automatic discovery.')
  }
  const initializationOptions = {}
  if (checker) initializationOptions.sqlwsPath = checker
  if (settings.schemaPath) initializationOptions.schemaPath = settings.schemaPath
  return { server, initializationOptions }
}

module.exports = { resolvePaths }
