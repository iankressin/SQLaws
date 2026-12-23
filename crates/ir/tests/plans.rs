use std::collections::BTreeSet;
use std::fmt::{self, Debug, Display};

use serde::de::DeserializeOwned;
use serde::de::value::{Error, StrDeserializer};
use sqlws_ir::AggFunc::{Avg, Count, Max, Min, Sum};
use sqlws_ir::BinaryOp::{
    Add, And, Coalesce, Gt, Gte, ILike, Like, Lt, Lte, Mul, Neq, Or, Sub, TextBefore, When,
};
use sqlws_ir::JoinKind::{Anti, Full, Inner, Left, Semi};
use sqlws_ir::SqlType::{Bool, Date, Int, Numeric, Opaque, Text, Timestamp, TimestampTz};
use sqlws_ir::TypeContext::{
    ArithmeticOperand, CaseCondition, CaseResult, EqualityComparison, LogicalOperand,
    OrderingComparison, PreservesSumInputColumn, TimeOperand, UnionColumn,
};
use sqlws_ir::UnaryOp::{CastToInt, CastToNumeric, IsNotNull, IsNull, Neg, Not};
use sqlws_ir::{
    AggFunc, AggOp, AggResult, AggregateExpression, BinaryOp, CalendarUnit, CaseBranch, Catalog,
    CivilDate, CivilTime, Claim, ClaimLabel, Collation, ColumnDef, ColumnName, ColumnRef,
    ColumnType, Date as DateValue, Decimal, InDialect, IrError, JoinKind, LawName, LimitId,
    Literal, Message, NullPlacement, Numeric as NumericValue, NumericTypmod, OrderKey,
    OrderedLimit, OutputColumn, OutputSchema, Piece, Probe, ProjectionItem, RelationName,
    RelationalExpression, ScalarExpression, SchemaName, SortDirection, SqlDialect, SqlType,
    TableName, TableQualifier, TableSchema, TimeField, TimeMap, TimeOp, TimeStep,
    Timestamp as TimestampValue, TypeContext, UnaryOp, VerificationBound, VerificationSpec,
    validate_catalog, validate_claim, validate_plan, validate_spec,
};

type Plan = RelationalExpression;
type Expr = ScalarExpression;
type Outcome = Result<(), IrError>;

fn table_name(path: &str) -> TableName {
    match path.split_once('.') {
        Some((schema, name)) => TableName::qualified(schema, name),
        None => TableName::public(path),
    }
}

fn qualifier(path: &str) -> TableQualifier {
    match path.split_once('.') {
        Some(_) => table_name(path).qualifier(),
        None => TableQualifier::unqualified(RelationName::new(path)),
    }
}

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

fn bin(op: BinaryOp, left: Expr, right: Expr) -> Expr {
    Expr::binary(op, left, right)
}

fn eq(left: Expr, right: Expr) -> Expr {
    bin(BinaryOp::Eq, left, right)
}

fn case<const N: usize>(branches: [(Expr, Expr); N], otherwise: Expr) -> Expr {
    let branches = branches.map(|(condition, value)| CaseBranch { condition, value }).into();
    Expr::Case { branches, otherwise: Box::new(otherwise) }
}

fn scan(from: &str) -> Plan {
    let (table, alias) = from.split_once(' ').map_or((from, None), |(t, a)| (t, Some(a)));
    Plan::Scan { table: table_name(table), alias: alias.map(RelationName::new) }
}

fn join(kind: JoinKind, left: Plan, right: Plan, on: Expr) -> Plan {
    Plan::Join { kind, left: Box::new(left), right: Box::new(right), on }
}

fn union_all(left: Plan, right: Plan) -> Plan {
    Plan::UnionAll { left: Box::new(left), right: Box::new(right) }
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
    let group_by = group_by.iter().map(|path| cref(path)).collect();
    let aggregates =
        aggs.map(|(op, alias)| AggregateExpression { op, alias: ColumnName::new(alias) }).into();
    Plan::Aggregate { input: Box::new(input), group_by, aggregates }
}

fn agg(func: AggFunc, column: &str) -> AggOp {
    AggOp::of(func, cref(column))
}

fn rename(input: Plan, alias: &str) -> Plan {
    Plan::Rename { input: Box::new(input), alias: RelationName::new(alias) }
}

fn limited(input: Plan, partition: &[&str], keys: &[&str], count: u64) -> Plan {
    let ascending =
        |expr| OrderKey { expr, direction: SortDirection::Asc, nulls: NullPlacement::Last };
    let partition = partition.iter().map(|path| col(path)).collect();
    let keys = keys.iter().map(|path| ascending(col(path))).collect();
    let limit = OrderedLimit { id: LimitId(0), partition, count, keys };
    Plan::Limit { input: Box::new(input), limit }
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

type ProjectionRow<'a> = (Expr, &'a str, SqlType, bool);

fn assert_projection<const N: usize>(catalog: &Catalog, input: Plan, rows: [ProjectionRow; N]) {
    let expected = rows.iter().map(|(_, alias, ty, nullable)| out(alias, *ty, *nullable)).collect();
    let plan = project(input, rows.map(|(expr, alias, _, _)| (expr, alias)));
    assert_eq!(validate_plan(catalog, &plan), Ok(schema(expected)));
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
    let orders = vec![
        def("id", Int, false),
        def("customer_id", Int, false),
        def("amount", Int, false),
        def("discount", Int, true),
        def("active", Bool, true),
        def("note", Text, true),
    ];
    let customers = vec![def("id", Int, false), def("name", Text, false), def("tier", Text, true)];
    catalog([("orders", orders), ("customers", customers)])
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
    let ledger = vec![
        def("id", Int, false),
        def("amount", fixed(10, 2), false),
        def("fee", Numeric, true),
        def("note", Text, true),
    ];
    catalog([("ledger", ledger), ("ref_ledger", vec![def("amount", fixed(12, 4), false)])])
}

#[test]
fn valid_full_plan_computes_exact_output_schema_and_nullability() {
    let joined =
        join(Left, scan("orders o"), scan("customers c"), eq(col("o.customer_id"), col("c.id")));
    let positive = filter(joined, bin(Gt, col("o.amount"), int(0)));
    let totals = [(agg(Sum, "o.amount"), "total_amount"), (AggOp::count_star(), "order_count")];
    let grouped = aggregate(positive, &["o.customer_id", "c.name"], totals);
    let items = [
        (col("o.customer_id"), "customer_id"),
        (col("c.name"), "customer_name"),
        (col("total_amount"), "total_amount"),
        (col("order_count"), "order_count"),
    ];
    let plan = Plan::Distinct { input: Box::new(project(grouped, items)) };
    let expected = vec![
        out("customer_id", Int, false),
        out("customer_name", Text, true),
        out("total_amount", Int, true),
        out("order_count", Int, false),
    ];
    assert_eq!(validate_plan(&sample_catalog(), &plan), Ok(schema(expected)));
}

#[test]
fn join_kinds_decide_the_returned_columns_and_their_nullability() {
    let catalog = sample_catalog();
    let joined = |kind, right_key: &str| {
        let on = eq(col("orders.customer_id"), col(&format!("customers.{right_key}")));
        validate_plan(&catalog, &join(kind, scan("orders"), scan("customers"), on))
    };
    let orders = validate_plan(&catalog, &scan("orders")).unwrap().columns;
    for (kind, pad_left, pad_right) in
        [(Full, true, true), (Left, false, true), (Inner, false, false)]
    {
        let pad =
            |col: &OutputColumn| OutputColumn { nullable: col.nullable || pad_left, ..col.clone() };
        let mut expected: Vec<_> = orders.iter().map(pad).collect();
        expected.extend([
            out("public.customers.id", Int, pad_right),
            out("public.customers.name", Text, pad_right),
            out("public.customers.tier", Text, true),
        ]);
        assert_eq!(joined(kind, "id").map(|schema| schema.columns), Ok(expected), "{kind}");
    }
    for kind in [Semi, Anti] {
        assert_eq!(joined(kind, "id"), validate_plan(&catalog, &scan("orders")));
        assert!(matches!(joined(kind, "missing"), Err(IrError::UnknownColumn(_))));
    }
}

