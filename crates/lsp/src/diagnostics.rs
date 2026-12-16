use ls_types::{Diagnostic, DiagnosticSeverity, Range};
use sqlws_frontend::{
    DirectiveLine, FrontendError, QueryDirectives, TextSpan, check_sql_syntax, diagnostic_span,
    parse_sql_directives, prepare_query, scan_directives,
};
use sqlws_ir::{ClaimLabel, VerificationBound, VerificationSpec};

use crate::position;
use crate::schema::SchemaState;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LawSite {
    pub(crate) span: TextSpan,
    pub(crate) label: ClaimLabel,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CheckInput {
    pub(crate) bound: VerificationBound,
    pub(crate) sites: Vec<LawSite>,
}

#[derive(Debug, Default)]
pub(crate) struct Analysis {
    pub(crate) lines: Vec<DirectiveLine>,
    pub(crate) diagnostics: Vec<Diagnostic>,
    pub(crate) check_input: Option<CheckInput>,
}

pub(crate) fn analyze(text: &str, schema: &SchemaState) -> Analysis {
    let mut analysis = Analysis::scan(text);
    if let Some(first) = analysis.first_marker()
        && let Err(error) = analysis.validate(text, first, schema)
    {
        analysis.issue(
            text,
            diagnostic_span(text, &error),
            DiagnosticSeverity::ERROR,
            error.to_string(),
        );
    }
    analysis
}

impl Analysis {
    pub(crate) fn scan(text: &str) -> Self {
        Self { lines: scan_directives(text), ..Self::default() }
    }

    pub(crate) fn first_marker(&self) -> Option<TextSpan> {
        self.lines.iter().find(|line| line.kind.is_some()).map(|line| line.span)
    }

    fn validate(
        &mut self,
        text: &str,
        first: TextSpan,
        schema: &SchemaState,
    ) -> Result<(), FrontendError> {
        let directives = parse_sql_directives(text)?;
        let message = match schema {
            SchemaState::Ready(spec) => {
                let prepared = prepare_query(text, spec, None)?;
                self.bind(text, &directives, prepared.spec);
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
        check_sql_syntax(text)?;
        self.issue(text, Some(first), DiagnosticSeverity::ERROR, message);
        Ok(())
    }

    pub(crate) fn bind(
        &mut self,
        text: &str,
        directives: &QueryDirectives,
        spec: VerificationSpec,
    ) {
        if directives.laws.len() != spec.laws.len()
            || directives
                .laws
                .iter()
                .zip(&spec.laws)
                .any(|(directive, claim)| directive.call.law() != &claim.label.law)
        {
            self.warn(text, "Check unavailable: prepared laws do not match the query directives");
            return;
        }
        let sites = directives
            .laws
            .iter()
            .zip(spec.laws)
            .map(|(directive, claim)| LawSite { span: directive.span, label: claim.label })
            .collect();
        self.check_input = Some(CheckInput { bound: spec.max_bound, sites });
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

    /// Issues a warning on the first directive marker.
    pub(crate) fn warn(&mut self, text: &str, message: impl Into<String>) {
        self.issue(text, self.first_marker(), DiagnosticSeverity::WARNING, message.into());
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
