use sqlws_frontend::{PreparedQuery, SchemaSpec, prepare_query};

use crate::common::{
    assert_error_rows, assert_outcomes, join_wrapped_cells, parse_schema, rows, span_text,
};

const PLAYERS: &str = "\
players(id int not null, team int, score int, games int, amount numeric, price numeric(10,2), label text)
teams(id int not null, size int)";

const SITES: &str = "
SELECT score / games AS rate FROM players WHERE games > 0
  score, games <- Filter [games > 0] <- Scan public.players
SELECT DISTINCT team, score / games AS rate FROM players
  score, games <- Scan public.players
SELECT score / games AS rate FROM players ORDER BY team LIMIT 1
  score, games <- Scan public.players
SELECT team FROM players ORDER BY score % games LIMIT 1
  score, games <- Scan public.players
SELECT score / games / 2 AS rate FROM players
  score, games <- Scan public.players
  score / games, 2 <- Scan public.players
SELECT score / NULLIF(games % 2, 0) AS rate FROM players
  games, 2 <- Scan public.players
  score, games % 2, 0 <- Scan public.players
SELECT COALESCE(score / games, 0) + 1 AS rate FROM players
  score, games <- Scan public.players
SELECT team, SUM(score) / COUNT(*) AS rate FROM players GROUP BY team ORDER BY team
  __agg_0, __agg_1 <- Aggregate [group_by: team; aggs: SUM(score) AS __agg_0, COUNT(*) AS __agg_1] <- Scan public.players
WITH r AS (SELECT score / games AS rate FROM players) SELECT rate FROM r
  score, games <- Scan public.players
WITH r AS (SELECT score / games AS rate, id FROM players) SELECT a.rate FROM r a JOIN r b ON a.id = b.id
  score, games <- Scan public.players
WITH r AS (SELECT score / games AS rate, id FROM players) SELECT id FROM r
  score, games <- Scan public.players
WITH r AS (SELECT score / games AS rate FROM players), s AS (SELECT rate / 2 AS half FROM r) SELECT half FROM s
  score, games <- Scan public.players
  rate, 2 <- Rename AS r <- Project [score / games AS rate] <- Scan public.players
WITH r AS (SELECT score, games FROM players WHERE games > 0) SELECT score / games AS rate FROM r
  score, games <- Rename AS r <- Project [score AS score, games AS games] <- Filter [games > 0] <- Scan public.players
WITH r AS (SELECT score / games AS rate FROM players) SELECT id FROM teams WHERE size > 0
";

const FILTER_SITES: &str = "
SELECT id FROM players WHERE games > 0 AND score / games > 1
  p0.score, p0.games <- Scan public.players AS p0
SELECT id FROM players WHERE NOT score % games = 1
  p0.score, p0.games <- Scan public.players AS p0
SELECT p.id FROM players p JOIN teams t ON p.team = t.id WHERE p.score / t.size > 1
  p0.score, p1.size <- Join [INNER ON TRUE] <- Scan public.players AS p0 <- Scan public.teams AS p1
WITH r AS (SELECT id, score / games AS rate FROM players WHERE games > 0) SELECT id FROM r WHERE rate > 1
  score, games <- Filter [games > 0] <- Scan public.players
  p0.score, p0.games <- Scan public.players AS p0
WITH r AS (SELECT id, games AS n FROM players) SELECT id FROM r WHERE id / n > 1
  p0.id, p0.games <- Scan public.players AS p0
";

const REJECTED: &str = "
SELECT p.id FROM players p JOIN players q ON p.score / q.games > 0
  => p.score / q.games | unsupported SQL construct: `/` in a join condition
SELECT p.id FROM players p LEFT JOIN players q ON p.score % q.games = 0
  => p.score % q.games | unsupported SQL construct: `%` in a join condition
SELECT id FROM players WHERE team IN (SELECT q.team FROM players q WHERE q.score / q.games > 1)
  => q.score / q.games | unsupported SQL construct: `/` in a subquery
SELECT id FROM players WHERE score > (SELECT MAX(q.score) / 2 AS half FROM players q)
  => MAX(q.score) / 2 | unsupported SQL construct: `/` in a scalar subquery
SELECT COALESCE(score, score / games) AS rate FROM players
  => score / games | unsupported SQL construct: `/` in a later COALESCE argument
SELECT id FROM players WHERE games = 0 OR score / games > 1
  => score / games | unsupported SQL construct: `/` in a condition under AND or OR
