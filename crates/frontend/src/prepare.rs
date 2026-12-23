use std::collections::BTreeMap;
use std::io;

use sqlws_ir::{Claim, OutputSchema, RelationalExpression, VerificationBound, VerificationSpec};
use sqlws_laws::{Call, Form, QueryInput, Relation, Site, UnreadableColumn, bind, query_input};

use crate::directives::{QueryDirectives, SpannedLaw};
use crate::error::{FrontendError, law_error};
use crate::host::SessionHost;
use crate::lower::{
    LoweredQuery, LoweredStatement, Parameters, ResolvedParameter, describe_sql, lower_checked_sql,
    lower_divisions, lower_sql,
};
use crate::schema::SchemaSpec;
use crate::span::TextSpan;

mod cutoff;
mod scope;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreparedQuery {
    pub plan: RelationalExpression,
    pub output_schema: OutputSchema,
    /// The output columns without a value in `plan`.
    pub unreadable: Vec<UnreadableColumn>,
    pub spec: VerificationSpec,
}

impl PreparedQuery {
    #[must_use]
    pub fn into_scoped_specs(self) -> (RelationalExpression, Vec<VerificationSpec>) {
        let specs = scope::split_laws(&self.plan, self.spec);
        (self.plan, specs)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DeclaredLaw<'a> {
    pub(crate) call: &'a Call,
    pub(crate) span: Option<TextSpan>,
}

/// Parses query directives and SQL, resolves verification bounds, binds each declared law at the
/// query through the law registry, and returns a ready-to-verify [`PreparedQuery`].
///
/// # Errors
/// Returns [`FrontendError`] if directives are invalid or declare no laws, SQL parsing or lowering
/// fails, or a declared law does not bind at the query.
pub fn prepare_query(
    sql: &str,
    schema: &SchemaSpec,
    cli_bound_override: Option<VerificationBound>,
) -> Result<PreparedQuery, FrontendError> {
    prepare_query_with_loader(sql, schema, cli_bound_override, without_references)
}

/// Prepares a query with an explicit loader for its named reference statements.
///
/// # Errors
/// Returns a frontend error for invalid queries, directives, or references.
pub fn prepare_query_with_loader(
    sql: &str,
    schema: &SchemaSpec,
    cli_bound_override: Option<VerificationBound>,
    load: impl FnMut(&str) -> io::Result<String>,
) -> Result<PreparedQuery, FrontendError> {
    let QueryDirectives { bound_override, laws } = schema.parse_sql_directives(sql)?;
    let laws: Vec<DeclaredLaw<'_>> = laws
        .iter()
        .map(|SpannedLaw { call, span }| DeclaredLaw { call, span: Some(*span) })
        .collect();
    let bound = cli_bound_override.or_else(|| bound_override.map(|(bound, _)| bound));
    LawInputs::lower(sql, schema, laws, Parameters::default())?.bind(bound, load)
}

pub(crate) fn without_references(_path: &str) -> io::Result<String> {
    Err(io::Error::other("no reference loader was supplied"))
}

#[derive(Debug)]
pub(crate) struct LawInputs<'a> {
    schema: &'a SchemaSpec,
    laws: Vec<DeclaredLaw<'a>>,
    cutoff_laws: Vec<DeclaredLaw<'a>>,
    statement: LoweredStatement,
    parameters: Vec<ResolvedParameter>,
    text: TextSpan,
}

impl<'a> LawInputs<'a> {
    pub(crate) fn lower(
        sql: &str,
        schema: &'a SchemaSpec,
        laws: Vec<DeclaredLaw<'a>>,
        parameters: Parameters,
    ) -> Result<Self, FrontendError> {
        if laws.is_empty() {
            return Err(FrontendError::NoLawsDeclared);
        }
        let mut needs = Vec::with_capacity(laws.len());
        let mut cutoff_laws = Vec::new();
        for &law in &laws {
            let need = query_input(law.call.law()).map_err(|error| law_error(error, law.span))?;
            if need == QueryInput::CutoffRows {
                cutoff_laws.push(law);
            }
            needs.push(need);
        }
        let lower = |parameters: &Parameters| lower_inputs(sql, schema, &needs, parameters);
        let (statement, parameters) = parameters.resolve(sql, schema, lower)?;
        let text = TextSpan { offset: 0, len: sql.len() };
        Ok(Self { schema, laws, cutoff_laws, statement, parameters, text })
    }

    pub(crate) fn parameters(&self) -> &[ResolvedParameter] {
        &self.parameters
    }

    pub(crate) const fn output_schema(&self) -> &OutputSchema {
        &self.statement.query.output_schema
    }

    pub(crate) fn bind(
        self,
        bound: Option<VerificationBound>,
        load: impl FnMut(&str) -> io::Result<String>,
    ) -> Result<PreparedQuery, FrontendError> {
        let Self { schema, laws, cutoff_laws, statement, text, .. } = self;
        let max_bound = bound.unwrap_or_else(|| schema.default_max_bound());
        let references = load_references(&laws, schema, text, load)?;
        let laws = bind_laws(&laws, &statement, schema, &references)?;
        cutoff::check(&cutoff_laws, &statement.query.plan, &references, max_bound, text)?;
        let LoweredStatement { query, unreadable, .. } = statement;
        let LoweredQuery { plan, output_schema } = query;
        let (catalog, axioms) = scope::inputs(&plan, &laws, schema.catalog(), schema.axioms());
        let spec = VerificationSpec { catalog, axioms, laws, max_bound };
        Ok(PreparedQuery { plan, output_schema, unreadable, spec })
    }
}

