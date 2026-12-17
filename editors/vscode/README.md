# SQLWS for VS Code and Cursor

Check whether a join duplicates rows, a filter drops records or an aggregate
changes a total. Write the properties you expect as SQLWS laws above a
`SELECT`. Save the file to see a proof up to a row bound or a small example
that breaks a law.

SQLWS works locally from a `schema.toml` file. It needs no database connection.

## Get started

Search for `@id:IanGuimaraes.sqlws` in the Extensions view and install
**SQLWS — SQL Query Verification**. For a downloaded package, run
**Extensions: Install from VSIX...** instead.

If you installed `iankressin.sqlws` from the website, uninstall that copy
first. The store release has a new publisher ID, so the editor treats it as
a separate extension. Your `sqlws.*` settings still apply.

The **Apple silicon Mac** package includes the language server and checker.
If you use the **portable package** on any platform, install the tools with
[Rust](https://rustup.rs/). The language server provides highlighting,
completion and live diagnostics. The checker runs verification on save.

```sh
cargo install --locked sqlws-lsp sqlws
```

Open a trusted folder and a saved `.sql` file in **SQL** language mode. If
you installed the tools while the editor was open, run **SQLWS: Restart
Language Server**.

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

Check the **SQLWS** channel in **View → Output** for startup errors. If you
see an incompatible report, reinstall both tools from the same release.

See the [SQLWS reference](https://github.com/iankressin/sqlws#reference)
for more laws, schema examples and supported SQL.
