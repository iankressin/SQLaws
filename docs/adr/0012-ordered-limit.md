# ADR 0012. Ordered LIMIT and ties

* Proposed on 2026-12-15

## Context

The verifier checks bags of output rows. Reordering a bag leaves the laws unchanged. Taking a prefix can change every law that refers to those rows. PostgreSQL leaves the order of rows with equal sort keys unspecified. A law can fail for just one of the possible prefixes.

## Decision

Keep an ordered limit in the relational plan. For a regular projection, apply it to the source rows so a key can refer to a hidden column. For SELECT DISTINCT, remove duplicates from the projection first, then order by the corresponding output columns.

For each present row, count the other present rows that precede it. Keep it if this count is below the limit. Compare keys from left to right. Two NULLs tie. An explicit NULL position takes priority over the direction's default.

Where all keys tie, put rows with a symbolic preference bit first and use slot order within each preference class. For any assignment this defines a total order within the tie, so exactly the available number of places is filled. Conversely, for any legal subset at the cutoff, setting the bit on precisely that subset selects it. This covers every output bag without enumerating permutations. The encoding compares pairs of slots and uses one bit per slot.

The byte offset of a LIMIT literal identifies its occurrence within a statement. Plan copies in probes, the reported result and references to one materialized CTE share the bits for that occurrence. Two separate LIMIT clauses have independent bits even if the text of their queries matches. Reject a NOT MATERIALIZED CTE whose expanded plan contains a limit. Even a wrapper around an earlier CTE can duplicate its choice when PostgreSQL inlines it.

## Consequences

A counterexample records one legal output. Running the query again may return other tied rows. Adding a unique final sort key makes that choice deterministic. A limit at or above the maximum number of available slots cannot exclude a row at that bound.

The model needs an exact comparison for each key. Text collation and opaque ordering are outside the verifier's type model. Unordered limits, offsets and nonliteral counts remain outside the accepted syntax.
