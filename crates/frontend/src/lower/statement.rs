use sqlparser::ast::Spanned;
use sqlws_ir::ZeroDivisorSite;
use sqlws_laws::UnreadableColumn;

use super::division::{UnknownQuotient, unknown_value};
use super::integer::Projection;
use super::output::ProjectionMode;
use super::parameters::Parameters;
use super::parse::{ParsedQuery, parse_query};
use super::{LoweredQuery, Lowerer, Result, unsupported_at};
use crate::dialects::Extension;
use crate::schema::SchemaSpec;

/// A query with the divisions it evaluates and the columns whose value its plan omits.
#[derive(Clone, Debug)]
pub(crate) struct LoweredStatement {
    pub(crate) query: LoweredQuery,
    pub(crate) divisions: Vec<ZeroDivisorSite>,
    pub(crate) unreadable: Vec<UnreadableColumn>,
}

impl LoweredStatement {
    /// The query if its plan holds every output value.
    pub(super) fn complete(self) -> Result<LoweredQuery> {
        self.require_values()?;
        Ok(self.query)
    }

    pub(crate) fn require_values(&self) -> Result<()> {
        let Some(UnreadableColumn { expression, reason, .. }) = self.unreadable.first() else {
            return Ok(());
        };
        Err(unsupported_at(unknown_value(expression, reason), None))
    }
}

pub(crate) fn lower_sql(
    sql: &str,
    schema: &SchemaSpec,
    parameters: &Parameters,
) -> Result<LoweredStatement> {
    let query = parse_query(sql, schema.dialect())?;
    Lowerer::for_rows(sql, schema, parameters).lower_statement(&query, ProjectionMode::Values)
}

pub(crate) fn lower_checked_sql(
    sql: &str,
    schema: &SchemaSpec,
    parameters: &Parameters,
) -> Result<LoweredStatement> {
    let query = parse_query(sql, schema.dialect())?;
    Lowerer::from_schema(sql, schema, parameters).lower_statement(&query, ProjectionMode::Values)
}

/// Lowers a query for a check of its divisions, which some dialects do not have.
pub(crate) fn lower_divisions(
    sql: &str,
    schema: &SchemaSpec,
    parameters: &Parameters,
) -> Result<LoweredStatement> {
    let query = parse_query(sql, schema.dialect())?;
    let lowerer = Lowerer::from_schema(sql, schema, parameters);
    if query.divisions > 0 {
        lowerer.require(Extension::DivisionChecks, "division checks", query.query.span())?;
    }
    lowerer.lower_statement(&query, ProjectionMode::Values)
}

impl Lowerer<'_> {
    pub(super) fn lower_statement(
        &self,
        parsed: &ParsedQuery,
        mode: ProjectionMode,
    ) -> Result<LoweredStatement> {
        let ParsedQuery { query, divisions } = parsed;
        let projection = self.lower_projection(query, mode)?;
        if self.inspected_divisions() != *divisions {
            return Err(self.unsupported("division in an unsupported position", query.span()));
        }
        let unreadable = projection.unreadable();
        let divisions = self.take_sites();
        Ok(LoweredStatement { query: projection.exposed(), divisions, unreadable })
    }
}

impl Projection {
    fn unreadable(&self) -> Vec<UnreadableColumn> {
        let columns = self.query.output_schema.columns.iter().zip(&self.types).zip(&self.labels);
        columns
            .filter_map(|((column, ty), name)| {
                let UnknownQuotient { expression, reason } = ty.source.unknown()?.as_ref();
                Some(UnreadableColumn {
                    column: column.name.clone(),
                    name: name.clone(),
                    expression: expression.clone(),
                    reason: reason.to_string(),
                })
            })
            .collect()
    }
}
