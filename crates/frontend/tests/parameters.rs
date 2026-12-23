#![cfg(test)]

use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use sqlws_frontend::application::{
    ApplicationQuery, Call, ParameterSpec, ResolvedParameter, Value,
};
use sqlws_frontend::{
    FrontendError, SchemaSpec, parse_and_lower_sql, parse_schema_toml, prepare_query,
};
use sqlws_ir::{
    LawName, Literal, Numeric, Parameter, RelationalExpression, ScalarExpression, SqlType,
    collect_parameters,
};
use sqlws_laws::OutputContract;

const SCHEMA: &str = r#"
[session]
text_collation = "builtin_c_utf8"

[[tables]]
name = "orders"
columns = [
  { name = "id", type = "int", nullable = false },
  { name = "store_id", type = "int" },
  { name = "price", type = "numeric(10,2)" },
  { name = "email", type = "text" },
  { name = "paid", type = "bool" },
  { name = "day", type = "date" },
  { name = "placed_at", type = "timestamptz" },
  { name = "token", type = "opaque" },
]

[[tables]]
name = "stores"
columns = [{ name = "id", type = "int" }, { name = "name", type = "text" }]
"#;

const INT: SqlType = SqlType::Int;
const TEXT: SqlType = SqlType::Text;
const BOOL: SqlType = SqlType::Bool;
const NUMERIC: SqlType = SqlType::Numeric;

const UNTYPED: &str = "parameter $1 has no type the query determines (declare its type)";

fn schema() -> SchemaSpec {
    parse_schema_toml(SCHEMA).expect("the test schema is valid")
}

fn position(index: usize) -> NonZeroUsize {
    NonZeroUsize::new(index).expect("positions start at 1")
}

fn symbolic(index: usize) -> ParameterSpec {
    ParameterSpec { position: position(index), name: None, ty: None, nullable: None, fixed: None }
}

fn named(index: usize, name: &str) -> ParameterSpec {
    ParameterSpec { name: Some(name.to_owned()), ..symbolic(index) }
}

fn typed(index: usize, ty: SqlType) -> ParameterSpec {
    ParameterSpec { ty: Some(ty), ..symbolic(index) }
}

fn fixed(index: usize, value: Literal) -> ParameterSpec {
    ParameterSpec { fixed: Some(value), ..symbolic(index) }
}

fn text(value: &str) -> Literal {
    Literal::Text(value.to_owned())
}

fn numeric(value: i64) -> Literal {
    Literal::Numeric(Numeric::from_i64(value))
}

fn predicate(plan: &RelationalExpression) -> &ScalarExpression {
    let predicate = plan.nodes().into_iter().find_map(|node| {
        let RelationalExpression::Filter { predicate, .. } = node else { return None };
        Some(predicate)
    });
    predicate.unwrap_or_else(|| panic!("expected a Filter in {plan}"))
}

struct Lowered {
    plan: RelationalExpression,
    parameters: Vec<ResolvedParameter>,
}

fn law(name: &str) -> Call {
    Call::new(LawName::new(name))
}

fn not_null() -> Call {
    law("not_null").with("column", Value::column("id"))
}

fn no_rows_on_empty() -> Call {
    law("on_empty").with("expected", Value::Keyword("no_rows"))
}

fn lower_for(law: &Call, sql: &str, specs: &[ParameterSpec]) -> Result<Lowered, FrontendError> {
    let schema = schema();
    let laws = std::slice::from_ref(law);
    let query = ApplicationQuery::parse_with_params(sql, &schema, laws, specs)?;
    let parameters = query.parameters().to_vec();
    let plan = query.bind(None)?.plan;
    Ok(Lowered { plan, parameters })
}

fn lower(sql: &str, specs: &[ParameterSpec]) -> Result<Lowered, FrontendError> {
    lower_for(&not_null(), sql, specs)
}

fn lower_where(condition: &str, specs: &[ParameterSpec]) -> Lowered {
    let sql = format!("SELECT id FROM orders WHERE {condition}");
    lower(&sql, specs).unwrap_or_else(|err| panic!("`{condition}` should lower, got {err:?}"))
}

fn types(parameters: &[ResolvedParameter]) -> Vec<(usize, SqlType)> {
    parameters.iter().map(|p| (p.position.get(), p.parameter.ty)).collect()
}

fn parameter_uses(plan: &RelationalExpression) -> usize {
    let nodes = plan.scalar_nodes().into_iter();
    nodes.filter(|node| matches!(node, ScalarExpression::Parameter(_))).count()
}

fn assert_refused(sql: &str, specs: &[ParameterSpec], expected: &str, at: Option<&str>) {
    assert_refused_for(&not_null(), sql, specs, expected, at);
}

