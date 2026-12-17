use std::collections::BTreeMap;
use std::io;

use sqlws_ir::{
    Claim, OutputSchema, RelationalExpression, VerificationBound, VerificationSpec, ZeroDivisorSite,
};
use sqlws_laws::{Form, QueryInput, Relation, Site, bind, query_input};

use crate::directives::{SpannedLaw, parse_sql_directives};
use crate::error::{FrontendError, law_error};
use crate::host::SessionHost;
use crate::lower::{
    LoweredQuery, ProjectionUse, describe_sql, lower_checked_sql, lower_zero_divisors,
    parse_and_lower_sql,
};
use crate::schema::SchemaSpec;

mod scope;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreparedQuery {
    pub plan: RelationalExpression,
    pub output_schema: OutputSchema,
    pub spec: VerificationSpec,
}

impl PreparedQuery {
    #[must_use]
    pub fn into_scoped_specs(self) -> (RelationalExpression, Vec<VerificationSpec>) {
        let specs = scope::split_laws(&self.plan, self.spec);
        (self.plan, specs)
    }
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
    prepare_query_with_loader(sql, schema, cli_bound_override, |_| {
        Err(io::Error::other("no reference loader was supplied"))
    })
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
    let directives = parse_sql_directives(sql)?;
    if directives.laws.is_empty() {
        return Err(FrontendError::NoLawsDeclared);
    }
    let max_bound = cli_bound_override
        .or_else(|| directives.bound_override.map(|(bound, _)| bound))
        .unwrap_or_else(|| schema.default_max_bound());
    let needs = directives
        .laws
        .iter()
        .map(|law| query_input(law.call.law()).map_err(|error| law_error(error, Some(law.span))))
        .collect::<Result<Vec<_>, _>>()?;
    let (query, zero_divisors) = lower_inputs(sql, schema, &needs)?;
    let references = load_references(&directives.laws, schema, load)?;
    let laws = bind_laws(&directives.laws, &query, schema, &references, zero_divisors.as_deref())?;
    let LoweredQuery { plan, output_schema } = query;
    let (catalog, axioms) = scope::inputs(&plan, &laws, schema.catalog(), schema.axioms());
    let spec = VerificationSpec { catalog, axioms, laws, max_bound };
    Ok(PreparedQuery { plan, output_schema, spec })
}

fn lower_inputs(
    sql: &str,
    schema: &SchemaSpec,
    needs: &[QueryInput],
) -> Result<(LoweredQuery, Option<Vec<ZeroDivisorSite>>), FrontendError> {
    use QueryInput::{CheckedRows, Descriptor, Rows, ZeroDivisors};
    let mut projection = ProjectionUse::Operands;
    for need in needs {
        match need {
            Rows | CheckedRows | Descriptor => projection = ProjectionUse::Original,
            ZeroDivisors => {}
        }
    }
    if needs.contains(&ZeroDivisors) {
        let (query, sites) = lower_zero_divisors(sql, schema, projection)?;
        return Ok((query, Some(sites)));
    }
    let query = if needs.contains(&CheckedRows) {
        lower_checked_sql(sql, schema)?
    } else if needs.contains(&Rows) {
        parse_and_lower_sql(sql, schema.catalog(), schema.session())?
    } else {
        describe_sql(sql, schema.catalog(), schema.session())?
    };
    Ok((query, None))
}

fn load_references(
    laws: &[SpannedLaw],
    schema: &SchemaSpec,
    mut load: impl FnMut(&str) -> io::Result<String>,
) -> Result<BTreeMap<String, RelationalExpression>, FrontendError> {
    let mut references = BTreeMap::new();
    for SpannedLaw { call, span } in laws {
        for path in call.references() {
            if references.contains_key(path) {
                continue;
            }
            let invalid = |reason| FrontendError::ReferenceQuery {
                path: path.to_owned(),
                reason,
                span: *span,
            };
            let sql = load(path).map_err(|error| invalid(error.to_string()))?;
            let query =
                lower_checked_sql(&sql, schema).map_err(|error| invalid(error.to_string()))?;
            references.insert(path.to_owned(), query.plan);
        }
    }
    Ok(references)
}

fn bind_laws(
    laws: &[SpannedLaw],
    query: &LoweredQuery,
    schema: &SchemaSpec,
    references: &BTreeMap<String, RelationalExpression>,
    zero_divisors: Option<&[ZeroDivisorSite]>,
) -> Result<Vec<Claim>, FrontendError> {
    let catalog = schema.catalog();
    let subject = Relation::from_plan(catalog, query.plan.clone())
        .map_err(|source| FrontendError::Ir { source, span: None })?;
    let host = SessionHost {
        catalog,
        zero_divisors,
        session: schema.session(),
        output: Some(&query.output_schema),
        references: Some(references),
    };
    let site = Site { subject: &subject, host: &host, form: Form::Law };
    let mut claims = Vec::with_capacity(laws.len());
    for SpannedLaw { call, span } in laws {
        claims.extend(bind(call, &site).map_err(|error| law_error(error, Some(*span)))?);
    }
    Ok(claims)
}

#[cfg(test)]
mod tests {
    use sqlws_ir::LawName;
    use sqlws_laws::QueryInput::{CheckedRows, Descriptor, Rows, ZeroDivisors};
    use sqlws_laws::{Call, Value};

    use super::*;
    use crate::{TextSpan, parse_schema_toml};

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
        let cast = "SELECT n::text AS s FROM t";
        assert!(lower_inputs(cast, &schema, &[Descriptor]).is_ok());
        for pair in [[Rows, Descriptor], [Descriptor, Rows], [Descriptor, CheckedRows]] {
            assert!(lower_inputs(cast, &schema, &pair).is_err());
        }
        let opaque = "SELECT x IS NULL AS b FROM t";
        assert!(lower_inputs(opaque, &schema, &[Rows]).is_ok());
        for pair in [[Rows, CheckedRows], [CheckedRows, Rows], [Rows, ZeroDivisors]] {
            let error = lower_inputs(opaque, &schema, &pair).unwrap_err();
            assert!(error.to_string().contains("opaque_nulls"));
        }
    }

    #[test]
    fn operands_cannot_replace_the_original_projection() {
        let schema = schema();
        let pairs = [Descriptor, Rows, CheckedRows]
            .into_iter()
            .flat_map(|input| [[input, ZeroDivisors], [ZeroDivisors, input]]);
        for pair in pairs {
            for sql in ["SELECT n / 0 AS q FROM t", "SELECT DISTINCT n / 0 AS q FROM t"] {
                let error = lower_inputs(sql, &schema, &pair).unwrap_err();
                assert!(error.to_string().contains("division with other laws"));
            }
            let (_, operands) = lower_inputs("SELECT n FROM t", &schema, &pair).unwrap();
            assert_eq!(operands, Some(Vec::new()));
        }
    }

    #[test]
    fn reference_values_load_once_across_fields_and_directives() {
        let call = Call::new(LawName::new("compare"))
            .with("old", Value::Reference("a.sql".to_owned()))
            .with("new", Value::Reference("b.sql".to_owned()))
            .with("ignored", Value::Keyword("c.sql"));
        let item = SpannedLaw { call, span: TextSpan { offset: 1, len: 5 } };
        let mut loaded = Vec::new();
        let plans = load_references(&[item.clone(), item], &schema(), |path| {
            loaded.push(path.to_owned());
            Ok("SELECT n FROM t".to_owned())
        })
        .unwrap();
        loaded.sort();
        assert_eq!(loaded, ["a.sql", "b.sql"]);
        assert_eq!(plans.len(), 2);
    }
}
