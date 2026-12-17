#![cfg(test)]

use std::num::NonZeroUsize;

use sqlws_ir::{
    Catalog, ColumnName, IrError, OutputSchema, Parameter, ProjectionItem, RelationalExpression,
    ScalarExpression, SqlType, TableName, TableSchema, collect_parameters, expression_type,
    validate_plan,
};

fn input(ty: SqlType, nullable: bool) -> ScalarExpression {
    ScalarExpression::Parameter(Parameter { position: NonZeroUsize::MIN, ty, nullable })
}

fn project(expr: ScalarExpression) -> RelationalExpression {
    let scan = RelationalExpression::Scan { table: TableName::public("events"), alias: None };
    RelationalExpression::Project {
        input: Box::new(scan),
        items: vec![ProjectionItem { expr, alias: ColumnName::new("key") }],
    }
}

#[test]
fn a_parameter_is_a_typed_leaf_and_survives_column_remapping() {
    let expr = input(SqlType::Int, false);
    assert_eq!(expr.to_string(), "$1");
    assert_eq!(expr.nodes(), [&expr]);
    assert!(expr.columns().is_empty());
    let mapped = expr.try_map_columns(&mut |_| Err("no columns expected"));
    assert_eq!(mapped, Ok(expr.clone()));
    let tables = [(TableName::public("events"), TableSchema { columns: vec![] })].into();
    let catalog = Catalog { tables };
    let output = validate_plan(&catalog, &project(expr)).unwrap();
    assert_eq!(output.columns[0].ty.sql, SqlType::Int);
    assert!(!output.columns[0].nullable);
}

#[test]
fn declarations_must_agree_across_all_plans_in_a_check() {
    let plan = project(input(SqlType::Text, true));
    assert_eq!(collect_parameters([&plan, &plan]).unwrap().len(), 1);
    for other in [input(SqlType::Int, true), input(SqlType::Text, false)] {
        let conflict = collect_parameters([&plan, &project(other)]);
        assert_eq!(conflict, Err(IrError::ConflictingParameter(NonZeroUsize::MIN)));
    }
    let opaque = expression_type(&OutputSchema::default(), &input(SqlType::Opaque, true));
    assert_eq!(opaque, Err(IrError::OpaqueParameter(NonZeroUsize::MIN)));
}
