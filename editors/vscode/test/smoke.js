const assert = require('node:assert/strict')
const fs = require('node:fs/promises')
const { setTimeout: delay } = require('node:timers/promises')
const vscode = require('vscode')

const { workspace, window, languages, commands, Position, Range, Uri } = vscode
const execute = commands.executeCommand
const worked = [
  '-- @law unique(order_id)',
  '-- @law not_null(order_id)',
  '-- @law preserves_sum(',
  '--   orders.amount -> total_amount,',
  '--   filtered = false',
  '-- )',
  'SELECT o.order_id, o.amount AS total_amount',
  'FROM orders o',
  'LEFT JOIN payments p ON o.order_id = p.order_id',
  '',
].join('\r\n')

async function until(message, check) {
  const deadline = Date.now() + 15000
  do {
    const result = await check()
    if (result) return result
    await delay(75)
  } while (Date.now() < deadline)
  assert.fail(message)
}

async function hover(uri, row) {
  const hovers = await execute('vscode.executeHoverProvider', uri, new Position(row, 10))
  return hovers.flatMap(item => item.contents.map(content => content.value)).join('\n')
}

async function checkTokens(uri) {
  const legend = await execute('vscode.provideDocumentSemanticTokensLegend', uri)
  const { data } = await execute('vscode.provideDocumentSemanticTokens', uri)
  const tokens = []
  let row = 0
  let column = 0
  for (let i = 0; i < data.length; i += 5) {
    row += data[i]
    column = (data[i] ? 0 : column) + data[i + 1]
    tokens.push([row, column, data[i + 2], legend.tokenTypes[data[i + 3]]])
  }
  assert.deepEqual(tokens.slice(-7), [
    [3, 5, 6, 'variable'], [3, 12, 6, 'variable'], [3, 19, 2, 'operator'],
    [3, 22, 12, 'variable'], [4, 5, 8, 'parameter'], [4, 14, 1, 'operator'],
    [4, 16, 5, 'keyword'],
  ])
}

async function checkAction(uri, range) {
  const actions = await execute('vscode.executeCodeActionProvider', uri, range)
  return actions.find(action => action.title === 'SQLWS — Check saved query')
}

async function runCheckAction(uri, range) {
  const action = await until('Check action did not register after restart', () => checkAction(uri, range))
  const command = typeof action.command === 'string' ? action : action.command
  assert.equal(command.command, 'sqlws.check')
  await execute(command.command, ...command.arguments)
}

async function checkSecondRoot() {
  const uri = Uri.joinPath(workspace.workspaceFolders[1].uri, 'sql', 'items.sql')
  await workspace.fs.writeFile(uri, Buffer.from('-- @law not_null(id)\nSELECT id FROM items\n'))
  const doc = await workspace.openTextDocument(uri)
  await window.showTextDocument(doc)
  await execute('sqlws.checkSavedQuery')
  await until('Second workspace did not resolve its own schema', async () =>
    (await hover(uri, 0)).includes('Proven up to 3 rows/table')
  )
}

