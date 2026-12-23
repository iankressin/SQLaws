use sqlparser::ast::{Expr, InTarget, Spanned};
use sqlws_ir::{OutputSchema, ScalarExpression, TableName, validate_predicate};

use super::functions::calls_aggregate;
use super::parameters::Parameters;
use super::parse::parse_condition;
use super::scalar::nodes;
use super::scope::{FromScope, ScopeOrigin, TableScope};
use super::{Lowerer, Result};
use crate::schema::SchemaSpec;

/// Lowers a condition on one row of `table` as the WHERE clause of a query that reads only `table`.
pub(crate) fn lower_condition(
    sql: &str,
    schema: &SchemaSpec,
    table: &TableName,
    columns: &OutputSchema,
) -> Result<ScalarExpression> {
    let condition = parse_condition(sql, schema.dialect())?;
    let parameters = Parameters::default();
    let lowerer = Lowerer::from_schema(sql, schema, &parameters);
    lowerer.reject_other_rows(&condition)?;
    let origin = ScopeOrigin::Table { hidden: schema.dialect().hidden_columns(), written_parts: 1 };
    let from = FromScope::from_table(TableScope::from_schema(table.qualifier(), columns, origin));
    let predicate = lowerer.lower_local_expr(&condition, columns, &from, None)?;
    validate_predicate(columns, &predicate)
        .map_err(|source| lowerer.ir_error(source, condition.span()))?;
    Ok(predicate)
}

impl Lowerer<'_> {
    fn reject_other_rows(&self, condition: &Expr) -> Result<()> {
        for node in nodes(condition) {
            if matches!(
                node,
                Expr::Subquery(_)
                    | Expr::Exists { .. }
                    | Expr::In { target: InTarget::Subquery(_), .. }
            ) {
                return Err(self.unsupported("subquery in a condition on one row", node.span()));
            }
            if let Expr::Function(func) = node
                && func.over.is_none()
                && calls_aggregate(func)
            {
                let construct = format!("aggregate `{}` in a condition on one row", func.name);
                return Err(self.unsupported(construct, node.span()));
            }
        }
        Ok(())
    }
}
