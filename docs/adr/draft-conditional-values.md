# Conditional values

* Proposed on 2026-12-22
* Extends [ADR 0016](0016-lower-to-existing-ir.md) and [ADR 0019](0019-division-safety.md)

## Context

`CASE` returns the value of the first branch whose condition is TRUE. A FALSE or NULL condition moves on to the next branch. Without an `ELSE`, the result is NULL when no branch matches. PostgreSQL evaluates only the value it returns, apart from constants it may compute while planning.

ADR 0016 asks new syntax to use existing IR. `COALESCE` is the only existing expression that picks between values of any type, and it picks by testing the value itself for NULL. It cannot return a NULL from a chosen branch. `CASE WHEN paid THEN note ELSE 'none' END` is NULL when `paid` is TRUE and `note` is NULL. No combination of existing nodes has these semantics, so `CASE` meets the first case in ADR 0016.

## Decision

Add one IR node, `Case`. It holds a list of conditions with their values, and the value to return when no condition is TRUE.

| SQL | IR |
| --- | --- |
| `CASE WHEN c THEN a ELSE b END` | `Case` with one branch |
| `CASE WHEN c THEN a END` | The same, with NULL as the last value |
| `CASE x WHEN a THEN b END` | `Case` with the condition `x = a`, so a NULL `x` matches no branch |
| `NULLIF(a, b)` | `CASE WHEN a = b THEN NULL ELSE a END` |
| `COALESCE(a, b, c)` | `COALESCE(a, COALESCE(b, c))`, with no new node |

This replaces the expansion ADR 0016 suggests for `NULLIF` in a comparison.

The frontend chooses one type for all the values before it builds the node. An integer beside a numeric becomes numeric. The IR rejects any other mix, so the solver and the evaluator never convert a value. A numeric modifier survives only when every typed value has it.

The solver builds the result from the last branch to the first and tests each condition for TRUE. The evaluator reads conditions in order and evaluates only the value it returns, so an overflow in another branch does not stop it.

Only the PostgreSQL dialect accepts these forms. Other dialects name the construct and reject it.

## Consequences

Every exhaustive match on scalar expressions handles `Case`. The policy check still lists the files that may contain one. The solver's fuzz tests generate `CASE` and compare the results with DuckDB.

A `CASE` can be an aggregate argument, a `FILTER` condition, a `GROUP BY` key or part of `HAVING`, like any other expression. ADR 0019 covers division inside `CASE`.
