mod editor;
mod grammar;
mod help;
mod scan;
#[cfg(test)]
pub(crate) mod test_support;

use sqlws_ir::{LawName, VerificationBound};
use sqlws_laws::{Call, Form, forms, names, params};

use crate::Dialect;
use crate::error::FrontendError;
use crate::span::TextSpan;

pub use self::editor::{
    DirectiveLine, DirectivePlacement, DirectiveToken, DirectiveTokenKind, scan_directives,
};
pub(crate) use self::grammar::law_list;
use self::grammar::{GrammarError, parse_args};
pub(crate) use self::help::no_law_directive;
pub use self::help::{DirectiveHelp, directive_help};
use self::scan::{SPACE_OR_TAB, Segment, collect_law_tail, next_segment};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SpannedLaw {
    pub call: Call,
    pub span: TextSpan,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueryDirectives {
    pub bound_override: Option<(VerificationBound, TextSpan)>,
    pub laws: Vec<SpannedLaw>,
}

/// Parses leading `-- @law` and `-- @bound` directives from a SQL query and rejects misplaced or
/// block-comment directives later in the file.
///
/// # Errors
/// Returns [`FrontendError`] if a header directive is malformed, unknown, duplicated, specifies a
/// zero bound, uses block-comment syntax (`/* @... */`), or if a `@law` or `@bound` directive
/// appears after SQL tokens begin.
pub fn parse_sql_directives(sql: &str) -> Result<QueryDirectives, FrontendError> {
    Dialect::default().parse_sql_directives(sql)
}

impl Dialect {
    /// Parses directives using this dialect's string literals and identifier rules.
    ///
    /// # Errors
    /// Returns [`FrontendError`] for invalid or misplaced directives.
    pub fn parse_sql_directives(self, sql: &str) -> Result<QueryDirectives, FrontendError> {
        parse_directives(DirectiveContext { dialect: self, catalog: None }, sql)
    }
}

impl crate::SchemaSpec {
    /// Parses directives under the selected dialect and checks explicit catalog names.
    ///
    /// # Errors
    /// Rejects malformed or misplaced directives and cross-catalog references.
    pub fn parse_sql_directives(&self, sql: &str) -> Result<QueryDirectives, FrontendError> {
        parse_directives(
            DirectiveContext { dialect: self.dialect(), catalog: self.catalog_name() },
            sql,
        )
    }
}

#[derive(Clone, Copy, Default)]
struct DirectiveContext<'a> {
    dialect: Dialect,
    catalog: Option<&'a str>,
}

fn parse_directives(
    context: DirectiveContext<'_>,
    sql: &str,
) -> Result<QueryDirectives, FrontendError> {
    let mut directives = QueryDirectives { bound_override: None, laws: Vec::new() };
    let mut region = Region::Header;
    let mut pos = 0;
    while let Some((segment, mut next_pos)) = next_segment(context.dialect, sql, pos) {
        match (segment, region) {
            (Segment::Blank, _) => {}
            (Segment::Code, _) => region = Region::Body,
            (Segment::LineDirective(text, span), Region::Header) => {
                next_pos = directives.add_header(context, sql, (text, span), next_pos)?;
            }
            (Segment::LineDirective(text, span), Region::Body) => {
                if let Some(span) = body_directive_span(sql, text, span, next_pos) {
                    return Err(FrontendError::DirectiveAfterSql { span });
                }
            }
            (Segment::BlockComment(text, span), _) => {
                let is_directive = match region {
                    Region::Header => text.starts_with('@'),
                    Region::Body => is_known_directive(text),
                };
                if is_directive {
                    return Err(FrontendError::UnsupportedDirectiveStyle { span });
                }
            }
        }
        pos = next_pos;
    }
    Ok(directives)
}

/// The laws a `-- @law` directive may name: every registry law with a law form, in registry
/// order.
#[must_use]
pub fn directive_laws() -> Vec<LawName> {
    laws_with_form(Form::Law)
}

pub(crate) fn laws_with_form(form: Form) -> Vec<LawName> {
    names().into_iter().filter(|law| forms(law).is_ok_and(|forms| forms.has(form))).collect()
}

