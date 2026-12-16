use std::collections::BTreeSet;

use sqlws_ir::AggFunc::{Avg, Count, Max, Min, Sum};
use sqlws_ir::BinaryOp::{Add, Gt, Gte, ILike, Like, Lt, Lte, Sub, TextBefore};
use sqlws_ir::JoinKind::{Anti, Inner, Left, Semi};
use sqlws_ir::SqlType::{Bool, Date, Int, Numeric, Opaque, Text, Timestamp, TimestampTz};
use sqlws_ir::TypeContext::{ArithmeticOperand, EqualityComparison, OrderingComparison};
use sqlws_ir::UnaryOp::{IsNotNull, IsNull, Neg, Not};
use sqlws_ir::{
    AggFunc, AggOp, AggregateExpression, BinaryOp, Catalog, CivilDate, CivilTime, Claim,
    ClaimLabel, ColumnDef, ColumnName, ColumnRef, ColumnType, Date as DateValue, Decimal, IrError,
    JoinKind, LawName, Literal, Numeric as NumericValue, NumericTypmod, OutputColumn, OutputSchema,
    ProjectionItem, RelationName, RelationalExpression, ScalarExpression, SqlType, TableName,
    TableQualifier, TableSchema, Timestamp as TimestampValue, TypeContext, VerificationBound,
    VerificationSpec, validate_catalog, validate_plan, validate_spec,
};

type Plan = RelationalExpression;
type Expr = ScalarExpression;
type Outcome = Result<(), IrError>;

/// A table written as SQL: `orders` in schema `public`, or `s1.orders`.
fn table_name(path: &str) -> TableName {
    match path.split_once('.') {
        Some((schema, name)) => TableName::qualified(schema, name),
        None => TableName::public(path),
    }
}

/// A qualifier written as SQL: `o` for an alias or bare name, `public.orders` for a base table.
fn qualifier(path: &str) -> TableQualifier {
    match path.split_once('.') {
        Some(_) => table_name(path).qualifier(),
        None => TableQualifier::unqualified(RelationName::new(path)),
    }
}

/// A column written as SQL: `amount`, `o.amount` or `s1.orders.amount`.
fn cref(path: &str) -> ColumnRef {
    match path.rsplit_once('.') {
        Some((table, column)) => ColumnRef::qualified(qualifier(table), ColumnName::new(column)),
        None => ColumnRef::unqualified(ColumnName::new(path)),
    }
}

fn col(path: &str) -> Expr {
    Expr::Column(cref(path))
}

fn lit(literal: Literal) -> Expr {
    Expr::Literal(literal)
}

fn int(value: i64) -> Expr {
    lit(Literal::Int(value))
}

fn null() -> Expr {
    lit(Literal::Null)
}

fn typed_null(ty: SqlType) -> Expr {
    lit(Literal::TypedNull(ty))
}

fn text(value: &str) -> Expr {
    lit(Literal::Text(value.to_owned()))
}

fn numeric(value: Decimal) -> Expr {
    lit(Literal::Numeric(NumericValue::Finite(value)))
}

fn bin(op: BinaryOp, left: Expr, right: Expr) -> Expr {
    Expr::binary(op, left, right)
}

fn eq(left: Expr, right: Expr) -> Expr {
    bin(BinaryOp::Eq, left, right)
}

/// A FROM item written as SQL: `orders`, `orders o` or `s1.orders`.
fn scan(from: &str) -> Plan {
    let (table, alias) = from.split_once(' ').map_or((from, None), |(t, a)| (t, Some(a)));
    Plan::Scan { table: table_name(table), alias: alias.map(RelationName::new) }
}

fn join(kind: JoinKind, left: Plan, right: Plan, on: Expr) -> Plan {
    Plan::Join { kind, left: Box::new(left), right: Box::new(right), on }
}

fn join_on_true(left: Plan, right: Plan) -> Plan {
    join(Inner, left, right, lit(Literal::Bool(true)))
}

