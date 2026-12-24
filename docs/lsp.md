# Check SQLWS laws in your editor

## VS Code and Cursor

Search for `@id:IanGuimaraes.sqlws` in the Extensions view. The [SQLWS extension](../editors/vscode/README.md)
is available on [Visual Studio Marketplace](https://marketplace.visualstudio.com/items?itemName=IanGuimaraes.sqlws)
for VS Code and [Open VSX](https://open-vsx.org/extension/IanGuimaraes/sqlws)
for Cursor. If Cursor doesn't list the version you need yet, download the VSIX
from Open VSX and run **Extensions: Install from VSIX...**.

If you installed `iankressin.sqlws` from the website, uninstall it before
installing `IanGuimaraes.sqlws` so that only one language client starts.

The Apple silicon Mac package includes both tools. With the portable package,
install the language server and checker with `cargo install --locked sqlws-lsp sqlws`.

Open a trusted folder and a file in **SQL** language mode. Try the
[sample query](#try-a-check). Type `-- @` for directives and `-- @law ` for law
snippets. Hover over a law for examples and results. Run **SQLWS: Check Saved
Query** to repeat a check. Editing clears the previous results.

Set `sqlws.schemaPath` to override schema discovery. Use **User** settings
for `sqlws.serverPath` and `sqlws.checkerPath` to override either executable
with an absolute path. Check **Output → SQLWS** for startup errors.

### Build and install a VSIX

From the repository root, build a VSIX for your machine with Node.js 22+
and the [Rust toolchain](../CONTRIBUTING.md#toolchain).

```sh
cd editors/vscode
npm ci
npm run package:native
```

Run **Extensions: Install from VSIX...** and select the generated
platform-specific file in `editors/vscode`. It includes both tools. For a
portable VSIX, use `npm run package` and [install the tools separately](#install-the-tools-separately).

### Test the extension from a checkout

From `editors/vscode`, run `npm test` to test tool discovery.
Run `npm run test:editor` to build the Rust tools and test the extension.
It downloads stable VS Code by default and uses a temporary profile and
workspace. Set `SQLWS_TEST_EDITOR` to the full path of a local editor
executable to test another build. On macOS, test Cursor with the following
command.

```sh
SQLWS_TEST_EDITOR=/Applications/Cursor.app/Contents/MacOS/Cursor npm run test:editor
```

To test an installed copy, set `SQLWS_TEST_EXTENSION` to its absolute
extension directory. The test verifies that both bundled programs are
executable. For the portable package, run `npm run test:editor -- --portable`
with the same variable set to the portable installation. That test puts
the checkout's release tools on the test editor's `PATH`.

## Install the tools separately

Install the language server from the repository root for directive highlighting,
completion, hover help and live diagnostics. Editing works without Z3.

```sh
cargo install --locked --path crates/lsp
```

To verify laws when you save a query, install the checker separately from the
same checkout.

```sh
cargo install --locked --path crates/cli
```

Make sure your editor can find `sqlws-lsp` and, for verification, `sqlws` on
`PATH`. The executables can live in different directories.

## Neovim 0.11 or later

Paste the contents of [sqlws.lua](../editors/nvim/sqlws.lua) into your
`init.lua`. To try it for one session, start Neovim at the repository root and run
`:source editors/nvim/sqlws.lua`. The configuration enables native completion
and inlay hints for SQL buffers. When you return to a hidden buffer, enabled
hints refresh to reflect checks and schema changes that happened while it
was hidden. Hints you switched off stay off. The configuration leaves your
keymaps and SQL highlighting in place. Files without SQLWS directives stay quiet.

## Try a check

Save [the example schema](../crates/cli/tests/fixtures/schemas/schema.toml) as
`schema.toml` in a new directory. Create `orders.sql` beside it and save this
query.

```sql
-- @law unique(order_id)
-- @law not_null(order_id)
-- @law preserves_sum(
--   orders.amount -> total_amount
-- )
SELECT o.order_id, o.amount AS total_amount
FROM orders o
LEFT JOIN payments p ON o.order_id = p.order_id
```

An order can match several payments. Each match repeats the order ID and
amount, so the first and third laws fail. The ID still comes from the
non-null column on the left. The second law shows **Proven up to 3 rows/table**.
That proof covers inputs with at most three rows in each table. A law that
sqlws cannot decide shows a warning with the reason.

In Neovim, use the following controls.

- Press `K` on `unique` to see the syntax, an example, the violation, both
  input tables and the query output. Hover also shows proofs when hints are off.
- In a header comment, type `-- @` for directives. Type a space after
  `-- @law` for law names. Press `Ctrl-Y` to accept a completion.
- Edit the query to clear old results. Live diagnostics update as you type.
  Save to check again, or run `:lua vim.lsp.buf.code_action()` and choose
  **SQLWS — Check saved query** to rerun a check on an unchanged file.

## Schema and checker paths

The server looks for the nearest `schema.toml` from the SQL file's directory
up to the workspace root. In Neovim the nearest `.git` sets that boundary.
Deleting a nested schema lets the server fall back to another schema in the
same checkout. Outside Git, Neovim uses the nearest `schema.toml` directory.
To override either path, add the fields you need to
the `vim.lsp.config('sqlws', { ... })` table before enabling the client.

```lua
init_options = {
  schemaPath = 'db/schema.toml',
  sqlwsPath = vim.fn.expand('~/tools/bin/sqlws'),
},
```

`init_options.schemaPath` accepts an absolute path or a path relative to the
workspace root. Without a workspace root, relative paths start at the query's
directory. Set `init_options.sqlwsPath` to the absolute path of the checker.
Restart the client after changing these options.

Verification requires regular files for the query and schema. The saved SQL
must match the buffer, including the presence or absence of a final newline.
Line ending styles can differ. If a save reports a mismatch, check the final
newline and save again. For a read error, check the file and its permissions.
The server accepts schemas and JSON reports up to 64 MiB each.

If the server does not attach, run `:checkhealth vim.lsp` in the SQL buffer
and check that Neovim can find `sqlws-lsp`. If a save shows **Check unavailable**,
editing features still work. Install the checker or correct its path. If the
JSON report is incompatible, reinstall both programs from the same revision.
Save again or use the code action to retry.

## Other editors

Register `sqlws-lsp` as a stdio language server for file-backed SQL documents.
Use a workspace root containing the schema and queries. Pass `schemaPath` or
`sqlwsPath` in `initializationOptions` if needed. Enable semantic tokens and
inlay hints, and send save notifications to trigger verification.
