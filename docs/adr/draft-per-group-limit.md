# Cutoffs per group

* Status: Proposed
* Date: 2026-12-22
* Amends [ADR 0012](0012-ordered-limit.md)

## Context

`SELECT DISTINCT ON` and a filter on `row_number()` keep the first rows of each
group. When rows tie at the cutoff, PostgreSQL may keep any of them. An anti
join that looks for a better row keeps every tied row. The ordered limit of ADR
0012 cuts the whole result. No combination of existing nodes makes one choice
per group, which is the first case of [ADR 0016](0016-lower-to-existing-ir.md).

## Decision

Give the ordered limit a list of partition expressions. An empty list keeps the
meaning of ADR 0012. Otherwise each row competes only with rows whose partition
values are not distinct from its own, so NULLs form one group. Sort keys may be
empty when the partition is not.

Keep one preference bit per slot. Groups share no rows, so one assignment of
the bits can select any legal subset in every group at once.

`DISTINCT ON (keys)` is a cutoff of one per group on the rows before
projection. A later LIMIT is a second cutoff with its own identity. A filter
`rn = 1`, `rn <= n` or `rn < n` on a `row_number()` column places the cutoff
below the query that defines the column. Other filters run after it.

The row number is never a value in the plan. A query that returns it, or uses
it outside one top-level AND term, exits 2.

## Cutoff coverage

A cutoff per group can keep every input row, so its row ceiling is that of its
input, or zero when the count is zero. The bound check of ADR 0012 still
applies: the input must be able to exceed the count, as when all rows fall in
one group.

## Consequences

The encoding still compares pairs of slots and adds one equality per partition
key to each pair. Other window functions remain outside the accepted syntax.