fn filter(input: Plan, predicate: Expr) -> Plan {
    Plan::Filter { input: Box::new(input), predicate }
}

fn project<const N: usize>(input: Plan, items: [(Expr, &str); N]) -> Plan {
    let items =
        items.map(|(expr, alias)| ProjectionItem { expr, alias: ColumnName::new(alias) }).into();
    Plan::Project { input: Box::new(input), items }
}

fn aggregate<const N: usize>(input: Plan, group_by: &[&str], aggs: [(AggOp, &str); N]) -> Plan {
    Plan::Aggregate {
        input: Box::new(input),
        group_by: group_by.iter().map(|path| cref(path)).collect(),
        aggregates: aggs
            .map(|(op, alias)| AggregateExpression { op, alias: ColumnName::new(alias) })
            .into(),
    }
}

fn agg(func: AggFunc, column: &str) -> AggOp {
    AggOp::of(func, cref(column))
}

fn rename(input: Plan, alias: &str) -> Plan {
    Plan::Rename { input: Box::new(input), alias: RelationName::new(alias) }
}

fn fixed(precision: u16, scale: i16) -> ColumnType {
    ColumnType::numeric(NumericTypmod::new(precision, scale).ok())
}

fn def(name: &str, ty: impl Into<ColumnType>, nullable: bool) -> ColumnDef {
    ColumnDef { name: ColumnName::new(name), ty: ty.into(), nullable }
}

fn catalog<const N: usize>(tables: [(&str, Vec<ColumnDef>); N]) -> Catalog {
    let tables =
        tables.into_iter().map(|(name, columns)| (table_name(name), TableSchema { columns }));
    Catalog { tables: tables.collect() }
}

/// An output column written as `name`, `o.name` or `public.orders.name`.
fn out(path: &str, ty: impl Into<ColumnType>, nullable: bool) -> OutputColumn {
    let ColumnRef { table, column } = cref(path);
    OutputColumn { qualifier: table, name: column, ty: ty.into(), nullable }
}

fn schema(columns: Vec<OutputColumn>) -> OutputSchema {
    OutputSchema::from_columns(columns)
}

fn columns(catalog: &Catalog, plan: &Plan) -> Result<Vec<OutputColumn>, IrError> {
    validate_plan(catalog, plan).map(|schema| schema.columns)
}

fn assert_outcomes(catalog: &Catalog, cases: Vec<(Plan, Outcome)>) {
    for (plan, expected) in cases {
        assert_eq!(validate_plan(catalog, &plan).map(|_| ()), expected, "{plan}");
    }
}

fn assert_predicates(catalog: &Catalog, table: &str, cases: Vec<(Expr, Outcome)>) {
    for (predicate, expected) in cases {
        let plan = filter(scan(table), predicate.clone());
        assert_eq!(validate_plan(catalog, &plan).map(|_| ()), expected, "{predicate}");
    }
}

fn assert_rejected(catalog: &Catalog, plan: &Plan, message: &str) {
    let result = validate_plan(catalog, plan);
    assert!(matches!(result, Err(IrError::UnsupportedAggregateArgument { .. })), "{result:?}");
    assert_eq!(result.map_err(|error| error.to_string()), Err(message.to_owned()));
}

fn mismatch(context: TypeContext, expected: SqlType, actual: SqlType) -> Outcome {
    Err(IrError::TypeMismatch { expected, actual, context })
}

fn ordering(expected: SqlType, actual: SqlType) -> Outcome {
    mismatch(OrderingComparison, expected, actual)
}

fn equality(expected: SqlType, actual: SqlType) -> Outcome {
    mismatch(EqualityComparison, expected, actual)
}

fn not_bool(actual: SqlType) -> Outcome {
    Err(IrError::PredicateNotBool { actual })
}

fn duplicate_column(name: &str) -> Outcome {
    Err(IrError::DuplicateColumnName(ColumnName::new(name)))
}

