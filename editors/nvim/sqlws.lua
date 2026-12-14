local sqlws_group = vim.api.nvim_create_augroup('sqlws_hints', { clear = false })

vim.lsp.config('sqlws', {
  cmd = { 'sqlws-lsp' },
  filetypes = { 'sql' },
  root_dir = function(buf, on_dir)
    on_dir(vim.fs.root(buf, '.git') or vim.fs.root(buf, 'schema.toml'))
  end,
  on_attach = function(client, buf)
    vim.lsp.completion.enable(true, client.id, buf, { autotrigger = true })
    local hints = vim.lsp.inlay_hint
    local filter = { bufnr = buf }
    if not vim.b[buf].sqlws_attached then
      hints.enable(true, filter)
      vim.b[buf].sqlws_attached = true
    end
    vim.api.nvim_clear_autocmds({ group = sqlws_group, buffer = buf })
    vim.api.nvim_create_autocmd('BufWinEnter', {
      group = sqlws_group,
      buffer = buf,
      callback = function()
        if vim.lsp.buf_is_attached(buf, client.id) and hints.is_enabled(filter) then
          hints.enable(false, filter)
          hints.enable(true, filter)
        end
      end,
    })
  end,
})

vim.lsp.enable('sqlws')
