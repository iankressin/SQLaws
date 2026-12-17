local timeout = 10000
local here = vim.fs.dirname(vim.fn.fnamemodify(arg[0], ':p'))
local fixtures = vim.fs.joinpath(here, '..', '..', 'crates', 'cli', 'tests', 'fixtures')
local project = vim.fn.tempname()
local schema = vim.fs.joinpath(project, 'schema.toml')

local function copy(name)
  local path = vim.fs.joinpath(project, vim.fs.basename(name))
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

local function hidden_proofs(buf, client)
  local other_path = vim.fs.joinpath(project, 'other.sql')
  assert(vim.fn.writefile({ 'SELECT 1' }, other_path) == 0)
  local other = open(other_path)
  assert(vim.api.nvim_buf_is_loaded(buf) and vim.fn.bufwinid(buf) == -1)
  local function hidden_hover()
    assert(vim.fn.bufwinid(buf) == -1)
    return request(client, buf, 'textDocument/hover', { line = 1, character = 10 }).contents.value
  end
  assert(vim.fn.writefile({ 'tables = [' }, schema) == 0)
  assert(vim.wait(timeout, function()
    local issues = vim.diagnostic.get(buf)
    return #issues == 1 and issues[1].message:find('Invalid schema', 1, true)
  end), 'Hidden query did not observe schema replacement')
  assert(not hidden_hover():find('Proven', 1, true))
  vim.api.nvim_set_current_buf(buf)
  await_results(buf, 1, 0)

  copy('schemas/schema.toml')
  await_results(buf, 0, 0)
  vim.api.nvim_set_current_buf(other)
  local params = { command = 'sqlws.check', arguments = { vim.uri_from_bufnr(buf) } }
  local reply = assert(client:request_sync('workspace/executeCommand', params, timeout, buf))
  assert(not reply.err, vim.inspect(reply.err))
  assert(vim.wait(timeout, function()
    return #vim.diagnostic.get(buf) == 2
  end), 'Check did not finish while hidden')
  assert(hidden_hover():find('Proven up to 3 rows/table', 1, true))
  vim.api.nvim_set_current_buf(buf)
  local _, proofs = await_results(buf, 2, 1)
  assert(proofs[1] == 'Proven up to 3 rows/table')

  vim.lsp.inlay_hint.enable(false, { bufnr = other })
  vim.api.nvim_set_current_buf(other)
  assert(not vim.lsp.inlay_hint.is_enabled({ bufnr = other }), 'Re-enabled disabled hints')
  vim.api.nvim_set_current_buf(buf)
end

local function worked_example()
  local path = vim.fs.joinpath(project, 'worked.sql')
  assert(vim.fn.writefile({
    '-- @law unique(order_id)',
    '-- @law not_null(order_id)',
    '-- @law preserves_sum(',
    '--   orders.amount -> total_amount,',
    '--   filtered = false',
    '-- )',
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

  local function expect_token(row, text, kind)
    local source = vim.api.nvim_buf_get_lines(buf, row, row + 1, false)[1]
    local start = assert(source:find(text, 1, true)) - 1
    local line, col = 0, 0
    for i = 1, #tokens.data, 5 do
      local delta, offset, length, id = unpack(tokens.data, i, i + 3)
      line = line + delta
      col = delta == 0 and col + offset or offset
      if line == row and col == start and length == #text and types[id + 1] == kind then return end
    end
    error(('Missing %s token for %s at %d:%d'):format(kind, text, row, start))
  end
  expect_token(3, 'total_amount', 'variable')
  expect_token(3, '->', 'operator')
  expect_token(4, 'filtered', 'parameter')
  expect_token(4, 'false', 'keyword')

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

  hidden_proofs(buf, client)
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

local function git_schemas()
  local repo = vim.fs.joinpath(project, 'repo')
  local nested = vim.fs.joinpath(repo, 'queries')
  assert(vim.fn.mkdir(vim.fs.joinpath(repo, '.git'), 'p') == 1)
  assert(vim.fn.mkdir(nested) == 1)
  local function query(name)
    local path = vim.fs.joinpath(nested, name)
    assert(vim.uv.fs_copyfile(vim.fs.joinpath(fixtures, 'cli/options/bound_override.sql'), path))
    local buf, client = open(path)
    assert(vim.uv.fs_realpath(client.config.root_dir) == vim.uv.fs_realpath(repo),
      'Expected Git root, got ' .. tostring(client.config.root_dir))
    return buf
  end
  local first = query('outside.sql')
  local bound_line = vim.fn.match(vim.api.nvim_buf_get_lines(first, 0, -1, false), '^-- @bound')
  assert(bound_line >= 0, 'Expected @bound in bound_override.sql')
  local errors = await_results(first, 1, 0)
  assert(errors[bound_line]:find('Schema not found', 1, true), 'Inherited a schema above Git root')
  assert(vim.uv.fs_copyfile(schema, vim.fs.joinpath(repo, 'schema.toml')))
  local inner = vim.fs.joinpath(nested, 'schema.toml')
  assert(vim.fn.writefile({ 'tables = [' }, inner) == 0)
  local second = query('nested.sql')
  errors = await_results(second, 1, 0)
  assert(errors[bound_line]:find('Invalid schema', 1, true), 'Ignored nearest schema')
  assert(vim.uv.fs_unlink(inner))
  await_results(second, 0, 0)
  vim.cmd('silent write')
  await_results(second, 0, 2)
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
  copy('schemas/schema.toml')
  dofile(vim.fs.joinpath(here, 'sqlws.lua'))
  git_schemas()
  worked_example()
  compare('cli/reports/passing_order_totals.sql', 3, 0)
  compare('cli/reports/failing_left_join_fanout.sql', 3, 2)
  compare('cli/options/bound_override.sql', 4, 0)
end

assert(vim.fn.mkdir(project) == 1)
local ok, err = xpcall(run, debug.traceback)
vim.fn.delete(project, 'rf')
assert(ok, err)