SELECT id FROM players WHERE NOT (games = 0 AND score % games = 1)
  => score % games | unsupported SQL construct: `%` in a condition under AND or OR
SELECT id, score BETWEEN 1 AND 4 / games AS inside FROM players
  => 4 / games | unsupported SQL construct: `/` in the upper bound of BETWEEN
SELECT CASE WHEN games > 0 THEN score / games END AS rate FROM players
  => CASE WHEN games > 0 THEN score / games END | unsupported SQL construct: CASE expression
SELECT SUM(score / games) AS rate FROM players
  => score / games | unsupported SQL construct: non-column argument to SUM
SELECT amount % games AS left_over FROM players
  => amount % games | unsupported SQL construct: `%` with a numeric operand
WITH c AS (SELECT 1 AS one, 0 AS none FROM players) SELECT one / none AS rate FROM c
  => one / none | unsupported SQL construct: division of constants read through a CTE
WITH r AS (SELECT team, score / games AS rate FROM players) SELECT t.id FROM teams t JOIN r ON t.id = r.rate
  => r.rate | unsupported SQL construct: quotient column `rate` in a join condition
WITH r AS (SELECT score / games AS id FROM players) SELECT size FROM teams JOIN r USING (id)
  => id | unsupported SQL construct: quotient column `id` in JOIN USING
WITH r AS (SELECT score / games AS rate FROM players) SELECT id FROM teams WHERE size IN (SELECT rate FROM r)
  => rate | unsupported SQL construct: quotient column `rate` in a subquery
WITH g AS (SELECT team, COUNT(*) AS n FROM players GROUP BY team) SELECT team FROM g WHERE team / n > 1
  => team / n > 1 | unsupported SQL construct: filter on `team / n`, which reads a result of GROUP BY or an aggregate
WITH g AS (SELECT DISTINCT score, games FROM players) SELECT score FROM g WHERE score / games > 1
  => score / games > 1 | unsupported SQL construct: filter on `score / games`, which reads a result of SELECT DISTINCT
WITH g AS (SELECT score, games FROM players ORDER BY score LIMIT 3) SELECT score FROM g WHERE score / games > 1
  => score / games > 1 | unsupported SQL construct: filter on `score / games`, which reads a result of LIMIT
SELECT p.id FROM players p LEFT JOIN teams t ON p.team = t.id WHERE p.score / t.size > 1
  => p.score / t.size > 1 | unsupported SQL construct: filter on `p.score / t.size`, which reads a result of the optional side of a LEFT JOIN
";

fn unknown_value_errors() -> String {
    let scale =
        "the number of decimal places of an operand is unknown, and PostgreSQL rounds by it";
    let width = "its type depends on whether an integer column is integer or bigint";
    let reading = |sql: &str, spanned: &str, expression: &str, reason: &str| {
        let problem = format!("reading `{expression}`, whose value sqlws does not know");
        format!("{sql} | {spanned} | unsupported SQL construct: {problem} because {reason}\n")
    };
    [
        reading(
            "SELECT amount / games + 1 AS rate FROM players",
            "amount / games",
            "amount / games",
            scale,
        ),
        reading(
            "SELECT amount / games AS rate FROM players ORDER BY rate",
            "rate",
            "amount / games",
            scale,
        ),
        reading(
            "SELECT DISTINCT AVG(price) / 2 AS rate FROM players",
            "SELECT DISTINCT AVG(price) / 2 AS rate FROM players",
            "AVG(price) / 2",
            scale,
        ),
        reading(
            "SELECT COALESCE(SUM(score) / games, 0) AS rate FROM players GROUP BY games",
            "SUM(score) / games",
            "SUM(score) / games",
            width,
        ),
        reading(
            "WITH r AS (SELECT amount / games AS rate FROM players) SELECT rate + 1 AS more FROM r",
            "rate",
            "amount / games",
            scale,
        ),
    ]
    .concat()
}

fn prepare(schema: &SchemaSpec, sql: &str) -> PreparedQuery {
    let sql = format!("-- @law safe_division()\n{sql}");
    prepare_query(&sql, schema, None).unwrap_or_else(|err| panic!("`{sql}`: {err}"))
}

