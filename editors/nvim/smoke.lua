local timeout = 10000
local here = vim.fs.dirname(vim.fn.fnamemodify(arg[0], ':p'))
local fixtures = vim.fs.joinpath(here, '..', '..', 'crates', 'cli', 'tests', 'fixtures')
local project = vim.fn.tempname()
local schema = vim.fs.joinpath(project, 'schema.toml')

local function copy(name)
  local path = vim.fs.joinpath(project, name)
  assert(vim.uv.fs_copyfile(vim.fs.joinpath(fixtures, name), path))
  return path
end

local function open(path)
  vim.cmd.edit({ args = { path }, bang = true })
  local buf = vim.api.nvim_get_current_buf()
  assert(vim.bo[buf].filetype == 'sql', 'Expected SQL filetype')
  local client
  assert(vim.wait(timeout, function()
    client = vim.lsp.get_clients({ bufnr = buf, name = 'sqlws' })[1]
    return client and client.initialized
  end), 'SQLWS did not attach')
  assert(vim.lsp.inlay_hint.is_enabled({ bufnr = buf }), 'Inlay hints disabled')
  return buf, client
end

local function request(client, buf, method, position)
  local params = { textDocument = { uri = vim.uri_from_bufnr(buf) }, position = position }
  local reply, err = client:request_sync(method, params, timeout, buf)
  assert(reply, err)
  assert(not reply.err, vim.inspect(reply.err))
  return reply.result
end

