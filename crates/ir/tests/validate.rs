use std::collections::{BTreeMap, BTreeSet};

use sqlws_ir::{
    AggFunc, AggOp, AggregateExpression, BinaryOp, Catalog, CivilDate, CivilTime, Claim,
    ClaimLabel, ColumnDef, ColumnName, ColumnRef, Date, Decimal, IrError, JoinKind, LawName,
    Literal, Numeric, NumericTypmod, OutputColumn, OutputSchema, ProjectionItem, RelationName,
    RelationalExpression, ScalarExpression, SqlType, TableName, TableQualifier, TableSchema,
    Timestamp, TypeContext, UnaryOp, VerificationBound, VerificationSpec, validate_catalog,
    validate_plan, validate_spec,
};

fn col_def(name: &str, ty: SqlType, nullable: bool) -> ColumnDef {
    ColumnDef { name: ColumnName::new(name), ty, nullable, numeric_typmod: None }
}

fn out_col(qualifier: Option<&str>, name: &str, ty: SqlType, nullable: bool) -> OutputColumn {
    OutputColumn {
        numeric_typmod: None,
        qualifier: qualifier.map(|name| TableQualifier::unqualified(RelationName::new(name))),
        name: ColumnName::new(name),
        ty,
        nullable,
    }
}

fn public_out_col(table: &str, name: &str, ty: SqlType, nullable: bool) -> OutputColumn {
    OutputColumn {
        numeric_typmod: None,
        qualifier: Some(TableName::public(table).qualifier()),
        name: ColumnName::new(name),
        ty,
        nullable,
    }
}

fn assert_rejected(catalog: &Catalog, plan: &RelationalExpression, message: &str) {
    let result = validate_plan(catalog, plan);
    assert!(matches!(result, Err(IrError::UnsupportedAggregateArgument { .. })), "{result:?}");
    assert_eq!(result.map_err(|error| error.to_string()), Err(message.to_owned()));
}

fn bound(value: usize) -> VerificationBound {
    assert!(value > 0);
    VerificationBound::new(value).unwrap_or(VerificationBound::MIN)
}

fn sample_catalog() -> Catalog {
    let orders = TableSchema {
        columns: vec![
            col_def("id", SqlType::Int, false),
            col_def("customer_id", SqlType::Int, false),
            col_def("amount", SqlType::Int, false),
            col_def("discount", SqlType::Int, true),
            col_def("active", SqlType::Bool, true),
            col_def("note", SqlType::Text, true),
        ],
    };
    let customers = TableSchema {
        columns: vec![
            col_def("id", SqlType::Int, false),
            col_def("name", SqlType::Text, false),
            col_def("tier", SqlType::Text, true),
        ],
    };
    let mut tables = BTreeMap::new();
    tables.insert(TableName::public("orders"), orders);
    tables.insert(TableName::public("customers"), customers);
    Catalog { tables }
}

fn scan(table: &str, alias: Option<&str>) -> RelationalExpression {
    RelationalExpression::Scan {
        table: TableName::public(table),
        alias: alias.map(RelationName::new),
    }
}

fn col_ref(table: Option<&str>, column: &str) -> ColumnRef {
    match table {
        Some(tbl) => ColumnRef::qualified(RelationName::new(tbl), ColumnName::new(column)),
        None => ColumnRef::unqualified(ColumnName::new(column)),
    }
}

fn col_expr(table: Option<&str>, column: &str) -> ScalarExpression {
    ScalarExpression::Column(col_ref(table, column))
}

fn bin(op: BinaryOp, left: ScalarExpression, right: ScalarExpression) -> ScalarExpression {
    ScalarExpression::Binary { op, left: Box::new(left), right: Box::new(right) }
}

fn un(op: UnaryOp, expr: ScalarExpression) -> ScalarExpression {
    ScalarExpression::Unary { op, expr: Box::new(expr) }
}

fn proj(expr: ScalarExpression, alias: &str) -> ProjectionItem {
    ProjectionItem { expr, alias: ColumnName::new(alias) }
}

#[test]
fn valid_full_plan_computes_exact_output_schema_and_nullability() {
    let catalog = sample_catalog();
    let join = RelationalExpression::Join {
        kind: JoinKind::Left,
        left: Box::new(scan("orders", Some("o"))),
        right: Box::new(scan("customers", Some("c"))),
        on: bin(BinaryOp::Eq, col_expr(Some("o"), "customer_id"), col_expr(Some("c"), "id")),
    };
    let filter = RelationalExpression::Filter {
        input: Box::new(join),
        predicate: bin(
            BinaryOp::Gt,
            col_expr(Some("o"), "amount"),
            ScalarExpression::Literal(Literal::Int(0)),
        ),
    };
    let agg = RelationalExpression::Aggregate {
        input: Box::new(filter),
        group_by: vec![col_ref(Some("o"), "customer_id"), col_ref(Some("c"), "name")],
        aggregates: vec![
            AggregateExpression {
                op: AggOp::of(AggFunc::Sum, col_ref(Some("o"), "amount")),
                alias: ColumnName::new("total_amount"),
            },
            AggregateExpression { op: AggOp::count_star(), alias: ColumnName::new("order_count") },
        ],
    };
    let project = RelationalExpression::Project {
        input: Box::new(agg),
        items: vec![
            proj(col_expr(Some("o"), "customer_id"), "customer_id"),
            proj(col_expr(Some("c"), "name"), "customer_name"),
            proj(col_expr(None, "total_amount"), "total_amount"),
            proj(col_expr(None, "order_count"), "order_count"),
        ],
    };
    let plan = RelationalExpression::Distinct { input: Box::new(project) };

    assert_eq!(
        validate_plan(&catalog, &plan),
        Ok(OutputSchema::from_columns(vec![
            out_col(None, "customer_id", SqlType::Int, false),
            out_col(None, "customer_name", SqlType::Text, true),
            out_col(None, "total_amount", SqlType::Int, true),
            out_col(None, "order_count", SqlType::Int, false),
        ]))
    );
}

