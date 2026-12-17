# Rust library and CLI dependencies

* Status: Proposed
* Date: 2026-12-17
* Amends [ADR 0001](0001-workspace-boundaries.md) and [ADR 0011](0011-language-server.md)

## Context

Rust tests need to check a query builder in process. Files, application queries
and the Node binding need consistent proofs, counterexamples and diagnostics.
Keeping this work in the command package makes every Rust test compile the
argument parser and terminal renderer.

## Decision

The `sqlws-rs` library connects the frontend to the solver. `AnnotatedQuery`
prepares statements with inline laws. `Verifier` accepts laws separately.
Both paths use the same solver call and witness reporting. Rust applications
import `sqlws_rs` and opt into `schema`, `sqlx`, `diesel` or `sea-orm` as needed.
The schema macro reads the file through the frontend at compile time.

The `sqlws` executable owns files, command arguments, JSON transport and
terminal output. The CLI and the private `sqlws-node` Node-API binding each
depend directly on `sqlws-rs`. Both use its `typescript` feature for schema
generation. Only `sqlws-node` depends on napi-rs. The editor calls
`sqlws check --format json` and can parse and bind SQL without linking Z3.

## Consequences

Applications can inspect structured reports without installing the CLI.
Rust tests that use the library link the solver. Cargo builds the optional
adapters only for consumers that enable their features.

`cargo deny` restricts direct solver use to `sqlws-rs`. `just library-isolation`
checks the default library, Node binding and CLI dependency trees. `just test` compares the
two verification paths and also runs the library with every adapter enabled.