#[derive(Clone, Copy)]
enum Region {
    Header,
    Body,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DirectiveKind {
    Law,
    Bound,
}

enum DirectiveHead<'a> {
    Known(DirectiveKind, &'a str),
    Unknown(&'a str),
    MissingName,
}

fn is_known_directive(text: &str) -> bool {
    matches!(parse_directive_head(text), Some(DirectiveHead::Known(_, _)))
}

fn body_directive_span(sql: &str, text: &str, span: TextSpan, next_pos: usize) -> Option<TextSpan> {
    match parse_directive_head(text) {
        Some(DirectiveHead::Known(DirectiveKind::Law, tail)) => {
            let (_, full_span, _) = collect_law_tail(sql, tail, span, next_pos);
            Some(full_span)
        }
        Some(DirectiveHead::Known(DirectiveKind::Bound, _)) => Some(span),
        Some(DirectiveHead::Unknown(_) | DirectiveHead::MissingName) | None => None,
    }
}

fn parse_directive_head(text: &str) -> Option<DirectiveHead<'_>> {
    let rest = text.strip_prefix('@')?;
    let Some((name, tail)) = split_bare_word(rest) else { return Some(DirectiveHead::MissingName) };
    let head = match name {
        "law" => DirectiveHead::Known(DirectiveKind::Law, tail),
        "bound" => DirectiveHead::Known(DirectiveKind::Bound, tail),
        other => DirectiveHead::Unknown(other),
    };
    Some(head)
}

impl QueryDirectives {
    fn add_header(
        &mut self,
        context: DirectiveContext<'_>,
        sql: &str,
        (text, span): (&str, TextSpan),
        next_pos: usize,
    ) -> Result<usize, FrontendError> {
        match parse_directive_head(text) {
            Some(DirectiveHead::Known(DirectiveKind::Law, tail)) => {
                let (tail, span, end_pos) = collect_law_tail(sql, tail, span, next_pos);
                let call = parse_law(context, &tail, span)?;
                self.laws.push(SpannedLaw { call, span });
                return Ok(end_pos);
            }
            Some(DirectiveHead::Known(DirectiveKind::Bound, tail)) => {
                let bound = parse_bound(tail, span)?;
                if self.bound_override.is_some() {
                    return Err(FrontendError::DuplicateBoundDirective { span });
                }
                let bound = VerificationBound::new(bound)
                    .ok_or(FrontendError::InvalidBound { max_bound: 0, span: Some(span) })?;
                self.bound_override = Some((bound, span));
            }
            Some(DirectiveHead::Unknown(name)) => {
                return Err(FrontendError::UnknownDirective { name: name.to_owned(), span });
            }
            Some(DirectiveHead::MissingName) | None => {
                return Err(syntax_error(span, "expected directive name after `@`"));
            }
        }
        Ok(next_pos)
    }
}

fn syntax_error(span: TextSpan, message: impl Into<String>) -> FrontendError {
    FrontendError::InvalidDirectiveSyntax { message: message.into(), span }
}

fn parse_bound(tail: &str, span: TextSpan) -> Result<usize, FrontendError> {
    let arg = strip_required_whitespace(tail).ok_or_else(|| {
        syntax_error(span, "expected whitespace and positive integer after `@bound`")
    })?;
    if !arg.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(syntax_error(
            span,
            format!("invalid `@bound` value `{arg}`; expected a positive integer"),
        ));
    }
    arg.parse().map_err(|_| {
        syntax_error(span, format!("`@bound` value `{arg}` exceeds maximum supported bound"))
    })
}

fn parse_law(
    context: DirectiveContext<'_>,
    tail: &str,
    span: TextSpan,
) -> Result<Call, FrontendError> {
    let text = strip_required_whitespace(tail).ok_or_else(|| {
        let laws = law_list();
        syntax_error(
            span,
            format!(
                "expected whitespace and law specification after `@law`; the law can be {laws}"
            ),
        )
    })?;
    law_call(context, text).map_err(|error| syntax_error(span, error.to_string()))
}

fn law_call(context: DirectiveContext<'_>, text: &str) -> Result<Call, GrammarError> {
    let (name, args) = split_bare_word(text).ok_or(GrammarError::MissingLaw)?;
    let law = LawName::new(name);
    let Ok(params) = params(&law) else { return Err(GrammarError::UnknownLaw { law }) };
    parse_args(context, &law, &params, args)
}

fn strip_required_whitespace(text: &str) -> Option<&str> {
    let rest = text.strip_prefix(SPACE_OR_TAB)?.trim_start_matches(SPACE_OR_TAB);
    (!rest.is_empty()).then_some(rest)
}

fn split_bare_word(text: &str) -> Option<(&str, &str)> {
    if !text.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_') {
        return None;
    }
    let len = text.find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'));
    text.split_at_checked(len.unwrap_or(text.len()))
}
