use sqlws_ir::{Claim, OutputSchema, RelationalExpression, VerificationBound, VerificationSpec};
use sqlws_laws::{Call, Form, Relation, Site, bind};

use crate::directives::{QueryDirectives, SpannedLaw, parse_sql_directives};
use crate::error::{FrontendError, law_error};
use crate::host::SessionHost;
use crate::lower::{LoweredQuery, parse_and_lower_sql};
use crate::schema::SchemaSpec;
use crate::span::TextSpan;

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
    let QueryDirectives { bound_override, laws } = parse_sql_directives(sql)?;
    if laws.is_empty() {
        return Err(FrontendError::NoLawsDeclared);
    }
    let laws: Vec<DeclaredLaw<'_>> = laws
        .iter()
        .map(|SpannedLaw { call, span }| DeclaredLaw { call, span: Some(*span) })
        .collect();
    let bound = cli_bound_override.or_else(|| bound_override.map(|(bound, _)| bound));
    let query = parse_and_lower_sql(sql, schema.catalog(), schema.session())?;
    prepare_laws(query, schema, &laws, bound)
}

pub(crate) fn prepare_laws(
    query: LoweredQuery,
    schema: &SchemaSpec,
    laws: &[DeclaredLaw<'_>],
    bound: Option<VerificationBound>,
) -> Result<PreparedQuery, FrontendError> {
    if laws.is_empty() {
        return Err(FrontendError::NoLawsDeclared);
    }
    let max_bound = bound.unwrap_or_else(|| schema.default_max_bound());
    let LoweredQuery { plan, output_schema } = query;
    let laws = bind_laws(laws, &plan, schema)?;
    let (catalog, axioms) = scope::inputs(&plan, &laws, schema.catalog(), schema.axioms());
    let spec = VerificationSpec { catalog, axioms, laws, max_bound };
    Ok(PreparedQuery { plan, output_schema, spec })
}

fn bind_laws(
    laws: &[DeclaredLaw<'_>],
    plan: &RelationalExpression,
    schema: &SchemaSpec,
) -> Result<Vec<Claim>, FrontendError> {
    let catalog = schema.catalog();
    let subject = Relation::from_plan(catalog, plan.clone())
        .map_err(|source| FrontendError::Ir { source, span: None })?;
    let host = SessionHost { catalog, session: schema.session() };
    let site = Site { subject: &subject, host: &host, form: Form::Law };
    let mut claims = Vec::with_capacity(laws.len());
    for DeclaredLaw { call, span } in laws {
        claims.extend(bind(call, &site).map_err(|error| law_error(error, *span))?);
    }
    Ok(claims)
}