fn duplicate_scope(path: &str) -> Outcome {
    Err(IrError::DuplicateTableScope(qualifier(path)))
}

fn ambiguous_table(name: &str) -> Outcome {
    Err(IrError::AmbiguousTable(RelationName::new(name)))
}

fn sample_catalog() -> Catalog {
    catalog([
        (
            "orders",
            vec![
                def("id", Int, false),
                def("customer_id", Int, false),
                def("amount", Int, false),
                def("discount", Int, true),
                def("active", Bool, true),
                def("note", Text, true),
            ],
        ),
        (
            "customers",
            vec![def("id", Int, false), def("name", Text, false), def("tier", Text, true)],
        ),
    ])
}

fn temporal_catalog() -> Catalog {
    let events = vec![
        def("day", Date, false),
        def("local_at", Timestamp, true),
        def("at", TimestampTz, false),
        def("label", Text, true),
    ];
    catalog([("events", events)])
}

fn numeric_catalog() -> Catalog {
    catalog([
        (
            "ledger",
            vec![
                def("id", Int, false),
                def("amount", fixed(10, 2), false),
                def("fee", Numeric, true),
                def("note", Text, true),
            ],
        ),
        ("ref_ledger", vec![def("amount", fixed(12, 4), false)]),
    ])
}

#[test]
fn valid_full_plan_computes_exact_output_schema_and_nullability() {
    let joined =
        join(Left, scan("orders o"), scan("customers c"), eq(col("o.customer_id"), col("c.id")));
    let grouped = aggregate(
        filter(joined, bin(Gt, col("o.amount"), int(0))),
        &["o.customer_id", "c.name"],
        [(agg(Sum, "o.amount"), "total_amount"), (AggOp::count_star(), "order_count")],
    );
    let plan = Plan::Distinct {
        input: Box::new(project(
            grouped,
            [
                (col("o.customer_id"), "customer_id"),
                (col("c.name"), "customer_name"),
                (col("total_amount"), "total_amount"),
                (col("order_count"), "order_count"),
            ],
        )),
    };
    assert_eq!(
        validate_plan(&sample_catalog(), &plan),
        Ok(schema(vec![
            out("customer_id", Int, false),
            out("customer_name", Text, true),
            out("total_amount", Int, true),
            out("order_count", Int, false),
        ]))
    );
}

#[test]
fn left_join_forces_right_columns_nullable_and_inner_join_preserves_nullability() {
    for (kind, nullable) in [(Left, true), (Inner, false)] {
        let on = eq(col("orders.customer_id"), col("customers.id"));
        let plan = join(kind, scan("orders"), scan("customers"), on);
        assert_eq!(
            columns(&sample_catalog(), &plan).map(|columns| columns[6..].to_vec()),
            Ok(vec![
                out("public.customers.id", Int, nullable),
                out("public.customers.name", Text, nullable),
                out("public.customers.tier", Text, true),
            ])
        );
    }
}

#[test]
fn self_join_requires_distinct_aliases() {
    let aliased = join(Inner, scan("orders o1"), scan("orders o2"), eq(col("o1.id"), col("o2.id")));
    assert_eq!(
        validate_plan(&sample_catalog(), &aliased)
            .map(|s| (s.columns[0].qualifier.clone(), s.columns[6].qualifier.clone())),
        Ok((Some(qualifier("o1")), Some(qualifier("o2"))))
    );
    let unaliased = join_on_true(scan("orders"), scan("orders"));
    assert_outcomes(&sample_catalog(), vec![(unaliased, duplicate_scope("public.orders"))]);
}

#[test]
fn rename_requalifies_columns_and_rejects_duplicate_names_and_scopes() {
    let catalog = sample_catalog();
    let recent = || project(scan("orders o"), [(col("o.id"), "id"), (col("discount"), "d")]);
    assert_eq!(
        validate_plan(&catalog, &rename(recent(), "recent")),
        Ok(schema(vec![out("recent.id", Int, false), out("recent.d", Int, true)]))
    );
    let self_join_on = eq(col("a.id"), col("b.id"));
    assert_outcomes(
        &catalog,
        vec![
            (join(Inner, rename(recent(), "a"), rename(recent(), "b"), self_join_on), Ok(())),
            (join_on_true(rename(recent(), "c"), scan("customers c")), duplicate_scope("c")),
            (rename(join_on_true(scan("orders"), scan("customers")), "j"), duplicate_column("id")),
        ],
    );
}

