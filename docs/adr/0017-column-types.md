# ADR 0017. Column types carry their modifiers

* Proposed on 2026-12-16

## Context

Before this decision the IR described a column by `SqlType` alone. A numeric column's precision and scale lived in a separate `numeric_typmod` field. That field was copied into `ColumnDef`, `OutputColumn` and the solver's `SymColMeta`. Each layer had its own rules for passing it along through scans, projections, joins and aggregates. The collation was a single session setting that the frontend checked in two places. PostgreSQL describes every expression by type, type modifier and collation together.

## Decision

The IR describes every column with `ColumnType { sql, typmod, collation }`. `ColumnDef` and `OutputColumn` carry it. The solver keeps no schema of its own: every encoded relation holds the IR `OutputSchema` computed by `scan_qualifier`, `project_schema`, `join_schema`, `aggregate_schema` and `rename_schema`. So only validation decides how a modifier propagates. A plain column reference keeps it. MIN and MAX keep their argument's modifier. Every other expression and aggregate drops it.

In the IR, `typmod` is the scale the solver can rely on for stored values. AVG needs exactly this. As [ADR 0015](0015-average.md) explains, it can differ from the modifier that SQL name resolution sees. `v::numeric` and `JOIN USING` over differing declarations drop the declared modifier, but the values keep their scale. The frontend keeps tracking the declared modifier in its scopes, because PostgreSQL uses it to resolve names:

* which input a `JOIN USING` column refers to;
* whether an `ORDER BY` key matches a `SELECT DISTINCT` item;
* whether a relabeled grouping key makes a bare column legal.

The schema loader gives every `text` column the session collation, the way PostgreSQL columns take the database default. Text comparisons stay a separate `TextBefore` operator, so [ADR 0013](0013-text-order.md) is unchanged. The IR expressions are untyped, so a collated `Lt` would make the solver type every comparison to know whether ordered text ranks are needed. `TextBefore` makes that need visible in the plan.

## Consequences

A new modifier, such as `varchar(n)`, `timestamp(p)` or a per-column `COLLATE`, is a new `ColumnType` field plus one rule in validation. The solver and the laws pick it up through the shared schema functions. Folding the declared modifier into the IR would need a relabel node and a second scale field. That would duplicate what the frontend scopes already model, so the declared modifier stays in the frontend until a feature needs it in the plan.