fn assert_refused_for(
    law: &Call,
    sql: &str,
    specs: &[ParameterSpec],
    expected: &str,
    at: Option<&str>,
) {
    let error = lower_for(law, sql, specs).err();
    let error = error.unwrap_or_else(|| panic!("`{sql}` should be refused"));
    let FrontendError::UnsupportedConstruct { construct, span } = error else {
        panic!("`{sql}` gave another error: {error:?}");
    };
    assert_eq!(construct, expected, "`{sql}`");
    let quoted = span.map(|span| {
        sql.get(span.offset..span.offset + span.len)
            .expect("diagnostic span must be valid SQL text")
    });
    assert_eq!(quoted, at, "`{sql}`");
}

#[test]
fn undeclared_parameters_take_the_type_their_context_expects() {
    let cases: [(&str, &str, &[SqlType]); 20] = [
        ("store_id = $1", "store_id = $1", &[INT]),
        ("$1 = store_id", "$1 = store_id", &[INT]),
        ("store_id <> $1", "store_id != $1", &[INT]),
        ("price >= ($1)", "price >= $1", &[NUMERIC]),
        ("email = $1", "email = $1", &[TEXT]),
        ("email < $1", "email < $1", &[TEXT]),
        ("day < $1", "day < $1", &[SqlType::Date]),
        ("placed_at > $1", "placed_at > $1", &[SqlType::TimestampTz]),
        ("$1", "$1", &[BOOL]),
        ("NOT $1", "NOT $1", &[BOOL]),
        ("$1 OR $2", "$1 OR $2", &[BOOL, BOOL]),
        ("paid = $1", "paid = $1", &[BOOL]),
        ("store_id = $1 + 1", "store_id = ($1 + 1)", &[INT]),
        ("store_id - $1 = 2", "(store_id - $1) = 2", &[INT]),
        ("$1 + price > 0", "($1 + price) > 0", &[NUMERIC]),
        ("id BETWEEN $1 AND $2", "(id >= $1) AND (id <= $2)", &[INT, INT]),
        ("id IN ($1, $2)", "(id = $1) OR (id = $2)", &[INT, INT]),
        ("id IN ($1, 1.5)", "(id = $1) OR (id = NUMERIC '1.5')", &[NUMERIC]),
        ("$1 LIKE 'a%'", "$1 LIKE 'a%'", &[TEXT]),
        ("store_id = $1 AND $2 = $1", "(store_id = $1) AND ($2 = $1)", &[INT, INT]),
    ];
    for (condition, expected, expected_types) in cases {
        let Lowered { plan, parameters } = lower_where(condition, &[]);
        assert_eq!(predicate(&plan).to_string(), expected, "`{condition}`");
        let actual: Vec<_> = parameters.iter().map(|p| p.parameter.ty).collect();
        assert_eq!(actual, expected_types, "`{condition}`");
        for (index, resolved) in parameters.iter().enumerate() {
            let parameter =
                Parameter { position: position(index + 1), ty: actual[index], nullable: true };
            let expected = ResolvedParameter {
                position: position(index + 1),
                name: None,
                parameter,
                fixed: None,
                parsed_from: None,
            };
            assert_eq!(resolved, &expected, "`{condition}`");
        }
    }
}

#[test]
fn having_types_a_parameter_from_the_aggregate_it_is_compared_with() {
    let cases: [(&str, &str, &[SqlType]); 8] = [
        ("COUNT(*) > $1", "__agg_0 > $1", &[INT]),
        ("$1 <= SUM(price)", "$1 <= __agg_0", &[NUMERIC]),
        ("MAX(day) = $1", "price = $1", &[SqlType::Date]),
        ("MIN(day) BETWEEN $1 AND $2", "(__agg_0 >= $1) AND (__agg_0 <= $2)", &[SqlType::Date; 2]),
        ("COUNT(*) IN ($1, $2)", "(__agg_0 = $1) OR (__agg_0 = $2)", &[INT, INT]),
        ("COUNT(*) - $1 > 0", "(__agg_0 - $1) > 0", &[INT]),
        ("COALESCE(MAX(email), $1) = 'a'", "(COALESCE(__agg_0, $1)) = 'a'", &[TEXT]),
        ("$1", "$1", &[BOOL]),
    ];
    for (condition, expected, expected_types) in cases {
        let sql =
            format!("SELECT id, MAX(day) AS price FROM orders GROUP BY id HAVING {condition}");
        let Lowered { plan, parameters } =
            lower(&sql, &[]).unwrap_or_else(|err| panic!("`{sql}` should lower, got {err:?}"));
        assert_eq!(predicate(&plan).to_string(), expected, "`{condition}`");
        let actual: Vec<_> = parameters.iter().map(|p| p.parameter.ty).collect();
        assert_eq!(actual, expected_types, "`{condition}`");
    }
}