#[test]
fn column_resolution_and_predicate_typing_on_joins() {
    let on = || eq(col("orders.customer_id"), col("customers.id"));
    let joined = || join(Inner, scan("orders"), scan("customers"), on());
    let ambiguous = Err(IrError::AmbiguousColumn(ColumnName::new("id")));
    assert_outcomes(
        &sample_catalog(),
        vec![
            (filter(joined(), eq(col("id"), int(1))), ambiguous),
            (filter(joined(), eq(col("orders.id"), int(1))), Ok(())),
            (join(Inner, scan("orders"), scan("customers"), col("customers.name")), not_bool(Text)),
            (join(Left, scan("orders"), scan("customers"), null()), Ok(())),
        ],
    );
    assert_predicates(
        &sample_catalog(),
        "orders",
        vec![
            (int(1), not_bool(Int)),
            (null(), Ok(())),
            (eq(col("amount"), col("note")), equality(Int, Text)),
        ],
    );
}

#[test]
fn aggregate_typing_and_nullability_for_sum_and_count() {
    let catalog = sample_catalog();
    let sum_text = aggregate(scan("orders"), &[], [(agg(Sum, "note"), "bad_sum")]);
    assert_rejected(&catalog, &sum_text, "type mismatch in SUM argument: expected INT, found TEXT");

    let valid = aggregate(
        scan("orders"),
        &[],
        [
            (agg(Sum, "amount"), "sum_amount"),
            (AggOp::count_star(), "cnt_star"),
            (agg(Count, "note"), "cnt_note"),
        ],
    );
    assert_eq!(
        validate_plan(&catalog, &valid),
        Ok(OutputSchema::with_scopes(
            vec![
                out("sum_amount", Int, true),
                out("cnt_star", Int, false),
                out("cnt_note", Int, false),
            ],
            BTreeSet::from([qualifier("public.orders")]),
        ))
    );
}

#[test]
fn null_tests_comparisons_arithmetic_and_unary_ops_propagate_nullability() {
    let plan = project(
        scan("orders"),
        [
            (Expr::unary(IsNull, col("note")), "note_is_null"),
            (Expr::unary(IsNotNull, col("discount")), "discount_present"),
            (Expr::unary(IsNull, null()), "null_is_null"),
            (eq(col("amount"), null()), "eq_null"),
            (bin(Add, col("amount"), null()), "add_null"),
            (bin(Sub, col("amount"), col("discount")), "sub_nullable"),
            (bin(Add, col("amount"), int(1)), "add_non_null"),
            (Expr::unary(Neg, col("discount")), "neg_nullable"),
            (Expr::unary(Not, col("active")), "not_nullable"),
        ],
    );
    assert_eq!(
        validate_plan(&sample_catalog(), &plan),
        Ok(schema(vec![
            out("note_is_null", Bool, false),
            out("discount_present", Bool, false),
            out("null_is_null", Bool, false),
            out("eq_null", Bool, true),
            out("add_null", Int, true),
            out("sub_nullable", Int, true),
            out("add_non_null", Int, false),
            out("neg_nullable", Int, true),
            out("not_nullable", Bool, true),
        ]))
    );
}

fn claim_without_probes(text: &str) -> Claim {
    let law = LawName::new(text.split('(').next().unwrap_or(text));
    Claim {
        label: ClaimLabel { law, text: text.to_owned(), part_of: None, on: None },
        probes: vec![],
    }
}

