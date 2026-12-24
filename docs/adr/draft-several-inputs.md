# Totals over several inputs

* Proposed on 2026-12-23
* Extends [ADR 0009](0009-laws-as-violation-queries.md)
* Applies [ADR 0016](0016-lower-to-existing-ir.md)

## Context

`preserves_sum` compared one input column with one output column. A query that adds the totals of two tables had no totals law. `same_as` could check it only against a second query that adds them correctly.

## Decision

`preserves_sum`, `preserves_count`, `at_most_once` and `at_least_once` take a list of inputs joined by `+`, as in `preserves_sum(store_orders.amount + web_orders.amount -> total)`. The other laws keep their arguments.

### Rules

* Each input's total counts as zero when it is empty or NULL. The law then adds the totals.
* An input listed twice counts twice.
* `by` compares the sum per key. Every input needs a column with the input key's name. A key that one input lacks adds zero for that input.
* `filtered = true` with several inputs reads each input's `WHERE` from the one `SELECT` that reads its table, at any depth. With one input it still reads the top-level `WHERE`. A condition that reads another table excuses nothing. A query that reads an input's table twice exits 2.
* An `[[axioms]]` entry takes one input. Several exit 2.
* A comma between inputs stays a syntax error, because commas separate arguments.

TOML and JSON calls name the first input as before and list the others in `more_inputs`.

### Violation queries

The checks use existing plan nodes, so `sqlws-ir` and the solver do not change.

Without `by`, each input has one total row. One query joins those rows, adds the totals and compares the sum with the output's total.

With `by`, a customer may appear in one input only. For `n` inputs the law has `n + 1` queries:

* One query per input starts from that input's keys. It left joins the totals of the other inputs and of the output, then compares.
* One query finds output keys that no input has and compares their totals with zero.

Every key is in some input or in none, so these queries cover all keys. A key in several inputs is checked more than once, with the same sum each time.

A law with one input produces the same queries as before.

### Alternative

`UNION ALL` of the inputs followed by one `GROUP BY` gives the same totals and needs only two queries for any number of inputs. The plan language gained `UNION ALL` after this design was set. The left joins stay because two tables prove in about a second. Consider the union if laws over many inputs become slow.

## Proof time

Two tables, up to 3 rows per table, on a developer laptop with a debug build under load:

| Law | Time |
| --- | --- |
| `by = customer_id` | 0.6 s |
| `by = customer_id, filtered = true` | 0.6 s |
| `by = customer_id` with foreign keys to a third table | 1.4 s |

## Consequences

A total that subtracts one input from another still needs `same_as`.

The number of queries with `by` grows with the number of inputs, and each query joins all of them.