#[test]
fn left_join_forces_right_columns_nullable_and_inner_join_preserves_nullability() {
    let catalog = sample_catalog();
    let on = bin(
        BinaryOp::Eq,
        col_expr(Some("orders"), "customer_id"),
        col_expr(Some("customers"), "id"),
    );
    let left_join = RelationalExpression::Join {
        kind: JoinKind::Left,
        left: Box::new(scan("orders", None)),
        right: Box::new(scan("customers", None)),
        on: on.clone(),
    };
    let inner_join = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(scan("orders", None)),
        right: Box::new(scan("customers", None)),
        on,
    };

    assert_eq!(
        validate_plan(&catalog, &left_join).map(|s| s.columns[6..].to_vec()),
        Ok(vec![
            public_out_col("customers", "id", SqlType::Int, true),
            public_out_col("customers", "name", SqlType::Text, true),
            public_out_col("customers", "tier", SqlType::Text, true),
        ])
    );
    assert_eq!(
        validate_plan(&catalog, &inner_join).map(|s| s.columns[6..].to_vec()),
        Ok(vec![
            public_out_col("customers", "id", SqlType::Int, false),
            public_out_col("customers", "name", SqlType::Text, false),
            public_out_col("customers", "tier", SqlType::Text, true),
        ])
    );
}

#[test]
fn self_join_requires_distinct_aliases() {
    let catalog = sample_catalog();
    let aliased = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(scan("orders", Some("o1"))),
        right: Box::new(scan("orders", Some("o2"))),
        on: bin(BinaryOp::Eq, col_expr(Some("o1"), "id"), col_expr(Some("o2"), "id")),
    };
    assert_eq!(
        validate_plan(&catalog, &aliased)
            .map(|s| (s.columns[0].qualifier.clone(), s.columns[6].qualifier.clone())),
        Ok((
            Some(TableQualifier::unqualified(RelationName::new("o1"))),
            Some(TableQualifier::unqualified(RelationName::new("o2"))),
        ))
    );

    let unaliased = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(scan("orders", None)),
        right: Box::new(scan("orders", None)),
        on: ScalarExpression::Literal(Literal::Bool(true)),
    };
    assert_eq!(
        validate_plan(&catalog, &unaliased),
        Err(IrError::DuplicateTableScope(TableName::public("orders").qualifier()))
    );
}

fn rename(input: RelationalExpression, alias: &str) -> RelationalExpression {
    RelationalExpression::Rename { input: Box::new(input), alias: RelationName::new(alias) }
}

#[test]
fn rename_requalifies_columns_and_rejects_duplicate_names_and_scopes() {
    let catalog = sample_catalog();
    let project = RelationalExpression::Project {
        input: Box::new(scan("orders", Some("o"))),
        items: vec![proj(col_expr(Some("o"), "id"), "id"), proj(col_expr(None, "discount"), "d")],
    };
    assert_eq!(
        validate_plan(&catalog, &rename(project.clone(), "recent")),
        Ok(OutputSchema::from_columns(vec![
            out_col(Some("recent"), "id", SqlType::Int, false),
            out_col(Some("recent"), "d", SqlType::Int, true),
        ]))
    );

    let self_join = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(rename(project.clone(), "a")),
        right: Box::new(rename(project.clone(), "b")),
        on: bin(BinaryOp::Eq, col_expr(Some("a"), "id"), col_expr(Some("b"), "id")),
    };
    assert!(validate_plan(&catalog, &self_join).is_ok());

    let clashing_scope = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(rename(project, "c")),
        right: Box::new(scan("customers", Some("c"))),
        on: ScalarExpression::Literal(Literal::Bool(true)),
    };
    assert_eq!(
        validate_plan(&catalog, &clashing_scope),
        Err(IrError::DuplicateTableScope(TableQualifier::unqualified(RelationName::new("c"))))
    );

    let join = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(scan("orders", None)),
        right: Box::new(scan("customers", None)),
        on: ScalarExpression::Literal(Literal::Bool(true)),
    };
    assert_eq!(
        validate_plan(&catalog, &rename(join, "j")),
        Err(IrError::DuplicateColumnName(ColumnName::new("id")))
    );
}

#[test]
fn ambiguous_unqualified_column_fails_and_qualified_reference_succeeds() {
    let catalog = sample_catalog();
    let join = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(scan("orders", None)),
        right: Box::new(scan("customers", None)),
        on: bin(
            BinaryOp::Eq,
            col_expr(Some("orders"), "customer_id"),
            col_expr(Some("customers"), "id"),
        ),
    };
    let ambiguous = RelationalExpression::Filter {
        input: Box::new(join.clone()),
        predicate: bin(
            BinaryOp::Eq,
            col_expr(None, "id"),
            ScalarExpression::Literal(Literal::Int(1)),
        ),
    };
    assert_eq!(
        validate_plan(&catalog, &ambiguous),
        Err(IrError::AmbiguousColumn(ColumnName::new("id")))
    );

    let qualified = RelationalExpression::Filter {
        input: Box::new(join),
        predicate: bin(
            BinaryOp::Eq,
            col_expr(Some("orders"), "id"),
            ScalarExpression::Literal(Literal::Int(1)),
        ),
    };
    assert!(validate_plan(&catalog, &qualified).is_ok());
}

#[test]
fn aggregate_typing_and_nullability_for_sum_and_count() {
    let catalog = sample_catalog();
    let sum_text = RelationalExpression::Aggregate {
        input: Box::new(scan("orders", None)),
        group_by: vec![],
        aggregates: vec![AggregateExpression {
            op: AggOp::of(AggFunc::Sum, col_ref(None, "note")),
            alias: ColumnName::new("bad_sum"),
        }],
    };
    assert_rejected(&catalog, &sum_text, "type mismatch in SUM argument: expected INT, found TEXT");

    let valid_agg = RelationalExpression::Aggregate {
        input: Box::new(scan("orders", None)),
        group_by: vec![],
        aggregates: vec![
            AggregateExpression {
                op: AggOp::of(AggFunc::Sum, col_ref(None, "amount")),
                alias: ColumnName::new("sum_amount"),
            },
            AggregateExpression { op: AggOp::count_star(), alias: ColumnName::new("cnt_star") },
            AggregateExpression {
                op: AggOp::of(AggFunc::Count, col_ref(None, "note")),
                alias: ColumnName::new("cnt_note"),
            },
        ],
    };
    assert_eq!(
        validate_plan(&catalog, &valid_agg),
        Ok(OutputSchema::with_scopes(
            vec![
                out_col(None, "sum_amount", SqlType::Int, true),
                out_col(None, "cnt_star", SqlType::Int, false),
                out_col(None, "cnt_note", SqlType::Int, false),
            ],
            BTreeSet::from([TableName::public("orders").qualifier()]),
        ))
    );
}

