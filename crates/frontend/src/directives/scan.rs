use std::borrow::Cow;

use crate::span::{TextSpan, from_byte_range};

pub(super) const SPACE_OR_TAB: [char; 2] = [' ', '\t'];

pub(super) enum Segment<'a> {
    Blank,
    Code,
    LineDirective(&'a str, TextSpan),
    BlockComment(&'a str, TextSpan),
}

pub(super) fn next_segment(sql: &str, start: usize) -> Option<(Segment<'_>, usize)> {
    let rest = sql.get(start..)?;
    let first = rest.chars().next()?;
    let next_pos = start + first.len_utf8();
    Some(match first {
        '-' if rest.starts_with("--") => line_comment(sql, start + 2),
        '/' if rest.starts_with("/*") => block_comment(sql, start),
        '\'' | '"' => (Segment::Code, quoted_end(sql, next_pos, first)),
        '$' => (Segment::Code, dollar_quoted_end(sql, start).unwrap_or(next_pos)),
        'e' | 'E' if rest.as_bytes().get(1) == Some(&b'\'') => {
            (Segment::Code, escape_quoted_end(sql, start + 2))
        }
        ch if ch.is_whitespace() => (Segment::Blank, next_pos),
        ch if is_ident_start(ch) => (Segment::Code, ident_end(sql, next_pos)),
        _ => (Segment::Code, next_pos),
    })
}

fn line_comment(sql: &str, body_start: usize) -> (Segment<'_>, usize) {
    let body = sql.get(body_start..).unwrap_or("");
    let (line, next_pos) = match body.split_once('\n') {
        Some((line, _)) => (line, body_start + line.len() + 1),
        None => (body, sql.len()),
    };
    let line = line.strip_suffix('\r').unwrap_or(line);
    let text = line.trim_start_matches(SPACE_OR_TAB);
    if !text.starts_with('@') {
        return (Segment::Blank, next_pos);
    }
    let offset = body_start + (line.len() - text.len());
    let text = text.trim_end_matches(SPACE_OR_TAB);
    (Segment::LineDirective(text, TextSpan { offset, len: text.len() }), next_pos)
}

pub(super) fn collect_law_tail<'a>(
    sql: &'a str,
    first_tail: &'a str,
    first_span: TextSpan,
    mut next_pos: usize,
) -> (Cow<'a, str>, TextSpan, usize) {
    if !first_tail.starts_with(SPACE_OR_TAB) {
        return (Cow::Borrowed(first_tail), first_span, next_pos);
    }
    let mut state = ParenState::BeforeOpen.advance(first_tail);
    if !state.is_open() {
        return (Cow::Borrowed(first_tail), first_span, next_pos);
    }
    let mut combined = first_tail.to_owned();
    let mut span_end = first_span.offset + first_span.len;
    while state.is_open() {
        let Some(line) = next_continuation_line(sql, next_pos) else {
            break;
        };
        combined.push('\n');
        combined.push_str(line.body);
        if let Some(end) = line.content_end {
            span_end = end;
        }
        next_pos = line.next_pos;
        state = state.advance(line.body);
    }
    (Cow::Owned(combined), from_byte_range(first_span.offset..span_end), next_pos)
}

struct ContinuationLine<'a> {
    body: &'a str,
    content_end: Option<usize>,
    next_pos: usize,
}

fn next_continuation_line(sql: &str, pos: usize) -> Option<ContinuationLine<'_>> {
    let rest = sql.get(pos..)?;
    let after_indent = rest.trim_start_matches(SPACE_OR_TAB);
    let after_dashes = after_indent.strip_prefix("--")?;
    let body_start = pos + (rest.len() - after_indent.len()) + 2;
    let (raw_line, next_pos) = match after_dashes.split_once('\n') {
        Some((line, _)) => (line, body_start + line.len() + 1),
        None => (after_dashes, sql.len()),
    };
    let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
    if line.trim_start_matches(SPACE_OR_TAB).starts_with('@') {
        return None;
    }
    let trimmed_end = line.trim_end_matches(SPACE_OR_TAB);
    let content_end = (!trimmed_end.is_empty()).then_some(body_start + trimmed_end.len());
    Some(ContinuationLine { body: trimmed_end, content_end, next_pos })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ParenState {
    BeforeOpen,
    Open(usize),
    Done,
}

impl ParenState {
    const fn is_open(self) -> bool {
        matches!(self, Self::Open(_))
    }

    fn advance(mut self, line: &str) -> Self {
        let mut rest = line;
        while let Some((next_state, next_rest)) = self.step(rest) {
            self = next_state;
            rest = next_rest;
            if self == Self::Done {
                return Self::Done;
            }
        }
        self
    }

    fn step(self, rest: &str) -> Option<(Self, &str)> {
        let ch = rest.chars().next()?;
        let next = rest.get(ch.len_utf8()..).unwrap_or_default();
        let stepped = match ch {
            '"' => match closing_quote(next, '"') {
                Some(close) => (self, next.get(close + 1..).unwrap_or_default()),
                None => (Self::Done, ""),
            },
            '(' => (self.open(), next),
            ')' => (self.close(), next),
            _ => (self, next),
        };
        Some(stepped)
    }

    const fn open(self) -> Self {
        match self {
            Self::BeforeOpen => Self::Open(1),
            Self::Open(depth) => Self::Open(depth.saturating_add(1)),
            Self::Done => Self::Done,
        }
    }

    const fn close(self) -> Self {
        match self {
            Self::BeforeOpen | Self::Open(1) | Self::Done => Self::Done,
            Self::Open(depth) => Self::Open(depth - 1),
        }
    }
}

