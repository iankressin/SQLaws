use sqlws_ir::{Claim, OutputSchema, RelationalExpression, VerificationBound, VerificationSpec};
use sqlws_laws::{Form, Relation, Site, bind};

use crate::directives::{SpannedLaw, parse_sql_directives};
use crate::error::{FrontendError, law_error};
use crate::host::SessionHost;
use crate::lower::{LoweredQuery, parse_and_lower_sql};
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
    let directives = parse_sql_directives(sql)?;
    if directives.laws.is_empty() {
        return Err(FrontendError::NoLawsDeclared);
    }
    let max_bound = cli_bound_override
        .or_else(|| directives.bound_override.map(|(bound, _)| bound))
        .unwrap_or_else(|| schema.default_max_bound());
    let LoweredQuery { plan, output_schema } =
        parse_and_lower_sql(sql, schema.catalog(), schema.session())?;
    let laws = bind_laws(&directives.laws, &plan, schema)?;
    let (catalog, axioms) = scope::inputs(&plan, &laws, schema.catalog(), schema.axioms());
    let spec = VerificationSpec { catalog, axioms, laws, max_bound };
    Ok(PreparedQuery { plan, output_schema, spec })
}

fn bind_laws(
    laws: &[SpannedLaw],
    plan: &RelationalExpression,
    schema: &SchemaSpec,
) -> Result<Vec<Claim>, FrontendError> {
    let catalog = schema.catalog();
    let subject = Relation::from_plan(catalog, plan.clone())
        .map_err(|source| FrontendError::Ir { source, span: None })?;
    let host = SessionHost { catalog, session: schema.session() };
    let site = Site { subject: &subject, host: &host, form: Form::Law };
    let mut claims = Vec::with_capacity(laws.len());
    for SpannedLaw { call, span } in laws {
        claims.extend(bind(call, &site).map_err(|error| law_error(error, Some(*span)))?);
    }
    Ok(claims)
}