#[test]
fn a_null_test_takes_its_type_from_a_later_use() {
    for condition in ["$1 IS NULL OR store_id = $1", "store_id = $1 OR $1 IS NULL"] {
        let Lowered { plan, parameters } = lower_where(condition, &[]);
        assert_eq!(types(&parameters), [(1, INT)], "`{condition}`");
        let nodes = predicate(&plan).nodes();
        let uses = nodes.iter().filter(|node| matches!(node, ScalarExpression::Parameter(_)));
        assert_eq!(uses.count(), 2, "`{condition}`");
    }
    let sql = "SELECT id FROM orders WHERE $1 IS NOT NULL";
    assert_refused(sql, &[], UNTYPED, Some("$1"));
    let declared = lower(sql, &[typed(1, TEXT)]).expect("a declared type is enough");
    assert_eq!(predicate(&declared.plan).to_string(), "$1 IS NOT NULL");
    assert_eq!(types(&declared.parameters), [(1, TEXT)]);
}

#[test]
fn every_lowering_mode_types_a_null_test_from_a_later_use() {
    let returns = law("returns").with("output", Value::Output(OutputContract::Width(1)));
    let cases = [
        (not_null(), "id"),
        (no_rows_on_empty(), "id"),
        (returns.clone(), "id"),
        (returns, "store_id::text AS label"),
        (law("safe_division"), "id"),
        (law("safe_division"), "id / store_id AS ratio, id"),
    ];
    for (law, items) in cases {
        let sql = format!("SELECT {items} FROM orders WHERE $1 IS NULL OR store_id = $1");
        let lower = |specs: &[ParameterSpec]| {
            lower_for(&law, &sql, specs).unwrap_or_else(|err| panic!("{law:?} `{sql}`: {err:?}"))
        };
        let [inferred, declared] = [lower(&[]), lower(&[typed(1, INT)])];
        assert_eq!(inferred.plan, declared.plan, "{law:?} `{sql}`");
        assert_eq!(inferred.parameters, declared.parameters, "{law:?} `{sql}`");
        assert_eq!(types(&inferred.parameters), [(1, INT)], "{law:?} `{sql}`");
        assert_eq!(parameter_uses(&inferred.plan), 2, "{law:?} `{sql}`");
    }
}

#[test]
fn a_reduced_count_ratio_still_reads_the_parameters_of_its_filter() {
    let share = |filter: &str| {
        format!("SELECT COUNT(*) FILTER (WHERE {filter}) / COUNT(*) AS share FROM orders")
    };
    let sql = share("$1 IS NULL OR store_id = $1");
    let lowered = lower_for(&law("safe_division"), &sql, &[]).expect("the ratio lowers");
    assert_eq!(types(&lowered.parameters), [(1, INT)]);
    assert_eq!(parameter_uses(&lowered.plan), 0);
    let untyped = share("$1 IS NULL");
    assert_refused_for(&law("safe_division"), &untyped, &[], UNTYPED, Some("$1"));
}

#[test]
fn division_operands_take_a_declared_cast_or_coalesced_type() {
    let schema = schema();
    let laws = [law("safe_division")];
    let cases = [
        ("100 / $1", vec![typed(1, INT)], INT),
        ("100 / NULLIF($1, 0)", vec![typed(1, INT)], INT),
        ("100 / COALESCE($1, 0)", vec![], INT),
        ("price / $1::int", vec![], INT),
        ("price / $1::numeric", vec![], NUMERIC),
    ];
    for (division, specs, ty) in cases {
        let sql = format!("SELECT {division} AS ratio FROM orders");
        let query = ApplicationQuery::parse_with_params(&sql, &schema, &laws, &specs)
            .unwrap_or_else(|err| panic!("`{sql}`: {err:?}"));
        assert_eq!(types(query.parameters()), [(1, ty)], "`{sql}`");
        assert_eq!(query.output_schema(), None, "`{sql}`");
    }
    let sql = "SELECT price / $1 AS ratio FROM orders";
    assert_refused_for(&laws[0], sql, &[], UNTYPED, Some("$1"));
}

#[test]
fn parameters_keep_the_opaque_null_checks() {
    let token = "SELECT id FROM orders WHERE store_id = $1 AND token IS NULL";
    let parameter = "SELECT id FROM orders WHERE $1 IS NULL AND token = $1";
    for law in [no_rows_on_empty(), law("deterministic"), law("safe_division")] {
        for (sql, specs) in [(token, vec![]), (parameter, vec![fixed(1, Literal::Null)])] {
            let error = lower_for(&law, sql, &specs).err();
            let error = error.unwrap_or_else(|| panic!("{law:?} should refuse `{sql}`"));
            assert!(error.to_string().contains("opaque_nulls"), "{law:?} `{sql}`: {error}");
        }
    }
    assert!(lower(token, &[]).is_ok());
    let confirmed = SCHEMA.replacen("[session]", "[session]\nopaque_nulls = \"scalar\"", 1);
    let confirmed = parse_schema_toml(&confirmed).expect("the confirmed schema is valid");
    let parsed = ApplicationQuery::parse(token, &confirmed, &[no_rows_on_empty()])
        .map(|query| types(query.parameters()));
    assert_eq!(parsed, Ok(vec![(1, INT)]));
}

