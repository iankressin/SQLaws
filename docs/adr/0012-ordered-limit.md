# ADR 0012. Ordered LIMIT and ties

* Proposed on 2026-12-15

## Context

The verifier checks bags of output rows. Reordering a bag leaves the laws unchanged. Taking a prefix can change every law that refers to those rows. PostgreSQL leaves the order of rows with equal sort keys unspecified. A law can fail for just one of the possible prefixes.

## Decision

Keep an ordered limit in the relational plan. For a regular projection, apply it to the source rows so a key can refer to a hidden column. For SELECT DISTINCT, remove duplicates from the projection first, then order by the corresponding output columns.

For each present row, count the other present rows that precede it. Keep it if this count is below the limit. Compare keys from left to right. Two NULLs tie. An explicit NULL position takes priority over the direction's default.

Where all keys tie, put rows with a symbolic preference bit first and use slot order within each preference class. For any assignment this defines a total order within the tie, so exactly the available number of places is filled. Conversely, for any legal subset at the cutoff, setting the bit on precisely that subset selects it. This covers every output bag without enumerating permutations. The encoding compares pairs of slots and uses one bit per slot.

The byte offset of a LIMIT literal identifies its occurrence within a statement. Plan copies in probes, the reported result and references to one materialized CTE share the bits for that occurrence. Two separate LIMIT clauses have independent bits even if the text of their queries matches. Reject a NOT MATERIALIZED CTE whose expanded plan contains a limit. Even a wrapper around an earlier CTE can duplicate its choice when PostgreSQL inlines it.

## Cutoff coverage

Before checking `deterministic()` or `same_as`, require enough capacity for each positive LIMIT to exclude a row. Inspect the input of every LIMIT in the checked plan, including subqueries and shared CTEs, and in each reference used by the law. Use one bound for both statements. The CLI override takes precedence over the checked file’s `@bound`, then the schema’s `max_bound`, then the default of three. Reference directives have no effect.

A scan can supply at most the bound. Filters, projections, renames, DISTINCT and grouped aggregates inherit their input ceiling. A global aggregate emits one row even on empty input. Multiply the two ceilings for an inner join. For a left join, use at least one for the right factor. An anti join retains the left ceiling. A semijoin also retains it unless the right input has zero capacity, in which case no left row can match. A LIMIT caps its output at its count. Saturate products above the range of LIMIT counts. These ceilings describe capacity. Predicates, duplicate values and axioms may reduce actual row counts.

Skip LIMIT 0 and any cutoff whose input can never exceed its count, such as LIMIT 1 on a global aggregate or LIMIT 5 over LIMIT 2. Still check the inner cutoff. When the current ceiling is too small, use binary search to find the first bound where the input ceiling exceeds the count. The ceilings are nondecreasing. At a scan bound of count plus one, further increases cannot turn a redundant cutoff into one that excludes a row. Report the largest requirement across the statements and exit 2 before solving. This keeps the caller in control of verification cost and avoids a passing result based on an untested cutoff.

At bound three, LIMIT 3 on players or on groups of players needs bound four. Four players can expose a tie at the cutoff or a difference between the three highest and three lowest players. A join of two scans can supply four rows already at bound two. Once the bound is sufficient, the usual tie checks still apply.

## Consequences

A counterexample records one legal output. Running the query again may return other tied rows. Adding a unique final sort key makes that choice deterministic. A limit at or above the maximum number of available slots cannot exclude a row at that bound.

The model needs an exact comparison for each key. Text collation and opaque ordering are outside the verifier's type model. Unordered limits, offsets and nonliteral counts remain outside the accepted syntax.
