use sqlws_ir::LawName;
use sqlws_laws::{Param, params};

use super::scan::{SPACE_OR_TAB, Segment, closing_quote, next_segment};
use super::{DirectiveHead, DirectiveKind, parse_directive_head, split_bare_word};
use crate::span::TextSpan;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirectiveLine {
    #[doc = "From the `@` through trailing spaces, excluding the line ending."]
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
    let mut lines = Vec::new();
    let mut placement = DirectivePlacement::Header;
    let mut pos = 0;
    while let Some((segment, next_pos)) = next_segment(sql, pos) {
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
        if let Some(line) = scan_line(sql, start, next_pos, site) {
            lines.push(line);
        }
    }
    lines
}

fn scan_line(
    sql: &str,
    start: usize,
    end: usize,
    placement: DirectivePlacement,
) -> Option<DirectiveLine> {
    let offset = start + sql.get(start..end)?.find('@')?;
    let mut text = sql.get(offset..end)?;
    if placement == DirectivePlacement::Block {
        text = text.strip_suffix("*/").unwrap_or(text);
    }
    let text = text.lines().next()?.trim_end_matches('\r');
    let span = TextSpan { offset, len: text.len() };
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
    let mut tokens = vec![DirectiveToken {
        kind: DirectiveTokenKind::Directive,
        span: TextSpan { offset, len },
    }];
    if let Some(directive) = kind {
        scan_tail(text.get(len..)?, offset + text.len(), directive, &mut tokens);
    }
    Some(DirectiveLine { span, placement, kind, tokens })
}

fn scan_tail(
    mut rest: &str,
    end: usize,
    directive: DirectiveKind,
    tokens: &mut Vec<DirectiveToken>,
) {
    rest = rest.trim_start_matches(SPACE_OR_TAB);
    let mut options: &[Param] = &[];
    if directive == DirectiveKind::Law
        && let Some((name, tail)) = split_bare_word(rest)
    {
        tokens.push(DirectiveToken {
            kind: DirectiveTokenKind::LawName,
            span: TextSpan { offset: end - rest.len(), len: name.len() },
        });
        options = params(&LawName::new(name)).map(|params| params.options).unwrap_or_default();
        rest = tail;
    }
    let mut option_key = None;
    while let Some(first) = rest.chars().next() {
        let len = if let Some((kind, len)) = argument_token(rest, first, options, option_key) {
            let span = TextSpan { offset: end - rest.len(), len };
            tokens.push(DirectiveToken { kind, span });
            if kind == DirectiveTokenKind::Option {
                option_key = rest.get(..len);
            }
            len
        } else {
            option_key = None;
            first.len_utf8()
        };
        rest = rest.get(len..).unwrap_or_default().trim_start_matches(SPACE_OR_TAB);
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
        let kind = if tail.trim_start_matches(SPACE_OR_TAB).starts_with('=') {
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
        '=' => Some((DirectiveTokenKind::Operator, 1)),
        '-' if text.starts_with("->") => Some((DirectiveTokenKind::Operator, 2)),
        '0'..='9' => {
            let len = text.bytes().take_while(u8::is_ascii_digit).count();
            Some((DirectiveTokenKind::Number, len))
        }
        _ => None,
    }
}
