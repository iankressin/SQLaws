//! The SQL subset that lowering accepts and rejects, as documented in the README.
//!
//! Each feature is one row, so independent features never edit the same line.

/// One documented SQL feature and the closest constructs that are rejected.
#[derive(Debug)]
pub struct SqlFeature {
    pub supported: &'static str,
    pub rejected: &'static str,
}

/// Every documented SQL feature, in README order.
pub const SQL_FEATURES: &[SqlFeature] = &[
    SqlFeature {
        supported: "Single `SELECT` statement with `FROM`, including 2-part `schema.table`, 3-part `schema.table.column`, and `schema.table.*`",
        rejected: "`UNION`/`INTERSECT`/`EXCEPT`, `VALUES`, non-`SELECT`, 3-part catalog-qualified table names (`database.schema.table`, `database.schema.table.col`, `database.schema.table.*`), qualified functions/types (`pg_catalog.sum`), `$user` in `[session].search_path`",
    },
    SqlFeature {
        supported: "`WITH` CTEs, including chained, nested, and self-joined CTEs; unqualified `FROM t` matches a visible CTE before `[session].search_path`, while schema-qualified `FROM s.t` bypasses CTEs and `search_path` to read the base table; `[NOT] MATERIALIZED` is accepted except when a `NOT MATERIALIZED` CTE depends on a limit",
        rejected: "`WITH RECURSIVE`, CTE column lists `name(a, b)`, a CTE name declared twice in one `WITH`",
    },
    SqlFeature {
        supported: "`INNER JOIN` and `LEFT [OUTER] JOIN` with `ON`, `USING (...)`, or `USING (...) AS alias` (including chained joins, self-joins with aliases, and cross-schema joins on shared bare table names such as `billing.orders JOIN public.orders`, where unqualified `orders.col` is rejected as ambiguous)",
        rejected: "`RIGHT`/`FULL`/`CROSS` joins, comma joins, `NATURAL JOIN`, subqueries in `FROM`",
    },
    SqlFeature {
        supported: "`WHERE`, `SELECT [DISTINCT]`, `*` / `t.*` / `s.t.*`, expressions with `AS alias`",
        rejected: "`OFFSET`, `FETCH`, `HAVING`, `WINDOW`/`OVER`, `QUALIFY`, `DISTINCT ON`",
    },
    SqlFeature {
        supported: "`ORDER BY` on columns, aliases, output positions and supported aggregates, with `ASC`/`DESC` and `NULLS FIRST`/`LAST`. Laws check the rows and their multiplicities, independent of display order.",
        rejected: "Opaque sort keys, custom ordering operators, hidden sort keys with `SELECT DISTINCT`",
    },
    SqlFeature {
        supported: "`ORDER BY ... LIMIT n` with an integer literal from 0 through 9223372036854775807 and integer, numeric, boolean, date, timestamp (including `timestamptz`) or [collated text](#text-ordering) keys",
        rejected: "Unordered limits, text keys without a known collation, opaque keys with limits, `NOT MATERIALIZED` CTEs that depend on `LIMIT`",
    },
    SqlFeature {
        supported: "`GROUP BY` on plain column references, `COUNT(*)`, `COUNT(col)`, `COUNT(ALL col)`, `COUNT(DISTINCT col)` on non-opaque columns, `SUM(col)` on `int` or `numeric`, `AVG([ALL] col)` on `int` or `numeric(p,s)`, `MIN(col)` and `MAX(col)` on ordered numeric, temporal or [text](#text-ordering) columns",
        rejected: "`GROUP BY` expressions, `FILTER`, distinct counts on opaque columns, `SUM(DISTINCT col)`, `AVG(DISTINCT col)`, nested aggregates, `MIN` and `MAX` on booleans, opaque types or text without a known collation, non-aggregate functions, qualified function names (`pg_catalog.sum`)",
    },
    SqlFeature {
        supported: "`=`, `!=`/`<>`, `+`, `-`, unary `-`, `AND`, `OR`, `NOT`, `IS [NOT] NULL`; `<`, `<=`, `>`, `>=` on `int`, `numeric`, `date`, `timestamp`, `timestamptz` and [collated text](#text-ordering)",
        rejected: "`*`, `/`, `%`, `CASE`, `COALESCE`, `real`/`double precision` values, ordering comparisons on `bool`, `opaque` or text without a known collation, string literals compared with `opaque` columns",
    },
    SqlFeature {
        supported: "`[NOT] LIKE` and `[NOT] ILIKE` with [literal patterns](#text-patterns) and the builtin C.UTF-8 setting",
        rejected: "Non-ASCII ILIKE patterns, pattern expressions, explicit `ESCAPE`, `ANY`",
    },
    SqlFeature {
        supported: "`x [NOT] BETWEEN a AND b`, `x [NOT] IN (a, b, ...)` for scalar columns and literals with supported coercions",
        rejected: "Row-valued lists and opaque operands in `IN`",
    },
    SqlFeature {
        supported: "`[NOT] EXISTS (SELECT ...)` and `col [NOT] IN (SELECT [DISTINCT] col ...)` as top-level `WHERE` conditions joined by `AND`. Inner filters and selected columns may refer to the outer query.",
        rejected: "Subqueries under `OR`, correlations in an inner `ON`, nested predicates, aggregates, grouping, ordering and limits inside these subqueries",
    },
    SqlFeature {
        supported: "A column compared to a scalar subquery on either side of a top-level `WHERE` comparison, including `NOT` and conjunctions",
        rejected: "Correlated scalar subqueries, multiple columns, possibly multiple rows, mixed temporal types and `opaque` operands",
    },
    SqlFeature {
        supported: "Date/time literals: `DATE '…'`, `TIMESTAMP[(p)] '…'`, `TIMESTAMPTZ '…'`, `TIMESTAMP WITH[OUT] TIME ZONE '…'`, `'…'::type`, `CAST('…' AS type)`, typed `NULL` (`NULL::date`, `CAST(NULL AS int)`)",
        rejected: "Other literal casts (`'5'::int`, `1.5::text`), casts of a column to another type, qualified type names (`pg_catalog.date`), `INTERVAL` and date/time arithmetic, `now()`, `CURRENT_DATE`/`CURRENT_TIMESTAMP`, `date_trunc`, `EXTRACT`, `time`/`timetz`",
    },
    SqlFeature {
        supported: "Numeric literals: `1.5`, `.5`, `5.`, `1e3`, `1_000.5`, integers beyond `bigint`, `'…'::numeric[(p[,s])]`, `CAST('…' AS numeric)`, `NUMERIC '…'`/`DECIMAL '…'`/`DEC '…'`, `int` ↔ `numeric` literal casts (`5::numeric`, `1.5::int`), typed `NULL` (`NULL::numeric(10,2)`)",
        rejected: "Casts between `numeric` and `bool` or date/time types",
    },
    SqlFeature {
        supported: "`elem <@ range` and `range @> elem` over a constant `daterange`/`tsrange`/`tstzrange`",
        rejected: "Range-typed columns, range bounds that reference columns, range-to-range operators, `numrange`",
    },
];

/// The README table of supported and rejected SQL, generated from [`SQL_FEATURES`].
#[must_use]
pub fn sql_reference_table() -> String {
    let header = String::from("| Supported | Explicitly Rejected (Exit 2) |\n| :--- | :--- |\n");
    SQL_FEATURES.iter().fold(header, |table, feature| {
        table + "| " + feature.supported + " | " + feature.rejected + " |\n"
    })
}
