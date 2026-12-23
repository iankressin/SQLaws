# ADR 0019. Check division errors from the operands

* Proposed on 2026-12-16

## Context

PostgreSQL raises SQLSTATE `22012` when it evaluates an integer or numeric division with a zero divisor. A query that raises this error has no result rows to check. For example, a global `COUNT(score) / COUNT(*)` asks for zero divided by zero on empty input. A grouped count has no groups on the same input.

## Decision

For a query annotated with `safe_division()`, check each division in the SELECT list. Keep its row or group context, including joins and filters. Project the numerator, the denominator and any second argument of `NULLIF` into separate columns. Each violation probe has its own operands. An unconstrained numeric widening preserves the properties this check needs. Reject unsupported casts.

An error requires a non-NULL numerator other than numeric NaN and a denominator equal to zero. PostgreSQL returns NaN for NaN divided by zero. Positive and negative infinity divided by zero raise the error. A NULL operand prevents evaluation of the strict operator. If the divisor is `NULLIF(d, g)`, zero is removed only when `d = g` is true. A NULL comparison result leaves `d` unchanged.

PostgreSQL can evaluate constant divisions during planning. For `SELECT 1 / 0 FROM players WHERE FALSE`, filtering all rows does not prevent the error. Recognize constant arithmetic, strict operations on a known NULL and a constant first argument that determines a `COALESCE`. Check a constant division once, independently of result cardinality. For row-dependent divisions use the rows reaching the projection. A global aggregate is a row even on empty input.

For a percentage with a filtered or scaled COUNT numerator, check whether a zero denominator forces the unfiltered numerator count to zero. COUNT(*) and COUNT of a non-NULL column are zero only for an empty group. COUNT of a nullable column is zero when the group has no non-NULL value in that column. In that case the numerator must count that same column. Use nullability after joins, including NULL padding.

A FILTER or a single CASE branch with a NULL fallback can only remove counted values. DISTINCT also preserves an empty count. A finite literal times zero is zero. Validate the factors, predicates and count arguments before using the ordinary count in the division probe. Decline arithmetic inside predicates removed by this reduction. For example, PostgreSQL can evaluate a constant addition and raise an overflow before the division. For a zero divisor, the reduced count and the original numerator agree. The reduced projection is private to the zero-divisor check because it can differ from the actual numerator at a nonzero divisor.

Count division tokens in the parsed statement and require one inspected site for each token. Comments and quoted strings do not create sites. Decline a proof when a division is conditional, or in a join condition, a subquery or an aggregate argument. PostgreSQL may not evaluate it there. [Values of divisions and remainders](draft-division-values.md) covers remainders, filters, CTEs, DISTINCT, ordering and limits. A query with no divisions keeps ordinary lowering.

## Consequences

The check is bounded by the schema, axioms and requested row count. It covers zero-divisor errors only. It does not prove overflow safety, quotient precision, or any policy for replacing NULL. Each division reads its operands from a separate plan, so the query keeps its original columns for other laws.

For a failure, report the original expression, input tables and a single row of operands from the failing probe. This works even when the query result would have been empty. The CLI and editor identify those values as division operands. The JSON report carries `division.inputs`, `division.operands` and the witness.