#[test]
fn union_all_takes_left_names_shared_modifiers_and_either_nullability() {
    let catalog = numeric_catalog();
    let row =
        |table: &str, items: [&str; 2]| project(scan(table), items.map(|path| (col(path), path)));
    let ledger = |items| row("ledger", items);
    let scaled = |column: &str| project(scan("ledger"), [(col(column), "x")]);
    let reference = || project(scan("ref_ledger"), [(col("amount"), "y")]);
    for (plan, expected) in [
        (
            union_all(ledger(["id", "note"]), ledger(["id", "note"])),
            vec![out("id", Int, false), out("note", Text, true)],
        ),
        (union_all(scaled("amount"), scaled("amount")), vec![out("x", fixed(10, 2), false)]),
        (union_all(scaled("amount"), reference()), vec![out("x", Numeric, false)]),
        (union_all(scaled("amount"), scaled("fee")), vec![out("x", Numeric, true)]),
        (union_all(scaled("fee"), scaled("amount")), vec![out("x", Numeric, true)]),
        (
            union_all(scan("ledger l"), scan("ledger l")),
            vec![
                out("id", Int, false),
                out("amount", fixed(10, 2), false),
                out("fee", Numeric, true),
                out("note", Text, true),
            ],
        ),
    ] {
        assert_eq!(validate_plan(&catalog, &plan), Ok(schema(expected)), "{plan}");
    }
}

#[test]
fn union_all_keeps_only_a_shared_collation() {
    let collated = |collation| ColumnType { collation, ..Text.into() };
    let known = collated(Some(Collation::BuiltinCUtf8));
    let catalog = catalog([
        ("known", vec![def("a", known, false)]),
        ("other", vec![def("b", collated(None), false)]),
    ]);
    for (left, right, expected) in [
        ("known", "known", out("a", known, false)),
        ("known", "other", out("a", Text, false)),
        ("other", "known", out("b", Text, false)),
    ] {
        let plan = union_all(scan(left), scan(right));
        assert_eq!(columns(&catalog, &plan), Ok(vec![expected]), "{plan}");
    }
}

#[test]
fn union_all_rejects_unequal_widths_types_and_repeated_names() {
    let pick = |column: &str| project(scan("orders"), [(col(column), "x")]);
    let both = join_on_true(scan("orders o"), scan("customers c"));
    let hidden = filter(union_all(scan("orders o"), scan("orders o")), eq(col("o.id"), int(1)));
    let unknown = IrError::UnknownColumn(cref("o.id"));
    assert_outcomes(
        &sample_catalog(),
        vec![
            (union_all(pick("id"), pick("amount")), Ok(())),
            (
                union_all(scan("orders"), pick("id")),
                Err(IrError::UnionWidthMismatch { left: 6, right: 1 }),
            ),
            (union_all(pick("id"), pick("note")), mismatch(UnionColumn, Int, Text)),
            (union_all(pick("note"), pick("active")), mismatch(UnionColumn, Text, Bool)),
            (union_all(both.clone(), both), duplicate_column("id")),
            (hidden, Err(unknown)),
        ],
    );
}

#[test]
fn self_join_requires_distinct_aliases() {
    let aliased = join(Inner, scan("orders o1"), scan("orders o2"), eq(col("o1.id"), col("o2.id")));
    let qualifiers = columns(&sample_catalog(), &aliased)
        .map(|columns| (columns[0].qualifier.clone(), columns[6].qualifier.clone()));
    assert_eq!(qualifiers, Ok((Some(qualifier("o1")), Some(qualifier("o2")))));
    let unaliased = join_on_true(scan("orders"), scan("orders"));
    assert_outcomes(&sample_catalog(), vec![(unaliased, duplicate_scope("public.orders"))]);
}

#[test]
fn rename_requalifies_columns_and_rejects_duplicate_names_and_scopes() {
    let catalog = sample_catalog();
    let recent = || project(scan("orders o"), [(col("o.id"), "id"), (col("discount"), "d")]);
    let expected = vec![out("recent.id", Int, false), out("recent.d", Int, true)];
    assert_eq!(validate_plan(&catalog, &rename(recent(), "recent")), Ok(schema(expected)));
    let self_join_on = eq(col("a.id"), col("b.id"));
    let cases = vec![
        (join(Inner, rename(recent(), "a"), rename(recent(), "b"), self_join_on), Ok(())),
        (join_on_true(rename(recent(), "c"), scan("customers c")), duplicate_scope("c")),
        (rename(join_on_true(scan("orders"), scan("customers")), "j"), duplicate_column("id")),
    ];
    assert_outcomes(&catalog, cases);
}

#[test]
fn column_resolution_and_predicate_typing_on_joins() {
    let on = || eq(col("orders.customer_id"), col("customers.id"));
    let joined = || join(Inner, scan("orders"), scan("customers"), on());
    let ambiguous = Err(IrError::AmbiguousColumn(ColumnName::new("id")));
    let plans = vec![
        (filter(joined(), eq(col("id"), int(1))), ambiguous),
        (filter(joined(), eq(col("orders.id"), int(1))), Ok(())),
        (join(Inner, scan("orders"), scan("customers"), col("customers.name")), not_bool(Text)),
        (join(Left, scan("orders"), scan("customers"), null()), Ok(())),
    ];
    assert_outcomes(&sample_catalog(), plans);
    let predicates = vec![
        (int(1), not_bool(Int)),
        (null(), Ok(())),
        (eq(col("amount"), col("note")), equality(Int, Text)),
    ];
    assert_predicates(&sample_catalog(), "orders", predicates);
}

#[test]
fn aggregate_typing_and_nullability_for_sum_and_count() {
    let catalog = sample_catalog();
    let sum_text = aggregate(scan("orders"), &[], [(agg(Sum, "note"), "bad_sum")]);
    assert_rejected(&catalog, &sum_text, "type mismatch in SUM argument: expected INT, found TEXT");

    let aggs = [
        (agg(Sum, "amount"), "total"),
        (AggOp::count_star(), "rows"),
        (agg(Count, "note"), "notes"),
    ];
    let outputs = vec![out("total", Int, true), out("rows", Int, false), out("notes", Int, false)];
    let expected = OutputSchema::with_scopes(outputs, BTreeSet::from([qualifier("public.orders")]));
    assert_eq!(validate_plan(&catalog, &aggregate(scan("orders"), &[], aggs)), Ok(expected));
}

#[test]
fn null_tests_comparisons_arithmetic_and_unary_ops_propagate_nullability() {
    let rows = [
        (Expr::unary(IsNull, col("note")), "note_is_null", Bool, false),
        (Expr::unary(IsNotNull, col("discount")), "discount_present", Bool, false),
        (Expr::unary(IsNull, null()), "null_is_null", Bool, false),
        (eq(col("amount"), null()), "eq_null", Bool, true),
        (bin(Add, col("amount"), null()), "add_null", Int, true),
        (bin(Sub, col("amount"), col("discount")), "sub_nullable", Int, true),
        (bin(Add, col("amount"), int(1)), "add_non_null", Int, false),
        (bin(Mul, col("amount"), int(2)), "mul_non_null", Int, false),
        (bin(Mul, col("discount"), col("amount")), "mul_nullable", Int, true),
        (bin(Mul, null(), col("amount")), "mul_null", Int, true),
        (bin(When, eq(col("amount"), int(1)), col("amount")), "when_non_null", Int, true),
        (Expr::unary(Neg, col("discount")), "neg_nullable", Int, true),
        (Expr::unary(Not, col("active")), "not_nullable", Bool, true),
    ];
    assert_projection(&sample_catalog(), scan("orders"), rows);
}