async function run() {
  const root = workspace.workspaceFolders[0].uri
  const uri = Uri.joinPath(root, 'sql', 'order #🦀.sql')
  await workspace.fs.writeFile(uri, Buffer.from('-- @law pre\r\n'))
  const doc = await workspace.openTextDocument(uri)
  const editor = await window.showTextDocument(doc)
  assert.equal(doc.languageId, 'sql')
  assert.equal(doc.eol, vscode.EndOfLine.CRLF)
  const range = () => new Range(new Position(0, 0), doc.positionAt(doc.getText().length))
  const replace = async text => assert.ok(await editor.edit(edit => edit.replace(range(), text)))
  const issues = () => languages.getDiagnostics(uri).filter(d => d.source === 'sqlws')
  const hints = () => execute('vscode.executeInlayHintProvider', uri, range())
  const complete = async (col, label, trigger) => {
    const list = await execute('vscode.executeCompletionItemProvider', uri, new Position(0, col), trigger)
    return list.items.find(item => item.label === label)
  }

  const item = await until('No SQLWS completion in a SQL comment', () => complete(11, 'preserves_sum'))
  assert.ok(item.insertText instanceof vscode.SnippetString)
  assert.match(item.insertText.value, /total_amount/)
  await replace('-- @')
  assert.ok(await complete(4, '@law', '@'))
  assert.ok(await complete(4, '@bound', '@'))
  await replace('-- @law ')
  assert.ok(await complete(8, 'unique', ' '))
  await replace('-- @law unique(order_id)\r\nSELECT ) FROM orders\r\n')
  await until('No live SQL diagnostic', () => issues().some(d => d.range.start.line === 1))
  await replace(worked)
  await until('SQL error did not clear', () => !issues().length)
  await checkTokens(uri)
  assert.match(await hover(uri, 0), /unique/)
  assert.equal((await hints()).length, 0)
  assert.ok(await doc.save())
  const violations = () => issues().filter(d => d.severity === vscode.DiagnosticSeverity.Error)
  await until('Save did not produce two violations', () => violations().length === 2)
  assert.deepEqual(violations().map(d => d.range.start.line).sort(), [0, 2])
  assert.match(await hover(uri, 0), /Query output/)
  assert.match(await hover(uri, 1), /Proven up to 3 rows\/table/)
  const proofs = await hints()
  assert.equal(proofs.length, 1)
  assert.equal(proofs[0].position.line, 1)
  assert.equal(proofs[0].label, 'Proven up to 3 rows/table')

  await replace(worked + 'WHERE o.amount > 0\r\n')
  await until('Stale diagnostics after editing', () => !issues().length)
  await execute('sqlws.checkSavedQuery')
  assert.equal(doc.isDirty, true)
  assert.equal(Buffer.from(await workspace.fs.readFile(uri)).toString(), worked)
  assert.equal(await checkAction(uri, range()), undefined, 'Dirty files must not offer a saved check')
  assert.equal((await hints()).length, 0)
  assert.doesNotMatch(await hover(uri, 0), /Query output/)
  await replace(worked)
  const restarting = execute('sqlws.restartServer')
  assert.ok(await doc.save())
  await restarting
  await until('Save during restart was lost', () => violations().length === 2)
  await execute('sqlws.restartServer')
  await until('Stale diagnostics after restart', () => !issues().length)
  await execute('sqlws.checkSavedQuery')
  await until('Manual verification failed', () => violations().length === 2)
  const configure = (key, value, scope) => workspace.getConfiguration('sqlws').update(key, value, scope)
  const { Global, Workspace } = vscode.ConfigurationTarget
  await configure('schemaPath', 'db/missing.toml', Workspace)
  await until('Schema override ignored', () => issues().some(d => d.message.includes('missing.toml')))
  await configure('schemaPath', undefined, Workspace)
  await until('Schema discovery did not resume', () => !issues().length)
  await runCheckAction(uri, range())
  await until('Check action failed', () => violations().length === 2)
  const original = workspace.getConfiguration('sqlws').inspect('checkerPath').globalValue
  await configure('checkerPath', uri.fsPath + '.missing', Global)
  await until('Old results survived checker change', () => !issues().length)
  await execute('sqlws.checkSavedQuery')
  await until('Missing checker warning not shown', () => issues().some(d =>
    d.severity === vscode.DiagnosticSeverity.Warning && d.message.startsWith('Check unavailable:')
  ))
  assert.match(await hover(uri, 0), /unique/)
  await checkTokens(uri)
  await configure('checkerPath', original, Global)
  await until('Missing checker warning not cleared', () => !issues().length)
  await execute('sqlws.checkSavedQuery')
  await until('Checker did not recover', () => violations().length === 2)

  const serverPath = workspace.getConfiguration('sqlws').inspect('serverPath').globalValue
  const broken = uri.fsPath + '.broken'
  await fs.writeFile(broken, '#!/missing-sqlws-interpreter\n', { mode: 0o755 })
  await configure('serverPath', broken, Global)
  await until('Old server results survived reconfiguration', () => !issues().length)
  await execute('sqlws.checkSavedQuery')
  await configure('serverPath', serverPath, Global)
  await until('Language server did not recover', async () => (await hover(uri, 0)).includes('unique'))
  await window.showTextDocument(doc)
  await execute('sqlws.checkSavedQuery')
  await until('Verification after launch failure failed', () => violations().length === 2)

  await replace("SELECT '-- @law unique(fake)'\r\n")
  assert.ok(await doc.save())
  await until('Plain SQL has SQLWS diagnostics', () => !issues().length)
  assert.equal((await hints()).length, 0)
  assert.doesNotMatch(await hover(uri, 0), /SQLWS|unique\(/)
  const tokens = await execute('vscode.provideDocumentSemanticTokens', uri)
  assert.ok(!tokens?.data.length)
  assert.equal(await checkAction(uri, range()), undefined)
  await checkSecondRoot()
  console.log('SQLWS editor smoke passed in ' + vscode.env.appName + ' ' + vscode.version)
}

module.exports = { run }
