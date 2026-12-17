#![cfg(test)]

use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use sqlws_frontend::application::{
    ApplicationQuery, Call, ParameterSpec, ResolvedParameter, Value,
};
use sqlws_frontend::{FrontendError, SchemaSpec, parse_and_lower_sql, parse_schema_toml};
use sqlws_ir::{
    LawName, Literal, Numeric, Parameter, RelationalExpression, ScalarExpression, SqlType,
    collect_parameters,
};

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

fn lower(sql: &str, specs: &[ParameterSpec]) -> Result<Lowered, FrontendError> {
    let schema = schema();
    let query = ApplicationQuery::parse_with_params(sql, &schema, specs)?;
    let parameters = query.parameters().to_vec();
    let law = Call::new(LawName::new("not_null")).with("column", Value::column("id"));
    let plan = query.bind(&[law], None)?.plan;
    Ok(Lowered { plan, parameters })
}

fn lower_where(condition: &str, specs: &[ParameterSpec]) -> Lowered {
    let sql = format!("SELECT id FROM orders WHERE {condition}");
    lower(&sql, specs).unwrap_or_else(|err| panic!("`{condition}` should lower, got {err:?}"))
}

fn types(parameters: &[ResolvedParameter]) -> Vec<(usize, SqlType)> {
    parameters.iter().map(|p| (p.position.get(), p.parameter.ty)).collect()
}

fn assert_refused(sql: &str, specs: &[ParameterSpec], expected: &str, at: Option<&str>) {
    let error = lower(sql, specs).err().unwrap_or_else(|| panic!("`{sql}` should be refused"));
    let FrontendError::UnsupportedConstruct { construct, span } = error else {
        panic!("`{sql}` gave another error: {error:?}");
    };
    assert_eq!(construct, expected, "`{sql}`");
    let quoted = span.map(|span| &sql[span.offset..span.offset + span.len]);
    assert_eq!(quoted, at, "`{sql}`");
}

#[test]
fn undeclared_parameters_take_the_type_their_context_expects() {
    let cases: [(&str, &str, &[SqlType]); 18] = [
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
fn a_null_test_takes_its_type_from_a_later_use() {
    for condition in ["$1 IS NULL OR store_id = $1", "store_id = $1 OR $1 IS NULL"] {
        let Lowered { plan, parameters } = lower_where(condition, &[]);
        assert_eq!(types(&parameters), [(1, INT)], "`{condition}`");
        let nodes = predicate(&plan).nodes();
        let uses = nodes.iter().filter(|node| matches!(node, ScalarExpression::Parameter(_)));
        assert_eq!(uses.count(), 2, "`{condition}`");
    }
    let sql = "SELECT id FROM orders WHERE $1 IS NOT NULL";
    let expected = "parameter $1 has no type the query determines (declare its type)";
    assert_refused(sql, &[], expected, Some("$1"));
    let declared = lower(sql, &[typed(1, TEXT)]).expect("a declared type is enough");
    assert_eq!(predicate(&declared.plan).to_string(), "$1 IS NOT NULL");
    assert_eq!(types(&declared.parameters), [(1, TEXT)]);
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
fn conflicting_or_untyped_uses_are_refused_at_the_placeholder() {
    let untyped = "parameter $1 has no type the query determines (declare its type)";
    let cases = [
        (
            "store_id = $1 AND price = $1",
            "parameter $1 used both as INT and as NUMERIC (declare its type)",
        ),
        ("store_id = $1 AND $1", "parameter $1 used both as INT and as BOOL (declare its type)"),
        ("$1 = $2", untyped),
        ("$1 = 'a'", untyped),
        ("$1 IN ('a', 'b')", untyped),
        ("-$1 = $2", untyped),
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
    assert_refused(projected, &[], untyped, Some("$1"));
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
    let parsed = ApplicationQuery::parse(sql, &schema).expect("application SQL takes parameters");
    assert_eq!(types(parsed.parameters()), [(1, INT)]);
}