fn block_comment(sql: &str, start: usize) -> (Segment<'_>, usize) {
    let interior_start = start + 2;
    let (interior_end, end) = match block_comment_end(sql, interior_start) {
        Some(end) => (end - 2, end),
        None => (sql.len(), sql.len()),
    };
    let interior = sql.get(interior_start..interior_end).unwrap_or("").trim();
    (Segment::BlockComment(interior, from_byte_range(start..end)), end)
}

// SQL block comments nest: every `/*` inside a comment needs its own matching `*/`.
fn block_comment_end(sql: &str, interior_start: usize) -> Option<usize> {
    let mut depth = 1_usize;
    let mut cursor = interior_start;
    while depth > 0 {
        let rest = sql.get(cursor..)?;
        if rest.starts_with("/*") {
            depth += 1;
            cursor += 2;
        } else if rest.starts_with("*/") {
            depth -= 1;
            cursor += 2;
        } else {
            cursor += rest.chars().next()?.len_utf8();
        }
    }
    Some(cursor)
}

fn quoted_end(sql: &str, body_start: usize, quote: char) -> usize {
    let body = sql.get(body_start..).unwrap_or_default();
    let Some(close) = closing_quote(body, quote) else {
        return sql.len();
    };
    let closing_quote_start = body_start + close;
    closing_quote_start + quote.len_utf8()
}

// SQL string literals and delimited identifiers escape quotes by doubling ('' and "").
pub(super) fn closing_quote(quoted: &str, quote: char) -> Option<usize> {
    let mut search_from = 0;
    loop {
        let close = search_from + quoted.get(search_from..)?.find(quote)?;
        let after_close = close + quote.len_utf8();
        if !quoted.get(after_close..)?.starts_with(quote) {
            return Some(close);
        }
        search_from = after_close + quote.len_utf8();
    }
}

// PostgreSQL E'...' strings escape quotes via \' and '', escape backslashes via \\,
// and continue in escape mode across newline-separated '...' fragments.
fn escape_quoted_end(sql: &str, mut body_start: usize) -> usize {
    loop {
        let end = escape_fragment_end(sql, body_start);
        match next_escape_continuation(sql, end) {
            Some(next_body_start) => body_start = next_body_start,
            None => return end,
        }
    }
}

fn escape_fragment_end(sql: &str, body_start: usize) -> usize {
    let mut cursor = body_start;
    while let Some(ch) = sql.get(cursor..).and_then(|rest| rest.chars().next()) {
        cursor += ch.len_utf8();
        match ch {
            '\\' => {
                if let Some(escaped) = sql.get(cursor..).and_then(|rest| rest.chars().next()) {
                    cursor += escaped.len_utf8();
                }
            }
            '\'' => {
                if sql.get(cursor..).is_some_and(|rest| rest.starts_with('\'')) {
                    cursor += 1;
                } else {
                    return cursor;
                }
            }
            _ => {}
        }
    }
    sql.len()
}

fn next_escape_continuation(sql: &str, mut cursor: usize) -> Option<usize> {
    let mut saw_newline = false;
    while let Some(rest) = sql.get(cursor..) {
        if rest.starts_with("--") {
            let next_pos = plain_line_comment_end(sql, cursor)?;
            saw_newline |= sql.get(cursor..next_pos).is_some_and(|slice| slice.ends_with('\n'));
            cursor = next_pos;
            continue;
        }
        let ch = rest.chars().next()?;
        if ch == '\'' {
            return saw_newline.then_some(cursor + 1);
        }
        if !ch.is_whitespace() {
            return None;
        }
        saw_newline |= matches!(ch, '\n' | '\r');
        cursor += ch.len_utf8();
    }
    None
}

fn plain_line_comment_end(sql: &str, start: usize) -> Option<usize> {
    let (segment, next_pos) = line_comment(sql, start + 2);
    match segment {
        Segment::LineDirective(text, _) if super::is_known_directive(text) => None,
        Segment::Blank
        | Segment::LineDirective(_, _)
        | Segment::Code
        | Segment::BlockComment(_, _) => Some(next_pos),
    }
}

// PostgreSQL dollar-quoted strings use $tag$...$tag$ where tag is empty or starts with
// ASCII [A-Za-z_]/non-ASCII bytes and continues with ASCII [A-Za-z0-9_]/non-ASCII bytes.
fn dollar_quoted_end(sql: &str, start: usize) -> Option<usize> {
    let rest = sql.get(start..)?;
    let after_open = rest.strip_prefix('$')?;
    let close_delim = after_open.find('$')?;
    let tag = after_open.get(..close_delim)?;
    if !is_valid_dollar_tag(tag) {
        return None;
    }
    let delimiter_len = close_delim + 2;
    let delimiter = rest.get(..delimiter_len)?;
    let body_start = start + delimiter_len;
    let body = sql.get(body_start..).unwrap_or_default();
    Some(match body.find(delimiter) {
        Some(offset) => body_start + offset + delimiter_len,
        None => sql.len(),
    })
}

fn is_valid_dollar_tag(tag: &str) -> bool {
    let mut chars = tag.chars();
    let Some(first) = chars.next() else {
        return true;
    };
    is_ident_start(first) && chars.all(is_dollar_tag_continue)
}

fn is_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_' || !ch.is_ascii()
}

fn is_dollar_tag_continue(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || !ch.is_ascii()
}

fn ident_end(sql: &str, start: usize) -> usize {
    let rest = sql.get(start..).unwrap_or_default();
    let len =
        rest.find(|ch: char| !(is_dollar_tag_continue(ch) || ch == '$')).unwrap_or(rest.len());
    start + len
}