#[test]
fn coalesce_types_a_parameter_from_its_other_argument() {
    let cases: [(&str, &str, &[SqlType]); 9] = [
        ("COALESCE(store_id, $1) = 1", "(COALESCE(store_id, $1)) = 1", &[INT]),
        (
            "COALESCE($1, $2, price) > 1",
            "(COALESCE($1, COALESCE($2, price))) > 1",
            &[NUMERIC, NUMERIC],
        ),
        (
            "COALESCE($1, $2, $3) = 'a'",
            "(COALESCE($1, COALESCE($2, $3))) = 'a'",
            &[TEXT, TEXT, TEXT],
        ),
        ("COALESCE($1, price) > 1", "(COALESCE($1, price)) > 1", &[NUMERIC]),
        ("COALESCE($1, paid)", "COALESCE($1, paid)", &[BOOL]),
        ("COALESCE(day, $1) IS NULL", "(COALESCE(day, $1)) IS NULL", &[SqlType::Date]),
        ("COALESCE($1, $2) = 'a'", "(COALESCE($1, $2)) = 'a'", &[TEXT, TEXT]),
        ("email = COALESCE($1, 'a')", "email = (COALESCE($1, 'a'))", &[TEXT]),
        (
            "$1 IS NULL OR COALESCE($1, store_id) = 3",
            "($1 IS NULL) OR ((COALESCE($1, store_id)) = 3)",
            &[INT],
        ),
    ];
    for (condition, expected, expected_types) in cases {
        let Lowered { plan, parameters } = lower_where(condition, &[]);
        assert_eq!(predicate(&plan).to_string(), expected, "`{condition}`");
        let actual: Vec<_> = parameters.iter().map(|p| p.parameter.ty).collect();
        assert_eq!(actual, expected_types, "`{condition}`");
    }
    let grouped = "SELECT id, COALESCE(SUM(price), $1) AS total FROM orders GROUP BY id";
    let lowered = lower(grouped, &[]).expect("a grouped argument has a type");
    assert_eq!(types(&lowered.parameters), [(1, NUMERIC)]);

    for (value, expected) in [
        (Literal::Int(5), "(COALESCE(price, NUMERIC '5')) > 1"),
        (Literal::Null, "(COALESCE(price, NULL::NUMERIC)) > 1"),
    ] {
        let Lowered { plan, .. } = lower_where("COALESCE(price, $1) > 1", &[fixed(1, value)]);
        assert_eq!(predicate(&plan).to_string(), expected);
    }
    let sql = "SELECT id FROM orders WHERE COALESCE(price, $1) > 1";
    let expected = "COALESCE argument requiring conversion to NUMERIC";
    assert_refused(sql, &[typed(1, INT)], expected, Some("$1"));
    let opaque = lower("SELECT id FROM orders WHERE COALESCE(token, $1) IS NULL", &[]).err();
    let opaque = opaque.expect("an opaque argument is refused").to_string();
    assert!(opaque.contains("COALESCE on an opaque column"), "{opaque}");
}

#[test]
fn case_and_nullif_type_a_parameter_like_postgres_16() {
    let cases: [(&str, &str, &[SqlType]); 9] = [
        (
            "CASE WHEN paid THEN $1 ELSE price END > 1",
            "(CASE WHEN paid THEN $1 ELSE price END) > 1",
            &[NUMERIC],
        ),
        (
            "CASE $1 WHEN 'a' THEN paid END",
            "CASE WHEN $1 = 'a' THEN paid ELSE NULL::BOOL END",
            &[TEXT],
        ),
        (
            "CASE store_id WHEN $1 THEN paid END",
            "CASE WHEN store_id = $1 THEN paid ELSE NULL::BOOL END",
            &[INT],
        ),
        ("CASE WHEN $1 THEN paid END", "CASE WHEN $1 THEN paid ELSE NULL::BOOL END", &[BOOL]),
        (
            "CASE WHEN paid THEN $1 ELSE $2 END = 'a'",
            "(CASE WHEN paid THEN $1 ELSE $2 END) = 'a'",
            &[TEXT, TEXT],
        ),
        ("NULLIF($1, store_id) = 3", "(CASE WHEN $1 = store_id THEN NULL ELSE $1 END) = 3", &[INT]),
        (
            "NULLIF(email, $1) = 'a'",
            "(CASE WHEN email = $1 THEN NULL ELSE email END) = 'a'",
            &[TEXT],
        ),
        (
            "NULLIF(price, $1) > 1",
            "(CASE WHEN price = $1 THEN NULL ELSE price END) > 1",
            &[NUMERIC],
        ),
        ("NULLIF($1, $2) = 'a'", "(CASE WHEN $1 = $2 THEN NULL ELSE $1 END) = 'a'", &[TEXT, TEXT]),
    ];
    for (condition, expected, expected_types) in cases {
        let Lowered { plan, parameters } = lower_where(condition, &[]);
        assert_eq!(predicate(&plan).to_string(), expected, "`{condition}`");
        let actual: Vec<_> = parameters.iter().map(|p| p.parameter.ty).collect();
        assert_eq!(actual, expected_types, "`{condition}`");
    }
    assert!(lower("SELECT id FROM orders WHERE CASE $1 WHEN 1 THEN paid END", &[]).is_err());
}