#[test]
fn non_boolean_predicates_fail_and_untyped_null_predicate_succeeds() {
    let catalog = sample_catalog();
    let int_where = RelationalExpression::Filter {
        input: Box::new(scan("orders", None)),
        predicate: ScalarExpression::Literal(Literal::Int(1)),
    };
    assert_eq!(
        validate_plan(&catalog, &int_where),
        Err(IrError::PredicateNotBool { actual: SqlType::Int })
    );

    let text_on = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(scan("orders", None)),
        right: Box::new(scan("customers", None)),
        on: col_expr(Some("customers"), "name"),
    };
    assert_eq!(
        validate_plan(&catalog, &text_on),
        Err(IrError::PredicateNotBool { actual: SqlType::Text })
    );

    let null_where = RelationalExpression::Filter {
        input: Box::new(scan("orders", None)),
        predicate: ScalarExpression::Literal(Literal::Null),
    };
    assert!(validate_plan(&catalog, &null_where).is_ok());

    let null_on = RelationalExpression::Join {
        kind: JoinKind::Left,
        left: Box::new(scan("orders", None)),
        right: Box::new(scan("customers", None)),
        on: ScalarExpression::Literal(Literal::Null),
    };
    assert!(validate_plan(&catalog, &null_on).is_ok());
}

