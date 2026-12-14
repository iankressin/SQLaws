vim.lsp.config('sqlws', {
  cmd = { 'sqlws-lsp' },
  filetypes = { 'sql' },
  root_markers = { 'schema.toml', '.git' },
  on_attach = function(client, buf)
    vim.lsp.completion.enable(true, client.id, buf, { autotrigger = true })
    vim.lsp.inlay_hint.enable(true, { bufnr = buf })
  end,
})

vim.lsp.enable('sqlws')
