# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

Developers who write SQL, in three overlapping groups, none of them leading:

- Backend engineers who write SQL inside application code and want to catch wrong-result bugs before production.
- Data and analytics engineers who write warehouse SQL, reports and revenue queries.
- SQL and database people who care about SQL semantics (NULLs, bag semantics, joins) and formal checking.

They arrive curious and skeptical. They know SQL well, may not know solvers, and decide in seconds whether the idea is real.

## Product Purpose

sqlws is a static SQL verifier. You write a rule (a law) next to a query as a `-- @law` comment, and describe your tables in `schema.toml`. sqlws then either proves the law holds for every valid database up to N rows per table (default 3), or prints the smallest database it found that breaks the law, as plain tables. It needs no database server and no test data.

Success for the website: a visitor understands what sqlws does in a few seconds, sees it catch a real bug, and tries it themselves.

## Positioning

Tests only check the data you thought of. Linters only read the query's text. sqlws searches every small database up to a bound (with the Z3 solver, through bounded model checking) and hands back a concrete counterexample: the exact rows that break your rule. The proof is honest about its limit: "proven up to N rows per table", never "proven".

## Operating Context

- Command line: `sqlws check --schema schema.toml query.sql`.
- Exit codes: `0` all laws hold, `1` a law failed, `2` invalid input, unsupported SQL or tool error. Fits a CI step.
- Install: `cargo install sqlws` (Rust 1.93 or newer).
- Queries are parsed as PostgreSQL and lowered through an explicit allow-list; anything outside the subset exits `2` with a source-spanned diagnostic. Dates and times follow PostgreSQL 16.

## Capabilities and Constraints

- Laws: `unique`, `not_null`, `preserves_sum`, `preserves_count`, `at_most_once`, `at_least_once`, `no_overlap`.
- Axioms in `schema.toml` state what the database already guarantees (for example a unique key, or a foreign key), so the search skips impossible databases.
- `max_bound` in `schema.toml` sets N (default 3).
- Column types: `int`, `bool`, `text`, `numeric`, `date`, `timestamp`, `timestamptz`, `opaque`.
- The website is static HTML, CSS and JavaScript with no build step. Any in-page demo cannot run Z3 or the real binary; a browser demo is a labeled illustration of the search, not sqlws itself.
- Undecided: the site's final domain and hosting.

## Brand Commitments

- Name: `sqlws`, always lowercase.
- Family: sqlws is a sibling product in the asof family, next to asof.sh and blockjuice.asof.sh. Its site shares the family's fonts, ground and component parts, with its own accent colour. (Confirmed by the user, 2026-12.)
- Voice: very simple terms and short sentences. Plain words first, technical term after if needed.
- Licence: MIT OR Apache-2.0. Open source.
- Repository: https://github.com/iankressin/sqlws

## Evidence on Hand

- Real CLI output in `README.md`: the `LEFT JOIN` fan-out failing `preserves_sum`, and the related examples. Quote it verbatim; never alter the numbers.
- Eight articles in `site/assets/articles.js` (what sqlws is, your first law, LEFT JOIN fan-out, the sum of nothing, axioms, "proven up to N", laws are queries, numbers that are not numbers).
- No users, testimonials, adoption numbers, benchmarks or company logos exist. Do not invent any.

## Product Principles

1. Show the bug, then explain it. A small counterexample beats a paragraph.
2. Be exact about limits. Say "proven up to N rows per table"; label anything that is an illustration.
3. Plain words, short sentences. A reader who knows SQL but not solvers must follow every line.
4. Less, but real. One working demo and real output beat many decorated panels.