#[test]
fn case_has_one_type_and_is_nullable_when_any_result_is() {
    let active = || col("active");
    let rows = [
        (case([(active(), int(1))], int(0)), "all_required", Int, false),
        (case([(active(), int(1))], null()), "no_else", Int, true),
        (case([(active(), null())], int(0)), "null_first", Int, true),
        (case([(active(), col("discount"))], int(0)), "nullable_result", Int, true),
        (case([(null(), int(1)), (active(), int(2))], int(3)), "null_condition", Int, false),
        (case([(active(), null())], null()), "only_nulls", Text, true),
        (case([(active(), typed_null(Bool))], null()), "typed_null", Bool, true),
    ];
    assert_projection(&sample_catalog(), scan("orders"), rows);
}

#[test]
fn case_rejects_other_condition_types_mixed_results_and_no_branches() {
    let flag = || col("active");
    let condition = |actual| mismatch(CaseCondition, Bool, actual);
    let result = |expected, actual| mismatch(CaseResult, expected, actual);
    let missing = || Err(IrError::UnknownColumn(cref("missing")));
    let cases = [
        (case([(col("amount"), int(1))], null()), condition(Int)),
        (case([(flag(), int(1)), (col("note"), int(2))], null()), condition(Text)),
        (case([(flag(), int(1))], col("note")), result(Int, Text)),
        (case([(flag(), null()), (flag(), text("a"))], flag()), result(Text, Bool)),
        (case([(flag(), int(1))], typed_null(Numeric)), result(Int, Numeric)),
        (case([(flag(), int(1))], col("missing")), missing()),
        (case([(col("missing"), int(1))], null()), missing()),
        (case([], int(1)), Err(IrError::EmptyCase)),
    ];
    let plans = cases.map(|(value, outcome)| (project(scan("orders"), [(value, "v")]), outcome));
    assert_outcomes(&sample_catalog(), plans.into());
}

#[test]
fn case_keeps_a_numeric_modifier_only_when_every_typed_result_has_it() {
    let amount_or = |other| case([(eq(col("id"), int(1)), col("amount"))], other);
    for (value, ty, nullable) in [
        (amount_or(col("amount")), fixed(10, 2), false),
        (amount_or(null()), fixed(10, 2), true),
        (amount_or(typed_null(Numeric)), Numeric.into(), true),
        (amount_or(col("fee")), Numeric.into(), true),
    ] {
        let plan = project(scan("ledger"), [(value, "v")]);
        assert_eq!(columns(&numeric_catalog(), &plan), Ok(vec![out("v", ty, nullable)]), "{plan}");
    }
}

fn time(op: TimeOp, operand: Expr) -> Expr {
    Expr::unary(UnaryOp::Time(op), operand)
}

#[test]
fn time_functions_take_date_time_operands_and_type_their_results() {
    let next = || TimeOp::Map(TimeStep::AddMicros(1).into());
    let field = |field, name| time(TimeOp::Extract(field), col(name));
    let rows = [
        (time(TimeOp::ToDate, col("at")), "at_day", Date, false),
        (time(TimeOp::ToTimestamp, col("day")), "midnight", Timestamp, false),
        (time(TimeOp::ToTimestampTz, col("local_at")), "instant", TimestampTz, true),
        (time(next(), col("at")), "next_at", TimestampTz, false),
        (time(next(), col("local_at")), "next_local", Timestamp, true),
        (time(next(), null()), "next_null", Timestamp, true),
        (field(TimeField::Epoch, "at"), "epoch", Numeric, false),
        (field(TimeField::Epoch, "local_at"), "local_epoch", Numeric, true),
        (field(TimeField::Hour, "at"), "hour_unless_infinite", Numeric, true),
    ];
    assert_projection(&temporal_catalog(), scan("events"), rows);
    let is_null = |op, operand| Expr::unary(IsNull, time(op, operand));
    let cases = vec![
        (is_null(TimeOp::ToDate, col("label")), mismatch(TimeOperand, Timestamp, Text)),
        (is_null(next(), col("day")), mismatch(TimeOperand, Timestamp, Date)),
        (is_null(TimeOp::Extract(TimeField::Day), int(1)), mismatch(TimeOperand, Timestamp, Int)),
    ];
    assert_predicates(&temporal_catalog(), "events", cases);
}

fn claim(text: &str, probes: Vec<Probe>) -> Claim {
    let law = LawName::new(text.split('(').next().unwrap_or(text));
    Claim {
        label: ClaimLabel { law, text: text.to_owned(), part_of: None, on: None },
        prerequisite: None,
        probes,
    }
}

#[test]
fn validates_every_probe_and_every_piece_against_the_columns_it_returns() {
    let catalog = catalog([("orders", vec![def("id", Int, false), def("amount", Int, true)])]);
    let probe = |rows, says| Probe { rows, says: Message(says) };
    let null_amount =
        |says| probe(filter(scan("orders"), Expr::unary(IsNull, col("amount"))), says);
    let value = |name| Piece::Value(ColumnName::new(name));
    let count = |name| Piece::Count(ColumnName::new(name));
    let returned = vec![Piece::Text("amount is NULL, id = ".into()), value("id"), count("amount")];
    let unknown_ghost = Err(IrError::UnknownColumn(cref("ghost")));
    let ambiguous_id = Err(IrError::AmbiguousColumn(ColumnName::new("id")));
    let self_join = join_on_true(scan("orders a"), scan("orders b"));
    for (probes, expected) in [
        (vec![null_amount(returned)], Ok(())),
        (vec![], Err(IrError::ClaimWithoutProbes { claim: String::from("not_null(amount)") })),
        (vec![probe(scan("ghost"), vec![])], Err(IrError::UnknownTable(qualifier("public.ghost")))),
        (vec![null_amount(vec![value("ghost")])], unknown_ghost.clone()),
        (vec![null_amount(vec![count("ghost")])], unknown_ghost.clone()),
        (vec![probe(self_join, vec![value("id")])], ambiguous_id),
        (vec![null_amount(vec![]), null_amount(vec![value("ghost")])], unknown_ghost),
    ] {
        assert_eq!(validate_claim(&catalog, &claim("not_null(amount)", probes)), expected);
    }
}

