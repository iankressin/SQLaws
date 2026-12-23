use sqlws_ir::LawName;
use sqlws_laws::{Param, params};

use super::scan::{
    SPACE_OR_TAB, Segment, closing_quote, continuation_body, next_segment, scan_law_tail,
};
use super::{DirectiveHead, DirectiveKind, parse_directive_head, split_bare_word};
use crate::Dialect;
use crate::span::TextSpan;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirectiveLine {
    #[doc = "From the `@` through the directive, including any law continuations."]
    pub span: TextSpan,
    pub placement: DirectivePlacement,
    #[doc = "Absent for a header prefix such as `@` or `@la`."]
    pub kind: Option<DirectiveKind>,
    pub tokens: Vec<DirectiveToken>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DirectivePlacement {
    Header,
    Body,
    Block,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DirectiveToken {
    pub kind: DirectiveTokenKind,
    pub span: TextSpan,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DirectiveTokenKind {
    Directive,
    LawName,
    Identifier,
    Option,
    Operator,
    Boolean,
    Number,
}

#[doc = "Scans complete markers and unfinished header prefixes without validating arguments."]
#[must_use]
pub fn scan_directives(sql: &str) -> Vec<DirectiveLine> {
    Dialect::default().scan_directives(sql)
}

impl Dialect {
    /// Scans markers and unfinished header prefixes using this dialect's string literal rules.
    #[must_use]
    pub fn scan_directives(self, sql: &str) -> Vec<DirectiveLine> {
        let mut lines = Vec::new();
        let mut placement = DirectivePlacement::Header;
        let mut pos = 0;
        while let Some((segment, next_pos)) = next_segment(self, sql, pos) {
            pos = next_pos;
            let (start, site) = match segment {
                Segment::Code => {
                    placement = DirectivePlacement::Body;
                    continue;
                }
                Segment::LineDirective(_, span) => (span.offset, placement),
                Segment::BlockComment(text, span) if text.starts_with('@') => {
                    (span.offset, DirectivePlacement::Block)
                }
                Segment::Blank | Segment::BlockComment(_, _) => continue,
            };
            lines.extend(scan_line(sql, start, &mut pos, site));
        }
        lines
    }
}

fn scan_line(
    sql: &str,
    start: usize,
    next_pos: &mut usize,
    placement: DirectivePlacement,
) -> Option<DirectiveLine> {
    let offset = start + sql.get(start..*next_pos)?.find('@')?;
    let mut text = sql.get(offset..*next_pos)?;
    if placement == DirectivePlacement::Block {
        text = text.strip_suffix("*/").unwrap_or(text);
    }
    let text = text.lines().next()?.trim_end_matches('\r');
    let mut span = TextSpan { offset, len: text.len() };
    let header = placement == DirectivePlacement::Header;
    let (kind, len) = match parse_directive_head(text)? {
        DirectiveHead::Known(kind, tail) => (Some(kind), text.len() - tail.len()),
        DirectiveHead::Unknown(name)
            if header && ("law".starts_with(name) || "bound".starts_with(name)) =>
        {
            (None, 1 + name.len())
        }
        DirectiveHead::MissingName if header && text.trim_end_matches(SPACE_OR_TAB) == "@" => {
            (None, 1)
        }
        DirectiveHead::Unknown(_) | DirectiveHead::MissingName => return None,
    };
    let mut tokens = vec![token(DirectiveTokenKind::Directive, offset, len)];
    if let Some(directive) = kind {
        if header && directive == DirectiveKind::Law {
            (span, *next_pos) = scan_law_tail(sql, text.get(len..)?, span, *next_pos, |_| {});
        }
        let end = offset + span.len;
        scan_tail(sql.get(offset + len..end)?, end, directive, &mut tokens);
    }
    Some(DirectiveLine { span, placement, kind, tokens })
}

const fn token(kind: DirectiveTokenKind, offset: usize, len: usize) -> DirectiveToken {
    DirectiveToken { kind, span: TextSpan { offset, len } }
}

fn scan_tail(rest: &str, end: usize, directive: DirectiveKind, tokens: &mut Vec<DirectiveToken>) {
    let mut rest = rest.trim_start_matches(SPACE_OR_TAB);
    let mut options: &[Param] = &[];
    if directive == DirectiveKind::Law
        && let Some((name, tail)) = split_bare_word(rest)
    {
        tokens.push(token(DirectiveTokenKind::LawName, end - rest.len(), name.len()));
        options = params(&LawName::new(name)).map(|params| params.options).unwrap_or_default();
        rest = tail;
    }
    let mut option_key = None;
    while let Some(first) = rest.chars().next() {
        let len = if let Some((kind, len)) = argument_token(rest, first, options, option_key) {
            tokens.push(token(kind, end - rest.len(), len));
            if kind == DirectiveTokenKind::Option {
                option_key = rest.get(..len);
            }
            len
        } else {
            option_key = None;
            first.len_utf8()
        };
        rest = skip_argument_space(rest.get(len..).unwrap_or_default());
    }
}

fn skip_argument_space(mut rest: &str) -> &str {
    loop {
        rest = rest.trim_start_matches([' ', '\t', '\r']);
        let Some(body) = rest.strip_prefix('\n').and_then(continuation_body) else {
            return rest;
        };
        rest = body;
    }
}

fn argument_token(
    text: &str,
    first: char,
    options: &[Param],
    option_key: Option<&str>,
) -> Option<(DirectiveTokenKind, usize)> {
    if let Some(quoted) = text.strip_prefix('"') {
        let len = closing_quote(quoted, '"').map_or(text.len(), |close| close + 2);
        return Some((DirectiveTokenKind::Identifier, len));
    }
    if let Some((word, tail)) = split_bare_word(text) {
        let kind = if skip_argument_space(tail).starts_with('=') {
            DirectiveTokenKind::Option
        } else if matches!(word, "true" | "false")
            && options
                .iter()
                .any(|param| matches!(param, Param::Flag(key) if Some(*key) == option_key))
        {
            DirectiveTokenKind::Boolean
        } else {
            DirectiveTokenKind::Identifier
        };
        return Some((kind, word.len()));
    }
    match first {
        '=' | '+' => Some((DirectiveTokenKind::Operator, 1)),
        '-' if text.starts_with("->") => Some((DirectiveTokenKind::Operator, 2)),
        '-' | '0'..='9' => {
            let sign = usize::from(first == '-');
            let digits = text.bytes().skip(sign).take_while(u8::is_ascii_digit).count();
            (digits > 0).then_some((DirectiveTokenKind::Number, sign + digits))
        }
        _ => None,
    }
}
