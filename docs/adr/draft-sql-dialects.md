# SQL dialects in the frontend

* Proposed on 2026-12-21
* Extends [ADR 0006](0006-multi-part-table-names.md) and [ADR 0016](0016-lower-to-existing-ir.md)

## Context

Consider `SELECT price FROM offers ORDER BY price DESC LIMIT 1` over two
prices, NULL and 9. PostgreSQL returns NULL. An engine that sorts NULLs last
returns 9. Both parsers may accept the same SQL. The verifier
must resolve that default before it asks whether the result is non-null.

Input values matter too. PostgreSQL permits NaN in a constrained numeric
column. A fixed decimal engine may allow only finite values. Choosing the
wrong domain can invent a counterexample or exclude a real one.

## Decision

Resolve the optional `[session].dialect` once when building a schema. An
omitted setting selects `postgres`. Reject unknown names and incompatible
settings. The schema owns the immutable context used to validate the
catalog and bind axioms. Existing schema-free APIs keep their PostgreSQL
defaults. A caller with a schema uses its context throughout the check.

Use that same context for directive scanning and binding, ordinary and
checked queries, output descriptions, division operands, references and
both passes of application parameter inference. The editor can discover
candidate directives before finding a schema. It must rescan with the
resolved context when it loads or replaces the schema. Keep source spans
in the original SQL, including after a token repair. Assign anonymous
parameters in token order, independent of the order of expression visits.
Only application statements can bind parameters.

### Which decisions belong where

| Area | Shared behavior | Dialect responsibility |
| --- | --- | --- |
| Parsing | One query, token locations, clause checks and diagnostics | Parser configuration, lexical forms, reserved names, token repairs and placeholders |
| Names | Scope, ambiguity checks and alias binding | Quoting, folding, length limits, search order, catalog validation and schema defaults |
| Relations | Projection, filtering, joins, grouping, DISTINCT, CTEs and subqueries where their meanings agree | Accepted forms, visibility of merged columns, and whether separate reads may choose different rows |
| Scalars | Three-valued logic, NULL propagation and equivalent rewrites for predicates | Operator and function availability, literal interpretation, casts, common types, collation, patterns, ranges and temporal rules |
| Aggregates | Group membership, duplicates, empty input and IR result validation | Legal arguments, result widths, numeric scale, rounding and overflow |
| Ordered limits | Explicit NULL placement, visible bags and all legal tie choices | Default NULL placement by direction and accepted count syntax |
| Evidence | Law binding, scoped verification, references and witnesses | Availability of engine-specific checks such as division evaluation and the domain of input values |

A dialect opts into behavior only where the existing model applies. A
parser accepting a construct does not establish support. Reject unmodeled
syntax, coercions, result types, evaluation rules or domains before
verification, including on a descriptor-only or reference path. Keep the
PostgreSQL implementations of temporal literals, ranges, numeric special
values, pattern matching and division checks behind explicit capabilities.

Qualify names before creating IR table identities. A single-catalog
dialect must check every supplied catalog against the selected catalog,
including on column references and wildcards. Resolve omitted parts from
its session settings. Reject cross-catalog references and collisions after
normalization. Treat a dot inside a quoted identifier as data. PostgreSQL
keeps the schema and search-path rules of ADR 0006.

The frontend describes value requirements without importing the solver.
`sqlws-rs` translates them to `InputDomain` once for a verification and uses
that domain for every scoped claim, including symbolic parameters. Check
fixed literals during preparation. A bounded decimal domain must cover
the declared precision and scale. Reject values or parameter types that
cannot be represented faithfully. Never silently clip a declaration or
choose a narrower grid to obtain a proof.

Keep engine selection out of the laws, relational IR and Z3 encoding.
`SqlDialect` in the IR remains a rendering interface. The CLI, JSON
protocol, Node binding and editor use the frontend selection. No new
workspace dependency is needed.

### Adding a dialect

Follow the locality rule of [ADR 0009](0009-laws-as-violation-queries.md).
For example, to add a dialect called `example` with a different default
for descending keys, put its definition in
`crates/frontend/src/dialects/example.rs`. Compose the shared behavior in
`shared.rs` with the new ordering policy. Include parser settings, input
requirements, support metadata and conformance cases in that module.
Append the identifier to the registration in `dialects/mod.rs` so it reads
`register_dialects!(postgres, example);`. The registration supplies both
the module and its public selector. Consumers ask for a capability or a
typed decision. A dialect never imports another dialect.

If a dialect needs a new shared capability, land that capability first.
Keep any change in the meaning of an IR operation subject to ADR 0016.
A new engine with existing capabilities has exactly two production files
in its diff. Documentation and tests may accompany the change.

## Consequences

`just check-policy` checks module membership and registrations against the
parent revision. It rejects extra production changes in an addition and
flags new direct references to dialect names in consumers. This static
check cannot resolve every indirect call or generated expression. Review
those separately. Generate the support table from registry metadata and
test it against the README.

Compare omitted and explicit PostgreSQL selection on plans, output types,
diagnostic spans, verdicts, witnesses and process exit codes. Exercise a
synthetic dialect with one override. For each new engine, record a pinned
version, settings and reproducible cases for values, result types and
rejections. Include NULLs, duplicates, empty inputs, tied limits and
parameter positions. Keep the offline suite independent of a running
engine. DuckDB remains the shared IR oracle under
[ADR 0003](0003-duckdb-sql-oracle.md).

For example, the [PrestoDB 0.300 SELECT rules](https://github.com/prestodb/presto/blob/0.300/presto-docs/src/main/sphinx/sql/select.rst#L614-L620)
put NULLs last in both directions. Its [grammar](https://github.com/prestodb/presto/blob/0.300/presto-parser/src/main/antlr4/com/facebook/presto/sql/parser/SqlBase.g4)
admits `?` in expressions and restricts limit counts. At bound two,
use `same_as` to compare the opening query with a reference that specifies
`NULLS LAST`. The comparison should fail under PostgreSQL and hold under
PrestoDB. Separately, check `finite` on a non-null fixed decimal. Only the
PostgreSQL domain should admit a NaN counterexample.
