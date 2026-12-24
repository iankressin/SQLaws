# Round numeric casts with their own operators

* Proposed on 2026-12-22
* Applies [ADR 0016](0016-lower-to-existing-ir.md)

## Context

`quantity::numeric` is exact. Adding `NUMERIC '0'` to an integer returns the same value as a `numeric` and keeps NULL, so this cast needs no new IR. `price::int` and `price::numeric(10,2)` round. The existing nodes can add, subtract, negate and compare numbers, but none of them rounds. This is the first case of ADR 0016: no combination of existing nodes has the same SQL semantics.

These casts can also raise an error. PostgreSQL raises one when it casts NaN or an infinity to an integer, casts an infinity to `numeric(p,s)`, or rounds to a value with more than `p - s` integer digits. A query that raises an error returns no rows, so a law has no result to judge.

## Decision

Add two unary operators to the IR, `CastToInt` and `CastToNumeric(p,s)`. Both take a `numeric` operand. The frontend widens an integer operand first. The result can be NULL only when the operand can.

Both round half away from zero. For `x >= 0` the result is `floor(x * 10^s + 1/2) / 10^s`. For `x < 0` it is the negative of the result for `-x`. The scale `s` is 0 for integers and can be negative for `numeric(p,s)`. NULL stays NULL, and NaN stays NaN in `numeric(p,s)`. The scale is a constant, so the solver's arithmetic stays linear.

`smallint`, `int` and `bigint` all map to the mathematical integers that sqlws already uses. The check does not report a result that is out of range for its integer type.

### Casts that raise an error

Laws judge only the results a query returns. The solver gives a cast that raises an error a non-NULL stand-in value, so a PASS covers every database on which the query returns a result.

A FAIL must show a database on which the query returns a result. When a query with a rounding cast breaks a law, the solver searches again and requires that no rounding cast raises an error on a row that reaches it. A FAIL reports the database from this second search. If the second search finds none within the row bound, the law is inconclusive, and the other laws keep their own verdicts. PostgreSQL can skip a cast, so the first database may still be a real failure. The message advises filtering out the rows that raise the error or adding a `finite` axiom.

## Consequences

A PASS does not say that the casts succeed. The README lists cast errors with integer overflow as unchecked.

A query with a rounding cast needs the second search only after it breaks a law. A query without one produces the same SMT-LIB text as before.

The law evaluator returns an error for a cast that raises one, so a test that replays a counterexample rejects a database on which a cast fails.