#[test]
fn validate_spec_reports_the_first_bad_claim() {
    let spec = VerificationSpec {
        catalog: sample_catalog(),
        axioms: vec![claim("unique(public.orders.id)", vec![])],
        laws: vec![claim("not_null(total)", vec![])],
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
    let duplicate_alias = project(scan("orders"), [(col("id"), "x"), (col("amount"), "x")]);
    let count_named_like_group =
        aggregate(scan("orders"), &["customer_id"], [(AggOp::count_star(), "customer_id")]);
    let cases = vec![
        (project(scan("orders"), []), Err(IrError::EmptyProjection)),
        (duplicate_alias, duplicate_column("x")),
        (aggregate(scan("orders"), &[], []), Err(IrError::EmptyAggregate)),
        (count_named_like_group, duplicate_column("customer_id")),
    ];
    assert_outcomes(&catalog, cases);
}

#[test]
fn aggregate_allows_distinct_qualified_group_by_columns_and_rejects_collisions() {
    let catalog = sample_catalog();
    let on = eq(col("o.customer_id"), col("c.id"));
    let joined = || join(Inner, scan("orders o"), scan("customers c"), on.clone());
    let valid = aggregate(joined(), &["o.id", "c.id"], [(agg(Sum, "o.amount"), "total")]);
    let expected = vec![out("o.id", Int, false), out("c.id", Int, false), out("total", Int, true)];
    assert_eq!(validate_plan(&catalog, &valid), Ok(schema(expected)));
    let collides_with_group = aggregate(joined(), &["o.id", "c.id"], [(AggOp::count_star(), "id")]);
    let cases = vec![
        (aggregate(joined(), &["o.id", "o.id"], []), duplicate_column("id")),
        (collides_with_group, duplicate_column("id")),
    ];
    assert_outcomes(&catalog, cases);
}

#[test]
fn catalog_validation_rejects_duplicate_columns_and_plans_reject_unknown_tables() {
    assert_eq!(validate_catalog(&sample_catalog()), Ok(()));
    let dup = catalog([("dup_tbl", vec![def("id", Int, false), def("id", Text, true)])]);
    assert_eq!(validate_catalog(&dup), duplicate_column("id"));
    let unknown = Err(IrError::UnknownTable(qualifier("public.missing")));
    let cases = vec![(scan("dup_tbl"), duplicate_column("id")), (scan("missing"), unknown)];
    assert_outcomes(&dup, cases);
    let max_bound = VerificationBound::new(2).unwrap();
    let spec = VerificationSpec { catalog: dup, axioms: vec![], laws: vec![], max_bound };
    assert_eq!(validate_spec(&spec), duplicate_column("id"));
}

#[test]
fn table_schema_and_catalog_lookups_return_expected_entries() {
    let (id, note) = (def("id", Int, false), def("note", Text, true));
    let users = TableSchema { columns: vec![id.clone(), note.clone()] };
    let column = |name| users.column(&ColumnName::new(name));
    assert_eq!([column("id"), column("note"), column("missing")], [Some(&id), Some(&note), None]);

    let catalog = catalog([("users", users.columns.clone())]);
    assert_eq!(catalog.table(&table_name("users")), Some(&users));
    assert_eq!(catalog.table(&table_name("orders")), None);
    assert!(Catalog::default().tables.is_empty());
}

#[test]
fn output_schema_resolves_unique_columns_and_detects_ambiguous_tables_before_columns() {
    let order_id = out("public.orders.id", Int, false);
    let only_public = out("public.orders.only_public", Int, false);
    let billing_order_id = out("billing.orders.id", Int, true);
    let customer_id = out("public.customers.id", Int, true);
    let total = out("total", Int, true);
    let columns = vec![order_id.clone(), only_public.clone(), billing_order_id.clone()];
    let both = schema(columns.clone());
    let with_total = schema([columns, vec![customer_id, total.clone()]].concat());
    let single = schema(vec![order_id.clone()]);
    let unknown = |path| Err(IrError::UnknownColumn(cref(path)));
    let ambiguous_id = Err(IrError::AmbiguousColumn(ColumnName::new("id")));
    let ambiguous_orders = Err(IrError::AmbiguousTable(RelationName::new("orders")));
    for (schema, path, expected) in [
        (&with_total, "public.orders.id", Ok(&order_id)),
        (&with_total, "billing.orders.id", Ok(&billing_order_id)),
        (&with_total, "only_public", Ok(&only_public)),
        (&with_total, "total", Ok(&total)),
        (&with_total, "id", ambiguous_id.clone()),
        (&with_total, "public.orders.missing", unknown("public.orders.missing")),
        (&both, "orders.id", ambiguous_orders.clone()),
        (&both, "orders.only_public", ambiguous_orders),
        (&both, "ghost.id", unknown("ghost.id")),
        (&single, "orders.id", Ok(&order_id)),
        (&single, "billing.orders.id", unknown("billing.orders.id")),
    ] {
        assert_eq!(schema.resolve(&cref(path)), expected, "{path}");
    }
    let unqualified = |name| with_total.resolve_unqualified(&ColumnName::new(name));
    assert_eq!(unqualified("total"), Ok(&total));
    assert_eq!(unqualified("id"), ambiguous_id);
    assert_eq!(unqualified("missing"), unknown("missing"));
}

#[test]
fn cross_schema_same_name_tables_resolve_and_conflict_like_postgresql() {
    let id = || def("id", Int, false);
    let wide =
        catalog([("s1.orders", vec![id(), def("only_s1", Int, false)]), ("s2.orders", vec![id()])]);
    let on = eq(col("s1.orders.id"), col("s2.orders.id"));
    let joined = || join(Inner, scan("s1.orders"), scan("s2.orders"), on.clone());
    let wide_plans = vec![
        (joined(), Ok(())),
        (project(joined(), [(col("orders.only_s1"), "only_s1")]), ambiguous_table("orders")),
        (project(joined(), [(col("only_s1"), "only_s1")]), Ok(())),
    ];
    assert_outcomes(&wide, wide_plans);

    let both = catalog([("s1.orders", vec![id()]), ("s2.orders", vec![id()])]);
    let alias_conflict = join_on_true(scan("s1.orders orders"), scan("s2.orders"));
    let grouped =
        aggregate(join_on_true(scan("s1.orders"), scan("s2.orders")), &["s1.orders.id"], []);
    let both_plans = vec![
        (alias_conflict, duplicate_scope("s2.orders")),
        (project(grouped, [(col("orders.id"), "id")]), ambiguous_table("orders")),
    ];
    assert_outcomes(&both, both_plans);

    let empty_s2 = catalog([("s1.orders", vec![id()]), ("s2.orders", vec![])]);
    let with_empty = join_on_true(scan("s1.orders"), scan("s2.orders"));
    let empty_s2_plans = vec![
        (project(with_empty, [(col("orders.id"), "id")]), ambiguous_table("orders")),
        (join_on_true(scan("s2.orders"), scan("s2.orders")), duplicate_scope("s2.orders")),
    ];
    assert_outcomes(&empty_s2, empty_s2_plans);
}

#[test]
fn ordering_accepts_same_temporal_types_and_typed_nulls_and_rejects_mixed_or_unorderable_types() {
    let day = CivilDate::new(2026, 11, 1);
    let first = DateValue::from_civil(day).expect("valid date");
    let noon = TimestampValue::from_civil(day, CivilTime { hour: 12, ..CivilTime::default() })
        .expect("valid timestamp");
    let cases = vec![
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
        (bin(Lt, col("day"), typed_null(Date)), Ok(())),
        (typed_null(Bool), Ok(())),
        (bin(Lt, col("day"), typed_null(Timestamp)), ordering(Date, Timestamp)),
        (eq(col("label"), typed_null(Int)), equality(Text, Int)),
        (typed_null(TimestampTz), not_bool(TimestampTz)),
    ];
    assert_predicates(&temporal_catalog(), "events", cases);
}

#[test]
fn temporal_and_typed_null_projections_keep_their_types() {
    let rows = [
        (lit(Literal::Date(DateValue::INFINITY)), "forever", Date, false),
        (bin(Lt, col("local_at"), col("local_at")), "earlier", Bool, true),
        (typed_null(Date), "no_day", Date, true),
        (typed_null(Bool), "no_flag", Bool, true),
        (null(), "untyped", Text, true),
    ];
    assert_projection(&temporal_catalog(), scan("events"), rows);
}

#[test]
fn literal_sql_type_and_nullness_cover_every_variant() {
    for (literal, ty, is_null) in [
        (Literal::Null, None, true),
        (Literal::TypedNull(Text), Some(Text), true),
        (Literal::Int(1), Some(Int), false),
        (Literal::Bool(false), Some(Bool), false),
        (Literal::Text(String::from("x")), Some(Text), false),
        (Literal::Date(DateValue::INFINITY), Some(Date), false),
        (Literal::Timestamp(TimestampValue::MIN), Some(Timestamp), false),
        (Literal::TimestampTz(TimestampValue::MAX), Some(TimestampTz), false),
        (Literal::Numeric(NumericValue::NaN), Some(Numeric), false),
    ] {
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
    let typmod_on_int =
        IrError::TypmodOnNonNumericColumn { column: ColumnName::new("id"), ty: Int };
    assert_eq!(validate_catalog(&bad), Err(typmod_on_int));
}

#[test]
fn numeric_promotes_integers_rejects_text_operands_and_non_bool_predicates_and_sums_to_numeric() {
    let catalog = numeric_catalog();
    let decimal = Decimal::from_plain_str("1.5").expect("valid decimal");
    let one_and_a_half = lit(Literal::Numeric(NumericValue::Finite(decimal)));
    let rows = [
        (bin(Add, col("id"), col("amount")), "int_plus_num", Numeric, false),
        (bin(Sub, null(), one_and_a_half.clone()), "null_minus_num", Numeric, true),
        (bin(Mul, col("id"), col("amount")), "int_times_num", Numeric, false),
        (bin(Mul, col("fee"), int(2)), "nullable_num_times_int", Numeric, true),
        (Expr::unary(Neg, col("amount")), "neg_amount", Numeric, false),
        (bin(Lt, col("id"), col("amount")), "int_lt_num", Bool, false),
        (eq(col("amount"), col("id")), "num_eq_int", Bool, false),
    ];
    assert_projection(&catalog, scan("ledger"), rows);
    for op in [Add, Mul] {
        let bad_arith = project(scan("ledger"), [(bin(op, col("amount"), col("note")), "bad")]);
        assert_outcomes(&catalog, vec![(bad_arith, mismatch(ArithmeticOperand, Numeric, Text))]);
    }
    assert_predicates(&catalog, "ledger", vec![(one_and_a_half, not_bool(Numeric))]);
    let sum = aggregate(scan("ledger"), &[], [(agg(Sum, "amount"), "total")]);
    assert_eq!(columns(&catalog, &sum), Ok(vec![out("total", Numeric, true)]));
}

#[test]
fn rounding_casts_take_numeric_operands_and_keep_their_nullability() {
    let cents = NumericTypmod::new(10, 2).expect("a valid typmod");
    let entries =
        vec![def("amount", Numeric, false), def("fee", fixed(5, 3), true), def("note", Text, true)];
    let catalog = catalog([("entries", entries)]);
    let items = [
        (Expr::unary(CastToInt, col("amount")), "whole"),
        (Expr::unary(CastToInt, col("fee")), "whole_fee"),
        (Expr::unary(CastToInt, null()), "no_whole"),
        (Expr::unary(CastToNumeric(cents), col("amount")), "cents"),
        (Expr::unary(CastToNumeric(cents), col("fee")), "fee_cents"),
        (Expr::unary(CastToNumeric(cents), null()), "no_cents"),
    ];
    let expected = vec![
        out("whole", Int, false),
        out("whole_fee", Int, true),
        out("no_whole", Int, true),
        out("cents", fixed(10, 2), false),
        out("fee_cents", fixed(10, 2), true),
        out("no_cents", fixed(10, 2), true),
    ];
    assert_eq!(columns(&catalog, &project(scan("entries"), items)), Ok(expected));
    let rejected = |op, operand| project(scan("entries"), [(Expr::unary(op, operand), "bad")]);
    let cases = vec![
        (rejected(CastToInt, int(1)), mismatch(ArithmeticOperand, Numeric, Int)),
        (rejected(CastToInt, col("note")), mismatch(ArithmeticOperand, Numeric, Text)),
        (rejected(CastToNumeric(cents), int(1)), mismatch(ArithmeticOperand, Numeric, Int)),
    ];
    assert_outcomes(&catalog, cases);
}

#[test]
fn opaque_allows_equality_and_rejects_ordering_arithmetic_text_and_typmod() {
    let items =
        vec![def("id", Opaque, false), def("other_id", Opaque, true), def("label", Text, true)];
    let catalog = catalog([("items", items)]);
    assert_eq!(validate_catalog(&catalog), Ok(()));
    let cases = vec![
        (eq(col("id"), col("other_id")), Ok(())),
        (eq(col("id"), col("label")), equality(Opaque, Text)),
        (bin(Lt, col("id"), col("other_id")), ordering(Int, Opaque)),
    ];
    assert_predicates(&catalog, "items", cases);
    let sum = aggregate(scan("items"), &[], [(agg(Sum, "id"), "total")]);
    assert_rejected(&catalog, &sum, "type mismatch in SUM argument: expected INT, found OPAQUE");
}

#[test]
fn limits_need_a_partition_or_a_sort_key_and_partition_by_any_type() {
    let columns =
        [("i", Int), ("b", Bool), ("s", Text), ("d", Date), ("n", Numeric), ("o", Opaque)];
    let columns = columns.map(|(name, ty)| def(name, ty, true)).into();
    let cat = catalog([("t", columns)]);
    let unknown = || Err(IrError::UnknownColumn(cref("missing")));
    let cases: [(&[&str], &[&str], Outcome); 7] = [
        (&[], &[], Err(IrError::EmptyOrder)),
        (&[], &["i"], Ok(())),
        (&["i"], &[], Ok(())),
        (&["i", "b", "s", "d", "n", "o"], &["i"], Ok(())),
        (&["i"], &["o"], Err(IrError::UnorderedLimitKey(Opaque))),
        (&["missing"], &["i"], unknown()),
        (&["i"], &["missing"], unknown()),
    ];
    let cases =
        cases.map(|(partition, keys, outcome)| (limited(scan("t"), partition, keys, 1), outcome));
    assert_outcomes(&cat, cases.into());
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

#[test]
fn result_types_follow_postgresql_aggregate_signatures() {
    let of = |ty: SqlType| Some(ColumnType::from(ty));
    let count = Some(AggResult { ty: Int.into(), nullable: false });
    for (func, argument, distinct, expected) in [
        (Count, None, true, None),
        (Count, of(Opaque), false, count),
        (Count, of(Opaque), true, None),
        (Sum, None, false, None),
        (Sum, of(Date), false, None),
    ] {
        assert_eq!(func.result(argument, distinct), expected, "{func:?} {argument:?}");
    }
}

#[test]
fn rejections_name_the_function_and_argument() {
    let opaque_equality = "COUNT(DISTINCT ...) requires known equality for opaque column `v`";
    for (op, ty, message) in [
        (AggOp::count_star(), None, "COUNT does not accept this argument form"),
        (AggOp::distinct(Count, cref("v")), Some(Opaque), opaque_equality),
        (agg(Avg, "v"), Some(Numeric), "AVG requires a known numeric scale for column `v`"),
        (agg(Sum, "v"), Some(Text), "type mismatch in SUM argument: expected INT, found TEXT"),
        (agg(Max, "v"), Some(Bool), "MIN and MAX do not support BOOL arguments"),
    ] {
        assert_eq!(op.rejection(ty), message);
    }
}

mod names {
    use super::*;

    fn assert_round_trips<T>(cases: Vec<(T, &str)>, invalid: &[&str])
    where
        T: DeserializeOwned + Display + Debug + PartialEq,
    {
        let parse = |text: &str| T::deserialize(StrDeserializer::<Error>::new(text));
        for (value, expected) in cases {
            let rendered = value.to_string();
            assert_eq!(rendered, expected);
            assert_eq!(parse(&rendered), Ok(value));
        }
        for text in invalid {
            assert!(parse(text).is_err(), "expected `{text}` to fail deserialization");
        }
    }

    #[test]
    fn string_names_expose_inner_text() {
        let schema = SchemaName::public();
        assert_eq!([schema.as_str(), &format!("{schema}")], ["public"; 2]);
        let relation = RelationName::new("orders");
        assert_eq!([relation.as_str(), &format!("{relation}")], ["orders"; 2]);
        let column = ColumnName::new("customer_id");
        assert_eq!([column.as_str(), &format!("{column}")], ["customer_id"; 2]);
        let law = LawName::new("preserves_sum");
        assert_eq!([law.as_str(), &format!("{law}")], ["preserves_sum"; 2]);
    }

    #[test]
    fn table_name_formats_and_round_trips_canonically() {
        let table = |schema, name| TableName::qualified(schema, name);
        let cases = vec![
            (TableName::public("orders"), "public.orders"),
            (table("analytics", "int_binance_token_prices"), "analytics.int_binance_token_prices"),
            (TableName::public("Orders"), r#"public."Orders""#),
            (table("MySchema", "Orders"), r#""MySchema"."Orders""#),
            (table("a.b", "c"), r#""a.b".c"#),
            (table("a", "b.c"), r#"a."b.c""#),
            (table(r#"a"b"#, r#"c""d"#), r#""a""b"."c""""d""#),
            (table("123", "with space"), r#""123"."with space""#),
            (table("", ""), r#"""."""#),
        ];
        let invalid = ["orders", "a.b.c", r#""unterminated.orders"#, "public.", ".orders"];
        assert_round_trips(cases, &invalid);
    }

    #[test]
    fn table_qualifier_formats_and_round_trips_canonically() {
        let table = |schema, name| TableName::qualified(schema, name).qualifier();
        let cases = vec![
            (TableQualifier::unqualified(RelationName::new("orders")), "orders"),
            (TableQualifier::unqualified(RelationName::new("a.b")), r#""a.b""#),
            (table("a", "b"), "a.b"),
        ];
        assert_round_trips(cases, &["", "a.b.c", r#""unterminated"#, "public.", ".orders"]);
    }

    #[test]
    fn table_qualifier_matches_scope_and_conflicts_like_postgresql() {
        for (reference, scope, matches, conflicts) in [
            ("orders", "s1.orders", true, true),
            ("orders", "s2.orders", true, true),
            ("orders", "orders", true, true),
            ("s1.orders", "s1.orders", true, true),
            ("s1.orders", "s2.orders", false, false),
            ("s1.orders", "orders", false, true),
            ("s1", "s1.orders", false, false),
        ] {
            let (reference, scope) = (qualifier(reference), qualifier(scope));
            assert_eq!(reference.matches_scope(&scope), matches, "{reference} in {scope}");
            assert_eq!(reference.conflicts_with(&scope), conflicts, "{reference} vs {scope}");
        }
    }

    #[test]
    fn column_ref_matches_respects_qualifier_and_name() {
        for (reference, scope, column, expected) in [
            ("id", None, "id", true),
            ("id", Some("s1.orders"), "id", true),
            ("id", Some("s1.orders"), "amount", false),
            ("orders.id", Some("s1.orders"), "id", true),
            ("orders.id", Some("s2.orders"), "id", true),
            ("orders.id", Some("orders"), "id", true),
            ("orders.id", None, "id", false),
            ("s1.orders.id", Some("s1.orders"), "id", true),
            ("s1.orders.id", Some("s2.orders"), "id", false),
            ("s1.orders.id", Some("orders"), "id", false),
            ("s1.orders.id", None, "id", false),
            ("id", Some("public.customers"), "id", true),
        ] {
            let column_ref = cref(reference);
            let scope = scope.map(qualifier);
            let matches = column_ref.matches(scope.as_ref(), &ColumnName::new(column));
            assert_eq!(matches, expected, "{reference} against {scope:?}.{column}");
        }
    }
}

mod traversal {
    use super::*;

    fn join_on_a_eq_b(kind: JoinKind, left: Plan, right: Plan) -> Plan {
        join(kind, left, right, eq(col("a"), col("b")))
    }

    fn limit(input: Plan, count: u64) -> Plan {
        limited(input, &[], &["k"], count)
    }

    fn per_group(input: Plan, count: u64) -> Plan {
        limited(input, &["g"], &["k"], count)
    }

    fn count_rows(input: Plan, group_by: &[&str]) -> Plan {
        aggregate(input, group_by, [(AggOp::count_star(), "n")])
    }

    #[test]
    fn plan_nodes_visit_every_input_in_pre_order() {
        let joined = join_on_a_eq_b(Left, scan("a"), scan("b"));
        let plan = rename(limit(project(filter(joined, int(1)), [(col("x"), "c0")]), 2), "r");
        let names: Vec<_> =
            plan.scanned_tables().into_iter().map(|table| table.name().as_str()).collect();
        assert_eq!(names, ["a", "b"]);
        assert_eq!(plan.nodes().len(), 7);
        assert_eq!(plan.inputs().len(), 1);
        assert!(matches!(plan.nodes()[5], Plan::Scan { .. }));
        let scalars: Vec<_> = plan.scalar_nodes().into_iter().map(ToString::to_string).collect();
        assert_eq!(scalars, ["k", "x", "1", "a = b", "a", "b"]);

        let united = union_all(filter(scan("a"), col("p")), filter(scan("b"), col("q")));
        let names: Vec<_> =
            united.scanned_tables().into_iter().map(|table| table.name().as_str()).collect();
        assert_eq!(names, ["a", "b"]);
        assert_eq!(united.nodes().len(), 5);
        assert!(united.expressions().is_empty());
        let scalars: Vec<_> = united.scalar_nodes().into_iter().map(ToString::to_string).collect();
        assert_eq!(scalars, ["p", "q"]);
    }

    #[test]
    fn a_limit_evaluates_its_partition_before_its_sort_keys() {
        let limited = per_group(scan("a"), 2);
        assert_eq!(limited.expressions(), [&col("g"), &col("k")]);
    }

    #[test]
    fn map_inputs_rebuilds_only_the_children() {
        let plan = join_on_a_eq_b(Inner, scan("a"), scan("b"));
        let renamed = plan.clone().map_inputs(|input| rename(input, "r"));
        assert_eq!(renamed.inputs(), [&rename(scan("a"), "r"), &rename(scan("b"), "r")]);
        assert_eq!(renamed.expressions(), plan.expressions());
        assert_eq!(scan("a").map_inputs(|input| rename(input, "r")), scan("a"));
        let united = union_all(scan("a"), scan("b")).map_inputs(|input| rename(input, "r"));
        assert_eq!(united, union_all(rename(scan("a"), "r"), rename(scan("b"), "r")));
    }

    #[test]
    fn max_rows_follows_sql_cardinality() {
        let one = count_rows(scan("a"), &[]);
        for (plan, rows) in [
            (scan("a"), None),
            (one.clone(), Some(1)),
            (count_rows(scan("a"), &["g"]), None),
            (count_rows(limit(scan("a"), 3), &["g"]), Some(3)),
            (limit(scan("a"), 2), Some(2)),
            (limit(one.clone(), 5), Some(1)),
            (filter(rename(one.clone(), "r"), int(1)), Some(1)),
            (join_on_a_eq_b(Inner, one.clone(), limit(scan("b"), 0)), Some(0)),
            (join_on_a_eq_b(Left, one.clone(), limit(scan("b"), 0)), Some(1)),
            (join_on_a_eq_b(Inner, one.clone(), scan("b")), None),
            (join_on_a_eq_b(Full, one.clone(), one.clone()), Some(2)),
            (join_on_a_eq_b(Full, one.clone(), limit(scan("b"), 0)), Some(1)),
            (join_on_a_eq_b(Full, limit(scan("a"), 3), limit(scan("b"), 4)), Some(12)),
            (join_on_a_eq_b(Full, one.clone(), scan("b")), None),
            (join_on_a_eq_b(Semi, one.clone(), scan("b")), Some(1)),
            (union_all(one.clone(), limit(scan("b"), 2)), Some(3)),
            (union_all(limit(scan("b"), 0), one.clone()), Some(1)),
            (union_all(one.clone(), scan("b")), None),
            (join_on_a_eq_b(Anti, scan("a"), one.clone()), None),
            (per_group(scan("a"), 2), None),
            (per_group(one, 2), Some(1)),
            (per_group(scan("a"), 0), Some(0)),
            (per_group(limit(scan("a"), 5), 2), Some(5)),
        ] {
            assert_eq!(plan.max_rows(), rows, "{plan}");
        }
    }

    #[test]
    fn row_ceilings_account_for_the_scan_bound_and_nested_caps() {
        let bound = VerificationBound::new(3).unwrap();
        let empty = || limit(scan("b"), 0);
        let joined = |kind| join_on_a_eq_b(kind, scan("a"), scan("b"));
        let projected = project(filter(scan("a"), int(1)), [(col("x"), "k")]);
        let distinct = Plan::Distinct { input: Box::new(rename(projected, "r")) };
        for (plan, bounded, independent) in [
            (scan("a"), 3, None),
            (distinct, 3, None),
            (count_rows(empty(), &[]), 1, Some(1)),
            (count_rows(scan("a"), &["g"]), 3, None),
            (count_rows(empty(), &["g"]), 0, Some(0)),
            (limit(limit(scan("a"), 2), 5), 2, Some(2)),
            (limit(scan("a"), 5), 3, Some(5)),
            (joined(Inner), 9, None),
            (joined(Left), 9, None),
            (joined(Full), 9, None),
            (joined(Semi), 3, None),
            (joined(Anti), 3, None),
            (union_all(scan("a"), scan("b")), 6, None),
            (union_all(empty(), scan("a")), 3, None),
            (union_all(limit(scan("a"), 2), empty()), 2, Some(2)),
            (join_on_a_eq_b(Semi, scan("a"), empty()), 0, Some(0)),
            (join_on_a_eq_b(Anti, scan("a"), empty()), 3, None),
            (join_on_a_eq_b(Inner, scan("a"), empty()), 0, Some(0)),
            (join_on_a_eq_b(Inner, empty(), scan("a")), 0, Some(0)),
            (join_on_a_eq_b(Left, empty(), scan("a")), 0, Some(0)),
            (join_on_a_eq_b(Left, scan("a"), empty()), 3, None),
            (join_on_a_eq_b(Full, scan("a"), empty()), 3, None),
            (join_on_a_eq_b(Full, empty(), scan("a")), 3, None),
            (join_on_a_eq_b(Full, limit(scan("a"), 1), scan("b")), 4, None),
            (join_on_a_eq_b(Inner, limit(scan("a"), 2), scan("b")), 6, None),
            (per_group(scan("a"), 2), 3, None),
            (per_group(scan("a"), 0), 0, Some(0)),
            (per_group(limit(scan("a"), 2), 1), 2, Some(2)),
            (limit(per_group(scan("a"), 1), 2), 2, Some(2)),
        ] {
            assert_eq!(plan.max_rows_at(bound), bounded, "{plan}");
            assert_eq!(plan.max_rows(), independent, "{plan}");
        }
    }

    #[test]
    fn row_ceilings_saturate_above_every_limit_count() {
        let bound = VerificationBound::new(usize::MAX).unwrap();
        let mut plan = limit(scan("a"), u64::MAX);
        assert_eq!(plan.max_rows(), Some(u64::MAX));
        for _ in 0..3 {
            plan = join_on_a_eq_b(Inner, plan.clone(), plan);
        }
        let full = join_on_a_eq_b(Full, plan.clone(), plan.clone());
        assert_eq!(full.max_rows_at(bound), u128::MAX);
        assert_eq!(plan.max_rows_at(bound), u128::MAX);
        assert_eq!(plan.max_rows(), None);
        assert_eq!(union_all(plan.clone(), plan.clone()).max_rows_at(bound), u128::MAX);
        let capped = limit(plan, u64::MAX);
        assert_eq!(capped.max_rows_at(bound), u128::from(u64::MAX));
        assert_eq!(capped.max_rows(), Some(u64::MAX));
    }

    #[test]
    fn scalar_helpers_split_conjuncts_and_map_columns() {
        let rest = bin(And, Expr::unary(Not, col("b")), bin(Or, col("c"), col("a")));
        let predicate = bin(And, eq(col("a"), int(1)), rest);
        let parts: Vec<_> = predicate.conjuncts().into_iter().map(ToString::to_string).collect();
        assert_eq!(parts, ["a = 1", "NOT b", "c OR a"]);
        let columns: Vec<_> = predicate.columns().into_iter().map(|c| c.column.as_str()).collect();
        assert_eq!(columns, ["a", "b", "c", "a"]);
        let renamed = predicate.try_map_columns::<()>(&mut |c| Ok(col(&format!("t_{}", c.column))));
        let expected = "(t_a = 1) AND ((NOT t_b) AND (t_c OR t_a))";
        assert_eq!(renamed.map(|e| e.to_string()), Ok(expected.to_owned()));
        assert_eq!(predicate.try_map_columns(&mut |_| Err("stop")), Err("stop"));
        assert_eq!(int(1).children(), Vec::<&ScalarExpression>::new());
    }

    #[test]
    fn case_visits_and_maps_conditions_and_values_in_order() {
        let value = case([(col("a"), col("b")), (eq(col("c"), int(1)), col("d"))], col("a"));
        let children: Vec<_> = value.children().into_iter().map(ToString::to_string).collect();
        assert_eq!(children, ["a", "b", "c = 1", "d", "a"]);
        let columns: Vec<_> = value.columns().into_iter().map(|c| c.column.as_str()).collect();
        assert_eq!(columns, ["a", "b", "c", "d", "a"]);
        assert_eq!(value.conjuncts(), [&value]);
        let renamed = value.try_map_columns::<()>(&mut |c| Ok(col(&format!("t_{}", c.column))));
        let expected = "CASE WHEN t_a THEN t_b WHEN t_c = 1 THEN t_d ELSE t_a END";
        assert_eq!(renamed.map(|e| e.to_string()), Ok(expected.to_owned()));
        assert_eq!(value.try_map_columns(&mut |_| Err("stop")), Err("stop"));
    }
}

mod display {
    use super::*;

    fn joined<T: Display>(items: &[T]) -> String {
        items.iter().map(ToString::to_string).collect::<Vec<_>>().join(" | ")
    }

    struct Bracketed;

    impl SqlDialect for Bracketed {
        fn column(&self, column: &ColumnRef, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "[{column}]")
        }

        fn literal(&self, literal: &Literal, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "<{literal}>")
        }

        fn pattern_escape(&self) -> &'static str {
            " ESCAPE '!'"
        }
    }

    #[test]
    fn dialects_spell_columns_literals_and_pattern_escapes() {
        let like = Expr::binary(Like, col("o.note"), lit(Literal::Text("a%".into())));
        let neg = |value| Expr::unary(Neg, int(value));
        let conjunction = Expr::binary(And, like, eq(col("a"), neg(-5)));
        for (expr, text) in [
            (conjunction, "([o.note] LIKE <'a%'> ESCAPE '!') AND ([a] = (-(<-5>)))"),
            (neg(5), "-<5>"),
            (Expr::binary(When, col("a"), int(1)), "CASE WHEN [a] THEN <1> END"),
        ] {
            assert_eq!(InDialect(&expr, &Bracketed).to_string(), text);
        }
        let count = AggOp::distinct(Count, cref("o.id"));
        assert_eq!(InDialect(&count, &Bracketed).to_string(), "COUNT(DISTINCT [o.id])");
        assert_eq!(neg(-5).to_string(), "-(-5)");
    }

    #[test]
    fn formats_case_in_each_dialect_and_parenthesizes_it_as_an_operand() {
        let value = case([(bin(Gt, col("x"), int(0)), col("y"))], null());
        assert_eq!(value.to_string(), "CASE WHEN x > 0 THEN y ELSE NULL END");
        let bracketed = "CASE WHEN [x] > <0> THEN [y] ELSE <NULL> END";
        assert_eq!(InDialect(&value, &Bracketed).to_string(), bracketed);
        let sum = bin(Add, value.clone(), int(1));
        assert_eq!(sum.to_string(), "(CASE WHEN x > 0 THEN y ELSE NULL END) + 1");
        let negated = Expr::unary(Neg, value);
        assert_eq!(negated.to_string(), "-(CASE WHEN x > 0 THEN y ELSE NULL END)");
    }

    #[test]
    fn formats_canonical_plan_tree() {
        let on = eq(col("o.order_id"), col("p.order_id"));
        let joined = join(Left, scan("orders o"), scan("payments p"), on);
        let grouped = aggregate(joined, &["o.order_id"], [(agg(Sum, "p.amount"), "total")]);
        let plan = project(grouped, [(col("o.order_id"), "order_id"), (col("total"), "total")]);
        let expected = [
            "Project [o.order_id AS order_id, total AS total]",
            "  Aggregate [group_by: o.order_id; aggs: SUM(p.amount) AS total]",
            "    Join [LEFT ON o.order_id = p.order_id]",
            "      Scan public.orders AS o",
            "      Scan public.payments AS p",
        ];
        assert_eq!(plan.to_string(), expected.join("\n"));
    }

    #[test]
    fn formats_each_plan_node_above_its_indented_input() {
        let orders = || scan("orders");
        let positive = Expr::binary(Gt, col("amount"), int(0));
        let counts = [(AggOp::count_star(), "n"), (agg(Count, "id"), "non_null_n")];
        let counts_text = "Aggregate [aggs: COUNT(*) AS n, COUNT(id) AS non_null_n]";
        for (plan, header) in [
            (rename(orders(), "recent"), "Rename AS recent"),
            (filter(orders(), positive), "Filter [amount > 0]"),
            (Plan::Distinct { input: Box::new(orders()) }, "Distinct"),
            (aggregate(orders(), &[], counts), counts_text),
            (aggregate(orders(), &[], []), "Aggregate []"),
            (limited(orders(), &[], &["id"], 2), "Limit 2 [id ASC NULLS LAST]"),
            (
                limited(orders(), &["customer_id", "note"], &["id"], 2),
                "Limit 2 PER [customer_id, note] [id ASC NULLS LAST]",
            ),
            (limited(orders(), &["customer_id"], &[], 1), "Limit 1 PER [customer_id] []"),
        ] {
            assert_eq!(plan.to_string(), format!("{header}\n  Scan public.orders"));
        }
        assert_eq!(orders().to_string(), "Scan public.orders");
        let united = union_all(orders(), scan("payments")).to_string();
        assert_eq!(united, "UnionAll\n  Scan public.orders\n  Scan public.payments");
        let grouped = aggregate(scan("orders o"), &["o.customer_id", "o.status"], []);
        let grouped_text =
            "Aggregate [group_by: o.customer_id, o.status]\n  Scan public.orders AS o";
        assert_eq!(grouped.to_string(), grouped_text);
    }

    #[test]
    fn formats_types_join_kinds_operators_column_refs_and_aggregates() {
        let types = [Int, Bool, Text, Date, Timestamp, TimestampTz, Numeric, Opaque];
        let type_names = "INT | BOOL | TEXT | DATE | TIMESTAMP | TIMESTAMPTZ | NUMERIC | OPAQUE";
        assert_eq!(joined(&types), type_names);
        assert_eq!(joined(&[Inner, Left, Full]), "INNER | LEFT | FULL");
        let binary = [BinaryOp::Eq, Neq, Lt, Lte, Gt, Gte, And, Or, Add, Sub, Mul];
        assert_eq!(joined(&binary), "= | != | < | <= | > | >= | AND | OR | + | - | *");
        let ops =
            [agg(Count, "o.id"), AggOp::distinct(Count, cref("v")), agg(Avg, "v"), agg(Max, "v")];
        assert_eq!(joined(&ops), "COUNT(o.id) | COUNT(DISTINCT v) | AVG(v) | MAX(v)");
    }

    #[test]
    fn type_context_display_matches_expected_labels() {
        assert_eq!(LogicalOperand.to_string(), "logical operand");
        assert_eq!(joined(&[CaseCondition, CaseResult]), "CASE condition | CASE result");
        assert_eq!(PreservesSumInputColumn.to_string(), "PreservesSum input column");
        assert_eq!(UnionColumn.to_string(), "UNION ALL column");
    }

    #[test]
    fn formats_literals_as_typed_postgres_literals_and_escapes_sql_strings() {
        let day = CivilDate::new(2026, 11, 1);
        let noon = CivilTime { hour: 12, minute: 0, second: 0, microsecond: 250_000 };
        let timestamp = TimestampValue::from_civil(day, noon).expect("valid");
        let decimal = Decimal::from_plain_str("12.5").expect("valid");
        let text = |value: &str| Literal::Text(value.to_owned());
        for (literal, expected) in [
            (Literal::TypedNull(Opaque), "NULL::OPAQUE"),
            (Literal::Int(-42), "-42"),
            (Literal::Bool(true), "TRUE"),
            (Literal::Bool(false), "FALSE"),
            (text(""), "''"),
            (text("hello"), "'hello'"),
            (text("it's"), "'it''s'"),
            (text("'a''b'"), "'''a''''b'''"),
            (Literal::Timestamp(timestamp), "TIMESTAMP '2026-11-01 12:00:00.25'"),
            (Literal::TimestampTz(timestamp), "TIMESTAMPTZ '2026-11-01 12:00:00.25+00'"),
            (Literal::TimestampTz(TimestampValue::INFINITY), "TIMESTAMPTZ 'infinity'"),
            (Literal::Numeric(NumericValue::Finite(decimal)), "NUMERIC '12.5'"),
        ] {
            assert_eq!(literal.to_string(), expected);
        }
    }

    #[test]
    fn formats_scalar_expressions_with_explicit_compound_parens() {
        let (un, bin) = (Expr::unary, Expr::binary);
        let tens = NumericTypmod::new(3, -1).expect("valid");
        for (expr, expected) in [
            (un(Not, col("flag")), "NOT flag"),
            (un(Neg, col("x")), "-x"),
            (un(IsNull, col("x")), "x IS NULL"),
            (un(IsNotNull, col("x")), "x IS NOT NULL"),
            (un(Not, bin(And, col("a"), col("b"))), "NOT (a AND b)"),
            (bin(And, bin(Or, col("a"), col("b")), col("c")), "(a OR b) AND c"),
            (bin(Sub, col("a"), bin(Sub, col("b"), col("c"))), "a - (b - c)"),
            (bin(Mul, col("a"), bin(Add, col("b"), col("c"))), "a * (b + c)"),
            (un(Neg, bin(Add, col("a"), col("b"))), "-(a + b)"),
            (un(Neg, un(Neg, col("x"))), "-(-x)"),
            (un(IsNull, eq(col("a"), col("b"))), "(a = b) IS NULL"),
            (un(CastToInt, bin(Add, col("a"), col("b"))), "CAST(a + b AS INT)"),
            (un(CastToNumeric(tens), col("x")), "CAST(x AS numeric(3,-1))"),
            (un(Neg, un(CastToInt, col("x"))), "-(CAST(x AS INT))"),
            (
                bin(
                    Add,
                    bin(When, bin(Or, col("a"), col("b")), bin(Sub, col("c"), col("d"))),
                    int(1),
                ),
                "(CASE WHEN a OR b THEN c - d END) + 1",
            ),
        ] {
            assert_eq!(expr.to_string(), expected);
        }
    }

    #[test]
    fn formats_time_functions_as_postgres_calls() {
        let origin = TimestampValue::from_micros(0).expect("valid");
        let quarter_hour = std::num::NonZeroU64::new(900_000_000).expect("positive");
        let zone = TimeMap {
            first: TimeStep::AddMicros(-2),
            later: [(origin, TimeStep::AddMicros(-1))].into(),
        };
        let map = |step: TimeStep| TimeOp::Map(step.into());
        for (op, expected) in [
            (TimeOp::ToDate, "CAST(x AS DATE)"),
            (TimeOp::ToTimestamp, "CAST(x AS TIMESTAMP)"),
            (TimeOp::ToTimestampTz, "CAST(x AS TIMESTAMPTZ)"),
            (TimeOp::Extract(TimeField::DayOfWeek), "EXTRACT(dow FROM x)"),
            (map(TimeStep::AddMicros(5)), "x + INTERVAL '5 microseconds'"),
            (map(TimeStep::AddMonths(-1)), "x + INTERVAL '-1 months'"),
            (map(TimeStep::Trunc(CalendarUnit::Quarter)), "date_trunc('quarter', x)"),
            (
                map(TimeStep::Bin { stride: quarter_hour, origin }),
                "date_bin(INTERVAL '900000000 microseconds', x, TIMESTAMP '2000-01-01 00:00:00')",
            ),
            (
                TimeOp::Map(zone),
                "CASE WHEN x < TIMESTAMP '2000-01-01 00:00:00' THEN x + INTERVAL '-2 microseconds' \
                 ELSE x + INTERVAL '-1 microseconds' END",
            ),
        ] {
            assert_eq!(time(op, col("x")).to_string(), expected);
        }
        let nested = time(TimeOp::ToDate, Expr::binary(Coalesce, col("a"), col("b")));
        assert_eq!(nested.to_string(), "CAST((COALESCE(a, b)) AS DATE)");
    }
}