#[test]
fn a_fixed_parameter_cannot_show_that_planning_removes_a_constant_division() {
    let lower = |item: &str, specs: &[ParameterSpec]| {
        lower_for(&law("safe_division"), &format!("SELECT {item} AS x FROM orders"), specs)
    };
    let one = [fixed(1, Literal::Int(1))];
    for item in [
        "CASE WHEN $1 = 2 THEN 1 / 0 END",
        "CASE WHEN store_id = $1 THEN 1 / COALESCE(0, store_id) END",
        "CASE WHEN store_id = $1 THEN 1 / NULLIF(0, store_id + NULL::int) END",
    ] {
        let sql = format!("SELECT {item} AS x FROM orders");
        let expected = "constant division in CASE with a fixed parameter";
        assert_refused_for(&law("safe_division"), &sql, &one, expected, Some(&sql));
    }
    lower("CASE WHEN store_id = $1 THEN price / store_id END", &one)
        .expect("a division that reads every row does not depend on planning");
}

#[test]
fn a_parameter_beside_a_division_in_case_needs_a_type() {
    let law = law("safe_division");
    let sql = "SELECT CASE WHEN store_id <> 0 THEN price / store_id ELSE $1 END AS x FROM orders";
    let expected = "CASE with a division and a string or parameter without a type";
    assert_refused_for(&law, sql, &[], expected, Some("$1"));
    lower_for(&law, sql, &[typed(1, NUMERIC)]).expect("a declared parameter has a type");
}

#[test]
fn a_fixed_value_does_not_set_the_integer_width_of_its_parameter() {
    let schema = schema();
    let laws = [not_null()];
    let fixed = ParameterSpec { ty: Some(INT), ..fixed(1, Literal::Int(3_000_000_000)) };
    for spec in [typed(1, INT), fixed] {
        for (projected, expected) in [
            ("$1", INT),
            ("-$1", INT),
            ("$1 + 1", INT),
            ("COALESCE($1, 0)", INT),
            ("$1 + 3000000000", NUMERIC),
            ("$1::bigint", NUMERIC),
        ] {
            let sql = format!(
                "WITH t AS (SELECT {projected} AS n FROM orders) SELECT SUM(n) AS total FROM t"
            );
            let specs = std::slice::from_ref(&spec);
            let query = ApplicationQuery::parse_with_params(&sql, &schema, &laws, specs)
                .unwrap_or_else(|err| panic!("`{sql}`: {err:?}"));
            let output = query.output_schema().expect("a row query keeps its fields");
            assert_eq!(output.columns[0].ty.sql, expected, "`{projected}` with {spec:?}");
        }
    }
}

#[test]
fn every_use_of_one_input_lowers_to_one_parameter() {
    let sql = "WITH picked AS (SELECT id, store_id FROM orders WHERE store_id = $3) \
               SELECT p.id, $2 AS chosen FROM picked p \
               JOIN stores s ON s.id = p.store_id AND s.id <> $1 \
               WHERE p.store_id = $2 AND EXISTS (SELECT 1 FROM stores t WHERE t.id = $3)";
    let Lowered { plan, parameters } =
        lower(sql, &[named(3, "store"), named(2, "store")]).expect("the query lowers");

    let store = Parameter { position: position(2), ty: INT, nullable: true };
    let other = Parameter { position: position(1), ..store };
    let in_plan = collect_parameters([&plan]).expect("the parameters agree");
    assert_eq!(in_plan.into_values().collect::<Vec<_>>(), [other, store]);

    let resolved = |index, name: Option<&str>, parameter| ResolvedParameter {
        position: position(index),
        name: name.map(str::to_owned),
        parameter,
        fixed: None,
        parsed_from: None,
    };
    let expected = [
        resolved(1, None, other),
        resolved(2, Some("store"), store),
        resolved(3, Some("store"), store),
    ];
    assert_eq!(parameters, expected);
}