local function await_results(buf, errors, proofs)
  local ready = vim.wait(timeout, function()
    return #vim.diagnostic.get(buf, { severity = vim.diagnostic.severity.ERROR }) == errors
      and #vim.lsp.inlay_hint.get({ bufnr = buf }) == proofs
  end)
  local name = vim.fs.basename(vim.api.nvim_buf_get_name(buf))
  local diagnostics = vim.diagnostic.get(buf)
  local entries = vim.lsp.inlay_hint.get({ bufnr = buf })
  assert(ready, ('%s expected %d errors and %d proofs, got %d diagnostics and %d hints')
    :format(name, errors, proofs, #diagnostics, #entries))
  assert(#diagnostics == errors, name .. ' has unexpected diagnostics')
  local violations, hints = {}, {}
  for _, diagnostic in ipairs(diagnostics) do
    violations[diagnostic.lnum] = diagnostic.message
  end
  for _, entry in ipairs(entries) do
    local hint = entry.inlay_hint
    hints[hint.position.line] = hint.label
  end
  return violations, hints
end

local function check_violation(law, message)
  assert(message, 'Missing violation for ' .. law)
  if law == 'unique' then
    local order_id, count = message:match('^order_id = (%-?%d+): (%d+) rows$')
    assert(count and tonumber(count) > 1, 'Expected a repeated order_id')
    return order_id
  else
    assert(law == 'preserves_sum', 'Unexpected violation for ' .. law)
    local sums = '^SUM%(total_amount%) = (%-?%d+), SUM%(public%.orders%.amount%) = (%-?%d+)$'
    local output, input = message:match(sums)
    assert(output and output ~= input, 'Expected different input and output sums')
  end
end

local function order_rows(hover, header, column, order_id)
  local _, header_end = hover:find('\n' .. header .. '\n', 1, true)
  assert(header_end, 'Missing counterexample table ' .. header)
  local count = 0
  for row in vim.gsplit(hover:sub(header_end + 1), '\n') do
    local cells = { row:match('^(%-?%d+)\t(%-?%d+)$') }
    if not cells[1] then break end
    if cells[column] == order_id then count = count + 1 end
  end
  return count
end

local function worked_example()
  local path = vim.fs.joinpath(project, 'worked.sql')
  assert(vim.fn.writefile({
    '-- @law unique(order_id)',
    '-- @law not_null(order_id)',
    '-- @law preserves_sum(orders.amount -> total_amount)',
    'SELECT o.order_id, o.amount AS total_amount',
    'FROM orders o',
    'LEFT JOIN payments p ON o.order_id = p.order_id',
  }, path) == 0)
  local buf, client = open(path)
  local position = { line = 0, character = 11 }
  local items = request(client, buf, 'textDocument/completion', position)
  assert(items[1].label == 'unique' and items[1].textEdit.newText == 'unique')
  local tokens = request(client, buf, 'textDocument/semanticTokens/full')
  local types = client.server_capabilities.semanticTokensProvider.legend.tokenTypes
  assert(types[tokens.data[4] + 1] == 'keyword', 'Expected a directive keyword')
  assert(types[tokens.data[9] + 1] == 'function', 'Expected a law name')

  vim.cmd('silent write')
  local violations, hints = await_results(buf, 2, 1)
  local order_id = check_violation('unique', violations[0])
  assert(hints[1] == 'Proven up to 3 rows/table')
  check_violation('preserves_sum', violations[2])
  local hover = request(client, buf, 'textDocument/hover', position).contents.value
  assert(hover:find('Violated\n' .. violations[0], 1, true))
  local orders = order_rows(hover, 'public.orders\norder_id\tamount', 1, order_id)
  local payments = order_rows(hover, 'public.payments\npayment_id\torder_id', 2, order_id)
  local output = order_rows(hover, 'Query output\norder_id\ttotal_amount', 1, order_id)
  assert(orders >= 1, 'Missing order for the duplicated ID')
  assert(payments >= 2, 'Expected at least two payments for the duplicated ID')
  assert(output >= 2, 'Expected at least two output rows for the duplicated ID')

  vim.api.nvim_buf_set_lines(buf, -1, -1, false, { 'WHERE o.amount > 0' })
  await_results(buf, 0, 0)
  local edited = request(client, buf, 'textDocument/hover', position).contents.value
  assert(edited:find('unique', 1, true) and not edited:find('Violated', 1, true))
  assert(not edited:find('Query output', 1, true))
end

local function compare(name, bound, errors)
  local path = copy(name)
  local command = { 'sqlws', 'check', '--schema', schema, '--format', 'json', path }
  local check = vim.system(command, { text = true }):wait(timeout)
  assert(check.code == (errors == 0 and 0 or 1), name .. ' unexpected sqlws exit code')
  local file = vim.json.decode(check.stdout).files[1]
  assert(file.bound == bound, name .. ' unexpected CLI bound')
  local buf = open(path)
  vim.cmd('silent write')
  local violations, hints = await_results(buf, errors, #file.results - errors)
  local index = 0
  for line, text in ipairs(vim.api.nvim_buf_get_lines(buf, 0, -1, false)) do
    local law = text:match('^%-%- @law ([%w_]+)')
    if law then
      index = index + 1
      local result = file.results[index]
      assert(result.label.law == law, name .. ' law order differs')
      if result.outcome.Violated then
        check_violation(law, result.violation)
        check_violation(law, violations[line - 1])
      else
        assert(result.outcome.Proven.bound == bound)
        assert(hints[line - 1] == ('Proven up to %d rows/table'):format(bound), name .. ' ' .. law)
      end
    end
  end
  assert(index == #file.results, name .. ' law count differs')
end

local function run()
  local server = vim.fn.exepath('sqlws-lsp')
  local checker = vim.fn.exepath('sqlws')
  assert(server ~= '' and checker ~= '', 'Add both installations to PATH')
  local beside_server = vim.fs.joinpath(vim.fs.dirname(server), vim.fs.basename(checker))
  local beside_checker = vim.fs.joinpath(vim.fs.dirname(checker), vim.fs.basename(server))
  assert(not vim.uv.fs_stat(beside_server), 'Found sqlws beside sqlws-lsp')
  assert(not vim.uv.fs_stat(beside_checker), 'Found sqlws-lsp beside sqlws')
  vim.cmd('filetype on')
  copy('schema.toml')
  dofile(vim.fs.joinpath(here, 'sqlws.lua'))
  worked_example()
  compare('passing_order_totals.sql', 3, 0)
  compare('failing_left_join_fanout.sql', 3, 2)
  compare('bound_override.sql', 4, 0)
end

assert(vim.fn.mkdir(project) == 1)
local ok, err = xpcall(run, debug.traceback)
vim.fn.delete(project, 'rf')
assert(ok, err)