#[test]
fn is_null_and_is_not_null_always_yield_non_nullable_bool() {
    let catalog = sample_catalog();
    let plan = RelationalExpression::Project {
        input: Box::new(scan("orders", None)),
        items: vec![
            proj(un(UnaryOp::IsNull, col_expr(None, "note")), "note_is_null"),
            proj(un(UnaryOp::IsNotNull, col_expr(None, "discount")), "discount_present"),
            proj(un(UnaryOp::IsNull, ScalarExpression::Literal(Literal::Null)), "null_is_null"),
        ],
    };
    assert_eq!(
        validate_plan(&catalog, &plan),
        Ok(OutputSchema::from_columns(vec![
            out_col(None, "note_is_null", SqlType::Bool, false),
            out_col(None, "discount_present", SqlType::Bool, false),
            out_col(None, "null_is_null", SqlType::Bool, false),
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
        max_bound: bound(2),
    };
    assert_eq!(
        validate_spec(&spec),
        Err(IrError::ClaimWithoutProbes { claim: "unique(public.orders.id)".to_owned() })
    );

    let laws_only = VerificationSpec { axioms: vec![], ..spec };
    assert_eq!(
        validate_spec(&laws_only),
        Err(IrError::ClaimWithoutProbes { claim: "not_null(total)".to_owned() })
    );
}

#[test]
fn project_edge_cases_empty_duplicate_aliases_and_bare_null() {
    let catalog = sample_catalog();
    let empty =
        RelationalExpression::Project { input: Box::new(scan("orders", None)), items: vec![] };
    assert_eq!(validate_plan(&catalog, &empty), Err(IrError::EmptyProjection));

    let dup = RelationalExpression::Project {
        input: Box::new(scan("orders", None)),
        items: vec![proj(col_expr(None, "id"), "x"), proj(col_expr(None, "amount"), "x")],
    };
    assert_eq!(
        validate_plan(&catalog, &dup),
        Err(IrError::DuplicateColumnName(ColumnName::new("x")))
    );

    let bare_null = RelationalExpression::Project {
        input: Box::new(scan("orders", None)),
        items: vec![proj(ScalarExpression::Literal(Literal::Null), "nothing")],
    };
    assert_eq!(
        validate_plan(&catalog, &bare_null),
        Ok(OutputSchema::from_columns(vec![out_col(None, "nothing", SqlType::Text, true)]))
    );
}

#[test]
fn aggregate_rejects_empty_and_duplicate_output_names() {
    let catalog = sample_catalog();
    let empty = RelationalExpression::Aggregate {
        input: Box::new(scan("orders", None)),
        group_by: vec![],
        aggregates: vec![],
    };
    assert_eq!(validate_plan(&catalog, &empty), Err(IrError::EmptyAggregate));

    let dup = RelationalExpression::Aggregate {
        input: Box::new(scan("orders", None)),
        group_by: vec![col_ref(None, "customer_id")],
        aggregates: vec![AggregateExpression {
            op: AggOp::count_star(),
            alias: ColumnName::new("customer_id"),
        }],
    };
    assert_eq!(
        validate_plan(&catalog, &dup),
        Err(IrError::DuplicateColumnName(ColumnName::new("customer_id")))
    );
}

#[test]
fn aggregate_allows_distinct_qualified_group_by_columns_and_rejects_collisions() {
    let catalog = sample_catalog();
    let join = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(scan("orders", Some("o"))),
        right: Box::new(scan("customers", Some("c"))),
        on: bin(BinaryOp::Eq, col_expr(Some("o"), "customer_id"), col_expr(Some("c"), "id")),
    };

    let valid = RelationalExpression::Aggregate {
        input: Box::new(join.clone()),
        group_by: vec![col_ref(Some("o"), "id"), col_ref(Some("c"), "id")],
        aggregates: vec![AggregateExpression {
            op: AggOp::of(AggFunc::Sum, col_ref(Some("o"), "amount")),
            alias: ColumnName::new("total"),
        }],
    };
    assert_eq!(
        validate_plan(&catalog, &valid),
        Ok(OutputSchema::from_columns(vec![
            out_col(Some("o"), "id", SqlType::Int, false),
            out_col(Some("c"), "id", SqlType::Int, false),
            out_col(None, "total", SqlType::Int, true),
        ]))
    );

    let duplicate_group_key = RelationalExpression::Aggregate {
        input: Box::new(join.clone()),
        group_by: vec![col_ref(Some("o"), "id"), col_ref(Some("o"), "id")],
        aggregates: vec![],
    };
    assert_eq!(
        validate_plan(&catalog, &duplicate_group_key),
        Err(IrError::DuplicateColumnName(ColumnName::new("id")))
    );

    let alias_collides_with_qualified_group = RelationalExpression::Aggregate {
        input: Box::new(join),
        group_by: vec![col_ref(Some("o"), "id"), col_ref(Some("c"), "id")],
        aggregates: vec![AggregateExpression {
            op: AggOp::count_star(),
            alias: ColumnName::new("id"),
        }],
    };
    assert_eq!(
        validate_plan(&catalog, &alias_collides_with_qualified_group),
        Err(IrError::DuplicateColumnName(ColumnName::new("id")))
    );
}

#[test]
fn null_comparisons_arithmetic_and_unary_ops_propagate_nullability() {
    let catalog = sample_catalog();
    let plan = RelationalExpression::Project {
        input: Box::new(scan("orders", None)),
        items: vec![
            proj(
                bin(
                    BinaryOp::Eq,
                    col_expr(None, "amount"),
                    ScalarExpression::Literal(Literal::Null),
                ),
                "eq_null",
            ),
            proj(
                bin(
                    BinaryOp::Add,
                    col_expr(None, "amount"),
                    ScalarExpression::Literal(Literal::Null),
                ),
                "add_null",
            ),
            proj(
                bin(BinaryOp::Sub, col_expr(None, "amount"), col_expr(None, "discount")),
                "sub_nullable",
            ),
            proj(
                bin(
                    BinaryOp::Add,
                    col_expr(None, "amount"),
                    ScalarExpression::Literal(Literal::Int(1)),
                ),
                "add_non_null",
            ),
            proj(un(UnaryOp::Neg, col_expr(None, "discount")), "neg_nullable"),
            proj(un(UnaryOp::Not, col_expr(None, "active")), "not_nullable"),
        ],
    };
    assert_eq!(
        validate_plan(&catalog, &plan),
        Ok(OutputSchema::from_columns(vec![
            out_col(None, "eq_null", SqlType::Bool, true),
            out_col(None, "add_null", SqlType::Int, true),
            out_col(None, "sub_nullable", SqlType::Int, true),
            out_col(None, "add_non_null", SqlType::Int, false),
            out_col(None, "neg_nullable", SqlType::Int, true),
            out_col(None, "not_nullable", SqlType::Bool, true),
        ]))
    );
}

#[test]
fn duplicate_columns_in_catalog_table_and_unknown_table_rejected() {
    let bad_table = TableSchema {
        columns: vec![col_def("id", SqlType::Int, false), col_def("id", SqlType::Text, true)],
    };
    let mut tables = BTreeMap::new();
    tables.insert(TableName::public("dup_tbl"), bad_table);
    let catalog = Catalog { tables };

    assert_eq!(
        validate_plan(&catalog, &scan("dup_tbl", None)),
        Err(IrError::DuplicateColumnName(ColumnName::new("id")))
    );
    assert_eq!(
        validate_plan(&catalog, &scan("missing", None)),
        Err(IrError::UnknownTable(TableName::public("missing").qualifier()))
    );

    let spec = VerificationSpec { catalog, axioms: vec![], laws: vec![], max_bound: bound(2) };
    assert_eq!(validate_spec(&spec), Err(IrError::DuplicateColumnName(ColumnName::new("id"))));
}

#[test]
fn equality_type_mismatch_rejected() {
    let catalog = sample_catalog();
    let bad_eq = RelationalExpression::Filter {
        input: Box::new(scan("orders", None)),
        predicate: bin(BinaryOp::Eq, col_expr(None, "amount"), col_expr(None, "note")),
    };
    assert_eq!(
        validate_plan(&catalog, &bad_eq),
        Err(IrError::TypeMismatch {
            expected: SqlType::Int,
            actual: SqlType::Text,
            context: TypeContext::EqualityComparison,
        })
    );
}

#[test]
fn validate_catalog_rejects_duplicate_table_columns() {
    let catalog = sample_catalog();
    assert_eq!(validate_catalog(&catalog), Ok(()));

    let mut bad_tables = BTreeMap::new();
    bad_tables.insert(
        TableName::public("t"),
        TableSchema {
            columns: vec![col_def("x", SqlType::Int, false), col_def("x", SqlType::Bool, true)],
        },
    );
    assert_eq!(
        validate_catalog(&Catalog { tables: bad_tables }),
        Err(IrError::DuplicateColumnName(ColumnName::new("x")))
    );
}

#[test]
fn column_ref_matches_and_output_schema_resolve_via_public_api() {
    let orders = TableName::public("orders").qualifier();
    let customers = TableName::public("customers").qualifier();
    let id = ColumnName::new("id");
    let total = ColumnName::new("total");

    assert!(ColumnRef::qualified(orders.clone(), id.clone()).matches(Some(&orders), &id));
    assert!(!ColumnRef::qualified(orders.clone(), id.clone()).matches(Some(&customers), &id));
    assert!(ColumnRef::unqualified(id.clone()).matches(Some(&customers), &id));

    let schema = OutputSchema::from_columns(vec![
        public_out_col("orders", "id", SqlType::Int, false),
        public_out_col("customers", "id", SqlType::Int, true),
        out_col(None, "total", SqlType::Int, true),
    ]);
    assert_eq!(
        schema.resolve(&ColumnRef::qualified(orders, id.clone())),
        Ok(&public_out_col("orders", "id", SqlType::Int, false))
    );
    assert_eq!(schema.resolve_unqualified(&total), Ok(&out_col(None, "total", SqlType::Int, true)));
    assert_eq!(schema.resolve_unqualified(&id), Err(IrError::AmbiguousColumn(id)));
}

#[test]
fn cross_schema_same_name_join_allows_schema_qualified_and_rejects_ambiguous_bare_ref() {
    let s1_orders = TableName::qualified("s1", "orders");
    let s2_orders = TableName::qualified("s2", "orders");
    let catalog = Catalog {
        tables: BTreeMap::from([
            (
                s1_orders.clone(),
                TableSchema {
                    columns: vec![
                        col_def("id", SqlType::Int, false),
                        col_def("only_s1", SqlType::Int, false),
                    ],
                },
            ),
            (s2_orders.clone(), TableSchema { columns: vec![col_def("id", SqlType::Int, false)] }),
        ]),
    };

    let join = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(RelationalExpression::Scan { table: s1_orders.clone(), alias: None }),
        right: Box::new(RelationalExpression::Scan { table: s2_orders.clone(), alias: None }),
        on: bin(
            BinaryOp::Eq,
            ScalarExpression::Column(ColumnRef::qualified(
                s1_orders.clone(),
                ColumnName::new("id"),
            )),
            ScalarExpression::Column(ColumnRef::qualified(
                s2_orders.clone(),
                ColumnName::new("id"),
            )),
        ),
    };
    assert!(validate_plan(&catalog, &join).is_ok());

    let project_ambiguous = RelationalExpression::Project {
        input: Box::new(join.clone()),
        items: vec![proj(col_expr(Some("orders"), "only_s1"), "only_s1")],
    };
    assert_eq!(
        validate_plan(&catalog, &project_ambiguous),
        Err(IrError::AmbiguousTable(RelationName::new("orders")))
    );

    let project_unqualified = RelationalExpression::Project {
        input: Box::new(join),
        items: vec![proj(col_expr(None, "only_s1"), "only_s1")],
    };
    assert!(validate_plan(&catalog, &project_unqualified).is_ok());
}

#[test]
fn cross_schema_alias_conflict_rejected() {
    let s1_orders = TableName::qualified("s1", "orders");
    let s2_orders = TableName::qualified("s2", "orders");
    let catalog = Catalog {
        tables: BTreeMap::from([
            (s1_orders.clone(), TableSchema { columns: vec![col_def("id", SqlType::Int, false)] }),
            (s2_orders.clone(), TableSchema { columns: vec![col_def("id", SqlType::Int, false)] }),
        ]),
    };

    let alias_conflict = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(RelationalExpression::Scan {
            table: s1_orders.clone(),
            alias: Some(RelationName::new("orders")),
        }),
        right: Box::new(RelationalExpression::Scan { table: s2_orders.clone(), alias: None }),
        on: ScalarExpression::Literal(Literal::Bool(true)),
    };
    assert_eq!(
        validate_plan(&catalog, &alias_conflict),
        Err(IrError::DuplicateTableScope(s2_orders.qualifier()))
    );
}

