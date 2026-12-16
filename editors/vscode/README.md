# SQLWS for VS Code and Cursor

Write laws in SQL comments and check them on save. SQLWS uses a local schema
and a bounded solver. It needs no database connection.

## Install

In either editor, run **Extensions: Install from VSIX...** and select the
SQLWS package. The platform-specific VSIX includes `sqlws-lsp` and `sqlws`.
The portable VSIX uses [separately installed tools](https://github.com/iankressin/sqlws/blob/main/docs/lsp.md).

Open a trusted folder with a `schema.toml` file. Open a saved `.sql` file
in **SQL** language mode. The extension leaves regular SQL syntax coloring
to the editor.

## Try a check

Save this `schema.toml` in the folder.

```toml
[[tables]]
name = "orders"
columns = [{ name = "id", type = "int", nullable = false }]
```

Create `orders.sql` beside it and save the following query.

```sql
-- @law not_null(id)
-- @law unique(
--   id
-- )
SELECT id FROM orders
```

The first law passes for up to three rows. The schema permits duplicate IDs,
so the second law fails. Hover over `unique` to see a counterexample. Change
`SELECT` to `SELECT DISTINCT` and save again. Both laws should now pass.

- Type `-- @` above the query to complete directives or `-- @law ` to insert
  a law snippet. Use **Trigger Suggest** if the menu stays closed.
- Hover over a law for syntax, examples and the last check result. Editing
  clears old results. Live diagnostics update as you type.
- Use **SQLWS: Check Saved Query** to rerun verification without editing.
  The same action is available through **Quick Fix...** on saved queries with laws.
- Turn on **Editor: Semantic Highlighting** and **Editor: Inlay Hints** if
  your theme or settings hide directive colors or proofs.

## Configure

| Setting | Meaning |
| --- | --- |
| `sqlws.serverPath` | Absolute path to `sqlws-lsp` in User settings. |
| `sqlws.checkerPath` | Absolute path to `sqlws` in User settings. Editing works without the checker. |
| `sqlws.schemaPath` | Absolute file path or a path relative to the workspace root, such as `db/schema.toml`. |

Leave paths empty for automatic discovery. Each executable is looked up
independently in the bundled tools, on `PATH`, then in Cargo's bin directory.
The server looks for the closest `schema.toml` between the query and its
workspace root. Settings changes restart the server.

If tools were installed while the editor was open, run **SQLWS: Restart
Language Server**. Check the **SQLWS** channel in **View → Output** for
startup errors. Install both tools from the same revision if reports are
incompatible.

## Build and test from a checkout

Use Node.js 22 or later and npm in `editors/vscode`.

```sh
npm ci
npm test
npm run package
npm run package:native
```

`npm run package` creates the portable VSIX. `npm run package:native` also
builds the Rust tools for the host with the
[Rust toolchain](https://github.com/iankressin/sqlws/blob/main/CONTRIBUTING.md#toolchain).
Both commands write the VSIX to this directory.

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
