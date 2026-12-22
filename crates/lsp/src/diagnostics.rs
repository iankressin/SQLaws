use ls_types::{Diagnostic, DiagnosticSeverity, Range};
use sqlws_frontend::{
    Dialect, DirectiveLine, Evidence, FrontendError, QueryDirectives, TextSpan, check_sql_syntax,
    diagnostic_span, evidence_for, prepare_query_with_loader,
};
use sqlws_ir::{
    Catalog, Claim, ClaimLabel, OutputSchema, VerificationBound, VerificationSpec, validate_plan,
};

use crate::check::References;
use crate::position;
use crate::schema::SchemaState;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LawSite {
    pub(crate) span: TextSpan,
    pub(crate) label: ClaimLabel,
    pub(crate) format: Evidence,
    pub(crate) probes: Vec<OutputSchema>,
}

impl LawSite {
    fn prepare(span: TextSpan, claim: Claim, catalog: &Catalog) -> Result<Self, FrontendError> {
        let format = evidence_for(&claim.label)?;
        let probes = match format {
            Evidence::Operands { .. } => claim
                .probes
                .iter()
                .map(|probe| validate_plan(catalog, &probe.rows))
                .collect::<Result<_, _>>()
                .map_err(|source| FrontendError::Ir { source, span: Some(span) })?,
            Evidence::Schema | Evidence::Rows => Vec::new(),
        };
        Ok(Self { span, label: claim.label, format, probes })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CheckInput {
    pub(crate) bound: VerificationBound,
    pub(crate) output: OutputSchema,
    pub(crate) sites: Vec<LawSite>,
}

#[derive(Debug, Default)]
pub(crate) struct Analysis {
    pub(crate) lines: Vec<DirectiveLine>,
    pub(crate) diagnostics: Vec<Diagnostic>,
    pub(crate) check_input: Option<CheckInput>,
    pub(crate) references: References,
}

pub(crate) fn analyze(text: &str, schema: &SchemaState, known: &References) -> Analysis {
    let mut analysis = Analysis::scan_with_dialect(text, schema.dialect());
    if let Err(error) = analysis.validate(text, schema, known) {
        let span = diagnostic_span(text, &error);
        analysis.issue(text, span, DiagnosticSeverity::ERROR, error.to_string());
    }
    analysis
}

impl Analysis {
    pub(crate) fn scan(text: &str) -> Self {
        Self::scan_with_dialect(text, Dialect::default())
    }

    pub(crate) fn scan_with_dialect(text: &str, dialect: Dialect) -> Self {
        Self { lines: dialect.scan_directives(text), ..Self::default() }
    }

    pub(crate) fn has_candidate(&self, text: &str) -> bool {
        self.first_marker().is_some()
            || (text.contains('@')
                && Dialect::registered().iter().any(|dialect| {
                    Self::scan_with_dialect(text, *dialect).first_marker().is_some()
                }))
    }

    pub(crate) fn first_marker(&self) -> Option<TextSpan> {
        self.lines.iter().find(|line| line.kind.is_some()).map(|line| line.span)
    }

    fn validate(
        &mut self,
        text: &str,
        schema: &SchemaState,
        known: &References,
    ) -> Result<(), FrontendError> {
        let Some(first) = self.first_marker() else { return Ok(()) };
        let message = match schema {
            SchemaState::Ready(spec) => {
                let directives = spec.parse_sql_directives(text)?;
                let prepared = prepare_query_with_loader(text, spec, None, |name| {
                    self.references.resolve(known, name)
                })?;
                self.bind(text, &directives, prepared.spec, prepared.output_schema);
                return Ok(());
            }
            SchemaState::Missing(path) => format!("Schema not found at {}", path.display()),
            SchemaState::Unreadable(path, reason) => {
                format!("Cannot read schema {}: {reason}", path.display())
            }
            SchemaState::Invalid(path, reason) => {
                format!("Invalid schema {}: {reason}", path.display())
            }
        };
        schema.dialect().parse_sql_directives(text)?;
        check_sql_syntax(text)?;
        self.issue(text, Some(first), DiagnosticSeverity::ERROR, message);
        Ok(())
    }

    pub(crate) fn bind(
        &mut self,
        text: &str,
        directives: &QueryDirectives,
        spec: VerificationSpec,
        output: OutputSchema,
    ) {
        let directive_laws = directives.laws.iter().map(|directive| directive.call.law());
        if !directive_laws.eq(spec.laws.iter().map(|claim| &claim.label.law)) {
            self.check_unavailable(text, "prepared laws do not match the query directives");
            return;
        }
        let sites = directives
            .laws
            .iter()
            .zip(spec.laws)
            .map(|(directive, claim)| LawSite::prepare(directive.span, claim, &spec.catalog));
        match sites.collect::<Result<_, _>>() {
            Ok(sites) => {
                self.check_input = Some(CheckInput { bound: spec.max_bound, output, sites });
            }
            Err(error) => self.check_unavailable(text, error),
        }
    }

    pub(crate) fn issue(
        &mut self,
        text: &str,
        span: Option<TextSpan>,
        severity: DiagnosticSeverity,
        message: String,
    ) {
        let range = span.and_then(|span| position::range(text, span)).unwrap_or_default();
        self.diagnostics.push(diagnostic(range, severity, message));
    }

    pub(crate) fn check_unavailable(&mut self, text: &str, message: impl std::fmt::Display) {
        let message = format!("Check unavailable: {message}");
        self.issue(text, self.first_marker(), DiagnosticSeverity::WARNING, message);
    }
}

pub(crate) fn diagnostic(
    range: Range,
    severity: DiagnosticSeverity,
    message: String,
) -> Diagnostic {
    Diagnostic {
        range,
        severity: Some(severity),
        source: Some("sqlws".to_owned()),
        message,
        ..Diagnostic::default()
    }
}
