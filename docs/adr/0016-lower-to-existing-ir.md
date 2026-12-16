# ADR 0016. Lower new syntax into existing IR

* Proposed on 2026-12-16

## Context

Each IR variant has to be handled by validation, display, the solver encoding, the concrete law evaluator, the fuzz renderer and every pass that walks plans. In the ten PRs from #69 to #79, the three that reused existing IR (ORDER BY, IN lists, scalar comparisons) each changed 8 to 15 files and touched no human-owned code. The seven that added IR variants each changed 14 to 32 files and needed approval for `crates/ir`. BETWEEN, JOIN USING, IN lists and scalar subqueries already lower to comparisons, equi-joins, disjunctions and semi joins.

## Decision

New SQL syntax lowers into existing IR unless its Z3 encoding has to differ. The frontend adds a rewrite rule, an operator row or a function row, as described in AGENTS.md.

An IR variant is added only when one of these holds:

* No combination of existing nodes has the same SQL semantics, including NULLs, empty inputs and duplicate rows.
* The combination exists but its encoding cannot be bounded, for example because it duplicates an input per occurrence. A dedicated node can then encode the same semantics with fewer constraints, as `Limit` does for every legal tie choice.
* The solver needs facts the plain form hides. `TextBefore` is an example: it tells the text domain that ordered ranks are needed.

The PR that adds the variant states which case applies.

Examples that fit existing IR:

* `x BETWEEN SYMMETRIC a AND b` is `(x >= a AND x <= b) OR (x >= b AND x <= a)`.
* `x IS DISTINCT FROM y` is `(x IS NULL AND y IS NOT NULL) OR (x IS NOT NULL AND y IS NULL) OR (x IS NOT NULL AND y IS NOT NULL AND x <> y)`. Each disjunct is TRUE or FALSE, never UNKNOWN, because `FALSE AND UNKNOWN` is FALSE. `IS NOT DISTINCT FROM` is the `NOT` of that.
* `x = ANY (list)` is an IN list.
* `NULLIF(a, b)` in a comparison expands by cases.
* `x <> ALL (subquery)` is `NOT IN` with its NULL rule.

## Consequences

A typical new construct touches a frontend table or rewrite rule, a fixture with `-- check:` headers, and the generated README row. Constructs whose encoding must differ still need IR, solver and evaluator changes. The traversal (`RelationalExpression::inputs`, `ScalarExpression::children`) and the aggregate encoder keep those changes local.

A lowering into existing IR can make a plan larger than a dedicated node would. When that becomes a solver-time problem, the second case above applies and the change is made deliberately.
