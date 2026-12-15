# ADR 0015. Decimal rounding for AVG

* Proposed on 2026-12-15

## Context

[PostgreSQL AVG](https://www.postgresql.org/docs/17/functions-aggregate.html) of integer and numeric columns returns a numeric value. For inputs 1, 0, 0 the result is 0.33333333333333333333. Adding the result to itself three times falls short of 1. A solver that always used the exact fraction could incorrectly prove equality with the sum.

The number of places can depend on stored trailing zeros. For example, making the first input a numeric with 24 places changes the result to 0.333333333333333333333333. Our canonical decimals preserve the value but discard trailing zeros.

## Decision

Support integer columns and numeric columns with a known precision and scale. Preserve numeric modifiers on scans, direct column projections, renames, joins and grouping keys. Reject unconstrained numeric arguments and computed numerics whose scale is unavailable. Use the existing mathematical integer domain, including its overflow limitation.

Compute the sum S and non-NULL count n with the same group membership as SUM and COUNT. Empty groups give NULL. NaN propagates through the sum. Constrained numeric columns cannot contain infinity. Only the finite part needs division. When at most one row can contribute, the sum already equals the result. If the argument is a grouping key, use the representative key as the mean. The average of a repeated fixed-scale value is exactly representable, and a NULL key gives an all-NULL group.

### Finding the source scale

A value can retain its scale after an explicit `::numeric` cast or a `JOIN USING` drops its declared modifier. Track the exposed modifier in SQL scopes and the value's known scale in the plan. When two numeric declarations differ, the merged column has no modifier. For an inner join [PostgreSQL prefers an input without a relabel](https://github.com/postgres/postgres/blob/REL_17_STABLE/src/backend/parser/parse_clause.c#L1553-L1615). Use the right value if only the left input has a modifier. Otherwise use the left value. Left joins always use the left value. This distinction also applies when a CTE feeds another join.

### Choosing the precision

PostgreSQL's [select_div_scale](https://github.com/postgres/postgres/blob/REL_17_STABLE/src/backend/utils/adt/numeric.c#L9320-L9377) uses base 10000. For a nonzero magnitude, the weight is the exponent of its leading base-10000 digit. Start with the difference of the weights of |S| and n. Subtract one if the first digit of |S| is less than or equal to that of n. Call this estimate q.

Let B be 10000 and let u be the largest power of B no greater than n. Put D = (floor(n / u) + 1) × u. Then q is the greatest integer j for which |S| ≥ D × Bʲ. At the difference of the weights, this inequality holds precisely when the first numerator digit exceeds the first denominator digit. It always holds one weight lower and fails one weight higher. For counts below 10000, D is just n + 1.

Take the input display scale s to be zero for integers and the greater of zero and the declared scale for numerics. The number of output places is min(1000, max(s, 16 − 4q)). For a zero sum every possible scale gives zero.

### Bounding the choices

A nonzero sum lies on the input's decimal grid and has magnitude at least 10⁻ˢ. Its weight is at least −ceil(s / 4). The weight of the row bound gives an upper bound for the weight of n. Start one weight below their difference and test successive thresholds until the output scale reaches s. This covers even arbitrarily large integer sums.

Choose |S| / n with a balanced tree of tests on the actual count. Each denominator is a positive constant no larger than the number of candidate rows. The zero-count branch is immaterial because its result is NULL. At each candidate scale r, use floor((|S| / n) × 10ʳ + 0.5) / 10ʳ. Restoring the sign gives half-away-from-zero rounding. This keeps the arithmetic linear and introduces no fresh choices between repeated probes.

## Consequences

The number of constant divisions per group grows with the number of candidate rows, including join products. The number of rounding choices depends on the input scale and the row bound. PostgreSQL supplies the reference results for the rounding tests. DuckDB returns a floating-point average for these inputs, so it cannot serve as a decimal oracle.