#[test]
fn empty_column_table_and_post_aggregate_preserve_table_scopes() {
    let s1_orders = TableName::qualified("s1", "orders");
    let s2_orders = TableName::qualified("s2", "orders");
    let catalog = Catalog {
        tables: BTreeMap::from([
            (s1_orders.clone(), TableSchema { columns: vec![col_def("id", SqlType::Int, false)] }),
            (s2_orders.clone(), TableSchema { columns: vec![] }),
        ]),
    };

    let join_with_empty = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(RelationalExpression::Scan { table: s1_orders.clone(), alias: None }),
        right: Box::new(RelationalExpression::Scan { table: s2_orders.clone(), alias: None }),
        on: ScalarExpression::Literal(Literal::Bool(true)),
    };
    let ambiguous_empty = RelationalExpression::Project {
        input: Box::new(join_with_empty),
        items: vec![proj(col_expr(Some("orders"), "id"), "id")],
    };
    assert_eq!(
        validate_plan(&catalog, &ambiguous_empty),
        Err(IrError::AmbiguousTable(RelationName::new("orders")))
    );

    let dup_empty = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(RelationalExpression::Scan { table: s2_orders.clone(), alias: None }),
        right: Box::new(RelationalExpression::Scan { table: s2_orders.clone(), alias: None }),
        on: ScalarExpression::Literal(Literal::Bool(true)),
    };
    assert_eq!(
        validate_plan(&catalog, &dup_empty),
        Err(IrError::DuplicateTableScope(s2_orders.qualifier()))
    );

    let full_catalog = Catalog {
        tables: BTreeMap::from([
            (s1_orders.clone(), TableSchema { columns: vec![col_def("id", SqlType::Int, false)] }),
            (s2_orders.clone(), TableSchema { columns: vec![col_def("id", SqlType::Int, false)] }),
        ]),
    };
    let join = RelationalExpression::Join {
        kind: JoinKind::Inner,
        left: Box::new(RelationalExpression::Scan { table: s1_orders.clone(), alias: None }),
        right: Box::new(RelationalExpression::Scan { table: s2_orders, alias: None }),
        on: ScalarExpression::Literal(Literal::Bool(true)),
    };
    let agg = RelationalExpression::Aggregate {
        input: Box::new(join),
        group_by: vec![ColumnRef::qualified(s1_orders, ColumnName::new("id"))],
        aggregates: vec![],
    };
    let post_agg_ambiguous = RelationalExpression::Project {
        input: Box::new(agg),
        items: vec![proj(col_expr(Some("orders"), "id"), "id")],
    };
    assert_eq!(
        validate_plan(&full_catalog, &post_agg_ambiguous),
        Err(IrError::AmbiguousTable(RelationName::new("orders")))
    );
}

fn temporal_catalog() -> Catalog {
    let events = TableSchema {
        columns: vec![
            col_def("day", SqlType::Date, false),
            col_def("local_at", SqlType::Timestamp, true),
            col_def("at", SqlType::TimestampTz, false),
            col_def("label", SqlType::Text, true),
        ],
    };
    Catalog { tables: BTreeMap::from([(TableName::public("events"), events)]) }
}

fn filter_events(predicate: ScalarExpression) -> RelationalExpression {
    RelationalExpression::Filter { input: Box::new(scan("events", None)), predicate }
}

fn ordering_mismatch(expected: SqlType, actual: SqlType) -> Result<OutputSchema, IrError> {
    Err(IrError::TypeMismatch { expected, actual, context: TypeContext::OrderingComparison })
}

#[test]
fn ordering_accepts_same_temporal_types_columns_literals_and_untyped_null() {
    let catalog = temporal_catalog();
    let noon = Timestamp::from_civil(
        CivilDate::new(2026, 11, 1),
        CivilTime { hour: 12, minute: 0, second: 0, microsecond: 0 },
    )
    .expect("valid timestamp");
    let first = Date::from_civil(CivilDate::new(2026, 11, 1)).expect("valid date");
    let predicates = [
        bin(BinaryOp::Lt, col_expr(None, "day"), ScalarExpression::Literal(Literal::Date(first))),
        bin(
            BinaryOp::Gte,
            col_expr(None, "local_at"),
            ScalarExpression::Literal(Literal::Timestamp(noon)),
        ),
        bin(
            BinaryOp::Gt,
            ScalarExpression::Literal(Literal::TimestampTz(noon)),
            col_expr(None, "at"),
        ),
        bin(BinaryOp::Lte, col_expr(None, "at"), col_expr(None, "at")),
        bin(BinaryOp::Lt, ScalarExpression::Literal(Literal::Null), col_expr(None, "day")),
    ];
    for predicate in predicates {
        assert!(validate_plan(&catalog, &filter_events(predicate.clone())).is_ok(), "{predicate}");
    }
}