fn lower_inputs(
    sql: &str,
    schema: &SchemaSpec,
    needs: &[QueryInput],
    parameters: &Parameters,
) -> Result<LoweredStatement, FrontendError> {
    use QueryInput::{CheckedRows, CutoffRows, Rows, ZeroDivisors};
    if needs.contains(&ZeroDivisors) {
        lower_divisions(sql, schema, parameters)
    } else if needs.contains(&CheckedRows) || needs.contains(&CutoffRows) {
        lower_checked_sql(sql, schema, parameters)
    } else if needs.contains(&Rows) {
        lower_sql(sql, schema, parameters)
    } else {
        describe_sql(sql, schema, parameters)
    }
}

fn load_references(
    laws: &[DeclaredLaw<'_>],
    schema: &SchemaSpec,
    text: TextSpan,
    mut load: impl FnMut(&str) -> io::Result<String>,
) -> Result<BTreeMap<String, LoweredStatement>, FrontendError> {
    let mut references = BTreeMap::new();
    for DeclaredLaw { call, span } in laws {
        for path in call.references() {
            if references.contains_key(path) {
                continue;
            }
            let invalid = |reason| FrontendError::ReferenceQuery {
                path: path.to_owned(),
                reason,
                span: span.unwrap_or(text),
            };
            let sql = load(path).map_err(|error| invalid(error.to_string()))?;
            let query = lower_checked_sql(&sql, schema, &Parameters::default())
                .and_then(|query| query.require_values().map(|()| query))
                .map_err(|error| invalid(error.to_string()))?;
            references.insert(path.to_owned(), query);
        }
    }
    Ok(references)
}

fn bind_laws(
    laws: &[DeclaredLaw<'_>],
    statement: &LoweredStatement,
    schema: &SchemaSpec,
    references: &BTreeMap<String, LoweredStatement>,
) -> Result<Vec<Claim>, FrontendError> {
    let catalog = schema.catalog();
    let subject = Relation::from_plan(catalog, statement.query.plan.clone())
        .map_err(|source| FrontendError::Ir { source, span: None })?;
    let host = SessionHost {
        catalog,
        statement: Some(statement),
        session: schema.session(),
        references: Some(references),
    };
    let site = Site { subject: &subject, host: &host, form: Form::Law };
    let mut claims = Vec::with_capacity(laws.len());
    for DeclaredLaw { call, span } in laws {
        let normalized = crate::axioms::normalize_call(call, schema.dialect());
        claims.extend(bind(&normalized, &site).map_err(|error| law_error(error, *span))?);
    }
    Ok(claims)
}

#[cfg(test)]
mod tests {
    use sqlws_ir::LawName;
    use sqlws_laws::QueryInput::{CheckedRows, CutoffRows, Descriptor, Rows, ZeroDivisors};
    use sqlws_laws::Value;

    use super::*;
    use crate::parse_schema_toml;

    fn schema() -> SchemaSpec {
        parse_schema_toml(
            r#"
            [[tables]]
            name = "t"
            columns = [
                { name = "n", type = "int", nullable = false },
                { name = "x", type = "opaque", nullable = true },
            ]
        "#,
        )
        .unwrap()
    }

    #[test]
    fn combined_requests_keep_all_value_checks_in_either_order() {
        let schema = schema();
        let parameters = Parameters::default();
        let cast = "SELECT n::text AS s FROM t";
        assert!(lower_inputs(cast, &schema, &[Descriptor], &parameters).is_ok());
        for pair in [[Rows, Descriptor], [Descriptor, Rows], [Descriptor, CheckedRows]] {
            assert!(lower_inputs(cast, &schema, &pair, &parameters).is_err());
        }
        let opaque = "SELECT x IS NULL AS b FROM t";
        assert!(lower_inputs(opaque, &schema, &[Rows], &parameters).is_ok());
        for pair in
            [[Rows, CheckedRows], [CheckedRows, Rows], [Rows, CutoffRows], [Rows, ZeroDivisors]]
        {
            let error = lower_inputs(opaque, &schema, &pair, &parameters).unwrap_err();
            assert!(error.to_string().contains("opaque_nulls"));
        }
    }

    #[test]
    fn a_division_keeps_the_query_columns_beside_its_operands_for_every_law() {
        let schema = schema();
        let parameters = Parameters::default();
        let pairs = [Descriptor, Rows, CheckedRows, CutoffRows]
            .into_iter()
            .flat_map(|input| [[input, ZeroDivisors], [ZeroDivisors, input], [input, input]]);
        for pair in pairs {
            for (sql, width, divisions) in [
                ("SELECT n FROM t", 1, 0),
                ("SELECT n / 0 AS q FROM t", 1, 1),
                ("SELECT DISTINCT n, n / 0 AS q FROM t", 2, 1),
            ] {
                let lowered = lower_inputs(sql, &schema, &pair, &parameters).unwrap();
                assert_eq!(lowered.query.output_schema.columns.len(), width, "{pair:?} {sql}");
                assert_eq!(lowered.divisions.len(), divisions, "{pair:?} {sql}");
                assert!(lowered.unreadable.is_empty(), "{pair:?} {sql}");
            }
        }
    }

    #[test]
    fn reference_values_load_once_across_fields_and_directives() {
        let call = Call::new(LawName::new("compare"))
            .with("old", Value::Reference("a.sql".to_owned()))
            .with("new", Value::Reference("b.sql".to_owned()))
            .with("ignored", Value::Keyword("c.sql"));
        let law = DeclaredLaw { call: &call, span: None };
        let statement = TextSpan { offset: 0, len: 5 };
        let mut loaded = Vec::new();
        let plans = load_references(&[law, law], &schema(), statement, |path| {
            loaded.push(path.to_owned());
            Ok("SELECT n FROM t".to_owned())
        })
        .unwrap();
        loaded.sort();
        assert_eq!(loaded, ["a.sql", "b.sql"]);
        assert_eq!(plans.len(), 2);
    }
}
