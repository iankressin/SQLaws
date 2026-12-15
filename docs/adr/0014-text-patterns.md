# ADR 0014. Text patterns in a bounded database

* Proposed on 2026-12-15

## Context

A string may satisfy several [PostgreSQL LIKE patterns](https://www.postgresql.org/docs/17/functions-matching.html#FUNCTIONS-LIKE) at once. Merely choosing a truth value per predicate would admit impossible combinations. Sampling a few spellings risks missing a counterexample. For example, three distinct strings match `ILIKE 'k'` under the builtin C.UTF-8 locale. Two match `ILIKE 'a'`.

## Decision

Use the same matcher to generate text values and replay predicates. Keep the default backslash escape. Each underscore consumes one Unicode scalar value. A percent sign can advance without consuming input, or consume a character and remain active. Track all reachable pattern positions, including both choices for a percent sign. Success requires reaching the end of the pattern at the end of the string.

Require the confirmed builtin C.UTF-8 collation. Restrict ILIKE patterns to ASCII. PostgreSQL uses simple lowercase mappings for this locale. The only non-ASCII characters with ASCII lowercase mappings are U+0130 and U+212A. Include them and both ASCII cases when building the alphabet. Case-insensitive matching still leaves text equality case-sensitive.

### Preserving the possible orders

Use one combined matching state for the query, probes and axioms. Include an exact match for each text literal, so a word equal to a literal has a unique match result. Let N be the total number of text input cells at the bound plus the number of different literals. The supported operations can observe at most N distinct words.

List representative words in code point order. The list must realize every feasible sequence of up to N match results from strictly increasing words. A database can then replace its distinct values in order, including every literal, and use the same replacement for repeated values. Every new rank also decodes to a concrete word. Thus matching, equality, ordering and multiplicity agree in both directions.

At a prefix, a breadth-first search finds one suffix for each reachable match result. A transition can distinguish only the characters named by the patterns or their case variants. All other characters lead to the same next state. This makes reachability finite.

For a run of N or more interchangeable next characters, keep N of them. For each, append one suffix for every reachable result. Any sequence of at most N results fits by selecting one from each successive block. When every result of the current state is still reachable after an unnamed character, these blocks already cover the whole prefix. Otherwise visit the prefix itself and then its children in character order. Short runs keep every character.

### Keeping the list small

An ordered sequence fits in a list precisely when greedily taking the earliest possible match at each step succeeds. For every result, track the shortest sequence that could use its next occurrence in such a greedy search. The initial length is one. When a result occurs at length d, its next occurrence requires length d + 1. Every other result can also follow at length d + 1, or keep its previous shorter length. An occurrence requiring more than N steps cannot participate. If all reachable results exceed N, skip the subtree.

The solver represents each predicate by the rank intervals that satisfy it, and checks NULL through the existing nullable boolean operations. Queries without patterns retain their previous text encoding.

## Consequences

The combined state space can grow rapidly with many independent patterns. If the search exceeds its state, prefix or representative budget, return an error before proving a claim. The schema still treats `varchar(n)` as unrestricted text. Check witnesses against the widths in the generated notes.