#[test]
fn ordering_rejects_mixed_temporal_types_and_unorderable_types() {
    let catalog = temporal_catalog();
    let mixed_zone = bin(BinaryOp::Lt, col_expr(None, "local_at"), col_expr(None, "at"));
    assert_eq!(
        validate_plan(&catalog, &filter_events(mixed_zone)),
        ordering_mismatch(SqlType::Timestamp, SqlType::TimestampTz)
    );
    let date_vs_int =
        bin(BinaryOp::Gt, ScalarExpression::Literal(Literal::Int(1)), col_expr(None, "day"));
    assert_eq!(
        validate_plan(&catalog, &filter_events(date_vs_int)),
        ordering_mismatch(SqlType::Int, SqlType::Date)
    );
    let text_vs_date = bin(BinaryOp::Lt, col_expr(None, "label"), col_expr(None, "day"));
    assert_eq!(
        validate_plan(&catalog, &filter_events(text_vs_date)),
        ordering_mismatch(SqlType::Date, SqlType::Text)
    );
    let text_vs_text = bin(BinaryOp::Lt, col_expr(None, "label"), col_expr(None, "label"));
    assert_eq!(
        validate_plan(&catalog, &filter_events(text_vs_text)),
        ordering_mismatch(SqlType::Int, SqlType::Text)
    );
}

#[test]
fn temporal_equality_typing_and_predicate_and_projection_types() {
    let catalog = temporal_catalog();
    let date_eq_timestamp = bin(BinaryOp::Eq, col_expr(None, "day"), col_expr(None, "local_at"));
    assert_eq!(
        validate_plan(&catalog, &filter_events(date_eq_timestamp)),
        Err(IrError::TypeMismatch {
            expected: SqlType::Date,
            actual: SqlType::Timestamp,
            context: TypeContext::EqualityComparison,
        })
    );
    assert_eq!(
        validate_plan(&catalog, &filter_events(col_expr(None, "at"))),
        Err(IrError::PredicateNotBool { actual: SqlType::TimestampTz })
    );

    let projection = RelationalExpression::Project {
        input: Box::new(scan("events", None)),
        items: vec![
            ProjectionItem {
                expr: ScalarExpression::Literal(Literal::Date(Date::INFINITY)),
                alias: ColumnName::new("forever"),
            },
            ProjectionItem {
                expr: bin(BinaryOp::Lt, col_expr(None, "local_at"), col_expr(None, "local_at")),
                alias: ColumnName::new("earlier"),
            },
        ],
    };
    let schema = validate_plan(&catalog, &projection).expect("valid projection");
    assert_eq!(
        schema.columns,
        vec![
            out_col(None, "forever", SqlType::Date, false),
            out_col(None, "earlier", SqlType::Bool, true),
        ]
    );
}

#[test]
fn typed_null_keeps_its_type_in_projections_and_comparisons() {
    let catalog = temporal_catalog();
    let typed_null = |ty| ScalarExpression::Literal(Literal::TypedNull(ty));
    let projection = RelationalExpression::Project {
        input: Box::new(scan("events", None)),
        items: vec![
            ProjectionItem { expr: typed_null(SqlType::Date), alias: ColumnName::new("no_day") },
            ProjectionItem { expr: typed_null(SqlType::Bool), alias: ColumnName::new("no_flag") },
            ProjectionItem {
                expr: ScalarExpression::Literal(Literal::Null),
                alias: ColumnName::new("untyped"),
            },
        ],
    };
    assert_eq!(
        validate_plan(&catalog, &projection).map(|schema| schema.columns),
        Ok(vec![
            out_col(None, "no_day", SqlType::Date, true),
            out_col(None, "no_flag", SqlType::Bool, true),
            out_col(None, "untyped", SqlType::Text, true),
        ])
    );

    let same_type = bin(BinaryOp::Lt, col_expr(None, "day"), typed_null(SqlType::Date));
    assert!(validate_plan(&catalog, &filter_events(same_type)).is_ok());
    let null_bool_predicate = filter_events(typed_null(SqlType::Bool));
    assert!(validate_plan(&catalog, &null_bool_predicate).is_ok());

    let other_type = bin(BinaryOp::Lt, col_expr(None, "day"), typed_null(SqlType::Timestamp));
    assert_eq!(
        validate_plan(&catalog, &filter_events(other_type)),
        ordering_mismatch(SqlType::Date, SqlType::Timestamp)
    );
    let int_equals_text = bin(BinaryOp::Eq, col_expr(None, "label"), typed_null(SqlType::Int));
    assert_eq!(
        validate_plan(&catalog, &filter_events(int_equals_text)),
        Err(IrError::TypeMismatch {
            expected: SqlType::Text,
            actual: SqlType::Int,
            context: TypeContext::EqualityComparison,
        })
    );
    assert_eq!(
        validate_plan(&catalog, &filter_events(typed_null(SqlType::TimestampTz))),
        Err(IrError::PredicateNotBool { actual: SqlType::TimestampTz })
    );
}

#[test]
fn literal_sql_type_and_nullness_cover_every_variant() {
    let cases = [
        (Literal::Null, None, true),
        (Literal::TypedNull(SqlType::Text), Some(SqlType::Text), true),
        (Literal::Int(1), Some(SqlType::Int), false),
        (Literal::Bool(false), Some(SqlType::Bool), false),
        (Literal::Text(String::from("x")), Some(SqlType::Text), false),
        (Literal::Date(Date::INFINITY), Some(SqlType::Date), false),
        (Literal::Timestamp(Timestamp::MIN), Some(SqlType::Timestamp), false),
        (Literal::TimestampTz(Timestamp::MAX), Some(SqlType::TimestampTz), false),
        (Literal::Numeric(Numeric::NaN), Some(SqlType::Numeric), false),
    ];
    for (literal, ty, is_null) in cases {
        assert_eq!(literal.sql_type(), ty, "{literal}");
        assert_eq!(literal.is_null(), is_null, "{literal}");
    }
}