#[test]
fn validate_spec_reports_the_first_bad_claim() {
    let spec = VerificationSpec {
        catalog: sample_catalog(),
        axioms: vec![claim_without_probes("unique(public.orders.id)")],
        laws: vec![claim_without_probes("not_null(total)")],
        max_bound: VerificationBound::new(2).unwrap(),
    };
    let without_probes = |claim: &str| Err(IrError::ClaimWithoutProbes { claim: claim.to_owned() });
    assert_eq!(validate_spec(&spec), without_probes("unique(public.orders.id)"));
    let laws_only = VerificationSpec { axioms: vec![], ..spec };
    assert_eq!(validate_spec(&laws_only), without_probes("not_null(total)"));
}

#[test]
fn project_and_aggregate_reject_empty_and_duplicate_output_names() {
    let catalog = sample_catalog();
    let bare_null = project(scan("orders"), [(null(), "nothing")]);
    assert_eq!(validate_plan(&catalog, &bare_null), Ok(schema(vec![out("nothing", Text, true)])));
    let count_named_like_group = [(AggOp::count_star(), "customer_id")];
    assert_outcomes(
        &catalog,
        vec![
            (project(scan("orders"), []), Err(IrError::EmptyProjection)),
            (
                project(scan("orders"), [(col("id"), "x"), (col("amount"), "x")]),
                duplicate_column("x"),
            ),
            (aggregate(scan("orders"), &[], []), Err(IrError::EmptyAggregate)),
            (
                aggregate(scan("orders"), &["customer_id"], count_named_like_group),
                duplicate_column("customer_id"),
            ),
        ],
    );
}

#[test]
fn aggregate_allows_distinct_qualified_group_by_columns_and_rejects_collisions() {
    let catalog = sample_catalog();
    let on = eq(col("o.customer_id"), col("c.id"));
    let joined = || join(Inner, scan("orders o"), scan("customers c"), on.clone());
    let valid = aggregate(joined(), &["o.id", "c.id"], [(agg(Sum, "o.amount"), "total")]);
    assert_eq!(
        validate_plan(&catalog, &valid),
        Ok(schema(vec![out("o.id", Int, false), out("c.id", Int, false), out("total", Int, true)]))
    );
    let alias_collides_with_group = [(AggOp::count_star(), "id")];
    assert_outcomes(
        &catalog,
        vec![
            (aggregate(joined(), &["o.id", "o.id"], []), duplicate_column("id")),
            (
                aggregate(joined(), &["o.id", "c.id"], alias_collides_with_group),
                duplicate_column("id"),
            ),
        ],
    );
}

#[test]
fn catalog_validation_rejects_duplicate_columns_and_plans_reject_unknown_tables() {
    assert_eq!(validate_catalog(&sample_catalog()), Ok(()));
    let bad = catalog([("t", vec![def("x", Int, false), def("x", Bool, true)])]);
    assert_eq!(validate_catalog(&bad), duplicate_column("x"));

    let dup = catalog([("dup_tbl", vec![def("id", Int, false), def("id", Text, true)])]);
    let unknown = Err(IrError::UnknownTable(qualifier("public.missing")));
    assert_outcomes(
        &dup,
        vec![(scan("dup_tbl"), duplicate_column("id")), (scan("missing"), unknown)],
    );
    let max_bound = VerificationBound::new(2).unwrap();
    let spec = VerificationSpec { catalog: dup, axioms: vec![], laws: vec![], max_bound };
    assert_eq!(validate_spec(&spec), duplicate_column("id"));
}

#[test]
fn column_ref_matches_and_output_schema_resolve_via_public_api() {
    let (orders, customers) = (qualifier("public.orders"), qualifier("public.customers"));
    let id = ColumnName::new("id");
    assert!(cref("public.orders.id").matches(Some(&orders), &id));
    assert!(!cref("public.orders.id").matches(Some(&customers), &id));
    assert!(cref("id").matches(Some(&customers), &id));

    let schema = OutputSchema::from_columns(vec![
        out("public.orders.id", Int, false),
        out("public.customers.id", Int, true),
        out("total", Int, true),
    ]);
    assert_eq!(schema.resolve(&cref("public.orders.id")), Ok(&out("public.orders.id", Int, false)));
    let total = ColumnName::new("total");
    assert_eq!(schema.resolve_unqualified(&total), Ok(&out("total", Int, true)));
    assert_eq!(schema.resolve_unqualified(&id), Err(IrError::AmbiguousColumn(id.clone())));
}