fn sites(prepared: &PreparedQuery) -> Vec<String> {
    let probes = prepared.spec.laws[0].probes.iter();
    let site = |rows: &sqlws_ir::RelationalExpression| {
        let nodes = rows.nodes();
        let text = nodes[2].to_string();
        let lines: Vec<_> = text.lines().map(str::trim).collect();
        lines
            .join(" <- ")
            .replacen("Project [", "", 1)
            .replacen(" AS numerator", "", 1)
            .replacen(" AS denominator", "", 1)
            .replacen(" AS null_if", "", 1)
            .replacen("] <-", " <-", 1)
            .replace("__sqlws_base_", "p")
    };
    probes.filter(|probe| !probe.says.0.is_empty()).map(|probe| site(&probe.rows)).collect()
}

fn assert_sites(table: &str) {
    let schema = parse_schema(PLAYERS);
    let mut lines = table.lines().filter(|line| !line.is_empty()).peekable();
    while let Some(sql) = lines.next() {
        let mut expected = Vec::new();
        while let Some(site) = lines.next_if(|line| line.starts_with(' ')) {
            expected.push(site.trim());
        }
        assert_eq!(sites(&prepare(&schema, sql)), expected, "`{sql}`");
    }
}

#[test]
fn each_evaluated_division_is_checked_once_on_the_rows_that_reach_it() {
    assert_sites(SITES);
}

#[test]
fn a_filter_divides_before_other_conditions_drop_rows() {
    assert_sites(FILTER_SITES);
}

#[test]
fn unsupported_divisions_name_the_construct_and_its_span() {
    let is_unsupported = |err: &sqlws_frontend::FrontendError| {
        matches!(err, sqlws_frontend::FrontendError::UnsupportedConstruct { .. })
    };
    assert_error_rows(PLAYERS, "", &join_wrapped_cells(REJECTED), is_unsupported);
    assert_error_rows(PLAYERS, "", &unknown_value_errors(), is_unsupported);
}

const TEXT_OPERANDS: &str = "
SELECT label / 2 AS half FROM players
  => label | division in `label / 2` requires integer or numeric operands, found TEXT
SELECT score % label AS left_over FROM players
  => label | division in `score % label` requires integer or numeric operands, found TEXT
";

#[test]
fn a_division_needs_numbers() {
    let is_law_error = |err: &sqlws_frontend::FrontendError| {
        matches!(err, sqlws_frontend::FrontendError::Law { .. })
    };
    assert_error_rows(PLAYERS, "", &join_wrapped_cells(TEXT_OPERANDS), is_law_error);
}

const QUOTIENT_COLUMNS: &str = "
SELECT score / 2 AS half FROM players | half int
SELECT id / 2 AS half FROM players | half int not null
SELECT id % games AS left_over FROM players | left_over int
SELECT id / NULLIF(id, 0) AS one FROM players | one int
SELECT price / 3 AS third FROM players | third numeric
SELECT id::numeric / 3 AS third FROM players | third numeric not null
SELECT id / 3.0 AS third FROM players | third numeric not null
SELECT COALESCE(score / 2, 0) AS half FROM players | half int not null
SELECT score / 2 > 1 AS big FROM players | big bool
WITH r AS (SELECT id / 2 AS half FROM players) SELECT half + 1 AS more FROM r | more int not null
SELECT score / 2 AS half FROM players LIMIT 1 | unsupported
SELECT score / 2 AS half FROM players GROUP BY score / 2 | unsupported
";

#[test]
fn quotients_have_the_type_and_nullability_of_their_operands() {
    assert_outcomes(PLAYERS, QUOTIENT_COLUMNS);
}

const JOINED: &str = "players p JOIN teams t ON p.team = t.id";

// PostgreSQL: 14 and 16 raise for each rejected query when `players` has a zero in `games` on a
// row that the CTE drops.
const OPTIONAL_CTES: &str = "
COALESCE(p.score / p.games, 0) | players p JOIN teams t ON p.team = t.id | rejected
COALESCE(p.score % p.games, 0) | players p JOIN teams t ON p.team = t.id | rejected
1 / COALESCE(p.games, 1) | players p JOIN teams t ON p.team = t.id | rejected
1 / NULLIF(p.games, 5) | players p JOIN teams t ON p.team = t.id | rejected
COALESCE(p.score / p.games, 0) | players p LEFT JOIN teams t ON p.team = t.id WHERE t.id IS NULL | rejected
COALESCE(p.score / p.games, 0) | players p WHERE p.team IN (SELECT id FROM teams) | rejected
COALESCE(p.score / p.games, 0) | players p WHERE EXISTS (SELECT 1 FROM teams t WHERE t.id = p.team) | rejected
p.score / p.games | players p JOIN teams t ON p.team = t.id | accepted
COALESCE(p.score / NULLIF(p.games, 0), 0) | players p JOIN teams t ON p.team = t.id | accepted
COALESCE(p.price / NULLIF(p.games, 0.0), 0) | players p JOIN teams t ON p.team = t.id | accepted
COALESCE(p.score / 2, 0) | players p JOIN teams t ON p.team = t.id | accepted
COALESCE(p.score / p.games, 0) | players p LEFT JOIN teams t ON p.team = t.id | accepted
COALESCE(p.score / p.games, 0) | players p WHERE p.games > 0 | accepted
";