fn numeric_catalog() -> Catalog {
    let mut tables = BTreeMap::new();
    tables.insert(
        TableName::public("ledger"),
        TableSchema {
            columns: vec![
                col_def("id", SqlType::Int, false),
                ColumnDef {
                    name: ColumnName::new("amount"),
                    ty: SqlType::Numeric,
                    nullable: false,
                    numeric_typmod: NumericTypmod::new(10, 2).ok(),
                },
                col_def("fee", SqlType::Numeric, true),
                col_def("note", SqlType::Text, true),
            ],
        },
    );
    tables.insert(
        TableName::public("ref_ledger"),
        TableSchema {
            columns: vec![ColumnDef {
                name: ColumnName::new("amount"),
                ty: SqlType::Numeric,
                nullable: false,
                numeric_typmod: NumericTypmod::new(12, 4).ok(),
            }],
        },
    );
    Catalog { tables }
}

#[test]
fn numeric_catalog_typmod_validation() {
    let catalog = numeric_catalog();
    assert!(validate_catalog(&catalog).is_ok());

    let typmod_10_2 = NumericTypmod::new(10, 2).expect("valid typmod");
    let bad_catalog = Catalog {
        tables: BTreeMap::from([(
            TableName::public("bad"),
            TableSchema {
                columns: vec![ColumnDef {
                    name: ColumnName::new("id"),
                    ty: SqlType::Int,
                    nullable: false,
                    numeric_typmod: Some(typmod_10_2),
                }],
            },
        )]),
    };
    assert_eq!(
        validate_catalog(&bad_catalog),
        Err(IrError::TypmodOnNonNumericColumn { column: ColumnName::new("id"), ty: SqlType::Int })
    );
}

#[test]
fn numeric_promotion_in_arithmetic_negation_and_comparisons() {
    let catalog = numeric_catalog();
    let num_lit = ScalarExpression::Literal(Literal::Numeric(Numeric::Finite(
        Decimal::from_plain_str("1.5").expect("valid"),
    )));
    let projection = RelationalExpression::Project {
        input: Box::new(scan("ledger", None)),
        items: vec![
            ProjectionItem {
                expr: bin(BinaryOp::Add, col_expr(None, "id"), col_expr(None, "amount")),
                alias: ColumnName::new("int_plus_num"),
            },
            ProjectionItem {
                expr: bin(BinaryOp::Sub, ScalarExpression::Literal(Literal::Null), num_lit.clone()),
                alias: ColumnName::new("null_minus_num"),
            },
            ProjectionItem {
                expr: ScalarExpression::Unary {
                    op: UnaryOp::Neg,
                    expr: Box::new(col_expr(None, "amount")),
                },
                alias: ColumnName::new("neg_amount"),
            },
            ProjectionItem {
                expr: bin(BinaryOp::Lt, col_expr(None, "id"), col_expr(None, "amount")),
                alias: ColumnName::new("int_lt_num"),
            },
            ProjectionItem {
                expr: bin(BinaryOp::Eq, col_expr(None, "amount"), col_expr(None, "id")),
                alias: ColumnName::new("num_eq_int"),
            },
        ],
    };
    assert_eq!(
        validate_plan(&catalog, &projection).map(|schema| schema.columns),
        Ok(vec![
            out_col(None, "int_plus_num", SqlType::Numeric, false),
            out_col(None, "null_minus_num", SqlType::Numeric, true),
            out_col(None, "neg_amount", SqlType::Numeric, false),
            out_col(None, "int_lt_num", SqlType::Bool, false),
            out_col(None, "num_eq_int", SqlType::Bool, false),
        ])
    );
}

#[test]
fn numeric_rejects_mismatched_arithmetic_and_non_bool_predicate() {
    let catalog = numeric_catalog();
    let num_lit = ScalarExpression::Literal(Literal::Numeric(Numeric::Finite(
        Decimal::from_plain_str("1.5").expect("valid"),
    )));
    let bad_arith = RelationalExpression::Project {
        input: Box::new(scan("ledger", None)),
        items: vec![ProjectionItem {
            expr: bin(BinaryOp::Add, col_expr(None, "amount"), col_expr(None, "note")),
            alias: ColumnName::new("bad"),
        }],
    };
    assert_eq!(
        validate_plan(&catalog, &bad_arith),
        Err(IrError::TypeMismatch {
            expected: SqlType::Numeric,
            actual: SqlType::Text,
            context: TypeContext::ArithmeticOperand,
        })
    );
    let bad_pred =
        RelationalExpression::Filter { input: Box::new(scan("ledger", None)), predicate: num_lit };
    assert_eq!(
        validate_plan(&catalog, &bad_pred),
        Err(IrError::PredicateNotBool { actual: SqlType::Numeric })
    );
}

#[test]
fn numeric_sum_validation() {
    let catalog = numeric_catalog();
    let sum_plan = RelationalExpression::Aggregate {
        input: Box::new(scan("ledger", None)),
        group_by: vec![],
        aggregates: vec![AggregateExpression {
            op: AggOp::of(AggFunc::Sum, ColumnRef::unqualified(ColumnName::new("amount"))),
            alias: ColumnName::new("total"),
        }],
    };
    let sum_output = validate_plan(&catalog, &sum_plan).expect("valid numeric sum");
    assert_eq!(sum_output.columns, vec![out_col(None, "total", SqlType::Numeric, true)]);
}

