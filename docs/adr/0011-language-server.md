# ADR 0011: Independent SQLWS language server

* Status: Accepted
* Date: 2026-12-14
* Amends [ADR 0001](0001-workspace-boundaries.md)

## Context

Editors need SQL parsing and law binding while a user types. Installing the editor
tools should work without Z3, and installing the verifier should work without an
LSP implementation.

## Decision

We will ship `sqlws-lsp` and `sqlws` as separate binary packages. Each builds, tests
and installs independently. The server may depend directly on `sqlws-frontend` and
`sqlws-ir`. The frontend owns parsing and law binding. The server owns the editor
protocol, document state and presentation. Only the CLI links the solver.

For verification of saved queries the server will invoke a separately installed
`sqlws check --schema <path> --format json <query>` subprocess. The contract is
the [CLI exit status and JSON report](../../README.md#cli-usage--exit-codes) on
stdout. Status 0 reports proofs, 1 reports at least one violation and 2 indicates
an error. Editing features can run without a working checker.

## Consequences

The binaries can be updated independently, so the server must handle a missing
checker or an incompatible report. `deny.toml` permits only the CLI and language
server to consume the frontend. `just policy` runs `just lsp-isolation` to keep
the CLI, solver, Z3, DuckDB and terminal dependencies out of the server's normal,
build and test graphs. It also keeps the server and its LSP libraries out of the
CLI's normal and build graphs.