#[test]
fn an_optional_cte_must_guard_a_division_that_can_run_before_it_drops_rows() {
    let schema = parse_schema(PLAYERS);
    let mut cases: Vec<(String, bool)> = rows::<3>(OPTIONAL_CTES)
        .into_iter()
        .map(|[item, from, outcome]| {
            let cte = format!("WITH r AS (SELECT p.id, {item} AS rate FROM {from})");
            let sql =
                format!("{cte} SELECT o.id, r.rate FROM players o LEFT JOIN r ON o.id = r.id");
            (sql, outcome == "accepted")
        })
        .collect();
    let rate = "COALESCE(p.score / p.games, 0) AS rate";
    for (cte, read, accepted) in [
        (format!("SELECT DISTINCT p.id, {rate} FROM {JOINED}"), "LEFT JOIN r", true),
        (format!("SELECT p.id, {rate} FROM {JOINED} ORDER BY id LIMIT 9"), "LEFT JOIN r", true),
        (format!("SELECT p.id, {rate} FROM {JOINED}"), "JOIN r", true),
    ] {
        let sql = format!("WITH r AS ({cte}) SELECT r.rate FROM players o {read} ON o.id = r.id");
        cases.push((sql, accepted));
    }
    let chain = format!(
        "WITH q AS (SELECT p.id, p.team, {rate} FROM players p), \
         r AS (SELECT q.id, q.rate FROM q JOIN teams t ON q.team = t.id) \
         SELECT r.rate FROM players o LEFT JOIN r ON o.id = r.id"
    );
    cases.push((chain, false));
    for (sql, accepted) in cases {
        let sql = format!("-- @law safe_division()\n{sql}");
        match prepare_query(&sql, &schema, None) {
            Ok(_) => assert!(accepted, "`{sql}` should be rejected"),
            Err(err) => {
                assert!(!accepted, "`{sql}`: {err}");
                assert!(err.to_string().contains("on the optional side of a LEFT JOIN"), "{err}");
                assert_eq!(span_text(&sql, &err), "r", "`{sql}`");
            }
        }
    }
}

#[test]
fn a_law_that_reads_an_unknown_quotient_says_which_one_and_why() {
    let schema = parse_schema(PLAYERS);
    let scale =
        "the number of decimal places of an operand is unknown, and PostgreSQL rounds by it";
    let width = "its type depends on whether an integer column is integer or bigint";
    for (law, sql, name, expression, reason) in [
        ("not_null(rate)", "SELECT amount / 2 AS rate FROM players", "rate", "amount / 2", scale),
        (
            "finite(rate)",
            "SELECT price / amount AS rate FROM players",
            "rate",
            "price / amount",
            scale,
        ),
        (
            "unique(rate)",
            "SELECT SUM(score) / COUNT(*) AS rate FROM players",
            "rate",
            "SUM(score) / COUNT(*)",
            width,
        ),
        (
            "not_null(rate)",
            "SELECT COUNT(score) * 100 / COUNT(*) AS rate FROM players",
            "rate",
            "COUNT(score) * 100 / COUNT(*)",
            "its numerator is a filtered or scaled count",
        ),
    ] {
        let sql = format!("-- @law {law}\n{sql}");
        let err = prepare_query(&sql, &schema, None).expect_err(&sql);
        let label = law.split_once('(').map_or(law, |(label, _)| label);
        assert_eq!(
            err.to_string(),
            format!(
                "`{label}` reads `{name}`, and sqlws does not know the value of `{expression}` \
                 because {reason}"
            ),
            "`{sql}`"
        );
        assert_eq!(span_text(&sql, &err), format!("@law {law}"), "`{sql}`");
    }
    for law in ["unique(id)", "returns(columns = 2)", "not_null(id)", "preserves_count(players)"] {
        let sql = format!("-- @law {law}\nSELECT id, amount / games AS rate FROM players");
        prepare_query(&sql, &schema, None).unwrap_or_else(|err| panic!("`{sql}`: {err}"));
    }
}