#[test]
fn opaque_allows_equality_and_rejects_ordering_arithmetic_text_and_typmod() {
    let catalog = Catalog {
        tables: BTreeMap::from([(
            TableName::public("items"),
            TableSchema {
                columns: vec![
                    col_def("id", SqlType::Opaque, false),
                    col_def("other_id", SqlType::Opaque, true),
                    col_def("label", SqlType::Text, true),
                ],
            },
        )]),
    };
    assert!(validate_catalog(&catalog).is_ok());

    let eq_filter = RelationalExpression::Filter {
        input: Box::new(scan("items", None)),
        predicate: bin(BinaryOp::Eq, col_expr(None, "id"), col_expr(None, "other_id")),
    };
    assert!(validate_plan(&catalog, &eq_filter).is_ok());

    let text_eq = RelationalExpression::Filter {
        input: Box::new(scan("items", None)),
        predicate: bin(BinaryOp::Eq, col_expr(None, "id"), col_expr(None, "label")),
    };
    assert_eq!(
        validate_plan(&catalog, &text_eq),
        Err(IrError::TypeMismatch {
            expected: SqlType::Opaque,
            actual: SqlType::Text,
            context: TypeContext::EqualityComparison,
        })
    );

    let ordering = RelationalExpression::Filter {
        input: Box::new(scan("items", None)),
        predicate: bin(BinaryOp::Lt, col_expr(None, "id"), col_expr(None, "other_id")),
    };
    assert_eq!(
        validate_plan(&catalog, &ordering),
        Err(IrError::TypeMismatch {
            expected: SqlType::Int,
            actual: SqlType::Opaque,
            context: TypeContext::OrderingComparison,
        })
    );

    let sum_plan = RelationalExpression::Aggregate {
        input: Box::new(scan("items", None)),
        group_by: vec![],
        aggregates: vec![AggregateExpression {
            op: AggOp::of(AggFunc::Sum, ColumnRef::unqualified(ColumnName::new("id"))),
            alias: ColumnName::new("total"),
        }],
    };
    assert_rejected(
        &catalog,
        &sum_plan,
        "type mismatch in SUM argument: expected INT, found OPAQUE",
    );
}

#[test]
fn text_order_requires_two_text_operands_or_nulls() {
    let catalog = temporal_catalog();
    let label = || col_expr(None, "label");
    let comparison =
        |l, r| validate_plan(&catalog, &filter_events(bin(BinaryOp::TextBefore, l, r)));
    assert!(comparison(label(), label()).is_ok());
    assert!(comparison(ScalarExpression::Literal(Literal::Null), label()).is_ok());
    assert_eq!(
        comparison(label(), col_expr(None, "day")),
        ordering_mismatch(SqlType::Text, SqlType::Date)
    );
    assert_eq!(
        comparison(ScalarExpression::Literal(Literal::Int(0)), label()),
        ordering_mismatch(SqlType::Text, SqlType::Int)
    );
}

#[test]
fn text_patterns_validate_their_operands_before_symbolic_matching() {
    let catalog = temporal_catalog();
    let label = || col_expr(None, "label");
    let text = |s: &str| ScalarExpression::Literal(Literal::Text(s.to_owned()));
    let validate = |op, l, r| validate_plan(&catalog, &filter_events(bin(op, l, r)));
    for op in [BinaryOp::Like, BinaryOp::ILike] {
        assert!(validate(op, label(), text("%")).is_ok());
        assert_eq!(validate(op, label(), label()), Err(IrError::InvalidTextPattern));
        assert_eq!(validate(op, label(), text("\\")), Err(IrError::InvalidTextPattern));
        assert_eq!(
            validate(op, col_expr(None, "day"), text("a")),
            Err(IrError::TypeMismatch {
                expected: SqlType::Text,
                actual: SqlType::Date,
                context: TypeContext::TextPattern
            })
        );
    }
    assert_eq!(validate(BinaryOp::ILike, label(), text("é")), Err(IrError::InvalidTextPattern));
}

#[test]
fn semijoin_checks_both_inputs_and_returns_only_the_left_schema() {
    let catalog = sample_catalog();
    let left = scan("orders", None);
    let right = scan("customers", None);
    for kind in [JoinKind::Semi, JoinKind::Anti] {
        let join = |on| RelationalExpression::Join {
            kind,
            left: Box::new(left.clone()),
            right: Box::new(right.clone()),
            on,
        };
        let eq = |column| {
            bin(
                BinaryOp::Eq,
                col_expr(Some("orders"), "customer_id"),
                col_expr(Some("customers"), column),
            )
        };
        assert_eq!(validate_plan(&catalog, &join(eq("id"))), validate_plan(&catalog, &left));
        assert!(matches!(
            validate_plan(&catalog, &join(eq("missing"))),
            Err(IrError::UnknownColumn(_))
        ));
    }
}

#[test]
fn average_requires_integer_or_known_numeric_scale_and_returns_nullable_numeric() {
    let catalog = numeric_catalog();
    let average = |name: &str| RelationalExpression::Aggregate {
        input: Box::new(scan("ledger", None)),
        group_by: vec![],
        aggregates: vec![AggregateExpression {
            op: AggOp::of(AggFunc::Avg, col_ref(None, name)),
            alias: ColumnName::new("mean"),
        }],
    };
    for name in ["id", "amount"] {
        let schema = validate_plan(&catalog, &average(name)).unwrap();
        assert_eq!(schema.columns, [out_col(None, "mean", SqlType::Numeric, true)]);
    }
    assert_rejected(
        &catalog,
        &average("fee"),
        "AVG requires a known numeric scale for column `fee`",
    );
    assert_rejected(
        &catalog,
        &average("note"),
        "type mismatch in AVG argument: expected INT, found TEXT",
    );
}

#[test]
fn extrema_preserve_the_column_type_and_known_scale_but_allow_null() {
    for func in [AggFunc::Min, AggFunc::Max] {
        let select = |table, column| RelationalExpression::Aggregate {
            input: Box::new(scan(table, None)),
            group_by: vec![],
            aggregates: vec![AggregateExpression {
                op: AggOp::of(func, col_ref(None, column)),
                alias: ColumnName::new("extreme"),
            }],
        };
        let catalog = numeric_catalog();
        for (column, ty) in
            [("id", SqlType::Int), ("amount", SqlType::Numeric), ("note", SqlType::Text)]
        {
            let mut expected = out_col(None, "extreme", ty, true);
            if column == "amount" {
                expected.numeric_typmod = NumericTypmod::new(10, 2).ok();
            }
            let output = validate_plan(&catalog, &select("ledger", column)).unwrap();
            assert_eq!(output.columns, [expected]);
        }
        assert_rejected(
            &sample_catalog(),
            &select("orders", "active"),
            "MIN and MAX do not support BOOL arguments",
        );
    }
}
