# ADR 0018. Compare visible results as multisets

* Proposed on 2026-12-16

## Context

A rewrite can keep the same row count and still change an answer. For example, replacing one of two identical NULL rows with a different value changes the multiplicity of both values. A comparison based on set difference alone misses lost copies.

An ordered limit introduces a second question. Even for fixed table contents, PostgreSQL may select any tied rows at a cutoff. Comparing one particular choice on each side can hide an ambiguous rewrite.

## Decision

Bind a reference SELECT separately, using the same schema and session as the query. The caller supplies its contents through a loader. Only the checked statement declares laws and a bound. Include the tables read by either side and the axioms that constrain them.

Use the same symbolic input tables for both statements. Align visible columns by position. Compare compatible types, promoting integers for comparison with numeric values. Group by the complete row and count every copy. Join those groups with NULL-safe equality on every column. An absent group has count zero. Look for a larger count in each direction. A witness identifies the row and both counts.

For a statement with a limit, compare two evaluations before comparing it with another statement. Give each distinct limit a fresh choice in the second evaluation and retain that mapping throughout the plan. Repeated references to one materialized CTE therefore still share a choice within an evaluation. A difference in hidden sort keys alone is immaterial.

A sole LIMIT 0 always gives an empty bag. A single LIMIT on a grouped result also needs no second evaluation when the ordering includes every grouping column. SQL forms one group per distinct tuple of keys, even if some are NULL. An ungrouped aggregate has only one result row. Keep the full comparison for partial grouping keys, nested cutoffs and repeated reads of a limited CTE.

A claim can have a prerequisite. Verify it under the same axioms through the entire requested bound first. If a tie can change the visible bag, report the comparison as inconclusive. A counterexample at a smaller bound to the main comparison must not mask that result. The other laws in the check keep their own verdicts. Reject conditional axioms.

The editor uses its background reader for references. When checking a saved comparison, it sends the validated query, schema and references to the checker over stdin. The checker compares this input with the same text it uses for verification. An intervening edit that is reverted before the check finishes cannot supply a proof for a different input. Changes observed at dispatch or completion also invalidate the check.

## Consequences

Row comparison reuses grouping, joins, projection and the [ordered limit model](0012-ordered-limit.md). A new scalar operation selects the first non-NULL argument of binary `COALESCE`. It supplies a zero count for missing groups and also models SQL defaults in rewrites.

Ordinary display order and output names are independent of equality. The `returns` law checks names, order of columns and types. Passing a result comparison establishes equivalence only within the specified input bound.
