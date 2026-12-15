# ADR 0013. Exact text ordering at a finite row bound

* Proposed on 2026-12-15

## Context

A text equality check needs only an identifier for each distinct value. Sorting those identifiers would give wrong answers. For instance, consecutive identifiers for `'a'` and `'b'` would exclude `'ab'` from the open interval between them. A filtered query could appear to be empty and yield a false proof.

## Decision

Accept text inequalities and ordered limits on text only when the schema specifies the [PostgreSQL builtin C.UTF-8 locale](https://www.postgresql.org/docs/17/locale.html#LOCALE-PROVIDERS) for UTF8 text. The schema script requires this provider and locale on the database and the default collation on all modeled text columns. UTF-8 byte order agrees with code point order. The frontend lowers inequalities to a strict text comparison with operand reversal and three-valued negation as needed. The IR keeps this operation separate from ordering on numbers and dates.

For a query that observes order, use the same ranks for literals in the query, its law probes and every axiom. Include the empty string as the least value. Let N be the maximum number of input text cells at the requested row bound. Every observable text value in the supported expressions is a literal or comes from one of these cells.

Reserve N ranks between consecutive literal anchors and above the greatest anchor, except where fewer words exist. PostgreSQL excludes NUL, so the immediate successor of a string is that string followed by U+0001. If the upper anchor is the lower one followed by k copies of U+0001, the open interval contains exactly k minus one words. In every other case one can extend the lower anchor with a prefix strictly below the upper anchor at a differing character, then append arbitrary suffixes. Use fixed-width decimal suffixes to decode these ranks in ascending order.

## Consequences

Any bounded input can map its distinct nonliteral words within each gap to distinct ranks in sorted order. All comparisons, group memberships and ties stay the same. Conversely, every permitted rank has a concrete word and the decoder preserves the order of distinct ranks. NULL has its own flag. Equality-only queries retain their existing encoding.

This extends [ordered limits](0012-ordered-limit.md) to a known text collation. A hand-written schema must match the database. A locale name alone cannot establish which provider implements it.

As before, the schema script maps `varchar(n)` to unrestricted text. Every valid database remains in scope. A witness for this wider schema may use a string too long for a particular database column. The generated notes identify these columns and their widths.
