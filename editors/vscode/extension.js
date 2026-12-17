const vscode = require('vscode')
const {
  DidSaveTextDocumentNotification, ErrorCodes, ExecuteCommandRequest, LanguageClient, State,
} = require('vscode-languageclient/node')
const { resolvePaths } = require('./paths')

const selector = [{ language: 'sql', scheme: 'file' }]
let client
let pending = Promise.resolve()

async function ready() {
  if (client?.state === State.Starting) {
    await client.start().catch(error => client.outputChannel.warn(error.message))
  }
}

async function stop() {
  await ready()
  if (client?.isRunning()) await client.stop()
  if (client?.state === State.StartFailed) client = undefined
}

async function saveDuringRestart(document) {
  if (!vscode.languages.match(selector, document)) return
  const provider = () => client?.getFeature(DidSaveTextDocumentNotification.method).getProvider(document)
  if (provider()) return
  const version = document.version
  await pending
  await ready()
  if (document.isClosed || document.isDirty || document.version !== version) return
  await provider()?.send(document)
}

async function checkSavedQuery(status) {
  const document = vscode.window.activeTextEditor?.document
  if (!document || !vscode.languages.match(selector, document)) return
  await pending
  await ready()
  if (!client?.isRunning()) {
    vscode.window.showErrorMessage(status.detail || 'Restart the SQLWS language server.')
    return
  }
  if (document.isDirty) {
    vscode.window.showInformationMessage('Save this query to check it with SQLWS.')
    return
  }
  try {
    await client.sendRequest(ExecuteCommandRequest.type, {
      command: 'sqlws.check',
      arguments: [client.code2ProtocolConverter.asUri(document.uri)],
    })
  } catch (error) {
    const message = error.code === ErrorCodes.InvalidParams
      ? 'Add a -- @law directive above the SQL statement to check it.'
      : error.message
    vscode.window.showWarningMessage(message)
  }
}

function activate(context) {
  if (!vscode.workspace.isTrusted) return
  const status = vscode.languages.createLanguageStatusItem('sqlws', selector)
  const output = vscode.window.createOutputChannel('SQLWS', { log: true })
  const executable = { command: '' }
  let initializationOptions
  status.name = 'SQLWS'
  status.text = 'SQLWS'

  function createClient() {
    const current = new LanguageClient('sqlws', 'SQLWS', executable, {
      documentSelector: selector,
      initializationOptions: () => initializationOptions,
      outputChannel: output,
      middleware: {
        provideCodeActions(document, range, context, token, next) {
          if (document.isDirty) return []
          return next(document, range, context, token)
        },
        async provideDocumentSemanticTokens(document, token, next) {
          const tokens = await next(document, token)
          return tokens?.data.length ? tokens : undefined
        },
      },
    })
    current.onDidChangeState(({ newState }) => {
      if (client !== current) return
      status.busy = newState === State.Starting
      const stopped = newState === State.Stopped || newState === State.StartFailed
      status.severity = stopped
        ? vscode.LanguageStatusSeverity.Error
        : vscode.LanguageStatusSeverity.Information
      status.detail = stopped
        ? 'SQLWS stopped. Restart the language server.'
        : 'Language server ' + State[newState].toLowerCase()
    })
    return current
  }

  async function start() {
    await stop()
    status.busy = true
    status.detail = 'Starting the SQLWS language server'
    status.command = { command: 'sqlws.restartServer', title: 'Restart Language Server' }
    const settings = vscode.workspace.getConfiguration('sqlws')
    const paths = await resolvePaths(context.extensionPath, settings)
    executable.command = paths.server
    initializationOptions = paths.initializationOptions
    client ??= createClient()
    await client.start()
  }

  function restart() {
    pending = pending.then(start).catch(error => {
      output.error(error.message)
      status.severity = vscode.LanguageStatusSeverity.Error
      status.detail = error.message
      status.command = {
        command: 'workbench.action.openSettings',
        title: 'Configure SQLWS',
        arguments: ['@ext:' + context.extension.id],
      }
    }).finally(() => { status.busy = false })
    return pending
  }

  context.subscriptions.push(
    status, output,
    vscode.commands.registerCommand('sqlws.restartServer', restart),
    vscode.commands.registerCommand('sqlws.checkSavedQuery', () => checkSavedQuery(status)),
    vscode.workspace.onDidSaveTextDocument(document => {
      saveDuringRestart(document).catch(error => output.error(error.message))
    }),
    vscode.workspace.onDidChangeWorkspaceFolders(restart),
    vscode.workspace.onDidChangeConfiguration(event => {
      if (event.affectsConfiguration('sqlws')) return restart()
    }),
  )
  return restart()
}

function deactivate() {
  return pending.then(stop)
}

module.exports = { activate, deactivate }
