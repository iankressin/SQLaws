# Architectural follow-ups

This note looks at the ten stacked PostgreSQL syntax PRs, #69 to #79, and asks
one question: why does each new construct touch so many files, and what would
let the next one touch fewer?

The analysis uses the stack as rebased onto `main` at `f735312` (v0.6.11),
with `sqlws/scalar-comparisons` at `a9a64ce`. Each PR was measured with
`git diff BASE...HEAD` against its parent branch. PR #68 is not part of the
stack and is left out. Line numbers refer to the stack tip.

The analysis below describes the code before the refactor. "Status in the
repository" at the end records what the refactor stack (#81 to #85, #87,
`refactor/7-printer` and `refactor/8-consolidate`) implemented. Line numbers
in the analysis refer to the code before that stack.

## The stack

| PR | Branch | Files | src | tests and fixtures | other | Human-owned files touched |
|---|---|---|---|---|---|---|
| #69 | `order-by` | 8 | 3 | 4 | 1 | none |
| #70 | `ordered-limit` | 29 | 16 | 11 | 2 | ir `display`, `error`, `lib`, `relational`, `validate/plan`; laws `options/filtered`, `totals` |
| #71 | `count-distinct` | 14 | 7 | 6 | 1 | ir `display`, `error`, `expression`, `validate/plan` |
| #72 | `in-lists` | 11 | 4 | 6 | 1 | none |
| #73 | `text-order` | 32 | 19 | 9 | 4 | ir `display`, `expression`, `validate/plan`, `tests/validate`; laws `eval` |
| #74 | `text-patterns` | 32 | 19 | 10 | 3 | ir `display`, `error`, `expression`, `lib`, `pattern` (new), `validate/plan`, `tests/validate`; laws `eval` |
| #76 | `semijoins` | 24 | 11 | 12 | 1 | ir `display`, `relational`, `validate/plan`, `tests/validate` |
| #77 | `average` | 26 | 15 | 9 | 2 | ir `display`, `error`, `expression`, `schema`, `validate/plan`, `tests/validate` |
| #78 | `extrema` | 23 | 12 | 10 | 1 | ir `display`, `error`, `expression`, `validate/plan`, `tests/validate` |
| #79 | `scalar-comparisons` | 15 | 5 | 9 | 1 | none |