#[test]
fn declared_types_and_nullability_reach_the_plan() {
    let spec = ParameterSpec { nullable: Some(false), ..typed(1, INT) };
    let Lowered { plan, parameters } = lower_where("price > $1", &[spec]);
    let expected = Parameter { position: position(1), ty: INT, nullable: false };
    assert_eq!(parameters[0].parameter, expected);
    assert!(predicate(&plan).nodes().contains(&&ScalarExpression::Parameter(expected)));

    let mixed = lower_where("price > $1 AND store_id = $1", &[typed(1, NUMERIC)]);
    assert_eq!(types(&mixed.parameters), [(1, NUMERIC)]);
}

#[test]
fn fixed_values_become_literals_of_the_parameter_type() {
    let cases = [
        ("store_id = $1", Literal::Int(42), "store_id = 42", Literal::Int(42)),
        ("price = $1", Literal::Int(5), "price = NUMERIC '5'", numeric(5)),
        ("price = $1", text("5"), "price = NUMERIC '5'", numeric(5)),
        ("email = $1", text("it's $2"), "email = 'it''s $2'", text("it's $2")),
        ("$1 OR paid", Literal::Bool(true), "TRUE OR paid", Literal::Bool(true)),
        ("store_id = $1", Literal::Null, "store_id = NULL::INT", Literal::TypedNull(INT)),
        ("email LIKE $1", text("a%"), "email LIKE 'a%'", text("a%")),
    ];
    for (condition, value, expected, resolved) in cases {
        let Lowered { plan, parameters } = lower_where(condition, &[fixed(1, value)]);
        assert_eq!(predicate(&plan).to_string(), expected, "`{condition}`");
        assert_eq!(parameters[0].fixed, Some(resolved), "`{condition}`");
        assert_eq!(collect_parameters([&plan]), Ok(BTreeMap::new()));
    }
}

#[test]
fn a_negated_fixed_integer_stays_an_integer() {
    for (value, expected) in
        [(7, "store_id = (-7)"), (i64::MIN, "store_id = (-(-9223372036854775808))")]
    {
        let spec = ParameterSpec { ty: Some(INT), ..fixed(1, Literal::Int(value)) };
        let Lowered { plan, .. } = lower_where("store_id = -$1", &[spec]);
        assert_eq!(predicate(&plan).to_string(), expected);
    }
}

#[test]
fn fixed_dates_lower_like_the_same_string_literal() {
    for (column, value) in [("day", "2026-03-01"), ("placed_at", "2026-03-01 10:00:00+02")] {
        let literal = lower_where(&format!("{column} >= '{value}'"), &[]);
        let parameter = lower_where(&format!("{column} >= $1"), &[fixed(1, text(value))]);
        assert_eq!(parameter.plan, literal.plan, "{column}");
        assert_eq!(parameter.parameters[0].parsed_from.as_deref(), Some(value));
    }
}

#[test]
fn a_fixed_name_fixes_every_position_of_its_input() {
    let store = ParameterSpec { fixed: Some(Literal::Int(42)), ..named(2, "store") };
    let Lowered { plan, parameters } =
        lower_where("store_id = $1 OR id = $2 OR id = $3", &[named(1, "store"), store]);
    assert_eq!(predicate(&plan).to_string(), "((store_id = 42) OR (id = 42)) OR (id = $3)");
    let fixed: Vec<_> = parameters.iter().map(|p| p.fixed.clone()).collect();
    assert_eq!(fixed, [Some(Literal::Int(42)), Some(Literal::Int(42)), None]);
}

#[test]
fn explicit_casts_type_a_parameter() {
    for (cast, ty) in [
        ("$1::int", INT),
        ("CAST($1 AS bigint)", INT),
        ("$1::numeric", NUMERIC),
        ("$1::date", SqlType::Date),
        ("$1::timestamptz", SqlType::TimestampTz),
        ("$1::text", TEXT),
        ("$1::bool", BOOL),
    ] {
        let Lowered { plan, parameters } = lower_where(&format!("{cast} IS NULL"), &[]);
        assert_eq!(predicate(&plan).to_string(), "$1 IS NULL", "{cast}");
        assert_eq!(types(&parameters), [(1, ty)], "{cast}");
    }
    let sql = "SELECT id FROM orders WHERE store_id = $1::smallint";
    let too_wide = lower(sql, &[fixed(1, Literal::Int(40_000))]).err();
    assert!(matches!(too_wide, Some(FrontendError::InvalidNumeric { .. })), "{too_wide:?}");
    let rounded = lower_where("price = $1::numeric(10,2)", &[fixed(1, text("1.005"))]);
    let literal = lower_where("price = 1.005::numeric(10,2)", &[]);
    assert_eq!(rounded.plan, literal.plan);
}