#[test]
fn cross_schema_same_name_tables_resolve_and_conflict_like_postgresql() {
    let id = || def("id", Int, false);
    let wide =
        catalog([("s1.orders", vec![id(), def("only_s1", Int, false)]), ("s2.orders", vec![id()])]);
    let on = eq(col("s1.orders.id"), col("s2.orders.id"));
    let joined = || join(Inner, scan("s1.orders"), scan("s2.orders"), on.clone());
    assert_outcomes(
        &wide,
        vec![
            (joined(), Ok(())),
            (project(joined(), [(col("orders.only_s1"), "only_s1")]), ambiguous_table("orders")),
            (project(joined(), [(col("only_s1"), "only_s1")]), Ok(())),
        ],
    );

    let both = catalog([("s1.orders", vec![id()]), ("s2.orders", vec![id()])]);
    let alias_conflict = join_on_true(scan("s1.orders orders"), scan("s2.orders"));
    let grouped =
        aggregate(join_on_true(scan("s1.orders"), scan("s2.orders")), &["s1.orders.id"], []);
    assert_outcomes(
        &both,
        vec![
            (alias_conflict, duplicate_scope("s2.orders")),
            (project(grouped, [(col("orders.id"), "id")]), ambiguous_table("orders")),
        ],
    );

    let empty_s2 = catalog([("s1.orders", vec![id()]), ("s2.orders", vec![])]);
    let with_empty = join_on_true(scan("s1.orders"), scan("s2.orders"));
    assert_outcomes(
        &empty_s2,
        vec![
            (project(with_empty, [(col("orders.id"), "id")]), ambiguous_table("orders")),
            (join_on_true(scan("s2.orders"), scan("s2.orders")), duplicate_scope("s2.orders")),
        ],
    );
}

#[test]
fn ordering_accepts_same_temporal_types_and_rejects_mixed_or_unorderable_types() {
    let day = CivilDate::new(2026, 11, 1);
    let first = DateValue::from_civil(day).expect("valid date");
    let noon = TimestampValue::from_civil(day, CivilTime { hour: 12, ..CivilTime::default() })
        .expect("valid timestamp");
    assert_predicates(
        &temporal_catalog(),
        "events",
        vec![
            (bin(Lt, col("day"), lit(Literal::Date(first))), Ok(())),
            (bin(Gte, col("local_at"), lit(Literal::Timestamp(noon))), Ok(())),
            (bin(Gt, lit(Literal::TimestampTz(noon)), col("at")), Ok(())),
            (bin(Lte, col("at"), col("at")), Ok(())),
            (bin(Lt, null(), col("day")), Ok(())),
            (bin(Lt, col("local_at"), col("at")), ordering(Timestamp, TimestampTz)),
            (bin(Gt, int(1), col("day")), ordering(Int, Date)),
            (bin(Lt, col("label"), col("day")), ordering(Date, Text)),
            (bin(Lt, col("label"), col("label")), ordering(Int, Text)),
            (eq(col("day"), col("local_at")), equality(Date, Timestamp)),
            (col("at"), not_bool(TimestampTz)),
        ],
    );
}

#[test]
fn typed_null_keeps_its_type_in_projections_and_comparisons() {
    assert_predicates(
        &temporal_catalog(),
        "events",
        vec![
            (bin(Lt, col("day"), typed_null(Date)), Ok(())),
            (typed_null(Bool), Ok(())),
            (bin(Lt, col("day"), typed_null(Timestamp)), ordering(Date, Timestamp)),
            (eq(col("label"), typed_null(Int)), equality(Text, Int)),
            (typed_null(TimestampTz), not_bool(TimestampTz)),
        ],
    );
}