The average PR changes 21 files. Seven of the ten needed approval for
human-owned files. The three that did not (#69, #72, #79) expressed the new
syntax with IR that already existed.

## Files edited in most PRs

| File | PRs | What each PR added |
|---|---|---|
| `README.md` | 10 | A row or a clause in the hand-written SQL support table |
| `crates/cli/tests/cli_integration.rs` | 10 | One test per fixture, always the same shape |
| `crates/frontend/tests/lower_snapshots.rs` | 10 | Lowering and rejection cases |
| `crates/frontend/src/lower/mod.rs` | 8 | Parser fixes and SELECT pipeline changes |
| `crates/ir/src/display.rs` | 7 | A display arm for the new variant |
| `crates/ir/src/validate/plan.rs` | 7 | A validation arm for the new variant |
| `crates/solver/tests/integration/fuzz/sql_render.rs` | 7 | A rendering arm for the new variant |
| `crates/solver/src/relational/mod.rs` | 6 | Aggregate and join encoding |
| `crates/frontend/src/lower/expr.rs` | 5 | New `Expr` arms and context changes |
| `crates/ir/src/error.rs` | 5 | Error variants that serve one feature |
| `crates/ir/src/expression.rs` | 5 | New `AggOp` or `BinaryOp` variants |
| `crates/ir/tests/validate.rs` | 5 | Validation tests for the new variant |

## What each PR changed in the central files

### IR and laws

| PR | Change |
|---|---|
| order-by | None |
| ordered-limit | `relational.rs`: `SortDirection`, `NullPlacement`, `OrderKey`, `LimitId`, `OrderedLimit` and `RelationalExpression::Limit`. `display.rs`: three `Display` impls and a `Limit` arm. `error.rs`: `EmptyOrder`, `UnorderedLimitKey`. `validate/plan.rs`: a `Limit` arm. Laws: `Limit` arms in `scans_of`, `query_where` and `input_scope` (`options/filtered.rs`) and in a `totals.rs` test helper. |
| count-distinct | `AggOp::CountDistinct`, its display arm, `IrError::OpaqueDistinctCount`, an `aggregate_column` arm |
| in-lists | None |
| text-order | `BinaryOp::TextBefore`, a display entry, two `typecheck_binary` arms, text accepted as a limit key. Laws: `text_before` in `shared/eval.rs` |
| text-patterns | `BinaryOp::Like`, `BinaryOp::ILike`, new `ir/src/pattern.rs` (195 lines), `TypeContext::TextPattern`, `IrError::InvalidTextPattern`, a literal-pattern check in `typecheck_expression`. Laws: `match_pattern` in `shared/eval.rs` |
| semijoins | `JoinKind::Semi`, `JoinKind::Anti`, display, `validate_join` returns the left schema |
| average | `AggOp::Avg`, display, `TypeContext::AvgArgument`, `IrError::UnknownAverageScale`, `OutputColumn.numeric_typmod` with propagation in `validate_scan` and `validate_project`. Laws: a struct literal in a `relation.rs` test |
| extrema | `AggOp::Min`, `AggOp::Max`, display, `IrError::UnsupportedExtremum`, an `aggregate_column` arm |
| scalar-comparisons | None |

### Frontend `lower/mod.rs` and `lower/expr.rs`

| PR | Change |
|---|---|
| order-by | `mod order`; `lower_select` takes the ORDER BY; builds `OrderScope`; aggregate finishing moves after sort-key binding |
| ordered-limit | `lower_limit`; the limit is threaded into `lower_select`; `order::project`; `IrError::UnorderedLimitKey` is remapped to an "ordered LIMIT on …" rejection |
| count-distinct | Neither file |
| in-lists | `expr.rs`: an `Expr::In` list arm. `mod.rs`: `mod membership` |
| text-order | `mod.rs`: NUL-byte rejection in `parse_query`; `validate_sort_keys` takes the limit |
| text-patterns | `expr.rs`: `Like` and `ILike` arms. `mod.rs`: `mod pattern` |
| semijoins | `mod.rs`: `mod subquery`, `reject_query_clauses` split out, WHERE goes through `lower_where`, identifiers truncated to 63 bytes in `normalize_ident`. `expr.rs`: `ExprTarget::Correlated`, `ExprCx::correlated`, `ExprCx::resolve_ref` |
| average | `mod.rs`: `BoundProjection` tuple, `projected_modifier`, typmod written back into the output schema |
| extrema | `mod.rs`: a tokenizer pass, `reject_postfix_not_null`, and parsing from those tokens; modifiers passed to `OrderScope`. `expr.rs`: `column_form` passed to `record_column`; a reserved-word check |
| scalar-comparisons | `expr.rs`: `lower_binary_op` made `pub(super)` |

### Solver

| PR | Change |
|---|---|
| ordered-limit | `Limit` arm in `encode_rel`, new `relational/limit.rs`, `scalar::sort_less`, a `Limit` case in the text-domain walk, 49 lines in `sql_render.rs` |
| count-distinct | `ResolvedAgg::CountDistinct`, `distinct_values`, a `group_indices` parameter on `resolve_aggregates`, a `start` parameter on `eval_aggregates` |
| text-order | `engine.rs`: bounded text domain and `constrain_text_ranks`. `scalar/mod.rs`: `TextBefore` in `infer_expr_type`, `eval_binary` and `sort_less`. `sym/mod.rs`: `as_text`. New `text_domain/ranks.rs` |
| text-patterns | `eval_binary` takes the `TextDomain`; `eval_pattern`; an `Encoding` enum in `text_domain.rs`; new `text_domain/automaton.rs` and `text_domain/pool.rs` |
| semijoins | `Semi` and `Anti` handled in four places inside `encode_join` |
| average | `ResolvedAgg::Average`, new `relational/average.rs`, `count_column` extracted, `SymColMeta.numeric_typmod`, a typmod lookup in `encode_project` |
| extrema | New `relational/extremum.rs`, `ResolvedAgg::Extremum`, a MIN/MAX order flag in `text_domain.rs` |
| scalar-comparisons | `average.rs` clamps the mean between MIN and MAX by building an `Extremum` directly, so `Extremum` fields became `pub(super)`. The frontend lowers the scalar subquery into a semi join over existing IR. |

## Why each feature spreads

### 1. No generic plan traversal

The IR has no `inputs()`, `children()` or visitor. Every pass that walks a
plan matches every `RelationalExpression` variant by hand, so a new variant has
to be added to all of them.

| Variant | Files it appears in |
|---|---|
| `RelationalExpression::Limit` | 17 |
| `BinaryOp::Like` | 8 |
| `BinaryOp::TextBefore` | 8 |
| `JoinKind::Semi` | 7 |
| `AggOp::Min` | 7 |
| `AggOp::CountDistinct` | 6 |
| `AggOp::Avg` | 5 |

These are the hand-written walks over `RelationalExpression`:

- `crates/solver/tests/integration/fuzz/sql_render.rs`: `collect_exposed_aliases`,
  `collect_filters`, and `Limit` arms at lines 73, 102, 110, 175, 197, 221,
  324 and 345.
- `crates/laws/src/shared/options/filtered.rs`: `scans_of` (97),
  `query_where` (113), `input_scope` (126).
- `crates/laws/src/shared/totals.rs`: a test helper.
- `crates/solver/src/text_domain.rs`: `collect_plan_literals` (140).
- `crates/frontend/src/lower/subquery.rs`: `at_most_one_row` (287).
- `crates/frontend/src/prepare/scope.rs`: `collect_tables` (111), added by
  #67.
- Five copies of a `filter_predicate` test helper: `numeric_lowering.rs:38`,
  `opaque_lowering.rs:61`, `temporal_lowering.rs:92`,
  `temporal_named_zones.rs:24`, `typed_null.rs:74`.

ordered-limit's own description lists "plan walkers" and "traverse LIMIT in
test helpers" among its touched files, so the authors saw the ripple.

### 2. One `AggOp` variant per function

COUNT DISTINCT, AVG and MIN/MAX each added an `AggOp` variant, a display arm,
an `aggregate_column` arm and an error variant that only it uses
(`OpaqueDistinctCount`, `UnknownAverageScale`, `UnsupportedExtremum`). Each
also added a `ResolvedAgg` arm and, for AVG and MIN/MAX, a solver module of its
own. The frontend matches aggregate names as strings at
`lower/aggregate.rs:260-264`.

The solver repeats the same building blocks:

- The direction comparator appears twice: `extremum.rs:38-39` and
  `limit.rs:73-74`.
- The "group member and not NULL" filter appears in `count_column`
  (`relational/mod.rs:421`), `distinct_values` (`relational/mod.rs:293`),
  `Extremum::evaluate` and `sum_int_column`.
- AVG recomputes SUM, COUNT and MIN/MAX on its own instead of sharing them with
  sibling aggregates.
- `eval_aggregates` (`relational/mod.rs:383`) carries a `start` parameter
  that only COUNT DISTINCT uses.

### 3. Type modifiers live beside the type

`SqlType::Numeric` does not carry its typmod. The typmod sits in a separate
field: `ColumnDef.numeric_typmod` came with the numeric work, and #77 copied it
into `OutputColumn` (`ir/src/schema.rs:71`) and `SymColMeta`
(`solver/src/sym/mod.rs:288`). The frontend threads it through a
`BoundProjection` tuple (`lower/mod.rs:626`) and `projected_modifier`
(`lower/mod.rs:498`). #78 then added `column_form` for the same reason.

Collation is one setting for the whole session, `[session].text_collation`.
It is checked separately at `lower/compare.rs:188` and `lower/pattern.rs:16`.
That is part of why text order needed its own `BinaryOp::TextBefore`, which
ADR 0013 keeps separate on purpose. PostgreSQL itself describes every
expression by type, typmod and collation together.

### 4. `lower/mod.rs` does too many jobs

Besides the SELECT pipeline, `lower/mod.rs` holds PostgreSQL parser fixes that
have nothing to do with the feature in each PR:

- the NUL-byte rejection in `parse_query` (line 93), from text-order;
- identifier truncation to 63 bytes in `normalize_ident` (line 661), from
  semijoins;
- the tokenizer pass `reject_postfix_not_null` (line 66), from extrema.

Lowering decisions are spread across several places:

- `lower_expr` (`expr.rs:72`), with five fallbacks to "unsupported" in
  `expr.rs`;
- aggregate names matched as strings (`aggregate.rs:260-264`);
- WHERE subqueries handled first in `lower_terms` (`subquery.rs:76`), before
  `lower_expr` sees the predicate;
- ORDER BY keys resolved by their own if-chain in `sort_expr` (`order.rs:114`);
- rejected clauses listed in `reject_select_clauses` (`mod.rs:369`).

Binding and type logic is copied between modules. Column binding repeats in
`expr.rs`, `aggregate.rs`, `order.rs`, `subquery.rs` and `cast.rs`. Type
widening is split between `membership.rs:110` (`wider_type`),
`compare.rs:376` (`arithmetic_type`) and `compare.rs:425`
(`literal_conversion`). `subquery.rs:24` has its own `without_negation`.

### 5. Each operator is implemented four times

Every new `BinaryOp` went into:

- IR `Display` (`display_keywords!` at `ir/src/display.rs:31`);
- the laws concrete evaluator (`binary` at `laws/src/shared/eval.rs:72`),
  which is human-owned;
- the solver (`infer_expr_type` at `scalar/mod.rs:14`, `eval_binary` at
  `scalar/mod.rs:165`);
- the fuzz SQL renderer (`sql_render.rs:518-519`).

The frontend comparison and preimage code adds two more match sites.

### 6. Tests and docs

- `cli_integration.rs` gets the same test shape in every PR: run a fixture,
  then `assert_eq!(outcome_names(&report), [...])`, sometimes followed by a
  witness check. Many of these tests stop after the outcome check.
- `crates/cli/tests/law_fixtures.rs:121` already runs fixtures collected from
  folders, but only one law and one verdict per file, so none of the feature
  fixtures fit.
- The SQL support table in the README is hand-written. Several PRs edit the
  same long rows: the aggregate row (`README.md:349`) was changed by
  count-distinct, average and extrema.
- Before the stack was rebased onto `f735312`, it carried ten merge commits
  titled "Keep the SQL reference in sync with the updated README layout". They
  came from merging a README rewrite on `main` (`027ab87`) down every branch,
  and each merge conflicted on those shared rows. The rebase removed the
  commits, but the shared rows will conflict again on the next restack.
- ADR numbers 0012 to 0015 were reserved inside the stack, so any reordering
  renumbers them.

## Proposals

They are listed in order of how many files each would have saved across the
ten PRs.

### P1. One generic traversal in the IR

Add a single exhaustive child accessor to `RelationalExpression` and
`ScalarExpression`, and build the other walks on it.

```rust
impl RelationalExpression {
    pub fn inputs(&self) -> Vec<&RelationalExpression>;
    pub fn expressions(&self) -> Vec<&ScalarExpression>;
    pub fn map_inputs(self, f: impl FnMut(Self) -> Self) -> Self;
}

impl ScalarExpression {
    pub fn children(&self) -> Vec<&ScalarExpression>;
}
```

The one exhaustive match lives in `ir`, so the rule against wildcard arms on
project enums still holds. `collect_tables`, `scans_of`, `query_where`,
`input_scope`, `collect_plan_literals`, `at_most_one_row`,
`collect_exposed_aliases`, `collect_filters` and the five `filter_predicate`
copies become a few lines each.

- Fewer files: ordered-limit would have skipped about 8 of its 29 files: the
  five test helpers, `totals.rs`, `prepare/scope.rs` and `text_domain.rs`.
  `scans_of` in `filtered.rs` becomes generic too, but `query_where` and
  `input_scope` encode SQL rules and still need a decision for each variant.
  `sql_render.rs` loses six of its eight `Limit` arms but still needs one to
  render the node.
- Owner: `crates/ir`, needs approval. Small change, low risk.

### P2. One aggregate shape, a solver trait and a frontend table

```rust
pub struct AggOp {
    pub func: AggFunc,
    pub arg: AggArg,
    pub distinct: bool,
}

pub enum AggFunc { Count, Sum, Avg, Min, Max }
pub enum AggArg { Star, Column(ColumnRef) }
```

`AggFunc` methods give the result type, the accepted argument types, the
nullability, and whether the function needs ordered values or a typmod. One
error replaces the per-function variants:
`IrError::UnsupportedAggregateArgument { func, ty }`.

In the solver, one trait replaces `ResolvedAgg` and its arms:

```rust
trait AggEncoder {
    fn resolve(table: &SymTable, op: &AggOp) -> Result<Self>;
    fn column_meta(&self) -> SymColMeta;
    fn finalize(&self, group: &GroupView) -> Result<SymVal>;
}
```

`GroupView` holds the group's rows and members and caches the non-NULL members
and the distinct members per column. A composite aggregate such as AVG reads
SUM, COUNT, MIN and MAX through the same view instead of recomputing them. The
`start` parameter disappears.

In the frontend, a table keyed by function name replaces the string match at
`aggregate.rs:260-264`. Each row gives the argument forms, whether DISTINCT or
ALL is allowed, and the `AggFunc`. The frontend already reads DISTINCT as a
flag (`ArgumentForm` at `aggregate.rs:18`), so the IR would carry what the
frontend knows.

- Fewer files: count-distinct, average and extrema would each have been an
  `AggFunc` line, one encoder impl and one table row, with no `error.rs`,
  `display.rs` or `ResolvedAgg` changes. `SUM(DISTINCT)`, `AVG(DISTINCT)` and
  `MIN(DISTINCT)` would come for free. `bool_and`, `bool_or` and `every` would
  be one encoder file each.
- Owner: `crates/ir` (needs approval), solver and frontend.

### P3. A type descriptor with typmod and collation

```rust
pub struct ColumnType {
    pub ty: SqlType,
    pub typmod: Option<NumericTypmod>,
    pub collation: Option<Collation>,
}
```

`OutputColumn`, `ColumnDef` and `SymColMeta` carry a `ColumnType`, and only
`validate` decides how modifiers propagate: through a plain column, a cast or
an aggregate.

- Fewer files: removes average's `BoundProjection` plumbing in `lower/mod.rs`,
  extrema's `column_form`, and the typmod lookup in `encode_project`.
- Later work it would carry without new plumbing: `varchar(n)`,
  `timestamp(p)`, per-column `COLLATE`.
- It could also let text order use `Lt` on collated text instead of
  `TextBefore`. That reverses part of ADR 0013 and would need a new ADR.
- Owner: `crates/ir`, needs approval.

### P4. Split the frontend into stages, with operator and function tables

- `parse.rs` holds the PostgreSQL parser fixes: NUL bytes, identifier
  truncation, the postfix `NOT NULL` tokenizer pass, and whatever comes next.
- `select.rs` holds the SELECT clause pipeline. Each clause handler owns its
  own rejections, so ORDER BY, LIMIT or HAVING plug in without editing
  `lower_select`.
- An analyzer stage binds names and resolves types before lowering, like
  PostgreSQL's parse, analyze and plan steps. Column binding, opaque-type
  rejection, the collation check and type widening each end up in one place.
- An operator table maps each `BinaryOperator` to an IR operator and a type
  resolution strategy (comparison, arithmetic, pattern, containment).
- A rewrite step turns pure syntax sugar into canonical forms before lowering:
  nested parentheses, NOT folding, BETWEEN, IN lists.

- Fewer files: the `mod.rs` edits in text-order, semijoins and extrema land in
  `parse.rs`; the `expr.rs` edits in in-lists and text-patterns become table
  entries or rewrite rules; ordered-limit and order-by plug in a clause handler.
- Owner: frontend only, no approval needed.

### P5. Lower new syntax into existing IR, as a written rule

In-lists became an OR of equalities and scalar subqueries became a semi join,
so neither touched `crates/ir`. BETWEEN (#15) and JOIN USING (#26) did the same
earlier. Write the rule down in an ADR: add an IR variant only when the Z3
encoding has to differ.

- Syntax that fits existing IR today: `BETWEEN SYMMETRIC`,
  `IS [NOT] DISTINCT FROM`, `= ANY (list)`, `NULLIF`, `<> ALL (subquery)`.
- Owner: process, recorded in an ADR.

### P6. One SQL printer

The fuzz renderer keeps its own mapping from IR to SQL. Let it reuse IR
`Display` for scalars, aggregates and literals, with a small dialect hook for
DuckDB differences: BC dates, numeric casts, `ESCAPE`, the order-key `CASE`
rewrite, semi and anti joins. The renderer then only lays out FROM items and
aliases.

- Fewer files: six of the seven `sql_render.rs` edits (count-distinct,
  text-order, text-patterns, semijoins, average, extrema). ordered-limit would
  have changed one arm instead of eight.
- Owner: solver tests, plus `ir` if the shared printer moves there.

### P7. Data-driven tests and a generated SQL support table

- Read headers in feature fixtures, such as `-- @schema: schema_text_order.toml`
  and `-- @expect: Violated, Proven`, and run them from an extended
  `law_fixtures.rs`. New features then add `.sql` files instead of Rust tests.
  Witness checks that depend on solver choices stay as a small set of Rust
  tests.
- Move the shared frontend test helpers (`lower`, `lower_ok`, `lower_err`,
  `filter_predicate`) into `crates/frontend/tests/common/mod.rs`.
- Generate the SQL support table from a single source in the frontend,
  between `<!-- sql:begin -->` and `<!-- sql:end -->`, and check it the way
  `law_checks/registry.rs` checks the laws table. At minimum, give each feature
  its own row so restacks stop conflicting.
- Assign ADR numbers at merge time.

- Fewer files: `cli_integration.rs` in all ten PRs, most of
  `lower_snapshots.rs`, the README row conflicts, and the five test helpers in
  ordered-limit.
- Owner: tests and docs, no approval needed.

## Suggested order

1. P4 and P7. No approval needed, and they remove most of the per-PR work
   outside the IR.
2. P1. A small IR change that saves the most files.
3. P2 and P3, before the next aggregate or type work such as `string_agg`,
   `bool_and`, `varchar(n)` or `COLLATE`.
4. P5 and P6 whenever convenient. P5 is an ADR; P6 is test code.

With these in place, a typical new construct should touch about three to five
files: a table row or rewrite rule, an encoder impl when the encoding is new,
and fixtures. Today it touches 8 to 32. This is an estimate from the PRs
above, not a measurement.

## Status in the repository

All seven proposals are in place after the refactor stack. Two parts of P3 deviate on purpose; the reasons are recorded in ADR 0017.

| Proposal | Status | Evidence |
|---|---|---|
| P1 traversal | Done (#82) | `RelationalExpression::{inputs, expressions, map_inputs, nodes, scanned_tables, max_rows}` and `ScalarExpression::{children, nodes, columns, conjuncts, try_map_columns}` in `crates/ir`. `collect_tables`, `scans_of`, `collect_plan_literals`, `at_most_one_row`, `contains_limit`, `collect_exposed_aliases`, `collect_filters` and the shared `filter_predicate` use them. `query_where`, `input_scope` and `required_row_source` keep their per-variant SQL decisions. |
| P2 aggregate shape | Done (#83) | `AggOp { func, arg, distinct }` and `AggFunc::result` in `crates/ir/src/aggregate.rs`. One `UnsupportedAggregateArgument` error keeps the old messages. The solver has `AggEncoder` and `GroupView` (cached non-NULL members, distinct members per group); `ResolvedAgg`, `extremum.rs` and `start` are gone, and AVG reads SUM, COUNT, MIN and MAX through the view. The frontend has the aggregate rows in `lower/functions.rs`. |
| P3 type descriptor | Done, with two deviations (#84, ADR 0017) | `ColumnType { sql, typmod, collation }` on `ColumnDef` and `OutputColumn`. The solver's `SymColMeta` is gone: relations carry the IR `OutputSchema` from `project_schema`, `join_schema`, `aggregate_schema` and `rename_schema`, and the `encode_project` typmod lookup is gone. Text columns carry the session collation. First deviation: the frontend still tracks the declared modifier (ADR 0015) for JOIN USING, DISTINCT sort keys and grouped relabels. Second deviation: `TextBefore` stays, so ADR 0013 is unchanged. |
| P4 frontend stages | Done (#85) | `lower/parse.rs`, `lower/select.rs` (per-stage `*_CLAUSES` rows), `lower/analyze.rs` (`bind_column`, `reject_opaque`, `require_collation`, `wider_type`), `lower/operators.rs`, `lower/functions.rs` and `lower/rewrite.rs`. `lower/mod.rs` is 111 lines with no parser fixes. A differential corpus of 126,910 query and schema pairs is byte-identical before and after. |
| P5 rule for existing IR | Done (ADR 0016) | `docs/adr/0016-lower-to-existing-ir.md`. A probe branch added `IS [NOT] DISTINCT FROM` by touching 5 files: an `expr.rs` arm, a `rewrite.rs` rule, a `reference.rs` row, the README row and one fixture. |
| P6 shared printer | Done (`refactor/7-printer`) | `SqlDialect` and `InDialect` in `crates/ir/src/display.rs`. The fuzz renderer's `DuckDb` dialect supplies quoted columns, DuckDB literals and the `ESCAPE` clause. The renderer has no operator or aggregate mapping of its own. |
| P7 data-driven tests and docs | Done (#81, #87, `refactor/8-consolidate`) | CLI checks are `-- check:` fixture headers run by one runner. The frontend tests share `tests/frontend/common.rs`. The PostgreSQL 16 case tables are TSV data. `SQL_FEATURES` in `crates/frontend/src/reference.rs` generates the README table between `<!-- sql:begin -->` and `<!-- sql:end -->`, and a test checks it. Solver, IR, laws, LSP and CLI unit tests are table-driven. |

## Method and limits

- Per-PR file lists, the IR and laws changes, the `lower/mod.rs` and `expr.rs`
  changes and the solver changes come from the real diffs between stacked
  branches.
- The variant ripple counts come from searching the stack tip for each variant
  name. They count files, not match arms.
- The frontend duplication points in cause 4 come from reading the tip. The
  line numbers are checked; how much logic each copy shares is a judgment.
- The repository status check covers PRs #14 to #79 on `iankressin/sqlws`,
  the code on `main`, the stack tip and #68.