#[test]
fn a_grouping_expression_matches_only_the_same_parameter_positions() {
    let query = |selected: &str| {
        format!("SELECT id + {selected} AS id, COUNT(*) AS n FROM orders GROUP BY id + $1")
    };
    let value = |index| fixed(index, Literal::Int(2));
    let both = [value(1), value(2)];
    lower("SELECT id + $1 AS id, COUNT($2 + id) AS n FROM orders GROUP BY id + $1", &both).unwrap();
    lower(&query("$1"), &[typed(1, INT)]).unwrap();
    for (selected, specs) in [("$2", both.to_vec()), ("2", vec![value(1)])] {
        let error = lower(&query(selected), &specs).err().map(|error| error.to_string());
        let expected = "unsupported SQL construct: ungrouped column `id` in aggregate query";
        assert_eq!(error.as_deref(), Some(expected), "{selected}");
    }
}

#[test]
fn a_fixed_zero_offset_retains_every_row_and_parameter() {
    let base = "SELECT id FROM orders";
    for sql in [base.to_owned(), format!("{base} ORDER BY id LIMIT 2")] {
        let plain = lower(&sql, &[]).unwrap();
        let literal = lower(&format!("{sql} OFFSET 0"), &[]).unwrap();
        let offset = format!("{sql} OFFSET $1");
        let fixed_zero = lower(&offset, &[fixed(1, Literal::Int(0))]).unwrap();
        assert_eq!(plain.plan, literal.plan);
        assert_eq!(plain.plan, fixed_zero.plan);
        assert_eq!(types(&fixed_zero.parameters), [(1, INT)]);
        assert_eq!(fixed_zero.parameters[0].fixed, Some(Literal::Int(0)));
        for input in [symbolic(1), fixed(1, Literal::Int(1)), fixed(1, Literal::Null)] {
            assert!(lower(&offset, &[input]).is_err());
        }
        assert!(lower(&format!("{sql} OFFSET 1"), &[]).is_err());
    }
    assert!(lower(&format!("{base} LIMIT 1 OFFSET 0"), &[]).is_err());
}

#[test]
fn a_fixed_limit_lowers_like_a_number() {
    let sql = |limit| format!("SELECT id FROM orders ORDER BY id LIMIT {limit}");
    let literal = lower(&sql("5 "), &[]).expect("a number is a LIMIT");
    let parameter = lower(&sql("$1"), &[fixed(1, Literal::Int(5))]).expect("a fixed LIMIT lowers");
    assert_eq!(parameter.plan, literal.plan);
    let refusals = [
        (symbolic(1), "parameter $1 as a LIMIT count (give it a fixed integer value)"),
        (fixed(1, Literal::Null), "parameter $1 as a LIMIT count (give it a fixed integer value)"),
        (fixed(1, Literal::Int(-1)), "parameter $1 as a negative LIMIT count"),
    ];
    for (spec, expected) in refusals {
        assert_refused(&sql("$1"), &[spec], expected, Some("$1"));
    }
}

#[test]
fn a_rank_filter_needs_a_number_in_the_sql_text() {
    let sql = "WITH w AS (SELECT id, row_number() OVER (PARTITION BY store_id ORDER BY id) AS rn \
               FROM orders) SELECT id FROM w WHERE rn <= $1";
    let expected = "row_number() filter other than = 1, <= n or < n";
    assert_refused(sql, &[fixed(1, Literal::Int(2))], expected, Some("rn <= $1"));
}

#[test]
fn conflicting_or_untyped_uses_are_refused_at_the_placeholder() {
    let cases = [
        (
            "store_id = $1 AND price = $1",
            "parameter $1 used both as INT and as NUMERIC (declare its type)",
        ),
        ("store_id = $1 AND $1", "parameter $1 used both as INT and as BOOL (declare its type)"),
        ("$1 = $2", UNTYPED),
        ("$1 = 'a'", UNTYPED),
        ("$1 IN ('a', 'b')", UNTYPED),
        ("-$1 = $2", UNTYPED),
        ("store_id = NULL + $1", UNTYPED),
        ("email LIKE $1", "parameter $1 as a LIKE pattern (give it a fixed text value)"),
        ("token = $1", "parameter $1 of an opaque type, such as uuid, without a fixed value"),
        ("price = $1::numeric(10,2)", "parameter $1 cast to NUMERIC(10,2) (give it a fixed value)"),
        ("email = $1::varchar(5)", "parameter $1 cast to VARCHAR(5)"),
        ("store_id = $0", "placeholder `$0` (number parameters as $1, $2, ...)"),
    ];
    for (condition, expected) in cases {
        let at = if condition.contains("$0") { "$0" } else { "$1" };
        let sql = format!("SELECT id FROM orders WHERE {condition}");
        assert_refused(&sql, &[], expected, Some(at));
    }
    let projected = "SELECT id, $1 AS label FROM orders";
    assert_refused(projected, &[], UNTYPED, Some("$1"));
}

