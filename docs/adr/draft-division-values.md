# Values of divisions and remainders

* Proposed on 2026-12-22
* Extends [ADR 0015](0015-average.md), [ADR 0016](0016-lower-to-existing-ir.md) and [ADR 0019](0019-division-safety.md)

## Context

ADR 0019 checks a divisor for zero but gives the quotient no value. A query with division can therefore use no other law. Teams want to check the grain, row count and result of the same query.

## Decision

### Operators

Add three scalar operators to the IR.

| Operator | Result |
| --- | --- |
| Division | Two integers drop the fraction, so `-7 / 2` is `-3`. Numerics round as PostgreSQL does. |
| Remainder | Two integers only. The result has the sign of the dividend, so `-7 % 2` is `-1`. |
| `NULLIF` | The first operand, or NULL if the two are equal. An integer compared with a numeric becomes a numeric. |

Each needs its own operator under the first case of ADR 0016. The IR has addition and subtraction only, so no mix of its nodes divides two columns. It has no conditional either, so none can turn a chosen value into NULL. All three work on one row, so they do not depend on empty inputs or repeated rows. A NULL operand of a division or remainder gives NULL, even over zero.

As elsewhere, integers have no upper limit. The check does not cover overflow.

### Numeric scale

PostgreSQL picks the number of places from both operands, including trailing zeros that our decimals drop. The frontend follows the display scale of each expression and stores the larger one in the operator. Rounding then follows ADR 0015.

Leave the quotient without a value when that scale is unknown. This covers unconstrained numerics, AVG, another numeric quotient, and a `COALESCE` whose arguments have different scales. It also covers a SUM whose result is `bigint` or `numeric` depending on a column width the schema does not state. Reject `%` on numerics.

### Quotients without a value

Such a query still runs every law that does not read the quotient. `returns` sees its name and type. A read by the query or by a law is an error that names the quotient and the reason. A counterexample leaves the column out.

### Rows that raise

Each division has its own operand plan, so the query keeps its columns. Read the rows after WHERE and grouping but before DISTINCT, ordering and LIMIT. For a division in WHERE, read the rows before the filter, because PostgreSQL may test conditions in any order. Count a CTE once if the query refers to it. PostgreSQL can skip a CTE column that nobody reads, so the check can report a zero divisor that some plans avoid.

Reject a division in a join condition, a subquery, an aggregate argument, a CASE, a later `COALESCE` argument, or under OR. PostgreSQL may not evaluate it.

### Two checks for each bound

A symbolic divisor makes the arithmetic nonlinear. First replace each such quotient by an unknown function of its operands and state only facts that hold for every rounded result. Do not exclude inputs that raise. If no violation exists, the law holds for every result PostgreSQL can return, because the real quotient is one of the functions allowed.

If a violation exists, search again with exact quotients over a small set of divisors, and require that no division raises. A violation found here is real and runs on PostgreSQL without an error. If only the first search finds one, try the larger bounds. If none gives a real violation, report the check as inconclusive with exit code 2. It never passes.

An error can also leave a law without an answer. `on_empty` is inconclusive if a division can raise on empty tables. `same_as` is inconclusive if one statement can raise on inputs where the other returns a result.

## Consequences

Queries without division or remainder keep their single search and the same constraints. Queries with division can take twice as long at each bound. An inconclusive result usually means the divisor needs a guard such as `NULLIF`.

DuckDB can check integer results. It returns floating point for numeric division, so PostgreSQL supplies the numeric cases.
