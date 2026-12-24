# Multiply integers and numerics

* Proposed on 2026-12-22
* Extends [ADR 0005](0005-numeric-type.md) and [ADR 0016](0016-lower-to-existing-ir.md)

## Context

A query cannot multiply a price by a quantity. No combination of existing IR nodes means
`a * b`: repeated addition covers only a constant integer factor. The first case of ADR 0016
applies, so the IR needs a new operator.

PostgreSQL 16 gives these results:

* `int * int` is an integer. A product with a `numeric` operand is `numeric` without a
  precision or scale. NULL times anything is NULL.
* NaN times anything is NaN, and an infinity times zero is NaN. An infinity times any other
  value is an infinity with the sign of the product.
* A `numeric` product keeps at most 16383 fractional digits and rounds half away from zero.
  `1e-10000 * 1e-10000` is 0.

## Decision

We will add `BinaryOp::Mul`. The solver and the law evaluator follow the rules above. As with
`+` and `-`, sqlws does not check overflow.

The solver tracks how many fractional digits each value can have. A product that cannot exceed
16383 is exact. This covers integers, literals, `numeric(p,s)` columns, and an unconstrained
`numeric` times an integer.

Any other product can round, and exact arithmetic would then prove false claims. For example,
`WHERE x * x = 0 AND x <> 0` can return rows. We check such a query in two steps:

1. Allow any rounding error up to 10^-30 that depends only on the size of the product and keeps
   its sign. PostgreSQL's error is always one of these, so if no violation exists, the law is
   proven.
2. Otherwise look for a violation in which unconstrained inputs have at most 30 fractional
   digits. No product rounds there, so the counterexample is real.

If neither step decides, the law is inconclusive, and the other laws keep their own verdicts. A later
bound can still find a violation. A product that could exceed 16383 digits even with short inputs is
also inconclusive.

Z3 5.4.1 can report a solution to `n * n = 2.25` over integers that breaks its own assertions.
We check each model against the assertions and report "unknown" when one fails.

### Alternatives considered

* Exact rounding in Z3. The constant 10^16383 made simple queries run for more than ten seconds.
* Rejecting products of unconstrained `numeric` values. Most of these queries have a clear verdict.

## Consequences

* 72 checks over eight law shapes, three column types and bounds 1 to 3 take 0.28 s in total in
  a debug build.
* Queries without `*` keep the same SMT2, which the existing snapshots check.
* Some laws over unconstrained `numeric` products are inconclusive. Declaring `numeric(p,s)`
  avoids this.
* `AVG` over a product stays rejected because its scale is unknown.