#[test]
fn temporal_and_typed_null_projections_keep_their_types() {
    let catalog = temporal_catalog();
    let forever = lit(Literal::Date(DateValue::INFINITY));
    let earlier = bin(Lt, col("local_at"), col("local_at"));
    let plan = project(scan("events"), [(forever, "forever"), (earlier, "earlier")]);
    assert_eq!(
        columns(&catalog, &plan),
        Ok(vec![out("forever", Date, false), out("earlier", Bool, true)])
    );
    let nulls = [(typed_null(Date), "no_day"), (typed_null(Bool), "no_flag"), (null(), "untyped")];
    assert_eq!(
        columns(&catalog, &project(scan("events"), nulls)),
        Ok(vec![out("no_day", Date, true), out("no_flag", Bool, true), out("untyped", Text, true)])
    );
}

#[test]
fn literal_sql_type_and_nullness_cover_every_variant() {
    let cases = [
        (Literal::Null, None, true),
        (Literal::TypedNull(Text), Some(Text), true),
        (Literal::Int(1), Some(Int), false),
        (Literal::Bool(false), Some(Bool), false),
        (Literal::Text(String::from("x")), Some(Text), false),
        (Literal::Date(DateValue::INFINITY), Some(Date), false),
        (Literal::Timestamp(TimestampValue::MIN), Some(Timestamp), false),
        (Literal::TimestampTz(TimestampValue::MAX), Some(TimestampTz), false),
        (Literal::Numeric(NumericValue::NaN), Some(Numeric), false),
    ];
    for (literal, ty, is_null) in cases {
        assert_eq!(literal.sql_type(), ty, "{literal}");
        assert_eq!(literal.is_null(), is_null, "{literal}");
    }
}

#[test]
fn text_order_and_patterns_validate_their_operands() {
    let label = || col("label");
    let mut cases = vec![
        (bin(TextBefore, label(), label()), Ok(())),
        (bin(TextBefore, null(), label()), Ok(())),
        (bin(TextBefore, label(), col("day")), ordering(Text, Date)),
        (bin(TextBefore, int(0), label()), ordering(Text, Int)),
        (bin(ILike, label(), text("é")), Err(IrError::InvalidTextPattern)),
    ];
    for op in [Like, ILike] {
        cases.extend([
            (bin(op, label(), text("%")), Ok(())),
            (bin(op, label(), label()), Err(IrError::InvalidTextPattern)),
            (bin(op, label(), text("\\")), Err(IrError::InvalidTextPattern)),
            (bin(op, col("day"), text("a")), mismatch(TypeContext::TextPattern, Text, Date)),
        ]);
    }
    assert_predicates(&temporal_catalog(), "events", cases);
}

#[test]
fn numeric_catalog_typmod_validation() {
    assert_eq!(validate_catalog(&numeric_catalog()), Ok(()));
    let int_with_typmod = ColumnType { typmod: fixed(10, 2).typmod, ..Int.into() };
    let bad = catalog([("bad", vec![def("id", int_with_typmod, false)])]);
    assert_eq!(
        validate_catalog(&bad),
        Err(IrError::TypmodOnNonNumericColumn { column: ColumnName::new("id"), ty: Int })
    );
}

#[test]
fn numeric_promotion_in_arithmetic_negation_and_comparisons() {
    let one_and_a_half = Decimal::from_plain_str("1.5").expect("valid decimal");
    let projection = project(
        scan("ledger"),
        [
            (bin(Add, col("id"), col("amount")), "int_plus_num"),
            (bin(Sub, null(), numeric(one_and_a_half)), "null_minus_num"),
            (Expr::unary(Neg, col("amount")), "neg_amount"),
            (bin(Lt, col("id"), col("amount")), "int_lt_num"),
            (eq(col("amount"), col("id")), "num_eq_int"),
        ],
    );
    assert_eq!(
        columns(&numeric_catalog(), &projection),
        Ok(vec![
            out("int_plus_num", Numeric, false),
            out("null_minus_num", Numeric, true),
            out("neg_amount", Numeric, false),
            out("int_lt_num", Bool, false),
            out("num_eq_int", Bool, false),
        ])
    );
}