#[test]
fn specs_that_contradict_the_query_are_refused() {
    let declared = |expected: &str| format!("parameter $1 declared as {expected} is expected");
    let cases = [
        ("email = $1", typed(1, INT), declared("INT where TEXT")),
        ("$1 AND paid", typed(1, INT), declared("INT where BOOL")),
        ("day = $1::date", typed(1, TEXT), declared("TEXT where DATE")),
        (
            "email = $1",
            fixed(1, Literal::Int(1)),
            "parameter $1 of type TEXT with a fixed INT value".to_owned(),
        ),
        (
            "token = $1",
            fixed(1, text("a0eebc99")),
            "parameter $1 of type OPAQUE with a fixed TEXT value".to_owned(),
        ),
    ];
    for (condition, spec, expected) in cases {
        let sql = format!("SELECT id FROM orders WHERE {condition}");
        assert_refused(&sql, &[spec], &expected, Some("$1"));
    }
    let sql = "SELECT id FROM orders WHERE day = $1";
    let invalid = lower(sql, &[fixed(1, text("2026-02-30"))]).err();
    assert!(matches!(invalid, Some(FrontendError::InvalidTemporalLiteral { .. })), "{invalid:?}");
}

#[test]
fn contradicting_specs_are_refused_before_lowering() {
    let store = |index, spec: ParameterSpec| ParameterSpec {
        position: position(index),
        name: Some("store".to_owned()),
        ..spec
    };
    let not_null = ParameterSpec { nullable: Some(false), ..symbolic(1) };
    let nullable = ParameterSpec { nullable: Some(true), ..symbolic(1) };
    let conflict = |field: &str| {
        format!("conflicting {field} for parameters $1 and $2 (`store`), which are one input")
    };
    let cases = [
        ([symbolic(1), symbolic(1)], "parameter $1 declared more than once".to_owned()),
        ([store(1, typed(1, INT)), store(2, typed(1, TEXT))], conflict("types")),
        ([store(2, not_null.clone()), store(1, nullable)], conflict("nullability")),
        (
            [store(1, fixed(1, Literal::Int(1))), store(2, fixed(1, Literal::Int(2)))],
            conflict("fixed values"),
        ),
        (
            [store(1, not_null), store(2, fixed(1, Literal::Null))],
            "fixed NULL for parameter $1 (`store`) declared as not nullable".to_owned(),
        ),
        (
            [symbolic(1), named(3, "region")],
            "parameter $3 (`region`) declared but absent from the SQL".to_owned(),
        ),
    ];
    let sql = "SELECT id FROM orders WHERE store_id = $1 AND id = $2";
    for (specs, expected) in cases {
        assert_refused(sql, &specs, &expected, None);
    }
}

#[test]
fn directive_queries_keep_refusing_placeholders() {
    let schema = schema();
    let sql = "SELECT id FROM orders WHERE store_id = $1";
    let error = parse_and_lower_sql(sql, schema.catalog(), schema.session()).err();
    let Some(FrontendError::UnsupportedConstruct { construct, .. }) = error else {
        panic!("expected a refusal, got {error:?}");
    };
    assert_eq!(construct, "unsupported literal");
    for law in ["not_null(id)", "on_empty(no_rows)", "returns(id)", "safe_division()"] {
        let error = prepare_query(&format!("-- @law {law}\n{sql}"), &schema, None).err();
        let Some(FrontendError::UnsupportedConstruct { construct, .. }) = error else {
            panic!("{law} should refuse the placeholder, got {error:?}");
        };
        assert_eq!(construct, "unsupported literal", "{law}");
    }
    let laws = [not_null()];
    let parsed = ApplicationQuery::parse(sql, &schema, &laws);
    let parsed = parsed.expect("application SQL takes parameters");
    assert_eq!(types(parsed.parameters()), [(1, INT)]);
}

#[test]
fn reference_queries_keep_refusing_placeholders() {
    let schema = schema();
    let sql = "SELECT id FROM orders WHERE store_id = $1";
    let laws = [law("same_as").with("reference", Value::Reference("prior.sql".to_owned()))];
    let bind = |reference: &str| {
        let query = ApplicationQuery::parse(sql, &schema, &laws).expect("the query lowers");
        query.bind_with_loader(None, |_| Ok(reference.to_owned()))
    };
    let plain = bind("SELECT id FROM orders");
    assert!(plain.is_ok(), "{plain:?}");
    let error = bind(sql).err();
    let Some(FrontendError::ReferenceQuery { path, reason, .. }) = error else {
        panic!("expected a refused reference, got {error:?}");
    };
    assert_eq!(path, "prior.sql");
    assert_eq!(reason, "unsupported SQL construct: unsupported literal");
}