#[test]
fn numeric_rejects_mismatched_arithmetic_and_non_bool_predicate_and_sums_to_numeric() {
    let catalog = numeric_catalog();
    let bad_arith = project(scan("ledger"), [(bin(Add, col("amount"), col("note")), "bad")]);
    assert_outcomes(&catalog, vec![(bad_arith, mismatch(ArithmeticOperand, Numeric, Text))]);
    let one_and_a_half = Decimal::from_plain_str("1.5").expect("valid decimal");
    assert_predicates(&catalog, "ledger", vec![(numeric(one_and_a_half), not_bool(Numeric))]);
    let sum = aggregate(scan("ledger"), &[], [(agg(Sum, "amount"), "total")]);
    assert_eq!(columns(&catalog, &sum), Ok(vec![out("total", Numeric, true)]));
}

#[test]
fn opaque_allows_equality_and_rejects_ordering_arithmetic_text_and_typmod() {
    let items =
        vec![def("id", Opaque, false), def("other_id", Opaque, true), def("label", Text, true)];
    let catalog = catalog([("items", items)]);
    assert_eq!(validate_catalog(&catalog), Ok(()));
    assert_predicates(
        &catalog,
        "items",
        vec![
            (eq(col("id"), col("other_id")), Ok(())),
            (eq(col("id"), col("label")), equality(Opaque, Text)),
            (bin(Lt, col("id"), col("other_id")), ordering(Int, Opaque)),
        ],
    );
    let sum = aggregate(scan("items"), &[], [(agg(Sum, "id"), "total")]);
    assert_rejected(&catalog, &sum, "type mismatch in SUM argument: expected INT, found OPAQUE");
}

#[test]
fn semijoin_checks_both_inputs_and_returns_only_the_left_schema() {
    let catalog = sample_catalog();
    for kind in [Semi, Anti] {
        let semijoin = |column: &str| {
            let on = eq(col("orders.customer_id"), col(&format!("customers.{column}")));
            validate_plan(&catalog, &join(kind, scan("orders"), scan("customers"), on))
        };
        assert_eq!(semijoin("id"), validate_plan(&catalog, &scan("orders")));
        assert!(matches!(semijoin("missing"), Err(IrError::UnknownColumn(_))));
    }
}

#[test]
fn average_requires_integer_or_known_numeric_scale_and_returns_nullable_numeric() {
    let catalog = numeric_catalog();
    let average = |column| aggregate(scan("ledger"), &[], [(agg(Avg, column), "mean")]);
    for column in ["id", "amount"] {
        assert_eq!(columns(&catalog, &average(column)), Ok(vec![out("mean", Numeric, true)]));
    }
    let unknown_scale = "AVG requires a known numeric scale for column `fee`";
    assert_rejected(&catalog, &average("fee"), unknown_scale);
    let text_average = "type mismatch in AVG argument: expected INT, found TEXT";
    assert_rejected(&catalog, &average("note"), text_average);
}

#[test]
fn extrema_preserve_the_column_type_and_known_scale_but_allow_null() {
    for func in [Min, Max] {
        let select = |table, column| aggregate(scan(table), &[], [(agg(func, column), "extreme")]);
        for (column, ty) in [("id", Int.into()), ("amount", fixed(10, 2)), ("note", Text.into())] {
            let output = columns(&numeric_catalog(), &select("ledger", column));
            assert_eq!(output, Ok(vec![out("extreme", ty, true)]));
        }
        let bool_extreme = "MIN and MAX do not support BOOL arguments";
        assert_rejected(&sample_catalog(), &select("orders", "active"), bool_extreme);
    }
}
